//! Ordinary in-world movers, stepped through the public Luau API.
use super::*;

fn run(scenario: &str) {
    let (lua, _ctx, _sched) = tests::setup_world(Vec::new());
    let setup = r#"
        workspace.Gravity = 0
        local function body(x)
            local p = Instance.new("Part",workspace)
            p.CanCollide = false
            p.CFrame = CFrame.new(x, 50, 0)
            p.Size = Vector3.new(2,2,2)
            p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
            return p,Instance.new("Attachment",p)
        end
        local function step()
            workspace:StepPhysics(1/60)
        end
        local function near(value, target, label)
            assert((value-target).Magnitude < .001, (label or "motion")..": "..tostring(value).." expected "..tostring(target))
        end
        local p,a = body(0)
        local v = Vector3.new
        local function linear()
            local lv = Instance.new("LinearVelocity",p)
            lv.Attachment0 = a
            lv.ForceLimitsEnabled = false
            return lv
        end
    "#;
    lua.load(format!("{setup}\n{scenario}"))
        .set_name("physics movers")
        .exec()
        .unwrap();
}

#[test]
fn body_mover_legacy_force_drives_and_stops_the_same_assembly() {
    run(r#"
        local force=Instance.new("BodyForce",p)
        force.force=v(480,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0))
        force.Force=v(-480,0,0)
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero)
        assert(not pcall(function() p.position=v(0,0,0) end))
    "#);
}

#[test]
fn welded_feet_balance_across_unequal_rotated_supports() {
    run(r#"
        workspace.Gravity=120
        for _,angle in {.57,-1.12,0} do
            local rot=CFrame.Angles(0,angle,0)
            local left,right=body(-2),body(2)
            local a,b=body(-2),body(2)
            left.Anchored,right.Anchored=true,true
            left.CanCollide,right.CanCollide=true,true
            left.CFrame=rot*CFrame.new(-2,48,0)
            right.CFrame=rot*CFrame.new(3.5,48,0)
            if angle<0 then right.CustomPhysicalProperties=PhysicalProperties.new(1,.7,0) end
            a.CanCollide,b.CanCollide=true,true
            a.CFrame=rot*CFrame.new(-2,50,0)
            b.CFrame=rot*CFrame.new(2,50,0)
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            -- Unequal contact areas must not dictate the load split.
            for _=1,3 do step() end
            near(a.AssemblyAngularVelocity,Vector3.zero,"balanced spin")
            near(b.AssemblyLinearVelocity,Vector3.zero,"balanced motion")
            right:Destroy()
            step()
            assert((rot:VectorToObjectSpace(a.AssemblyAngularVelocity)).Z<-.01,"lost support")
            a:Destroy()
            b:Destroy()
            left:Destroy()
        end
    "#);
}

#[test]
fn welded_load_tips_about_the_support_independent_of_root() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        for _,case in {{false,0},{true,0},{false,.73},{true,-.46},
                       {true,0,math.pi/2},{true,.4,-.87},{false,.4,-.87}} do
            local reverse,rot=case[1],CFrame.Angles(0,case[2],0)
            floor.CFrame=rot*CFrame.new(-4.5,48,0)
            for _,mu in {0,.05,.8} do
                local props=PhysicalProperties.new(1,mu,0)
                floor.CustomPhysicalProperties=props
                local base,weight=body(0),body(2)
                base.CFrame=rot*CFrame.new(0,50,0)
                -- Rotating a non-colliding cube leaves its inertia unchanged.
                weight.CFrame=rot*CFrame.new(2,50,0)*CFrame.Angles(case[3] or 0,0,0)
                base.CanCollide=true
                base.CustomPhysicalProperties=props
                weight.RootPriority=if reverse then 10 else -10
                local weld=Instance.new("WeldConstraint",base)
                weld.Part0,weld.Part1=base,weight
                step()
                assert(base.AssemblyRootPart==(if reverse then weight else base))
                -- Two cubes have Izz/m=2/3+1 and center x=1.
                local drag=math.min(mu,.5/(1+5/3))
                local spin=(.5-drag)/(5/3)
                local n=2/(1+.5*spin)
                near(base.AssemblyAngularVelocity,rot*v(0,0,-spin*n),"welded spin")
                near(weight.AssemblyLinearVelocity,rot*v(drag*n,n-2,0),"welded motion")
                base:Destroy()
                weight:Destroy()
            end
        end
    "#)
}

#[test]
fn welded_halves_preserve_planar_rebound_on_opposing_rails() {
    run(r#"
        for _,angle in {0,.42,-1.2} do
            local rot=CFrame.Angles(0,angle,0)
            for _,sign in {-1,1} do
                local left,right=body(0),body(0)
                -- An angled, massless insert never touches either rail.
                local insert=body(0)
                insert.Size=v(.25,.25,.25)
                insert.CFrame=rot*CFrame.new(0,50.125,0)*CFrame.Angles(0,.31,0)
                insert.Massless,insert.CanCollide=true,true
                local a,b=body(0),body(0)
                for side,rail in {[-1]=left,[1]=right} do
                    rail.Anchored,rail.CanCollide=true,true
                    rail.CFrame=rot*CFrame.new(side*1.5,48,0)
                    rail.CustomPhysicalProperties=PhysicalProperties.new(1,.1,if side==sign then 1 else 0)
                    rail.AssemblyLinearVelocity=rot*v(100*sign+side*150,0,0)
                    local half=if side<0 then a else b
                    half.Size=v(1,2,2)
                    half.CFrame=rot*CFrame.new(side*.5,50.125,0)
                    half.CustomPhysicalProperties=PhysicalProperties.new(1,.1,.5)
                    half.CanCollide=true
                    half.RootPriority=side*sign
                end
                local weld=Instance.new("WeldConstraint",a)
                weld.Part0,weld.Part1=a,b
                local join=Instance.new("WeldConstraint",insert)
                join.Part0,join.Part1=insert,a
                a.AssemblyLinearVelocity=v(0,-15,0)
                step()
                -- Same mass distribution and contacts as one solid cube.
                assert(a.AssemblyRootPart==(if sign<0 then a else b))
                local strong=(5*2/3+1.1*23.75)/1.7
                local velocity=rot*v(sign*.1*(2*strong-23.75),8.75,0)
                near(a.AssemblyLinearVelocity,velocity,"welded belt traction")
                near(b.AssemblyAngularVelocity,rot*v(0,0,sign*5),"welded belt spin")
                near((a.Position+b.Position)/2,v(0,50,0)+velocity/120,"welded flight")
                insert:Destroy()
                a:Destroy()
                b:Destroy()
                left:Destroy()
                right:Destroy()
            end
        end
    "#)
}

#[test]
fn tilted_ballast_couples_rebound_roll_to_yaw() {
    run(r#"
        for _,sign in {-1,1} do
            local cube,weight=body(0),body(0)
            cube.CanCollide=true
            cube.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            cube.CFrame=CFrame.new(0,50.125,0)
            weight.Size=v(1,1.5,.5)
            weight.CustomPhysicalProperties=PhysicalProperties.new(16,0,0)
            weight.CFrame=cube.CFrame*CFrame.Angles(sign*math.pi/4,0,0)
            local weld=Instance.new("WeldConstraint",cube)
            weld.Part0,weld.Part1=cube,weight
            local left,right=body(-1.5),body(1.5)
            for _,rail in {left,right} do
                rail.Anchored,rail.CanCollide=true,true
                rail.Position=v(rail.Position.X,48,0)
                rail.CustomPhysicalProperties=PhysicalProperties.new(1,0,if rail==right then 1 else 0)
            end
            cube.AssemblyLinearVelocity=v(0,-15,0)
            step()
            -- Only vertical impulses: angular momentum about Y stays zero.
            -- Iyy = 8*2/3 + 12*(1+1.25)/12; Iyz = -sign.
            local spin=cube.AssemblyAngularVelocity
            assert(math.abs(spin.Z-5)<.01,tostring(spin))
            assert(math.abs(spin.Y-sign*spin.Z/(16/3+2.25))<.01,tostring(spin))
            cube:Destroy()
            weight:Destroy()
            left:Destroy()
            right:Destroy()
        end
    "#)
}

#[test]
fn rotating_overhang_cannot_push_off_empty_space() {
    run(r#"
        for _,sign in {-1,1} do
            local floor,cube=body(0),body(0)
            floor.Anchored,floor.CanCollide=true,true
            floor.Position=v(sign*1.5,48,0)
            cube.CanCollide=true
            -- Only the ascending half of the face overlaps the ledge.
            cube.AssemblyLinearVelocity=v(0,1,0)
            cube.AssemblyAngularVelocity=v(0,0,sign*12)
            step()
            near(cube.AssemblyLinearVelocity,v(0,1,0),"free lift")
            near(cube.AssemblyAngularVelocity,v(0,0,sign*12),"free spin")
            near(cube.Position,v(0,50+1/60,0),"free flight")
            cube:Destroy()
            floor:Destroy()
        end
    "#)
}

#[test]
fn sliding_box_edge_shares_friction_with_a_heavier_partner() {
    run(r#"
        for _,sign in {-1,1} do
            local a,b=body(0),body(0)
            a.Position=v(0,52,0)
            a.CanCollide,b.CanCollide=true,true
            a.CustomPhysicalProperties=PhysicalProperties.new(1,.2,.5)
            b.CustomPhysicalProperties=PhysicalProperties.new(2,.2,.5)
            a.AssemblyAngularVelocity=v(0,0,12)
            a.AssemblyLinearVelocity=v(sign*100,0,0)
            step()
            -- The same friction impulse turns both boxes in the same
            -- direction, but turns the lighter box twice as fast.
            local mu=sign*.2
            local kick=18/(3.75+.75*mu)
            local delta=v(-mu*kick,kick,0)
            near(a.AssemblyLinearVelocity,v(sign*100,0,0)+delta,"light kick")
            near(b.AssemblyLinearVelocity,-delta/2,"heavy kick")
            near(a.AssemblyAngularVelocity,v(0,0,12-1.5*(1+mu)*kick),"light spin")
            near(b.AssemblyAngularVelocity,v(0,0,.75*(1-mu)*kick),"heavy spin")
            a:Destroy()
            b:Destroy()
        end
    "#)
}

#[test]
fn separated_welded_feet_share_drag_but_turn_in_opposite_directions() {
    run(r#"
        local function pair(y,sign,density)
            local a,b=body(0),body(0)
            for side,part in {[-1]=a,[1]=b} do
                part.Size=v(1,2,2)
                part.Position=v(side*1.5,y,0)
                part.CanCollide=true
                part.CustomPhysicalProperties=PhysicalProperties.new(density,if side==sign then .4 else 0,.5)
            end
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            return a,b
        end
        for _,case in {{-1,0,1},{1,0,1},{-1,.125,1},{1,.125,1},{-1,.25,2},{1,.25,.5}} do
            local sign,depth,ratio=case[1],case[2],case[3]
            local a,c=pair(52-depth,sign,1)
            local b,d=pair(50,0,ratio)
            a.AssemblyLinearVelocity=v(0,-16,80)
            step()
            -- Each foot carries half the normal impulse. Only one
            -- has friction, with a 1.5 stud offset.
            local kick=24/(1+1/ratio)
            local drag=.2*kick/2
            local twist=sign*1.5*drag
            near(a.AssemblyLinearVelocity,v(0,-16+kick,80-drag),"upper traction")
            near(b.AssemblyLinearVelocity,v(0,-kick,drag)/ratio,"lower traction")
            -- The long assembly precesses during the remaining flight.
            -- World angular momentum, not angular speed, stays fixed.
            local function momentum(part)
                local cf=part.CFrame
                local localSpin=cf:VectorToObjectSpace(part.AssemblyAngularVelocity)
                return cf:VectorToWorldSpace(localSpin*v(2/3,8/3,8/3))
            end
            near(momentum(c),v(drag,twist,0),"upper yaw")
            near(momentum(d),v(drag,-twist,0)/ratio,"lower yaw")
            for _,part in {a,b,c,d} do part:Destroy() end
        end
    "#)
}

#[test]
fn separated_welded_feet_transfer_opposite_roll_on_impact() {
    run(r#"
        local function pair(y,sign)
            local a,b=body(0),body(0)
            for side,part in {[-1]=a,[1]=b} do
                part.Size=v(1,2,2)
                part.Position=v(side*1.5,y,0)
                part.CanCollide=true
                local bounce=if sign==0 then .5 elseif side==sign then 1 else 0
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,bounce)
            end
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            return a,b
        end
        for _,sign in {-1,1} do
            local a,c=pair(52.125,sign)
            local b,d=pair(50,0)
            a.AssemblyLinearVelocity=v(0,-15,0)
            step()
            -- At x=sign and x=-2*sign the relative separating speeds
            -- are 11.25 and 3.75. Equal masses share the change equally.
            near(a.AssemblyLinearVelocity,v(0,-3.125,0),"upper feet")
            near(b.AssemblyLinearVelocity,v(0,-11.875,0),"lower feet")
            near(c.AssemblyAngularVelocity,v(0,0,sign*1.25),"upper roll")
            near(d.AssemblyAngularVelocity,v(0,0,-sign*1.25),"lower roll")
            for _,part in {a,b,c,d} do part:Destroy() end
        end
    "#)
}

#[test]
fn welded_boxes_exchange_impulses_across_both_halves() {
    run(r#"
        local function pair(y,sign)
            local a,b=body(0),body(0)
            for side,part in {[-1]=a,[1]=b} do
                part.Size=v(2,2,1)
                part.Position=v(0,y,side*.5)
                part.RootPriority=side*sign
                part.CanCollide=true
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            end
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            return a,b
        end
        for _,sign in {-1,1} do
            for _,speed in {0,2,-20} do
                local a,c=pair(52,sign)
                local b,d=pair(50,-sign)
                a.AssemblyAngularVelocity=v(0,0,sign*12)
                a.AssemblyLinearVelocity=v(0,speed,0)
                step()
                local kick=if speed<0 then -speed*.75 else (12-speed)*1.5/5
                local transfer=if speed<0 then sign*9 else sign*kick*1.5
                near(a.AssemblyLinearVelocity,v(0,speed+kick,0),"welded upper rebound")
                near(b.AssemblyLinearVelocity,v(0,-kick,0),"welded lower rebound")
                near(c.AssemblyAngularVelocity,v(0,0,sign*12-transfer),"welded upper spin")
                near(d.AssemblyAngularVelocity,v(0,0,transfer),"welded lower spin")
                for _,part in {a,b,c,d} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn free_capsule_and_block_exchange_pitch_and_rebound() {
    run(r#"
        for _,rate in {-2,2} do
            local cap,box=body(0),body(0)
            if rate<0 then cap,box=box,cap end
            cap.Shape=Enum.PartType.Capsule
            cap.Size=v(2,6,2)
            cap.CFrame=CFrame.new(0,52,0)*CFrame.Angles(0,0,math.pi/2)
            for _,part in {cap,box} do
                part.CanCollide=true
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            end
            cap.AssemblyAngularVelocity=v(0,0,rate)
            cap.AssemblyLinearVelocity=v(0,-15,0)
            local ma,mb=cap.AssemblyMass,box.AssemblyMass
            local ia,ib=ma*213/80,mb*2/3
            local impulse=22.5/(1/ma+1/mb)
            local torque=1.5*rate/(1/ia+1/ib)
            workspace:StepPhysics(1/240,{cap,box})
            near(cap.AssemblyLinearVelocity,v(0,-15+impulse/ma,0),"capsule rebound")
            near(box.AssemblyLinearVelocity,v(0,-impulse/mb,0),"block rebound")
            near(cap.AssemblyAngularVelocity,v(0,0,rate-torque/ia),"capsule pitch")
            near(box.AssemblyAngularVelocity,v(0,0,torque/ib),"block pitch")
            -- Even with separating centers, one end closes at 10 studs/s.
            cap.CFrame=CFrame.new(0,52,0)*CFrame.Angles(0,0,math.pi/2)
            box.CFrame=CFrame.new(0,50,0)
            cap.AssemblyLinearVelocity=v(0,2,0)
            cap.AssemblyAngularVelocity=v(0,0,rate*6)
            box.AssemblyLinearVelocity=v(0,0,0)
            box.AssemblyAngularVelocity=v(0,0,0)
            workspace:StepPhysics(1/240,{cap,box})
            local kick=15/(1/ma+1/mb+1/ia+1/ib)
            near(cap.AssemblyLinearVelocity,v(0,2+kick/ma,0),"tip lift")
            near(box.AssemblyLinearVelocity,v(0,-kick/mb,0),"tip push")
            near(cap.AssemblyAngularVelocity,v(0,0,rate*6-math.sign(rate)*kick/ia),"tip pitch")
            near(box.AssemblyAngularVelocity,v(0,0,math.sign(rate)*kick/ib),"tip transfer")
            cap:Destroy()
            box:Destroy()
        end
    "#)
}

#[test]
fn rotating_cylinder_and_free_box_share_a_closing_rim() {
    run(r#"
        for _,cap in {false,true} do
            for _,rate in {-12,12} do
                local a,b=body(0),body(0)
                if rate<0 then a,b=b,a end
                a.Position=v(0,52,0)
                a.Shape=Enum.PartType.Cylinder
                if cap then a.CFrame=a.CFrame*CFrame.Angles(0,0,math.pi/2) end
                for _,part in {a,b} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                a.AssemblyAngularVelocity=v(0,0,rate)
                a.AssemblyLinearVelocity=v(0,2,0)
                local ma,mb=a.AssemblyMass,b.AssemblyMass
                step()
                local impulse=15/((1+12/7)/ma+(1+1.5)/mb)
                near(a.AssemblyLinearVelocity,v(0,2+impulse/ma,0),"cylinder rebound")
                near(b.AssemblyLinearVelocity,v(0,-impulse/mb,0),"box rebound")
                near(a.AssemblyAngularVelocity,v(0,0,rate-math.sign(rate)*impulse*12/7/ma),"cylinder tilt")
                near(b.AssemblyAngularVelocity,v(0,0,math.sign(rate)*impulse*1.5/mb),"box tilt")
                a:Destroy()
                b:Destroy()
            end
        end
    "#)
}

#[test]
fn welded_drum_sweeps_preserve_distinct_rebound_speeds() {
    run(r#"
        local function pair(y,sign,cap)
            local a,b=body(0),body(0)
            for side,part in {[-1]=a,[1]=b} do
                part.Shape=Enum.PartType.Cylinder
                part.Size=if cap then v(2,1,1) else v(1,2,2)
                part.Position=v(side*1.5,y,0)
                if cap then part.CFrame=part.CFrame*CFrame.Angles(0,0,math.pi/2) end
                part.CanCollide=true
                local bounce=if sign==0 then .5 elseif side==sign then 1 else 0
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,bounce)
            end
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            return a,b
        end
        for _,cap in {false,true} do
            for _,sign in {-1,1} do
                local a,c=pair(52.125,sign,cap)
                local b,d=pair(50,0,cap)
                a.AssemblyLinearVelocity=v(0,-15,0)
                step()
                near(a.AssemblyLinearVelocity,v(0,-3.125,0),"upper drum")
                near(b.AssemblyLinearVelocity,v(0,-11.875,0),"lower drum")
                near(c.AssemblyAngularVelocity,v(0,0,sign*1.25),"upper rebound tilt")
                near(d.AssemblyAngularVelocity,v(0,0,-sign*1.25),"lower rebound tilt")
                for _,part in {a,b,c,d} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn free_mesh_pairs_exchange_tilt_at_closing_edges() {
    run(r#"
        local function block(y,baked)
            local model=Instance.new("Model")
            local box=Instance.new("Part",model)
            box.Size=v(2,2,2)
            if baked then box=game:GetService("GeometryService"):BakeToMeshAsync(model) end
            box.Anchored=false
            box.Position=v(0,y,0)
            box.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            box.Parent=workspace
            return box
        end
        for i,case in {{true,false},{false,true},{true,true}} do
            for _,sign in {-1,1} do
                for _,speed in {-20,0,2} do
                    local a,b=block(52,case[1]),block(50,case[2])
                    a.AssemblyAngularVelocity=v(0,0,sign*12)
                    a.AssemblyLinearVelocity=v(0,speed,0)
                    step()
                    -- Equal cubes: each contributes (1 + 3/2)/m at the closing edge.
                    local kick=if speed<0 then -speed*.75 else (12-speed)*1.5/5
                    local transfer=sign*(if speed<0 then 9 else kick*1.5)
                    local label=string.format("case %d spin %d speed %d ",i,sign,speed)
                    near(a.AssemblyLinearVelocity,v(0,speed+kick,0),label.."upper lift")
                    near(b.AssemblyLinearVelocity,v(0,-kick,0),label.."lower lift")
                    near(a.AssemblyAngularVelocity,v(0,0,sign*12-transfer),label.."upper tilt")
                    near(b.AssemblyAngularVelocity,v(0,0,transfer),label.."lower tilt")
                    a:Destroy()
                    b:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn welded_cylinder_pairs_resolve_closing_rims_on_each_member() {
    run(r#"
        local function pair(y,sign,cap)
            local a,b=body(0),body(0)
            for side,part in {[-1]=a,[1]=b} do
                part.Shape=Enum.PartType.Cylinder
                part.Position=v(0,y,side*1.5)
                if cap then part.CFrame=part.CFrame*CFrame.Angles(0,0,math.pi/2) end
                part.RootPriority=side*sign
                part.CanCollide=true
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            end
            local weld=Instance.new("WeldConstraint",a)
            weld.Part0,weld.Part1=a,b
            return a,b
        end
        for _,cap in {false,true} do
            for _,sign in {-1,1} do
                for _,speed in {0,2,-20} do
                    local a,c=pair(52,sign,cap)
                    local b,d=pair(50,-sign,cap)
                    a.AssemblyAngularVelocity=v(0,0,sign*12)
                    a.AssemblyLinearVelocity=v(0,speed,0)
                    step()
                    -- Separation along Z does not change the inertia per
                    -- unit mass about Z. Both cylinders must share the load.
                    local gain=12/7
                    local kick=if speed<0 then -speed*.75 else (12-speed)*1.5/(2*(1+gain))
                    local transfer=if speed<0 then sign*9 else sign*kick*gain
                    near(a.AssemblyLinearVelocity,v(0,speed+kick,0),"upper welded drum")
                    near(b.AssemblyLinearVelocity,v(0,-kick,0),"lower welded drum")
                    near(c.AssemblyAngularVelocity,v(0,0,sign*12-transfer),"upper welded pitch")
                    near(d.AssemblyAngularVelocity,v(0,0,transfer),"lower welded pitch")
                    for _,part in {a,b,c,d} do part:Destroy() end
                end
            end
        end
    "#)
}

#[test]
fn parallel_capsules_share_only_the_overlapping_barrel_with_other_rollers() {
    run(r#"
        for _,cylinder in {false,true} do
            for _,speed in {-2,15} do
                local a,b=body(-2),body(0)
                for _,part in {a,b} do
                    part.Shape=Enum.PartType.Capsule
                    part.Size=v(2,6,2)
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                if cylinder then
                    b.Shape=Enum.PartType.Cylinder
                    b.Size=v(2,2,2)
                    b.CFrame=b.CFrame*CFrame.Angles(0,0,math.pi/2)
                else
                    b.CFrame=b.CFrame*CFrame.Angles(math.pi,0,0)
                end
                local rate=if speed<0 then 12 else 2
                a.AssemblyAngularVelocity=v(0,0,rate)
                a.AssemblyLinearVelocity=v(speed,0,0)
                local ma,mb=a.AssemblyMass,b.AssemblyMass
                local ia,ib=ma*213/80,mb*(if cylinder then 7/12 else 213/80)
                local arm=if cylinder then 1 else 2
                local impulse=1.5*speed/(1/ma+1/mb)
                local torque=1.5*rate/(1/ia+1/ib)
                if speed<0 then
                    impulse=1.5*(rate*arm+speed)/(1/ma+1/mb+arm^2*(1/ia+1/ib))
                    torque=arm*impulse
                end
                workspace:StepPhysics(1/240,{a,b})
                near(a.AssemblyLinearVelocity,v(speed-impulse/ma,0,0),"capsule rebound")
                near(b.AssemblyLinearVelocity,v(impulse/mb,0,0),"roller rebound")
                near(a.AssemblyAngularVelocity,v(0,0,rate-torque/ia),"capsule spin")
                near(b.AssemblyAngularVelocity,v(0,0,torque/ib),"roller spin")
                a:Destroy()
                b:Destroy()
            end
        end
    "#)
}

#[test]
fn parallel_free_cylinders_exchange_pitch_at_caps_and_sides() {
    run(r#"
        for _,cap in {false,true} do
            for _,rate in {-12,12} do
                for _,speed in {0,2,-20} do
                    local a,b=body(0),body(0)
                    if rate<0 then a,b=b,a end
                    a.Position=v(0,52,0)
                    for _,part in {a,b} do
                        part.Shape=Enum.PartType.Cylinder
                        if cap then part.CFrame=part.CFrame*CFrame.Angles(0,0,math.pi/2) end
                        part.CanCollide=true
                        part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                    end
                    a.AssemblyAngularVelocity=v(0,0,rate)
                    a.AssemblyLinearVelocity=v(0,speed,0)
                    step()
                    -- Transverse inertia/mass = (3*r^2 + length^2)/12.
                    local gain=12/7
                    local kick=if speed<0 then -speed*.75 else (12-speed)*1.5/(2*(1+gain))
                    local transfer=if speed<0 then rate*.75 else math.sign(rate)*kick*gain
                    near(a.AssemblyLinearVelocity,v(0,speed+kick,0),"upper rebound")
                    near(b.AssemblyLinearVelocity,v(0,-kick,0),"lower rebound")
                    near(a.AssemblyAngularVelocity,v(0,0,rate-transfer),"upper spin")
                    near(b.AssemblyAngularVelocity,v(0,0,transfer),"lower spin")
                    a:Destroy()
                    b:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn free_box_edges_exchange_equal_and_opposite_impulses() {
    run(r#"
        for _,rate in {-12,12} do
            for _,speed in {0,2,-20} do
                local a,b=body(0),body(0)
                if rate<0 then a,b=b,a end
                a.Position=v(0,52,0)
                for _,part in {a,b} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                a.AssemblyAngularVelocity=v(0,0,rate)
                a.AssemblyLinearVelocity=v(0,speed,0)
                step()
                -- At one edge both bodies contribute 1 + 1/(2/3)
                -- to the relative response. At high closing speed both
                -- edges load, reversing half the relative spin.
                local kick=if speed<0 then -speed*.75 else (12-speed)*1.5/5
                local transfer=if speed<0 then rate*.75 else math.sign(rate)*kick*1.5
                near(a.AssemblyLinearVelocity,v(0,speed+kick,0),"upper rebound")
                near(b.AssemblyLinearVelocity,v(0,-kick,0),"lower rebound")
                near(a.AssemblyAngularVelocity,v(0,0,rate-transfer),"upper spin")
                near(b.AssemblyAngularVelocity,v(0,0,transfer),"lower spin")
                a:Destroy()
                b:Destroy()
            end
        end
    "#)
}

#[test]
fn unequal_wall_panels_rebound_independently() {
    run(r#"
        for i,rot in {CFrame.Angles(0,0,math.pi/2),CFrame.Angles(math.pi,0,0),
                      CFrame.Angles(.31,.45,.76)} do
            for _,sign in {-1,1} do
                local origin=CFrame.new(0,50,0)*rot
                local a,b=body(0),body(0)
                local cube=body(0)
                cube.CFrame=origin*CFrame.new(0,.125,0)
                cube.CanCollide=true
                cube.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                if i<=2 then cube.CFrame=CFrame.new(cube.Position) end
                for side,panel in {[-1]=a,[1]=b} do
                    panel.Anchored,panel.CanCollide=true,true
                    panel.CFrame=origin*CFrame.new(side*1.5,-2,0)
                    if i<=2 then panel.CFrame=CFrame.new(panel.Position) end
                    panel.CustomPhysicalProperties=PhysicalProperties.new(1,0,if side==sign then 1 else 0)
                end
                cube.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                -- The strong inner and weak outer edges separate at
                -- 11.25 and 3.75, respectively, across a 1.5 stud span.
                near(cube.AssemblyLinearVelocity,rot*v(0,8.75,0),"panel rebound")
                near(cube.AssemblyAngularVelocity,rot*v(0,0,sign*5),"panel roll")
                cube:Destroy()
                a:Destroy()
                b:Destroy()
            end
        end
    "#)
}

#[test]
fn straight_impacts_pick_up_pitch_from_walls_and_ceilings() {
    run(r#"
        for i,rot in {CFrame.Angles(0,0,math.pi/2),CFrame.Angles(math.pi,0,0),
                      CFrame.Angles(.31,.45,.76)} do
            for _,rate in {-3,3} do
                local wall,cube=body(0),body(0)
                wall.Anchored,wall.CanCollide=true,true
                wall.Size=v(8,2,8)
                local origin=CFrame.new(0,50,0)*rot
                cube.CFrame=origin*CFrame.new(0,.125,0)
                wall.CFrame=origin*CFrame.new(0,-2,0)
                if rate>0 and i<=2 then
                    local n=if i==1 then v(-1,0,0) else v(0,-1,0)
                    wall.Size=if i==1 then v(2,8,8) else v(8,2,8)
                    wall.CFrame=CFrame.new(origin.Position-2*n)
                    cube.CFrame=CFrame.new(origin.Position+.125*n)
                end
                cube.CanCollide=true
                for _,part in {wall,cube} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                wall.AssemblyAngularVelocity=rot*v(0,0,rate)
                cube.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                near(cube.AssemblyLinearVelocity,rot*v(0,7.5,0),"wall lift")
                near(cube.AssemblyAngularVelocity,rot*v(0,0,rate*1.5),"wall pitch")
                near(cube.Position,origin.Position+rot*v(0,7.5/120,0),"wall flight")
                cube:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn rotating_edges_rebound_from_walls_ceilings_and_inclines() {
    run(r#"
        for _,rot in {CFrame.Angles(0,0,math.pi/2),CFrame.Angles(math.pi,0,0),
                      CFrame.Angles(.31,.45,.76)} do
            for _,speed in {0,2,-15} do
                local wall,cube=body(0),body(0)
                wall.Anchored,wall.CanCollide=true,true
                wall.Size=v(8,2,8)
                cube.CFrame=CFrame.new(0,50,0)*rot
                wall.CFrame=cube.CFrame*CFrame.new(0,-2,0)
                cube.CanCollide=true
                for _,part in {wall,cube} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                local rate=if speed<0 then 3 else 12
                cube.AssemblyLinearVelocity=rot*v(0,speed,0)
                cube.AssemblyAngularVelocity=rot*v(0,0,rate)
                step()
                local kick=1.5*(rate-speed)/2.5
                local lift=if speed<0 then -.5*speed else speed+kick
                local spin=if speed<0 then -.5*rate else rate-1.5*kick
                near(cube.AssemblyLinearVelocity,rot*v(0,lift,0),"wall lift")
                near(cube.AssemblyAngularVelocity,rot*v(0,0,spin),"wall spin")
                cube:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn descending_edge_rebounds_even_when_the_center_is_rising() {
    run(r#"
        for _,speed in {0,2} do
            for _,rate in {-12,12} do
                local floor,cube=body(0),body(0)
                floor.Anchored,floor.CanCollide=true,true
                floor.Size=v(8,2,8)
                floor.Position=v(0,48,0)
                cube.CanCollide=true
                for _,part in {floor,cube} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                cube.AssemblyLinearVelocity=v(0,speed,0)
                cube.AssemblyAngularVelocity=v(0,0,rate)
                step()
                -- Only the descending edge loads. Its unit lever arm
                -- and I/m=2/3 give a normal velocity gain of 2.5.
                local kick=1.5*(math.abs(rate)-speed)/2.5
                near(cube.AssemblyLinearVelocity,v(0,speed+kick,0),"edge lift")
                near(cube.AssemblyAngularVelocity,v(0,0,rate-math.sign(rate)*1.5*kick),"edge spin")
                cube:Destroy()
                floor:Destroy()
            end
        end
    "#)
}

#[test]
fn flat_impact_reverses_incoming_tilt_relative_to_floor() {
    run(r#"
        for _,rate in {-3,3} do
            for _,pitch in {0,1} do
                local floor,cube=body(0),body(0)
                floor.Anchored,floor.CanCollide=true,true
                floor.Size=v(8,2,8)
                floor.Position=v(0,48,0)
                floor.AssemblyAngularVelocity=v(pitch,0,0)
                cube.CanCollide=true
                for _,part in {floor,cube} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                cube.AssemblyLinearVelocity=v(0,-15,0)
                cube.AssemblyAngularVelocity=v(rate,0,0)
                step()
                near(cube.AssemblyLinearVelocity,v(0,7.5,0),"tilt lift")
                near(cube.AssemblyAngularVelocity,v(pitch-.5*(rate-pitch),0,0),"relative tilt")
                cube:Destroy()
                floor:Destroy()
            end
        end
    "#)
}

#[test]
fn spinning_box_keeps_yaw_while_picking_up_floor_pitch() {
    run(r#"
        for _,yaw in {-6,6} do
            local floor,cube=body(0),body(0)
            floor.Anchored,floor.CanCollide=true,true
            floor.Size=v(8,2,8)
            floor.Position=v(0,48,0)
            floor.AssemblyAngularVelocity=v(0,0,3)
            cube.CanCollide=true
            cube.CFrame=CFrame.new(0,50.125,0)*CFrame.Angles(0,.37,0)
            for _,part in {floor,cube} do
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            end
            cube.AssemblyLinearVelocity=v(0,-15,0)
            cube.AssemblyAngularVelocity=v(0,yaw,0)
            step()
            -- Frictionless normal impulses cannot change yaw.
            near(cube.AssemblyLinearVelocity,v(0,7.5,0),"spinning lift")
            near(cube.AssemblyAngularVelocity,v(0,yaw,4.5),"spinning pitch")
            cube:Destroy()
            floor:Destroy()
        end
    "#)
}

#[test]
fn wedge_base_rebounds_with_floor_pitch() {
    run(r#"
        for _,class in {"WedgePart","CornerWedgePart"} do
            local wedge=Instance.new(class,workspace)
            wedge.Size=v(2,2,2)
            wedge.Position=v(0,50.25,0)
            local center=wedge.AssemblyCenterOfMass
            local floor=body(0)
            floor.Anchored,floor.CanCollide=true,true
            floor.Size=v(8,2,8)
            floor.Position=v(center.X,48,center.Z)
            for _,part in {floor,wedge} do
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
            end
            floor.AssemblyAngularVelocity=v(1,0,2)
            wedge.AssemblyLinearVelocity=v(0,-15,0)
            step()
            near(wedge.AssemblyLinearVelocity,v(0,7.5,0),class.." lift")
            -- No torque about Y: 5*wy=wz for the prism, and
            -- 19*wy=3*(wx-wz) for the square pyramid.
            local yaw=if class=="WedgePart" then .6 else -4.5/19
            near(wedge.AssemblyAngularVelocity,v(1.5,yaw,3),class.." pitch")
            floor:Destroy()
            wedge:Destroy()
        end
    "#)
}

#[test]
fn pitching_plates_drive_clipped_wedge_faces_about_the_mass_center() {
    run(r#"
        for _,class in {"WedgePart","CornerWedgePart"} do
            for _,width in {8,1.25} do
                local wedge=Instance.new(class,workspace)
                wedge.Size=v(2,2,2)
                wedge.Position=v(-.25,50,0)
                local center=wedge.AssemblyCenterOfMass
                local plate=body(0)
                plate.Anchored,plate.CanCollide=true,true
                plate.Size=v(2,width,width)
                plate.Position=v(2,center.Y,center.Z)
                for _,part in {plate,wedge} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                plate.AssemblyAngularVelocity=v(0,2,-1)
                wedge.AssemblyLinearVelocity=v(15,0,0)
                step()
                near(wedge.AssemblyLinearVelocity,v(-7.5,0,0),class.." rebound")
                -- Zero X angular momentum gives 31*wx=6*wy-3*wz
                -- for the pyramid; X is a principal axis of the prism.
                local twist=if class=="WedgePart" then 0 else 22.5/31
                near(wedge.AssemblyAngularVelocity,v(twist,3,-1.5),class.." tilt")
                plate:Destroy()
                wedge:Destroy()
            end
        end
    "#)
}

#[test]
fn welded_cylinder_supports_follow_pitch_and_member_restitution() {
    run(r#"
        for _,mode in {"side","cap","mixed"} do
            for _,sign in {-1,1} do
                local floor,a,b=body(0),body(0),body(0)
                floor.Size=v(10,2,10)
                floor.Position=v(0,48,0)
                floor.CanCollide,floor.Anchored=true,true
                floor.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                for side,part in {[-1]=a,[1]=b} do
                    part.Position=v(side*1.5,50.125,0)
                    if mode=="mixed" and side==1 then
                        part.Size=v(1,2,1)
                    else
                        part.Shape=Enum.PartType.Cylinder
                        part.Size=if mode=="side" then v(1,2,2) else v(2,1,1)
                        if mode~="side" then part.CFrame=part.CFrame*CFrame.Angles(0,0,math.pi/2) end
                    end
                    part.RootPriority=side*sign
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,
                        if mode=="mixed" then .5 elseif side==sign then 1 else 0)
                end
                local weld=Instance.new("WeldConstraint",a)
                weld.Part0,weld.Part1=a,b
                if mode=="mixed" then floor.AssemblyAngularVelocity=v(2,0,0) end
                a.AssemblyLinearVelocity=v(0,-15,0)
                step()
                if mode=="mixed" then
                    near(a.AssemblyLinearVelocity,v(0,7.5,0),"mixed lift")
                    near(b.AssemblyAngularVelocity,v(3,0,0),"mixed pitch")
                else
                    near(a.AssemblyLinearVelocity,v(0,8.75,0),mode.." lift")
                    near(b.AssemblyAngularVelocity,v(0,0,sign*2.5),mode.." pitch")
                end
                for _,part in {floor,a,b} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn pitching_capsule_and_block_exchange_rebound_along_the_clipped_barrel() {
    run(r#"
        for _,fixedCapsule in {true,false} do
            for _,rot in {CFrame.identity,CFrame.Angles(.31,.45,.76)} do
                local wall,falling=body(0),body(0)
                local origin=CFrame.new(0,50,0)*rot
                wall.Anchored=true
                wall.CFrame=origin*CFrame.new(0,-2,0)
                falling.CFrame=origin*CFrame.new(0,.125,0)
                local cap=if fixedCapsule then wall else falling
                cap.Shape=Enum.PartType.Capsule
                cap.Size=v(2,6,2)
                cap.CFrame=cap.CFrame*CFrame.Angles(0,0,math.pi/2)
                for _,part in {wall,falling} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                wall.AssemblyAngularVelocity=rot*v(0,0,-2)
                falling.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                near(falling.AssemblyLinearVelocity,rot*v(0,7.5,0),"barrel lift")
                near(falling.AssemblyAngularVelocity,rot*v(0,0,-3),"barrel pitch")
                falling:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn falling_box_responds_to_rotating_cylinder_caps_and_sides() {
    run(r#"
        for _,cap in {true,false} do
            for _,rot in {CFrame.identity,CFrame.Angles(.31,.45,.76),CFrame.Angles(math.pi,0,0)} do
                local wall,box=body(0),body(0)
                wall.Anchored=true
                wall.Shape=Enum.PartType.Cylinder
                local origin=CFrame.new(0,50,0)*rot
                wall.CFrame=origin*CFrame.new(0,-2,0)
                if cap then wall.CFrame=wall.CFrame*CFrame.Angles(0,0,math.pi/2) end
                box.CFrame=origin*CFrame.new(0,.125,0)
                for _,part in {wall,box} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                local tilt=v(if cap then 2 else 0,0,-3)
                wall.AssemblyAngularVelocity=rot*tilt
                box.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                near(box.AssemblyLinearVelocity,rot*v(0,7.5,0),"box rebound")
                near(box.AssemblyAngularVelocity,rot*(tilt*1.5),"box tilt")
                box:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn cylinder_cap_transfers_two_axis_tilt_on_clipped_faces() {
    run(r#"
        for _,rot in {CFrame.identity,CFrame.Angles(.31,.45,.76),CFrame.Angles(math.pi,0,0)} do
            for i,width in {8,1.5,3,1.5} do
                local wall,drum=body(0),body(0)
                wall.Anchored=true
                local origin=CFrame.new(0,50,0)*rot
                local upright=CFrame.Angles(0,0,math.pi/2)
                wall.CFrame=origin*CFrame.new(0,-2,0)
                wall.Size=v(width,2,8)
                if i>2 then
                    wall.Shape=Enum.PartType.Cylinder
                    wall.Size=v(2,width,width)
                    wall.CFrame=wall.CFrame*upright
                end
                drum.Shape=Enum.PartType.Cylinder
                drum.Size=v(2,2,2)
                drum.CFrame=origin*CFrame.new(0,.125,0)*upright
                for _,part in {wall,drum} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                wall.AssemblyAngularVelocity=rot*v(2,0,-3)
                drum.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                near(drum.AssemblyLinearVelocity,rot*v(0,7.5,0),"cap lift "..i)
                near(drum.AssemblyAngularVelocity,rot*v(3,0,-4.5),"cap tilt "..i)
                drum:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn cylinder_side_uses_both_ends_of_a_pitching_support() {
    run(r#"
        for _,rot in {CFrame.identity,CFrame.Angles(.31,.45,.76),CFrame.Angles(math.pi,0,0)} do
            for i,width in {8,1.5,8,1.5,8} do
                local wall,drum=body(0),body(0)
                wall.Anchored=true
                if i==3 or i==4 then wall.Shape=Enum.PartType.Cylinder end
                wall.Size=v(width,2,if wall.Shape==Enum.PartType.Cylinder then 2 else 8)
                drum.Shape=Enum.PartType.Cylinder
                drum.Size=v(4,2,2)
                local origin=CFrame.new(0,50,0)*rot
                drum.CFrame=origin*CFrame.new(0,.125,0)
                wall.CFrame=origin*CFrame.new(0,-2,0)
                for _,part in {wall,drum} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                local rate=if i==5 then 3 else -2
                wall.AssemblyAngularVelocity=rot*v(0,0,rate)
                drum.AssemblyLinearVelocity=rot*v(0,-15,0)
                step()
                -- End speeds are 7.5 + 1.5*rate*x. Anchored geometry
                -- cannot recede, so clamp the negative end speed to zero.
                local lift=if i==5 then 8.25 else 7.5
                local pitch=if i==5 then 4.125 else -3
                near(drum.AssemblyLinearVelocity,rot*v(0,lift,0),"drum lift "..i)
                near(drum.AssemblyAngularVelocity,rot*v(0,0,pitch),"drum pitch "..i)
                drum:Destroy()
                wall:Destroy()
            end
        end
    "#)
}

#[test]
fn pitching_floor_transfers_normal_speed_across_the_contact_face() {
    run(r#"
        for _,angle in {0,.42} do
            local rot=CFrame.Angles(0,angle,0)
            for _,width in {1.5,8} do
                for _,rate in {-3,3} do
                    local floor,cube=body(0),body(0)
                    floor.Anchored,floor.CanCollide=true,true
                    floor.Size=v(width,2,8)
                    floor.CFrame=rot*CFrame.new(0,48,0)
                    floor.AssemblyAngularVelocity=rot*v(0,0,rate)
                    cube.CanCollide=true
                    cube.CFrame=rot*CFrame.new(0,50.125,0)
                    for _,part in {floor,cube} do
                        part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                    end
                    cube.AssemblyLinearVelocity=v(0,-15,0)
                    step()
                    -- At each x the separating speed is .5*(15+rate*x)
                    -- relative to the floor, whose own speed is rate*x.
                    near(cube.AssemblyLinearVelocity,v(0,7.5,0),"pitch lift")
                    near(cube.AssemblyAngularVelocity,rot*v(0,0,1.5*rate),"pitch spin")
                    cube:Destroy()
                    floor:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn lifting_rails_use_relative_approach_at_each_contact() {
    run(r#"
        for _,angle in {0,.42} do
            local rot=CFrame.Angles(0,angle,0)
            for _,slow in {2,-20} do
                for _,sign in {-1,1} do
                    local a,b=body(0),body(0)
                    for side,rail in {[-1]=a,[1]=b} do
                        rail.Anchored,rail.CanCollide=true,true
                        rail.CFrame=rot*CFrame.new(side*1.5,48,0)
                        rail.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                        rail.AssemblyLinearVelocity=v(0,if side==sign then 8 else slow,0)
                    end
                    local cube=body(0)
                    cube.CanCollide=true
                    cube.CFrame=rot*CFrame.new(0,50.125,0)
                    cube.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                    local half
                    if sign<0 then
                        cube.Size=v(1,2,2)
                        half=cube:Clone()
                        half.Parent=workspace
                        cube.CFrame*=CFrame.new(-.5,0,0)
                        half.CFrame*=CFrame.new(.5,0,0)
                        local weld=Instance.new("WeldConstraint",cube)
                        weld.Part0,weld.Part1=cube,half
                    end
                    cube.AssemblyLinearVelocity=v(0,-15,0)
                    step()
                    -- Fast inner edge and slow outer edge are 1.5 apart.
                    -- A receding belt cannot pull through the fixed floor.
                    local fast=8+.5*23
                    local roll=(fast-math.max(0,slow+.5*(15+slow)))/1.5
                    near(cube.AssemblyLinearVelocity,v(0,fast-.5*roll,0),"rail lift")
                    near(cube.AssemblyAngularVelocity,rot*v(0,0,sign*roll),"rail rotation")
                    if half then half:Destroy() end
                    cube:Destroy()
                    a:Destroy()
                    b:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn mixed_rebound_uses_relative_belt_motion_and_friction() {
    run(r#"
        for _,angle in {0,.42,-1.2,math.pi/2} do
            local rot=CFrame.Angles(0,angle,0)
            for _,case in {{0,.1},{40,.1},{150,0},{150,.1}} do
                local spread,mu=case[1],case[2]
                for _,sign in {-1,1} do
                    local a,b=body(0),body(0)
                    for side,belt in {[-1]=a,[1]=b} do
                        belt.Anchored,belt.CanCollide=true,true
                        belt.CFrame=rot*CFrame.new(side*1.5,48,0)
                        belt.CustomPhysicalProperties=PhysicalProperties.new(1,mu,if side==sign then 1 else 0)
                        belt.AssemblyLinearVelocity=rot*v(100*sign+side*spread,0,if mu==0 then side*50 else 0)
                        if mu==0 then belt.AssemblyAngularVelocity=v(0,side*3,0) end
                    end
                    local box=body(0)
                    box.CFrame=rot*CFrame.new(0,50.125,0)
                    if sign<0 then box.CFrame*=CFrame.Angles(math.pi/2,0,0) end
                    box.CanCollide=true
                    box.CustomPhysicalProperties=PhysicalProperties.new(1,mu,.5)
                    box.AssemblyLinearVelocity=v(0,-15,0)
                    workspace:StepPhysics(1/60,{box})
                    -- Opposing belts subtract traction. Solve for the load
                    -- on the bouncier rail using the two normal moment arms
                    -- (.5 and -1) and the unit lever arm of friction.
                    local traction=mu*23.75
                    if spread>100 then
                        local strong=(5*2/3+(1+mu)*23.75)/(1.5+2*mu)
                        traction=mu*(2*strong-23.75)
                    end
                    near(box.AssemblyLinearVelocity,rot*v(sign*traction,8.75,0),"belt lift and traction")
                    near(box.AssemblyAngularVelocity,rot*v(0,0,sign*5),"belt roll")
                    box:Destroy()
                    a:Destroy()
                    b:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn split_restitution_resolves_both_sides_of_a_balanced_box() {
    run(r#"
        for _,angle in {0,.42} do
            local rot=CFrame.Angles(0,angle,0)
            for _,sign in {-1,1} do
                local left,right=body(0),body(0)
                for side,rail in {[-1]=left,[1]=right} do
                    rail.Anchored,rail.CanCollide=true,true
                    rail.CFrame=rot*CFrame.new(side*1.5,48,0)
                    rail.CustomPhysicalProperties=PhysicalProperties.new(1,0,if side==sign then 1 else 0)
                end
                local box=body(0)
                box.CFrame=rot*CFrame.new(0,50.125,0)
                box.CanCollide=true
                box.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                box.AssemblyLinearVelocity=v(0,-15,0)
                workspace:StepPhysics(1/60,{box})
                -- Minimum speeds on the two patches occur on opposite
                -- ends: u - w = .25*15 and u + .5*w = .75*15.
                near(box.AssemblyLinearVelocity,v(0,8.75,0),"split lift")
                near(box.AssemblyAngularVelocity,rot*v(0,0,sign*5),"split roll")
                near(box.Position,v(0,50+8.75/120,0),"split flight")
                box:Destroy()
                -- With the rails touching, the stronger patch reaches
                -- the center and can supply the full impulse by itself.
                left.CFrame=rot*CFrame.new(-1,48,0)
                right.CFrame=rot*CFrame.new(1,48,0)
                local flat=body(0)
                flat.CFrame=rot*CFrame.new(0,50.125,0)
                flat.CanCollide=true
                flat.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                flat.AssemblyLinearVelocity=v(0,-15,0)
                workspace:StepPhysics(1/60,{flat})
                near(flat.AssemblyLinearVelocity,v(0,11.25,0),"seam lift")
                near(flat.AssemblyAngularVelocity,v(0,0,0),"seam balance")
                flat:Destroy()
                left:Destroy()
                right:Destroy()
            end
        end
    "#);
}

#[test]
fn ledge_rebound_targets_the_contact_not_the_center() {
    run(r#"
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        for _,angle in {0,.42} do
            local rot=CFrame.Angles(0,angle,0)
            for _,corner in {false,true} do
                floor.CFrame=rot*CFrame.new(-5.5,48,if corner then -5.5 else 0)
                local r=v(-.5,-1,if corner then -.5 else 0)
                for _,e in {.25,1} do
                    local props=PhysicalProperties.new(1,0,e)
                    floor.CustomPhysicalProperties=props
                    local box=body(0)
                    box.CFrame=rot*CFrame.new(0,50.125,0)
                    box.CanCollide=true
                    box.CustomPhysicalProperties=props
                    box.AssemblyLinearVelocity=v(0,-15,0)
                    workspace:StepPhysics(1/60,{box})
                    local u=rot:VectorToObjectSpace(box.AssemblyLinearVelocity)
                    local w=rot:VectorToObjectSpace(box.AssemblyAngularVelocity)
                    local impulse=(15+15*e)/(1+1.5*(r.X*r.X+r.Z*r.Z))
                    near(u,v(0,impulse-15,0),"rebound translation")
                    near(w,r:Cross(v(0,impulse,0))*1.5,"rebound rotation")
                    assert(math.abs((u+w:Cross(r)).Y-15*e)<.001,"contact speed")
                    -- Contact occurs halfway through the frame. A separating
                    -- corner can leave the center moving down as it rotates.
                    near(box.Position,v(0,50+u.Y/120,0),"remaining translation")
                    local turn=CFrame.fromAxisAngle(w.Unit,w.Magnitude/120)
                    near(box.CFrame.UpVector,rot*turn.UpVector,"remaining rotation")
                    if e==1 then
                        assert(math.abs(u:Dot(u)+2/3*w:Dot(w)-225)<.01,"energy")
                        assert(box.Position.Y>50.01,"lost remaining flight")
                    end
                    box:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn split_belts_yaw_an_overhanging_box_while_it_tips() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.2,0)
        for _,sign in {-1,1} do
            local a,b=body(0),body(0)
            a.Anchored,b.Anchored=true,true
            a.CanCollide,b.CanCollide=true,true
            a.Position,b.Position=v(-1.5,48,1.5),v(-1.5,48,-1.5)
            a.CustomPhysicalProperties,b.CustomPhysicalProperties=props,props
            a.AssemblyLinearVelocity=v(8*sign,0,0)
            b.AssemblyLinearVelocity=v(-8*sign,0,0)
            local box=body(0)
            box.CanCollide=true
            box.CustomPhysicalProperties=props
            workspace:StepPhysics(1/60,{box})
            local w=box.AssemblyAngularVelocity
            local u=box.AssemblyLinearVelocity
            assert(sign*w.Y>.1 and w.Z<-.1,"split belt spin "..tostring(w))
            assert(math.abs(w.X)<.001 and math.abs(u.Y-.5*w.Z)<.001,"pivot")
            assert(math.abs(w.Z*2/3-(u.X-.5*(2+u.Y)))<.001,"load balance")
            box:Destroy()
            a:Destroy()
            b:Destroy()
        end
    "#);
}

#[test]
fn overhanging_belt_uses_relative_velocity_at_the_pivot() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        local props=PhysicalProperties.new(1,.2,0)
        floor.CustomPhysicalProperties=props
        for _,angle in {0,.43} do
            local rot=CFrame.Angles(0,angle,0)
            floor.CFrame=rot*CFrame.new(-5.5,48,0)
            for _,speed in {-5,5} do
                floor.AssemblyLinearVelocity=rot*v(speed,0,0)
                local box=body(0)
                box.CFrame=rot*CFrame.new(0,50,0)
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                workspace:StepPhysics(1/60,{box})
                -- N=2-.5*w, (2/3)*w=.5*N-beltImpulse.
                local traction=math.sign(speed)*.2
                local rate=(.5-traction)*2/(2/3+.5*(.5-traction))
                local push=traction*(2-.5*rate)
                near(box.AssemblyAngularVelocity,rot*v(0,0,-rate),"belt pivot")
                near(box.AssemblyLinearVelocity,rot*v(push,-.5*rate,0),"belt push")
                assert(math.abs(rot:VectorToObjectSpace(box.Position).X-push/60)<.001,"belt travel")
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn mixed_ledge_contacts_keep_friction_on_the_loaded_pad() {
    run(r#"
        workspace.Gravity=120
        for _,angle in {0,.41} do
            local rot=CFrame.Angles(0,angle,0)
            for _,sign in {-1,1} do
                for _,speed in {0,4} do
                    local ice,grip=body(0),body(0)
                    ice.Anchored,grip.Anchored=true,true
                    ice.CanCollide,grip.CanCollide=true,true
                    grip.CustomPhysicalProperties=PhysicalProperties.new(1,.6,0)
                    ice.CFrame=rot*CFrame.new(-1.5,48,-1.5*sign)
                    grip.CFrame=rot*CFrame.new(-1.5,48,1.5*sign)
                    local box=body(0)
                    box.CFrame=rot*CFrame.new(0,50,0)
                    box.CanCollide=true
                    box.AssemblyLinearVelocity=rot*v(speed,0,0)
                    workspace:StepPhysics(1/60,{box})
                    local u=rot:VectorToObjectSpace(box.AssemblyLinearVelocity)
                    local w=rot:VectorToObjectSpace(box.AssemblyAngularVelocity)
                    -- Only the rough pad can exert horizontal force. Both
                    -- pads touch at x=-.5 but at opposite ends of the edge.
                    local drag=u.X-speed
                    assert(w.Z<-.01 and math.abs(w.X)<.001,"split pivot "..tostring(w))
                    assert(math.abs(u.Y-.5*w.Z)<.001,"edge normal")
                    assert(math.abs(w.Z*2/3-(drag-.5*(2+u.Y)))<.001,"torque")
                    assert(math.abs(drag)>.01 and math.abs(drag)<.3*(2+u.Y),"traction")
                    local z=(w.Y*2/3-.5*u.Z)/drag
                    assert(z*sign>=.499 and z*sign<=1.001,"wrong friction arm "..z)
                    box:Destroy()
                    ice:Destroy()
                    grip:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn sliding_welded_load_uses_the_combined_pivot_inertia() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        for _,angle in {0,.7} do
            local rot=CFrame.Angles(0,angle,0)
            floor.CFrame=rot*CFrame.new(-4.5,48,0)
            local base,weight=body(0),body(2)
            base.CFrame=rot*CFrame.new(0,50,0)
            weight.CFrame=rot*CFrame.new(2,50,0)
            base.CanCollide=true
            weight.RootPriority=10
            local weld=Instance.new("WeldConstraint",base)
            weld.Part0,weld.Part1=base,weight
            base.AssemblyLinearVelocity=rot*v(3,0,2)
            step()
            local rate=1/(5/3+.25)
            near(base.AssemblyLinearVelocity,rot*v(3,-.5*rate,2),"welded travel")
            near(weight.AssemblyAngularVelocity,rot*v(0,0,-rate),"welded tip")
            base:Destroy()
            weight:Destroy()
        end
    "#);
}

#[test]
fn oblique_slides_respect_edge_and_corner_impulses() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        for _,angle in {0,.53} do
            local rot=CFrame.Angles(0,angle,0)
            for _,corner in {false,true} do
                floor.CFrame=rot*CFrame.new(-5.5,48,if corner then -5.5 else 0)
                for _,mu in {0,.16,.8} do
                    local props=PhysicalProperties.new(1,mu,0)
                    floor.CustomPhysicalProperties=props
                    local box=body(0)
                    box.CFrame=rot*CFrame.new(0,50,0)
                    box.CanCollide=true
                    box.CustomPhysicalProperties=props
                    local incoming=v(4,0,2)
                    box.AssemblyLinearVelocity=rot*incoming
                    workspace:StepPhysics(1/60,{box})
                    local u=rot:VectorToObjectSpace(box.AssemblyLinearVelocity)
                    local w=rot:VectorToObjectSpace(box.AssemblyAngularVelocity)
                    local impulse=u-incoming+v(0,2,0)
                    assert(u.Y<-.01 and w.Z<-.01,"no tipping: "..tostring(w))
                    local drag=v(impulse.X,0,impulse.Z)
                    assert(drag.Magnitude<=mu*impulse.Y+.001,"friction budget")
                    local r=v(-.5,-1,if corner then -.5 else 0)
                    local slip=u+w:Cross(r)
                    assert(math.abs(slip.Y)<.001,"pivot penetration "..tostring(slip))
                    if corner then
                        near(w,r:Cross(impulse)*1.5,"corner torque")
                        near(drag,-slip.Unit*mu*impulse.Y,"corner slip")
                    else
                        assert(math.abs(w.X)<.001,"lost line support")
                        assert(math.abs(w.Z*2/3-(impulse.X-.5*impulse.Y))<.001,"edge torque")
                    end
                    box:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn sliding_box_keeps_momentum_and_tips_at_the_ledge() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(10,2,10)
        for _,angle in {0,.63} do
            local rot=CFrame.Angles(0,angle,0)
            floor.CFrame=rot*CFrame.new(-5.5,48,0)
            for _,case in {{3,0},{3,.15},{3,1},{.1,.1},{.1,1}} do
                local speed,mu=case[1],case[2]
                local props=PhysicalProperties.new(1,mu,0)
                floor.CustomPhysicalProperties=props
                local box=body(0)
                box.CFrame=rot*CFrame.new(0,50,0)
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                box.AssemblyLinearVelocity=rot*v(speed,0,0)
                workspace:StepPhysics(1/60,{box})
                -- Check impulse balance and friction against the final
                -- velocity at the edge, not the velocity at the center.
                local u=rot:VectorToObjectSpace(box.AssemblyLinearVelocity)
                local n=2+u.Y
                local drag=speed-u.X
                local w=(.5*n+drag)/(2/3)
                assert(n>0 and w>0 and math.abs(drag)<=mu*n+.001)
                local slip=u.X-w
                if math.abs(slip)>.001 then
                    assert(math.abs(drag-math.sign(slip)*mu*n)<.001,"slip limit")
                end
                near(box.AssemblyAngularVelocity,rot*v(0,0,-w),"moving spin")
                near(box.AssemblyLinearVelocity,rot*v(u.X,-.5*w,0),"moving velocity")
                assert((rot:VectorToObjectSpace(box.Position)).X>u.X/65,"lost travel")
                if speed==3 and mu==0 then
                    for _=1,15 do workspace:StepPhysics(1/60,{box}) end
                    local pos=rot:VectorToObjectSpace(box.Position)
                    assert(pos.X>.7 and pos.Y<49.8,"stalled at edge "..tostring(pos))
                end
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn ledge_response_is_independent_of_which_box_face_is_down() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(10,2,10)
        floor.Anchored,floor.CanCollide=true,true
        for _,angle in {0,.61} do
            local rot=CFrame.Angles(0,angle,0)
            for _,mu in {0,.06,.8} do
                local props=PhysicalProperties.new(1,mu,0)
                floor.CustomPhysicalProperties=props
                for _,d in {.5,-.25} do
                    floor.CFrame=rot*CFrame.new(-5-d,47,0)
                    for _,face in {
                        {v(4,2,6),CFrame.Angles(0,0,math.pi/2)},
                        {v(4,2,6),CFrame.Angles(0,0,-math.pi/2)},
                        {v(2,6,4),CFrame.Angles(math.pi/2,0,0)},
                        {v(2,6,4),CFrame.Angles(-math.pi/2,0,0)},
                        {v(2,4,6),CFrame.Angles(math.pi,0,0)},
                        {v(2,4,6),CFrame.identity}
                    } do
                        local box=body(0)
                        box.Size=face[1]
                        box.CFrame=CFrame.new(0,50,0)*rot*face[2]
                        box.CustomPhysicalProperties=props
                        box.CanCollide=true
                        workspace:StepPhysics(1/60,{box})
                        local arm=math.max(d,0)
                        local drag=math.min(mu,2*arm/(5/3+4))
                        local spin=(arm-2*drag)/(5/3)
                        local n=2/(1+arm*spin)
                        near(box.AssemblyAngularVelocity,rot*v(0,0,-n*spin),"face spin "..tostring(face[2]).." d="..d.." mu="..mu)
                        near(box.AssemblyLinearVelocity,rot*v(n*drag,n-2,0),"face motion")
                        box:Destroy()
                    end
                end
            end
        end
    "#);
}

#[test]
fn rotated_ledges_preserve_gravity_and_support_balance() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(10,2,10)
        floor.Anchored,floor.CanCollide=true,true
        for _,angle in {.37,-1.2} do
            local rot=CFrame.Angles(0,angle,0)
            for _,d in {.5,-.25} do
                floor.CFrame=rot*CFrame.new(-5-d,48,0)
                local box=body(0)
                box.CFrame=CFrame.new(0,50,0)*rot
                box.CanCollide=true
                workspace:StepPhysics(1/60,{box})
                local r=math.max(d,0)
                local n=2/(1+1.5*r*r)
                near(box.AssemblyAngularVelocity,rot*v(0,0,-1.5*r*n),"rotated spin")
                near(box.AssemblyLinearVelocity,v(0,n-2,0),"rotated support")
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn tiled_ledges_tip_about_the_common_support_line() {
    run(r#"
        workspace.Gravity=120
        for _,reverse in {false,true} do
            local a,b=body(0),body(0)
            if reverse then a,b=b,a end
            a.Anchored,b.Anchored=true,true
            a.CanCollide,b.CanCollide=true,true
            for _,diagonal in {false,true} do
                -- Nearest corners (-.75,.25) and (.25,-.75) support
                -- the diagonal x+z=-.5, even though neither spans x=z.
                a.Position=v(diagonal and -1.75 or -1.5,48,-.75)
                b.Position=diagonal and v(-.75,48,-1.75) or v(-1.5,48,1.25)
                local box=body(0)
                box.CanCollide=true
                workspace:StepPhysics(1/60,{box})
                local r=diagonal and v(-.25,0,-.25) or v(-.5,0,0)
                local n=2/(1+r:Dot(r)*1.5)
                near(box.AssemblyAngularVelocity,r:Cross(Vector3.yAxis)*(1.5*n),"shared pivot")
                near(box.AssemblyLinearVelocity,v(0,n-2,0),"shared load")
                box:Destroy()
            end
            a:Destroy()
            b:Destroy()
        end
    "#);
}

#[test]
fn gravity_tips_boxes_about_the_nearest_ledge_or_corner() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(10,2,10)
        floor.Anchored,floor.CanCollide=true,true
        for _,mu in {0,.1,1} do
            local props=PhysicalProperties.new(1,mu,0)
            floor.CustomPhysicalProperties=props
            for _,r in {v(-.5,0,0),v(0,0,.5),v(.5,0,-.5)} do
                floor.Position=v(r.X+5*math.sign(r.X),48,r.Z+5*math.sign(r.Z))
                local box=body(0)
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                workspace:StepPhysics(1/60,{box})
                local d=r.Magnitude
                local drag=math.min(mu,d/(1+2/3))
                local slope=(d-drag)/(2/3)
                local normal=2/(1+d*slope)
                near(box.AssemblyAngularVelocity,r.Unit:Cross(Vector3.yAxis)*(normal*slope),"ledge spin")
                near(box.AssemblyLinearVelocity,v(0,normal-2,0)-r.Unit*(drag*normal),"ledge velocity")
                box:Destroy()
            end
        end
        local second=floor:Clone()
        second.Parent=workspace
        floor.Position=v(-5.5,48,0)
        second.Position=v(5.75,48,0)
        p.CanCollide=true
        step()
        near(p.AssemblyAngularVelocity,Vector3.zero,"bridged gap")
        near(p.AssemblyLinearVelocity,Vector3.zero,"supported")
        second:Destroy()
        for _=1,30 do step() end
        assert(p.Position.Y<49 and p.CFrame.UpVector.X>.1,
            "overhang stalled: "..tostring(p.CFrame))
    "#);
}

#[test]
fn diagonal_belt_tips_about_a_corner_with_one_friction_budget() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(50,2,50)
        floor.Position=v(0,45,0)
        floor.Anchored,floor.CanCollide=true,true
        local props=PhysicalProperties.new(1,.5,0)
        floor.CustomPhysicalProperties=props
        for _,sign in {-1,1} do
            local d=v(1,0,sign)
            for _,speed in {.4,.6,10} do
                local box=body(0)
                box.Size=v(2,8,2)
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                floor.AssemblyLinearVelocity=d*speed
                workspace:StepPhysics(1/60,{box})
                -- Both tipping axes share N/m = 2 + 2*w. The friction
                -- circle limits each component to mu*N/sqrt(2).
                local slope=4*.5/math.sqrt(2)-1
                local w=math.clamp((4*speed-2)/(17/3+2+16),0,2*slope/(17/3-2*slope))
                local drag=math.min(speed-4*w,.5*(2+2*w)/math.sqrt(2))
                near(box.AssemblyAngularVelocity,d:Cross(Vector3.yAxis)*w,"corner spin")
                near(box.AssemblyLinearVelocity,d*drag+Vector3.yAxis*(2*w),"corner lift")
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn diagonal_belt_preserves_support_on_the_wide_axis_after_rotation() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(50,2,50)
        floor.Position=v(0,45,0)
        floor.Anchored,floor.CanCollide=true,true
        local props=PhysicalProperties.new(1,.5,0)
        floor.CustomPhysicalProperties=props
        for _,angle in {0,.45,-1.2} do
            local rot=CFrame.Angles(0,angle,0)
            for _,speed in {.8,8} do
                local box=body(0)
                box.Size=v(2,8,6)
                box.CFrame=CFrame.new(0,50,0)*rot
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                local belt=v(speed,0,-speed*.6)
                floor.AssemblyLinearVelocity=rot*belt
                workspace:StepPhysics(1/60,{box})
                local w=rot:VectorToObjectSpace(box.AssemblyAngularVelocity)
                local u=rot:VectorToObjectSpace(box.AssemblyLinearVelocity)
                assert(w.Z>0 and math.abs(w.X)+math.abs(w.Y)<.001,tostring(w))
                assert(math.abs(u.Y-w.Z)<.001,"edge penetration")
                assert(math.abs(w.Z*17/3-(4*u.X-(2+u.Y)))<.001,"moment balance")
                local push=v(u.X,0,u.Z)
                local slip=belt-push-v(4*w.Z,0,0)
                if speed<1 then
                    near(slip,Vector3.zero,"sticking")
                else
                    near(push,slip.Unit*(.5*(2+u.Y)),"sliding")
                end
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn tall_box_tips_about_the_loaded_edge_only_after_traction_exceeds_support() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(50,2,50)
        floor.Position=v(0,45,0)
        floor.Anchored,floor.CanCollide=true,true
        local props=PhysicalProperties.new(1,.5,0)
        floor.CustomPhysicalProperties=props
        for _,axis in {Vector3.xAxis,-Vector3.zAxis,v(1,0,-1).Unit} do
            for _,speed in {.4,.5,1,10} do
                local box=body(0)
                box.Size=v(2,8,2)
                if axis.X~=0 and axis.Z~=0 then
                    box.CFrame=CFrame.new(0,50,0)*CFrame.Angles(0,math.pi/4,0)
                end
                box.CanCollide=true
                box.CustomPhysicalProperties=props
                floor.AssemblyLinearVelocity=axis*speed
                workspace:StepPhysics(1/60,{box})
                -- I/m = 17/3. The trailing edge stays at zero normal
                -- velocity and the base cannot outrun the conveyor.
                local w=math.clamp((4*speed-2)/(17/3+1+16),0,2/(17/3+1-2))
                local drag=math.min(speed-4*w,.5*(2+w))
                near(box.AssemblyAngularVelocity,axis:Cross(Vector3.yAxis)*w,"tip")
                near(box.AssemblyLinearVelocity,axis*drag+Vector3.yAxis*w,"edge lift")
                box:Destroy()
            end
        end
    "#);
}

#[test]
fn ball_rolls_without_slipping_on_both_faces_of_a_trough() {
    run(r#"
        workspace.Gravity=120
        for _,angle in {30,45,60} do
            local ball,left,right=body(0),body(0),body(0)
            local props=PhysicalProperties.new(1,1,0)
            for i,part in {left,right} do
                part.Anchored,part.CanCollide=true,true
                part.Size=v(20,2,20)
                part.CFrame=CFrame.new(0,8,0)*CFrame.Angles(0,0,math.rad(angle*(2*i-3)))*CFrame.new(0,-2,0)
                part.CustomPhysicalProperties=props
            end
            ball.Shape=Enum.PartType.Ball
            ball.CanCollide=true
            ball.CustomPhysicalProperties=props
            ball.Position=v(0,8,0)
            ball.AssemblyLinearVelocity=v(0,0,1)
            workspace:StepPhysics(1/60,{ball})
            -- Both friction forces have the same lever about the track.
            -- v = 1 - J and omega = J*lever/.4; no slip at v = omega*lever.
            local lever=math.cos(math.rad(angle))
            local speed=lever^2/(lever^2+.4)
            near(ball.AssemblyLinearVelocity,v(0,0,speed),"trough rolling speed")
            near(ball.AssemblyAngularVelocity,v(speed/lever,0,0),"trough rolling spin")
            for _,part in {ball,left,right} do part:Destroy() end
        end
    "#)
}

#[test]
fn ball_recovers_and_rebounds_in_three_sided_sockets() {
    run(r#"
        for _,angle in {45,85} do
            for _,order in {{1,2,3},{3,1,2},{2,3,1}} do
                for _,impact in {false,true} do
                    local props=PhysicalProperties.new(1,0,if impact then .5 else 0)
                    local parts={}
                    for _,i in order do
                        local part=body(0)
                        part.Anchored,part.CanCollide=true,true
                        part.Size=v(20,2,20)
                        part.CFrame=CFrame.new(0,8,0)*CFrame.Angles(0,i*2*math.pi/3,0)
                            *CFrame.Angles(0,0,math.rad(angle))*CFrame.new(0,-2,0)
                        part.CustomPhysicalProperties=props
                        table.insert(parts,part)
                    end
                    local ball=body(0)
                    ball.Shape=Enum.PartType.Ball
                    ball.CanCollide=true
                    ball.CustomPhysicalProperties=props
                    ball.Position=if impact then v(0,8.125,0) else v(.002,7.9,-.001)
                    ball.AssemblyLinearVelocity=v(0,if impact then -60 else -3,0)
                    workspace:StepPhysics(1/60,{ball})
                    near(ball.Position,v(0,if impact then 8.4375 else 8,0),"socket position "..angle)
                    near(ball.AssemblyLinearVelocity,v(0,if impact then 30 else 0,0),"socket velocity "..angle)
                    ball:Destroy()
                    for _,part in parts do part:Destroy() end
                end
            end
        end
    "#)
}

#[test]
fn embedded_ball_recovers_both_track_planes_without_losing_travel() {
    run(r#"
        for _,angle in {30,60,85} do
            for _,sign in {-1,1} do
                local ball,left,right=body(0),body(0),body(0)
                for i,part in {left,right} do
                    part.Anchored,part.CanCollide=true,true
                    part.Size=v(20,2,20)
                    part.CFrame=CFrame.new(0,8,0)*CFrame.Angles(0,0,math.rad(angle*sign*(2*i-3)))*CFrame.new(0,-2,0)
                end
                ball.Shape=Enum.PartType.Ball
                ball.CanCollide=true
                ball.Position=v(.002,7.9,0)
                ball.AssemblyLinearVelocity=v(0,-3,6)
                workspace:StepPhysics(1/60,{ball})
                near(ball.Position,v(0,8,.1),"embedded track "..angle)
                near(ball.AssemblyLinearVelocity,v(0,0,6),"embedded velocity")
                for _,part in {ball,left,right} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn glancing_trough_impact_releases_the_unloaded_wall() {
    run(r#"
        for _,sign in {-1,1} do
            local ball,left,right=body(0),body(0),body(0)
            local props=PhysicalProperties.new(1,0,.5)
            for i,part in {left,right} do
                part.Anchored,part.CanCollide=true,true
                part.Size=v(20,2,20)
                part.CFrame=CFrame.new(0,8,0)*CFrame.Angles(0,0,math.rad(30*(2*i-3)))*CFrame.new(0,-2,0)
                part.CustomPhysicalProperties=props
            end
            ball.Shape=Enum.PartType.Ball
            ball.CanCollide=true
            ball.CustomPhysicalProperties=props
            local velocity=v(sign*18,-15,6)
            local normal=v(-sign*.5,math.sqrt(3)/2,0)
            -- Both walls close initially, but the strong wall alone sends
            -- the ball away from the other faster than its rebound target.
            local expected=velocity-1.5*velocity:Dot(normal)*normal
            ball.Position=v(0,8,0)-velocity/120
            ball.AssemblyLinearVelocity=velocity
            workspace:StepPhysics(1/60,{ball})
            near(ball.AssemblyLinearVelocity,expected,"released wall")
            near(ball.Position,v(0,8,0)+expected/120,"free travel")
            for _,part in {ball,left,right} do part:Destroy() end
        end
    "#)
}

#[test]
fn free_ball_shares_both_trough_normals_without_losing_axial_travel() {
    run(r#"
        for _,angle in {30,60,75,85,88} do
            for _,sign in {-1,1} do
                for _,bounce in {false,true} do
                    local ball,left,right=body(0),body(0),body(0)
                    local props=PhysicalProperties.new(1,0,if bounce then .5 else 0)
                    for i,part in {left,right} do
                        part.Anchored,part.CanCollide=true,true
                        part.Size=v(20,2,20)
                        part.CFrame=CFrame.new(0,8,0)*CFrame.Angles(0,0,math.rad(angle*sign*(2*i-3)))*CFrame.new(0,-2,0)
                        part.CustomPhysicalProperties=props
                    end
                    workspace.Gravity=if bounce then 0 else 120
                    ball.Shape=Enum.PartType.Ball
                    ball.CanCollide=true
                    ball.CustomPhysicalProperties=props
                    ball.Position=v(0,if bounce then 8.125 else 8,0)
                    -- Keep the normal rebound speed above the bounce threshold.
                    local speed=if angle>75 then 90 else 15
                    ball.AssemblyLinearVelocity=v(0,if bounce then -speed else 0,6)
                    workspace:StepPhysics(1/60,{ball})
                    near(ball.AssemblyLinearVelocity,v(0,if bounce then speed*.5 else 0,6),"trough velocity "..angle)
                    near(ball.Position,v(0,if bounce then 8+(speed/60-.125)*.5 else 8,.1),"trough travel "..angle)
                    for _,part in {ball,left,right} do part:Destroy() end
                end
            end
        end
    "#)
}

#[test]
fn tripod_keeps_individual_ball_restitution_and_order_independent_pitch() {
    run(r#"
        for _,order in {{1,2,3},{3,2,1}} do
            local box=body(0)
            box.Size=v(8,2,8)
            box.CanCollide=true
            box.Position+=v(0,.125,0)
            box.AssemblyLinearVelocity=v(0,-15,0)
            local points={v(-2,48,-2),v(2,48,-2),v(0,48,3)}
            local supports={}
            for _,i in order do
                local part=body(0)
                part.Shape=Enum.PartType.Ball
                part.Position=points[i]
                part.CanCollide,part.Anchored=true,true
                part.CustomPhysicalProperties=PhysicalProperties.new(1,0,if i==3 then 1 else 0)
                table.insert(supports,part)
            end
            workspace:StepPhysics(1/60,{box})
            -- Equal elasticity weights give speeds 0 at z=-2 and 7.5 at z=3.
            -- v_y(z) = v_y(0) - omega_x*z.
            near(box.AssemblyLinearVelocity,v(0,3,0),"tripod rebound")
            near(box.AssemblyAngularVelocity,v(-1.5,0,0),"tripod pitch")
            box:Destroy()
            for _,part in supports do part:Destroy() end
        end
    "#)
}

#[test]
fn tripod_of_ball_contacts_balances_a_box_and_returns_a_flat_rebound() {
    run(r#"
        for _,reverse in {false,true} do
            for _,impact in {false,true} do
                local box=body(0)
                box.Size=v(8,2,8)
                box.CanCollide=true
                local props=PhysicalProperties.new(1,0,if impact then .5 else 0)
                box.CustomPhysicalProperties=props
                local supports={}
                for _,pos in {v(-2,48,-2),v(2,48,-2),v(0,48,3)} do
                    local part=body(0)
                    part.Position=if reverse then v(pos.X,pos.Y,-pos.Z) else pos
                    part.Shape=Enum.PartType.Ball
                    part.CanCollide,part.Anchored=true,true
                    part.CustomPhysicalProperties=props
                    table.insert(supports,part)
                end
                workspace.Gravity=if impact then 0 else 120
                if impact then
                    box.Position+=v(0,.125,0)
                    box.AssemblyLinearVelocity=v(0,-15,0)
                end
                workspace:StepPhysics(1/60,{box})
                near(box.AssemblyLinearVelocity,v(0,if impact then 7.5 else 0,0),"tripod lift")
                near(box.AssemblyAngularVelocity,Vector3.zero,"tripod tilt")
                box:Destroy()
                for _,part in supports do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn tilted_roller_and_platform_share_one_rebound_plane() {
    run(r#"
        for _,rot in {CFrame.Angles(.31,.45,.76),CFrame.Angles(0,.8,1.1)} do
            for _,reverse in {false,true} do
                local a,b=body(0),body(0)
                if reverse then a,b=b,a end
                local box=body(0)
                local origin=CFrame.new(0,50,0)*rot
                box.Size=v(4,2,8)
                box.CFrame=origin*CFrame.new(0,.125,0)
                a.Shape=Enum.PartType.Cylinder
                a.CFrame=origin*CFrame.new(0,-2,-1.5)
                b.CFrame=origin*CFrame.new(0,-2,2.5)
                for _,part in {a,b,box} do
                    part.Anchored=part~=box
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                end
                box.AssemblyLinearVelocity=rot*v(0,-15,0)
                workspace:StepPhysics(1/60,{box})
                near(box.AssemblyLinearVelocity,rot*v(0,7.5,0),"angled rebound")
                near(box.AssemblyAngularVelocity,Vector3.zero,"angled pitch")
                for _,part in {a,b,box} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn roller_and_flat_support_share_resting_and_impact_loads_in_either_order() {
    run(r#"
        for _,post in {false,true} do
            for _,reverse in {false,true} do
                local roller,flat=body(0),body(0)
                if reverse then roller,flat=flat,roller end
                roller.Shape=Enum.PartType.Cylinder
                roller.Position=v(0,48,-1.5)
                flat.Position=v(0,48,2.5)
                if post then
                    flat.Shape=Enum.PartType.Cylinder
                    flat.CFrame*=CFrame.Angles(0,0,math.pi/2)
                end
                for _,part in {roller,flat} do
                    part.Anchored=true
                    part.CanCollide=true
                end
                for _,impact in {false,true} do
                    local box=body(0)
                    box.Size=v(4,2,8)
                    box.CanCollide=true
                    workspace.Gravity=if impact then 0 else 120
                    for _,part in {box,roller,flat} do
                        part.CustomPhysicalProperties=PhysicalProperties.new(1,0,if impact then .5 else 0)
                    end
                    if impact then
                        box.Position+=v(0,.125,0)
                        box.AssemblyLinearVelocity=v(0,-15,0)
                    end
                    workspace:StepPhysics(1/60,{box})
                    near(box.AssemblyLinearVelocity,v(0,if impact then 7.5 else 0,0),"mixed support lift")
                    near(box.AssemblyAngularVelocity,Vector3.zero,"mixed support pitch")
                    box:Destroy()
                end
                roller:Destroy()
                flat:Destroy()
            end
        end
    "#)
}

#[test]
fn a_short_roller_supports_an_axially_offset_box() {
    run(r#"
        workspace.Gravity=120
        local roller=body(0)
        roller.Anchored=true
        roller.CanCollide=true
        roller.Shape=Enum.PartType.Cylinder
        roller.Position=v(0,48,0)
        for _,x in {-.5,.5} do
            local box=body(x)
            box.Size=v(4,2,2)
            box.CanCollide=true
            workspace:StepPhysics(1/60,{box})
            near(box.AssemblyLinearVelocity,Vector3.zero,"roller lift")
            near(box.AssemblyAngularVelocity,Vector3.zero,"roller torque")
            box:Destroy()
        end
    "#)
}

#[test]
fn driven_roller_traction_depends_on_its_share_of_the_load() {
    run(r#"
        workspace.Gravity=120
        local a,b=body(0),body(0)
        for i,part in {a,b} do
            part.Anchored=true
            part.CanCollide=true
            part.Shape=Enum.PartType.Cylinder
            part.Position=v(0,48,if i==1 then -1 else 3)
        end
        for _,distance in {3,1} do
          b.Position=v(0,48,distance)
          for _,drive in {a,b} do
            for _,sign in {-1,1} do
                local box=body(0)
                box.Size=v(4,2,10)
                box.CanCollide=true
                for _,part in {a,b} do
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,if part==drive then .8 else 0,0)
                    part.AssemblyAngularVelocity=v(if part==drive then 20*sign else 0,0,0)
                end
                workspace:StepPhysics(1/60,{box})
                -- Equal material weights give mu=.4. Friction at y=-1
                -- shifts normal load toward the roller opposite the push.
                local span=1+distance
                local fraction=if drive==a then distance/(span-.4*sign) else 1/(span+.4*sign)
                near(box.AssemblyLinearVelocity,v(0,0,sign*.4*2*fraction),"roller traction")
                near(box.AssemblyAngularVelocity,Vector3.zero,"no pitch")
                box:Destroy()
            end
          end
        end
    "#)
}

#[test]
fn unevenly_spaced_posts_and_rollers_balance_a_shared_load() {
    run(r#"
        workspace.Gravity=120
        for _,cap in {false,true} do
            for _,sign in {-1,1} do
                local a,b=body(0),body(0)
                local box=body(0)
                box.Size=v(4,2,10)
                box.CanCollide=true
                for i,part in {a,b} do
                    part.Anchored=true
                    part.CanCollide=true
                    part.Shape=Enum.PartType.Cylinder
                    part.CFrame=CFrame.new(0,48,sign*(if i==1 then -1 else 3))
                    if cap then part.CFrame*=CFrame.Angles(0,0,math.pi/2) end
                end
                workspace:StepPhysics(1/60,{box})
                near(box.AssemblyLinearVelocity,Vector3.zero,"balanced bridge")
                near(box.AssemblyAngularVelocity,Vector3.zero,"balanced torque")
                box:Destroy()
                a:Destroy()
                b:Destroy()
            end
        end
    "#)
}

#[test]
fn circular_support_reaches_the_actual_rim_between_samples() {
    run(r#"
        workspace.Gravity=120
        local drum=body(0)
        drum.Anchored=true
        drum.CanCollide=true
        drum.Shape=Enum.PartType.Cylinder
        drum.CFrame=CFrame.new(0,48,0)*CFrame.Angles(0,0,math.pi/2)
        for _,angle in {0,math.pi/8,1.2,2.7} do
            local dir=v(math.cos(angle),0,math.sin(angle))
            for _,radius in {.96,1.15} do
                local box=body(0)
                box.Position+=dir*radius
                box.Size=v(5,2,5)
                box.CanCollide=true
                workspace:StepPhysics(1/60,{box})
                if radius<1 then
                    near(box.AssemblyLinearVelocity,Vector3.zero,"balanced")
                    near(box.AssemblyAngularVelocity,Vector3.zero,"no false tipping")
                else
                    assert(box.AssemblyAngularVelocity:Dot(Vector3.yAxis:Cross(dir))>.05)
                end
                box:Destroy()
            end
        end
    "#)
}

#[test]
fn offset_box_can_grip_a_smaller_turntable_without_tipping() {
    run(r#"
        workspace.Gravity=120
        for _,offset in {0,.4,-.4} do
            for _,rate in {0,.3,-.3} do
                local drum,box=body(0),body(offset)
                drum.Anchored=true
                drum.Shape=Enum.PartType.Cylinder
                drum.CFrame=CFrame.new(0,48,0)*CFrame.Angles(0,0,math.pi/2)
                box.Size=v(3,2,3)
                for _,part in {drum,box} do
                    part.CanCollide=true
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,1,0)
                end
                drum.AssemblyAngularVelocity=v(0,rate,0)
                workspace:StepPhysics(1/60,{box})
                near(box.AssemblyLinearVelocity,v(0,0,-offset*rate),"turntable tangent")
                near(box.AssemblyAngularVelocity,v(0,rate,0),"turntable spin")
                box:Destroy()
                drum:Destroy()
            end
        end
    "#)
}

#[test]
fn upright_cylinder_pivots_on_diagonal_conveyor() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.5,0)
        local floor=body(0)
        floor.Size=v(40,2,40)
        floor.Position=v(0,48,0)
        floor.Anchored,floor.CanCollide=true,true
        floor.CustomPhysicalProperties=props
        for _,speed in {.2,2} do
            local drum=body(0)
            drum.Shape=Enum.PartType.Cylinder
            drum.Size=v(6,2,2)
            drum.CFrame=CFrame.new(0,52,0)*CFrame.Angles(0,0,math.pi/2)
            drum.CustomPhysicalProperties=props
            drum.CanCollide=true
            floor.AssemblyLinearVelocity=v(.6,0,-.8)*speed
            workspace:StepPhysics(1/240,{drum})
            local rate=math.min((3*speed-.5)/13.25,.25/2.75)
            local drag=math.min(speed-3*rate,.5*(.5+rate))
            near(drum.AssemblyAngularVelocity,v(.8,0,.6)*rate,"rim pivot")
            near(drum.AssemblyLinearVelocity,v(.6*drag,rate,-.8*drag),"rim lift")
            drum:Destroy()
        end
    "#)
}

#[test]
fn capsule_conveyor_preserves_axial_traction_across_seams() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.5,0)
        for _,tiles in {1,2} do
            local floors={}
            for i=1,tiles do
                local floor=body(0)
                floor.Size=v(40/tiles,2,40)
                floor.Position=v((i-.5)*40/tiles-20,48,0)
                floor.Anchored,floor.CanCollide=true,true
                floor.CustomPhysicalProperties=props
                floor.AssemblyLinearVelocity=v(.12,0,.3)
                table.insert(floors,floor)
            end
            local cap=body(0)
            cap.Shape=Enum.PartType.Capsule
            cap.Size=v(2,6,2)
            cap.CFrame=CFrame.new(cap.Position)*CFrame.Angles(0,0,math.pi/2)
            cap.CustomPhysicalProperties=props
            cap.CanCollide=true
            workspace:StepPhysics(1/240,{cap})
            local roll=.3*38/118
            near(cap.AssemblyLinearVelocity,v(.12,0,roll),"capsule traction "..tiles)
            near(cap.AssemblyAngularVelocity,v(roll-.3,0,0),"capsule roll "..tiles)
            cap:Destroy()
            for _,floor in floors do floor:Destroy() end
        end
    "#)
}

#[test]
fn cylinder_conveyor_balances_axial_force_and_rolls_across_the_axle() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.5,0)
        local floor=body(0)
        floor.Size=v(40,2,40)
        floor.Position=v(0,48,0)
        floor.Anchored,floor.CanCollide=true,true
        floor.CustomPhysicalProperties=props
        for _,cap in {false,true} do
            for _,speed in {v(.12,0,0),v(-.12,0,.3),v(2,0,0)} do
                local drum=body(0)
                drum.Shape=Enum.PartType.Cylinder
                drum.Size=if cap then v(2,4,4) else v(4,2,2)
                if cap then drum.CFrame=CFrame.new(drum.Position)*CFrame.Angles(0,0,math.pi/2) end
                drum.CustomPhysicalProperties=props
                drum.CanCollide=true
                floor.AssemblyLinearVelocity=speed
                workspace:StepPhysics(1/240,{drum})
                local roll=if cap then 0 else speed.Z/3
                local z=if cap then speed.Z else roll
                local target=v(speed.X,0,z)
                local scale=math.min(1,.25/target.Magnitude)
                near(drum.AssemblyAngularVelocity,v(-2*roll*scale,0,0),"no pitch "..tostring(cap))
                near(drum.AssemblyLinearVelocity,target*scale,"conveyor")
                drum:Destroy()
            end
        end
        -- The belt would need half a stud of pressure shift, but the
        -- supported line extends only a quarter stud in either direction.
        floor.Size=v(.5,2,40)
        floor.AssemblyLinearVelocity=v(2,0,0)
        local drum=body(0)
        drum.Shape=Enum.PartType.Cylinder
        drum.Size=v(4,2,2)
        drum.CustomPhysicalProperties=props
        drum.CanCollide=true
        workspace:StepPhysics(1/240,{drum})
        local rate=.125/(19/12-.25^2)
        near(drum.AssemblyAngularVelocity,v(0,0,rate),"pivot about loaded edge")
        near(drum.AssemblyLinearVelocity,v(.5*(.5+.25*rate),.25*rate,0),"edge lift and drag")
        drum:Destroy()
        floor.AssemblyLinearVelocity=v(.18,0,.15)
        local angled=body(0)
        angled.Shape=Enum.PartType.Cylinder
        angled.Size=v(4,2,2)
        angled.CustomPhysicalProperties=props
        angled.CanCollide=true
        workspace:StepPhysics(1/240,{angled})
        local tilt=(.18-.125)/(19/12+.25^2+1)
        local roll=.15/(3+.25^2*12/19)
        near(angled.AssemblyAngularVelocity,v(-2*roll,.25*roll*12/19,tilt),"diagonal edge torque")
        near(angled.AssemblyLinearVelocity,v(.18-tilt,.25*tilt,roll),"diagonal edge traction")
    "#)
}

#[test]
fn rolling_contact_transfers_turntable_yaw_without_lateral_drift() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.5,0)
        for _,split in {false,true} do
            local tiles={}
            for _,x in (if split then {-10,10} else {0}) do
                local floor=body(x)
                floor.Size=v(20,2,40)
                floor.Position=v(x,48,0)
                floor.Anchored,floor.CanCollide=true,true
                floor.CustomPhysicalProperties=props
                floor.AssemblyAngularVelocity=v(0,20,0)
                floor.AssemblyLinearVelocity=v(0,0,-20*x)
                table.insert(tiles,floor)
            end
            local drum=body(0)
            drum.Size=v(4,2,2)
            drum.Shape=Enum.PartType.Cylinder
            drum.CustomPhysicalProperties=props
            drum.CanCollide=true
            workspace:StepPhysics(1/60,{drum})
            near(drum.AssemblyLinearVelocity,Vector3.zero,"centered cylinder")
            near(drum.AssemblyAngularVelocity,v(0,12/19,0),"line friction "..tostring(split))
            drum:Destroy()
            for _,tile in tiles do tile:Destroy() end
        end
    "#)
}

#[test]
fn centered_turntable_grips_flat_faces_and_releases_point_contacts() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(40,2,40)
        floor.Position=v(0,48,0)
        floor.Anchored,floor.CanCollide=true,true
        local rubber=PhysicalProperties.new(1,1,0)
        floor.CustomPhysicalProperties=rubber
        floor.AssemblyAngularVelocity=v(0,1,0)
        p.CanCollide=true
        p.CustomPhysicalProperties=rubber
        step()
        near(p.AssemblyAngularVelocity,v(0,1,0),"turntable pickup")
        near(p.AssemblyLinearVelocity,Vector3.zero,"no lateral force")
        step()
        near(p.AssemblyAngularVelocity,v(0,1,0),"co-rotation")
        floor.AssemblyAngularVelocity=Vector3.zero
        step()
        near(p.AssemblyAngularVelocity,Vector3.zero,"torsional braking")
        p.Shape=Enum.PartType.Ball
        p.AssemblyAngularVelocity=v(0,3,0)
        step()
        near(p.AssemblyAngularVelocity,v(0,3,0),"point contact")
    "#);
}

#[test]
fn tiled_floors_preserve_spin_braking_and_slide_on_asymmetric_seams() {
    run(r#"
        workspace.Gravity=120
        local props=PhysicalProperties.new(1,.5,0)
        local function sample(edges,speed)
            local floor={}
            for i=2,#edges do
                local l,r=edges[i-1],edges[i]
                local tile=body((l+r)/2)
                tile.Size=v(r-l,2,40)
                tile.Position=v((l+r)/2,48,0)
                tile.Anchored,tile.CanCollide=true,true
                tile.CustomPhysicalProperties=props
                table.insert(floor,tile)
            end
            local box=body(0)
            box.CanCollide=true
            box.CustomPhysicalProperties=props
            box.AssemblyAngularVelocity=v(0,8,0)
            box.AssemblyLinearVelocity=v(0,0,speed)
            workspace:StepPhysics(1/60,{box})
            local w,u=box.AssemblyAngularVelocity,box.AssemblyLinearVelocity
            box:Destroy()
            for _,tile in floor do tile:Destroy() end
            return w,u
        end
        for _,speed in {0,.6,1} do
            local w,u=sample({-20,20},speed)
            near(w,v(0,8-math.sqrt(1-speed^2)*2/math.sqrt(math.pi),0),"solid spin")
            near(u,Vector3.zero,"solid slide")
            for _,edges in {{-20,0,20},{-20,-.75,.25,20}} do
                local spin,velocity=sample(edges,speed)
                near(spin,w,"tiled spin")
                near(velocity,u,"tiled slide")
            end
        end
    "#);
}

#[test]
fn sliding_and_twist_share_one_friction_limit() {
    run(r#"
        workspace.Gravity=120
        local floor=body(0)
        floor.Size=v(40,2,40)
        floor.Position=v(0,48,0)
        floor.Anchored,floor.CanCollide=true,true
        local props=PhysicalProperties.new(1,.5,0)
        floor.CustomPhysicalProperties=props
        floor.AssemblyAngularVelocity=v(0,20,0)
        for _,speed in {0,.6,1,5} do
            local box=body(0)
            box.CanCollide=true
            box.CustomPhysicalProperties=props
            floor.AssemblyLinearVelocity=v(speed,0,0)
            workspace:StepPhysics(1/60,{box})
            local drag=math.min(1,speed)
            local spin=math.sqrt(1-drag^2)*2/math.sqrt(math.pi)
            near(box.AssemblyLinearVelocity,v(drag,0,0),"translation")
            near(box.AssemblyAngularVelocity,v(0,spin,0),"remaining twist")
            box:Destroy()
        end
    "#);
}

#[test]
fn simultaneous_welded_impacts_keep_traction_on_the_gripping_side() {
    run(r#"
        for _,sign in {-1,1} do
            local function pair(offset)
                local a,b=body(0),body(0)
                for side,part in {[-1]=a,[1]=b} do
                    part.Size=v(1,2,2)
                    part.Position=v(side*1.5,50+offset,0)
                    part.CanCollide=true
                    local mu=if offset==0 and side==sign then .4 else 0
                    part.CustomPhysicalProperties=PhysicalProperties.new(1,mu,.5)
                end
                local w=Instance.new("WeldConstraint",a)
                w.Part0,w.Part1=a,b
                a.AssemblyLinearVelocity=v(0,-math.sign(offset)*15,if offset==0 then 0 else 80)
                return a,b
            end
            local a,d=pair(2)
            local b,e=pair(0)
            local c,f=pair(-2)
            step()
            -- Half of each 22.5 normal impulse carries friction .2.
            local drag=2.25
            near(a.AssemblyLinearVelocity,v(0,7.5,80-drag),"upper drag")
            near(c.AssemblyLinearVelocity,v(0,-7.5,80-drag),"lower drag")
            near(b.AssemblyLinearVelocity,v(0,0,2*drag),"center drag")
            local function momentum(part)
                local cf=part.CFrame
                local spin=cf:VectorToObjectSpace(part.AssemblyAngularVelocity)
                return cf:VectorToWorldSpace(spin*v(2/3,8/3,8/3))
            end
            local yaw=1.5*sign*drag
            near(momentum(a),v(drag,yaw,0),"upper torque")
            near(momentum(c),v(-drag,yaw,0),"lower torque")
            near(momentum(b),v(0,-2*yaw,0),"center torque")
            for _,part in {a,b,c,d,e,f} do part:Destroy() end
        end
    "#)
}

#[test]
fn simultaneous_welded_impacts_preserve_member_restitution() {
    run(r#"
        for _,shape in {"box","cap","side"} do
            for _,sign in {-1,1} do
                local function pair(offset)
                    local a,b=body(0),body(0)
                    for side,part in {[-1]=a,[1]=b} do
                        part.Position=v(side*1.5,50+offset,0)
                        part.CanCollide=true
                        if shape~="box" then part.Shape=Enum.PartType.Cylinder end
                        part.Size=if shape=="cap" then v(2,1,1) else v(1,2,2)
                        if shape=="cap" then part.CFrame=part.CFrame*CFrame.Angles(0,0,math.pi/2) end
                        local e=if offset~=0 then .5 elseif side==sign then 1 else 0
                        part.CustomPhysicalProperties=PhysicalProperties.new(1,0,e)
                    end
                    local w=Instance.new("WeldConstraint",a)
                    w.Part0,w.Part1=a,b
                    a.AssemblyLinearVelocity=v(0,-math.sign(offset)*15,0)
                    return a,b
                end
                local a,d=pair(sign*2.125)
                local b,e=pair(0)
                local c,f=pair(-sign*2.125)
                step()
                -- Opposing loads cancel on the middle assembly. At the
                -- inner and outer edges the targets are 11.25 and 3.75.
                near(a.AssemblyAngularVelocity,v(0,0,2.5),shape.." first tilt")
                near(b.AssemblyAngularVelocity,Vector3.zero,shape.." center tilt")
                near(c.AssemblyAngularVelocity,v(0,0,-2.5),shape.." last tilt")
                near(a.AssemblyLinearVelocity,v(0,sign*8.75,0),shape.." first rebound")
                near(b.AssemblyLinearVelocity,Vector3.zero,shape.." center rebound")
                near(c.AssemblyLinearVelocity,v(0,-sign*8.75,0),shape.." last rebound")
                for _,part in {a,b,c,d,e,f} do part:Destroy() end
            end
        end
    "#)
}

#[test]
fn simultaneous_rotating_faces_share_pitch_in_both_orders() {
    run(r#"
        for _,shape in {"box","cap","side","weld","mesh","meshCenter","meshEnds"} do
            for _,sign in {-1,1} do
                local function part(x)
                    local p=body(x)
                    if shape=="mesh" or (shape=="meshCenter" and x==0) or (shape=="meshEnds" and x~=0) then
                        local model=Instance.new("Model")
                        p.Parent=model
                        p=game:GetService("GeometryService"):BakeToMeshAsync(model)
                        p.Anchored=false
                        p.Position=v(x,50,0)
                        p.Parent=workspace
                    end
                    if shape=="cap" or shape=="side" then p.Shape=Enum.PartType.Cylinder end
                    if shape=="side" then p.CFrame=p.CFrame*CFrame.Angles(0,0,math.pi/2) end
                    p.CanCollide=true
                    p.CustomPhysicalProperties=PhysicalProperties.new(1,0,.5)
                    if shape=="weld" then
                        p.Size=v(2,2,1)
                        p.Position=v(x,50,-.5)
                        local q=p:Clone()
                        q.Position=v(x,50,.5)
                        q.Parent=p
                        local w=Instance.new("WeldConstraint",p)
                        w.Part0,w.Part1=p,q
                    end
                    p.AssemblyLinearVelocity=v(-x*10,0,0)
                    return p
                end
                local a,b,c=part(-2*sign),part(0),part(2*sign)
                b.AssemblyAngularVelocity=v(0,0,6*sign)
                workspace:StepPhysics(1/60,{a,b,c})
                -- Each outer body gains w and the middle loses 2w.
                -- Restitution reverses relative tilt: 6-3w=-3.
                near(a.AssemblyAngularVelocity,v(0,0,3*sign),shape.." left pitch")
                near(b.AssemblyAngularVelocity,Vector3.zero,shape.." center pitch")
                near(c.AssemblyAngularVelocity,v(0,0,3*sign),shape.." right pitch")
                near(a.AssemblyLinearVelocity,v(-10*sign,0,0),shape.." left rebound")
                near(b.AssemblyLinearVelocity,Vector3.zero,shape.." center rebound")
                near(c.AssemblyLinearVelocity,v(10*sign,0,0),shape.." right rebound")
                for _,p in {a,b,c} do p:Destroy() end
            end
        end
    "#)
}

#[test]
fn simultaneous_face_impacts_share_axial_spin_in_both_orders() {
    run(r#"
        for _,side in {-1,1} do
            local function box(x)
                local b=body(x)
                b.CanCollide=true
                b.CustomPhysicalProperties=PhysicalProperties.new(if x==0 then 2 else 1,1,.5)
                b.AssemblyLinearVelocity=v(-x*40,0,0)
                return b
            end
            local a,b,c=box(3*side),box(0),box(-3*side)
            b.AssemblyAngularVelocity=v(6,0,0)
            workspace:StepPhysics(1/60,{a,b,c})
            -- Equal sizes, but the center has twice the moment of inertia.
            for _,part in {a,b,c} do
                near(part.AssemblyAngularVelocity,v(3,0,0),"shared twist")
                part:Destroy()
            end
        end
    "#);
}

#[test]
fn simultaneous_face_impacts_do_not_reuse_the_torque_budget() {
    run(r#"
        local function box(x)
            local b=body(x)
            b.CanCollide=true
            b.CustomPhysicalProperties=PhysicalProperties.new(1,.001,.5)
            b.AssemblyLinearVelocity=v(-x*40,0,0)
            return b
        end
        local a,b,c=box(-3),box(0),box(3)
        b.AssemblyAngularVelocity=v(6,0,0)
        workspace:StepPhysics(1/60,{a,b,c})
        -- The outer bodies each change speed by 180. Even a full
        -- four-stud contact face cannot transfer over .204 rad/s.
        local w=a.AssemblyAngularVelocity.X
        assert(w>.18 and w<.204,tostring(w))
        near(c.AssemblyAngularVelocity,a.AssemblyAngularVelocity,"balanced loads")
        near(a.AssemblyAngularVelocity+b.AssemblyAngularVelocity+c.AssemblyAngularVelocity,
             v(6,0,0),"conserved axial momentum")
    "#);
}

#[test]
fn twisting_face_impact_shares_spin_without_reversing_slip() {
    run(r#"
        local q=body(0)
        q.Position=v(0,53,0)
        p.CanCollide,q.CanCollide=true,true
        local rubber=PhysicalProperties.new(1,1,0)
        p.CustomPhysicalProperties,q.CustomPhysicalProperties=rubber,rubber
        p.AssemblyAngularVelocity=v(0,4,0)
        q.AssemblyLinearVelocity=v(0,-120,0)
        step()
        near(p.AssemblyAngularVelocity,v(0,2,0),"lower spin")
        near(q.AssemblyAngularVelocity,v(0,2,0),"upper spin")
    "#);
}

#[test]
fn opposing_flush_faces_stop_rebounds_without_erasing_slide() {
    run(r#"
        p.CanCollide = true
        p.CustomPhysicalProperties = PhysicalProperties.new(1,0,1)
        for _,x in {-2,2} do
            local wall = body(x)
            wall.Anchored,wall.CanCollide = true,true
            wall.Size = v(2,10,20)
            wall.CustomPhysicalProperties = p.CustomPhysicalProperties
        end
        p.AssemblyLinearVelocity = v(12,0,6)
        step()
        near(p.Position,v(0,50,.1),"slide")
        near(p.AssemblyLinearVelocity,v(0,0,6),"blocked axis")
    "#);
}

#[test]
fn short_axis_rebounds_spend_remaining_time_on_every_axis() {
    run(r#"
        for i,axis in {v(1,0,0),v(0,1,0),v(0,0,1)} do
            local center = v(30*i,50,0)
            local q = body(30*i)
            q.CanCollide = true
            q.CustomPhysicalProperties = PhysicalProperties.new(1,0,1)
            for _,sign in {-1,1} do
                local wall = body(30*i)
                wall.Position = center+axis*sign*2.03125
                wall.Anchored,wall.CanCollide = true,true
                wall.CustomPhysicalProperties = q.CustomPhysicalProperties
            end
            q.AssemblyLinearVelocity = axis*12
            workspace:StepPhysics(1/60,{q})
            -- .2 studs: .03125 to first wall, two full crossings, then .04375 back.
            near(q.Position,center-axis*.0125,"three bounces")
            near(q.AssemblyLinearVelocity,-axis*12,"outgoing velocity")
        end
    "#);
}

#[test]
fn low_rebound_pairs_share_velocity_without_losing_momentum() {
    run(r#"
        for i,impact in {2,10} do
            local left,right = body(30*i),body(30*i+2.01)
            left.CanCollide,right.CanCollide = true,true
            left.CustomPhysicalProperties = PhysicalProperties.new(1,0,.2)
            right.CustomPhysicalProperties = left.CustomPhysicalProperties
            left.AssemblyLinearVelocity = v(impact+3,0,60)
            right.AssemblyLinearVelocity = v(3,0,60)
            workspace:StepPhysics(1/60,{left,right})
            local a,b = left.AssemblyLinearVelocity,right.AssemblyLinearVelocity
            near(a+b,v(impact+6,0,120),"pair momentum")
            near(b-a,v(if impact==2 then 0 else 2,0,0),"pair separation")
        end
    "#);
}

#[test]
fn sideways_speed_does_not_trigger_a_low_energy_rebound() {
    run(r#"
        for i,speed in {0,60} do
            local wall = body(i*30)
            wall.Size = v(2,20,40)
            wall.Anchored,wall.CanCollide = true,true
            wall.CustomPhysicalProperties = PhysicalProperties.new(1,0,.2)
            for _,impact in {2,10} do
                local q = body(i*30-2)
                q.CanCollide = true
                q.CustomPhysicalProperties = wall.CustomPhysicalProperties
                q.AssemblyLinearVelocity = v(impact,0,speed)
                workspace:StepPhysics(1/60,{q})
                near(q.AssemblyLinearVelocity,v(if impact==2 then 0 else -2,0,speed),"grazing hit")
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn authored_plastic_and_small_weights_match_reported_material_properties() {
    run(r#"
        local wall = body(2)
        p.CanCollide,wall.CanCollide = true,true
        wall.Anchored = true
        wall.CustomPhysicalProperties = nil
        wall.Material = Enum.Material.Plastic
        local function impact()
            local a,b = p.CurrentPhysicalProperties,wall.CurrentPhysicalProperties
            local e = (a.Elasticity*a.ElasticityWeight+b.Elasticity*b.ElasticityWeight)
                /(a.ElasticityWeight+b.ElasticityWeight)
            local f = (a.Friction*a.FrictionWeight+b.Friction*b.FrictionWeight)
                /(a.FrictionWeight+b.FrictionWeight)
            p.CFrame = CFrame.new(0,50,0)
            p.AssemblyAngularVelocity = Vector3.zero
            -- Keep sliding even after the mesh contact converts some slip to spin.
            p.AssemblyLinearVelocity = v(10,0,20)
            step()
            near(p.AssemblyLinearVelocity,v(-10*e,0,20-10*(1+e)*f),"weighted collision")
        end
        p.CustomPhysicalProperties = PhysicalProperties.new(1,.4,.1,3,1)
        impact()
        local baked = game:GetService("GeometryService"):BakeToMeshAsync(wall)
        wall.Parent = nil
        wall = baked
        wall.Parent = workspace
        impact()
        wall.CustomPhysicalProperties = PhysicalProperties.new(1,.3,.5,1e-8,3e-8)
        p.CustomPhysicalProperties = PhysicalProperties.new(1,.4,.1,3e-8,1e-8)
        impact()
    "#);
}

#[test]
fn axis_contacts_use_relative_normal_speed_for_restitution_and_friction() {
    run(r#"
        for i,sign in {1,-1} do
            local floor = body(40*i)
            floor.Size = v(20,2,20)
            floor.Anchored = true
            floor.CanCollide = true
            floor.AssemblyLinearVelocity = v(20,sign*4,0)
            local q = body(40*i)
            q.Position += v(0,sign*2,0)
            q.CanCollide = true
            q.CustomPhysicalProperties = PhysicalProperties.new(1,.5,.5)
            floor.CustomPhysicalProperties = q.CustomPhysicalProperties
            q.AssemblyLinearVelocity = v(0,-sign*8,0)
            workspace:StepPhysics(1/60,{q})
            -- Relative approach 12, bounce 6, friction budget .5*(12+6).
            near(q.AssemblyLinearVelocity,v(9,sign*10,0),"moving face")
            q.Position = floor.Position+v(0,sign*2,0)
            floor.AssemblyLinearVelocity = v(20,-sign*12,0)
            q.AssemblyLinearVelocity = v(0,-sign*8,0)
            workspace:StepPhysics(1/60,{q})
            near(q.AssemblyLinearVelocity,Vector3.zero,"separating face")
        end
    "#);
}

#[test]
fn hinge_uses_support_motion_and_motor_speed_relative_to_the_pivot() {
    run(r#"
        for i,reverse in {false,true} do
            local base,pivot = body(i*20)
            local q,b = body(i*20+3)
            pivot.Position = v(3,0,0)
            base.Anchored = reverse
            base.AssemblyLinearVelocity = v(1,2,0)
            base.AssemblyAngularVelocity = v(4,0,2)
            local before = base.CFrame
            local c = Instance.new("HingeConstraint",workspace)
            c.Attachment0,c.Attachment1 = if reverse then b else pivot,if reverse then pivot else b
            workspace:StepPhysics(1/60,{q})
            local w=base.AssemblyAngularVelocity
            local axis=CFrame.fromAxisAngle(w.Unit,w.Magnitude/60).RightVector
            local speed=base.AssemblyLinearVelocity+w:Cross(axis*3)
            near(b.WorldAxis,axis,"hinge axis")
            near(q.AssemblyAngularVelocity,w-axis*4,"free hinge")
            -- A uniform two-stud cube has inertia 16/3 about each axis.
            near(c:GetDebugAppliedTorque(if reverse then 0 else 1),q.AssemblyAngularVelocity*320,"turn torque")
            near(q.AssemblyLinearVelocity,speed,"pivot speed")
            c.ActuatorType = Enum.ActuatorType.Motor
            c.AngularVelocity,c.MotorMaxTorque = 3,1e6
            b.Position = v(0,-2,0)
            q.CFrame = pivot.WorldCFrame*CFrame.new(0,2,0)
            workspace:StepPhysics(1/60,{q})
            near(q.AssemblyAngularVelocity,w+axis*(if reverse then -3 else 3),"relative motor")
            near(q:GetVelocityAtPosition(b.WorldPosition),speed,"offset pivot")
            assert(base.CFrame == before)
        end
    "#)
}

#[test]
fn zero_swing_cones_share_tilt_momentum_between_free_bodies() {
    for cls in ["BallSocketConstraint", "TorsionSpringConstraint"] {
        run(&format!(r#"
            local q,b = body(0)
            local c = Instance.new("{cls}",workspace)
            c.Attachment0,c.Attachment1 = a,b
            if c:IsA("BallSocketConstraint") then
                c.UpperAngle = 0
            else
                c.MaxAngle,c.Stiffness,c.Damping = 0,0,0
            end
            c.LimitsEnabled,c.Restitution = true,1
            p.AssemblyAngularVelocity = v(0,0,-2)
            q.AssemblyAngularVelocity = v(0,0,6)
            step()
            near(p.AssemblyAngularVelocity,v(0,0,2))
            near(q.AssemblyAngularVelocity,v(0,0,2))
            near(a.WorldAxis,b.WorldAxis)
        "#));
    }
}

#[test]
fn moving_support_respects_swing_cones_free_spin_and_universal_axes() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        local v = Vector3.new
        local function pair(cls,reverse,angle,limit,spin,want)
            local base = Instance.new("Part",workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = v(0,50,#cases*10)
            local tip = Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide = false,false
            tip.Position = base.Position
            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            b.CFrame = CFrame.Angles(0,0,math.rad(angle))
            local c = Instance.new(cls,workspace)
            if cls == "UniversalConstraint" then
                b.CFrame *= CFrame.Angles(math.pi/2,0,0)
            elseif cls == "TorsionSpringConstraint" then
                c.Stiffness,c.Damping = 0,0
            end
            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
            c.LimitsEnabled,c.Restitution = true,.5
            c[if cls == "BallSocketConstraint" then "UpperAngle" else "MaxAngle"] = limit
            table.insert(cases,{base,tip,spin,want,cls,b})
        end
        for _,reverse in {false,true} do
            for _,cls in {"BallSocketConstraint","UniversalConstraint","TorsionSpringConstraint"} do
                pair(cls,reverse,45,45,v(0,0,-4),v(0,0,-6))
                pair(cls,reverse,45,45,v(0,0,4),Vector3.zero)
                pair(cls,reverse,0,45,v(0,0,-4),Vector3.zero)
            end
            pair("UniversalConstraint",reverse,0,45,v(3,2,1),v(3,0,0))
            pair("BallSocketConstraint",reverse,0,0,v(3,2,1),v(0,2,1))
            pair("TorsionSpringConstraint",reverse,0,0,v(3,2,1),v(3,0,1))
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("for _,t in cases do t[1].AssemblyAngularVelocity = t[3] end").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local actual = t[2].AssemblyAngularVelocity
            local w=t[3]
            if w.X~=0 and t[5]~="TorsionSpringConstraint" then
                local frame=CFrame.fromAxisAngle(w.Unit,w.Magnitude/60)
                if t[5]=="UniversalConstraint" then
                    local u,v=frame.UpVector,t[6].WorldSecondaryAxis
                    assert(math.abs(u:Dot(v))<1e-4)
                    assert(math.abs((actual-w):Dot(u:Cross(v)))<1e-4)
                    assert((actual-t[4]).Magnitude<.05)
                    continue
                end
                assert((frame.RightVector-t[6].WorldAxis).Magnitude<1e-4)
                t[4]=w-frame.RightVector*w.X
            end
            assert((actual-t[4]).Magnitude<1e-4, i.." "..t[5].." got "..tostring(actual).." expected "..tostring(t[4]))
        end
    "#).exec().unwrap();
}

#[test]
fn angular_stops_and_brakes_use_support_spin_in_either_order() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        local function pair(cls,reverse,mode,rate,expected)
            local base = Instance.new("Part",workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = Vector3.new(0,50,#cases*10)
            local tip = Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide = false,false
            tip.Position = base.Position
            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            local c = Instance.new(cls,workspace)
            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
            local prefix = if cls == "CylindricalConstraint" then "Angular" else ""
            if mode == "brake" then
                if cls == "BallSocketConstraint" then
                    c.MaxFrictionTorque = 1e6
                else
                    c[prefix.."ActuatorType"] = Enum.ActuatorType.Motor
                    c.AngularVelocity,c.MotorMaxTorque = 0,1e6
                end
            else
                local key = if cls == "BallSocketConstraint" then "Twist" else ""
                c[key.."LowerAngle"] = if mode == "upper" then -60 else 0
                c[key.."UpperAngle"] = if mode == "lower" then 60 else 0
                c[key..prefix.."LimitsEnabled"] = true
                c[prefix.."Restitution"] = .5
            end
            local sign = if reverse then -1 else 1
            table.insert(cases,{base,tip,rate*sign,expected*sign,cls,mode})
        end
        for _,cls in {"HingeConstraint","CylindricalConstraint","BallSocketConstraint"} do
            for _,reverse in {false,true} do
                pair(cls,reverse,"lower",4,6)
                pair(cls,reverse,"lower",-4,0)
                pair(cls,reverse,"upper",-4,-6)
                pair(cls,reverse,"upper",4,0)
                pair(cls,reverse,"locked",-4,-4)
                pair(cls,reverse,"brake",4,4)
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("for _,t in cases do t[1].AssemblyAngularVelocity = Vector3.new(t[3],0,0) end")
        .exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local actual = t[2].AssemblyAngularVelocity.X
            assert(math.abs(actual-t[4])<1e-4, i.." "..t[5].." "..t[6].." got "..actual.." expected "..t[4])
        end
    "#).exec().unwrap();
}

#[test]
fn full_turn_support_wakes_twist_stops_even_when_the_end_frame_matches() {
    for kind in ["HingeConstraint","CylindricalConstraint","BallSocketConstraint"] {
        for reverse in [false,true] {
            let (lua,ctx,sched) = tests::setup_world(Vec::new());
            lua.globals().set("kind",kind).unwrap();
            lua.globals().set("reverse",reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                base = Instance.new("Part",workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,0)
                tip = Instance.new("Part",workspace)
                tip.CanCollide,tip.Position = false,base.Position
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                local c = Instance.new(kind,workspace)
                c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                local twist = if kind=="BallSocketConstraint" then "Twist" else ""
                local angular = if kind=="CylindricalConstraint" then "Angular" else ""
                c[twist.."LowerAngle"],c[twist.."UpperAngle"] = -100,100
                c[twist..angular.."LimitsEnabled"] = true
                c[angular.."Restitution"] = 1
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            lua.load("base.AssemblyAngularVelocity = Vector3.xAxis * (120*math.pi)").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,2,1./240.);
            lua.load("assert(tip.CFrame.UpVector == Vector3.yAxis)").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            lua.load(r#"
                -- Contacts at 100 and 300 degrees leave the load at
                -- 400 degrees with no spin, not at its original pose.
                local angle = math.deg(tip.CFrame:ToOrientation())
                assert(math.abs(angle-40)<.01, kind.." angle "..angle)
                assert(tip.AssemblyAngularVelocity.Magnitude < .001)
                assert(base.CFrame.UpVector == Vector3.yAxis)
            "#).exec().unwrap();
        }
    }
}

#[test]
fn rotating_support_rebounds_at_midframe_twist_limit() {
    for automatic in [false, true] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity = 0
            cases = {}
            for _,kind in {"HingeConstraint","CylindricalConstraint","BallSocketConstraint"} do
                for _,reverse in {false,true} do
                    for _,sign in {-1,1} do
                        local base = Instance.new("Part",workspace)
                        base.Anchored,base.CanCollide = true,false
                        base.Position = Vector3.new(0,50,#cases*10)
                        local tip = Instance.new("Part",workspace)
                        tip.CanCollide,tip.Position = false,base.Position
                        local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                        local c = Instance.new(kind,workspace)
                        c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                        local twist = if kind=="BallSocketConstraint" then "Twist" else ""
                        local angular = if kind=="CylindricalConstraint" then "Angular" else ""
                        c[twist.."LowerAngle"],c[twist.."UpperAngle"] = -5,5
                        c[twist..angular.."LimitsEnabled"] = true
                        c[angular.."Restitution"] = .5
                        table.insert(cases,{base,tip,sign,kind})
                    end
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity = Vector3.xAxis*math.rad(600*t[3]) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,2,1./240.);
            lua.load("for _,t in cases do assert(t[2].AssemblyAngularVelocity==Vector3.zero) end").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,sign,kind = unpack(t)
                local speed = math.deg(tip.AssemblyAngularVelocity.X)
                local angle = math.deg(tip.CFrame:ToOrientation())
                assert(math.abs(speed-900*sign)<.01, kind.." speed "..speed)
                assert(math.abs(angle-7.5*sign)<.01, kind.." angle "..angle)
                assert(base.CFrame.UpVector == Vector3.yAxis)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn moving_rails_and_rotary_stops_engage_after_idle_short_frames() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            local function pair(cls,reverse,slide,sign)
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=Vector3.new(0,50,#cases*10)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                local c=Instance.new(cls,workspace)
                c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                if slide then
                    c.LimitsEnabled,c.LowerLimit,c.UpperLimit=true,-1,1
                elseif cls=="TorsionSpringConstraint" then
                    c.Stiffness,c.Damping,c.LimitsEnabled,c.MaxAngle=0,0,true,10
                else
                    local twist=cls=="BallSocketConstraint"
                    local key=if twist then "Twist" else ""
                    c[key.."LowerAngle"],c[key.."UpperAngle"]=-10,10
                    c[if cls=="CylindricalConstraint" then "AngularLimitsEnabled" else key.."LimitsEnabled"]=true
                end
                table.insert(cases,{base,tip,if slide then "AssemblyLinearVelocity" else "AssemblyAngularVelocity",
                    Vector3.new(sign*(if slide then 30 else 5),0,0),cls})
            end
            for _,reverse in {false,true} do
                for _,sign in {-1,1} do
                    for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do pair(cls,reverse,true,sign) end
                    for _,cls in {"HingeConstraint","CylindricalConstraint","BallSocketConstraint","TorsionSpringConstraint"} do
                        pair(cls,reverse,false,sign)
                    end
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load("for _,t in cases do t[1][t[3]]=t[4] end").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load("for _,t in cases do assert(t[2][t[3]]==Vector3.zero,t[5]) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load(r#"
            local result={}
            for i,t in cases do
                local speed=t[2][t[3]]
                assert(speed:Dot(t[4])>0,t[5].." "..i.." "..tostring(speed))
                table.insert(result,speed)
            end
            return result
        "#).eval::<Vec<mlua::Vector>>().unwrap()
    };
    let expected = simulate(false);
    assert_eq!(simulate(true), expected);
}

#[test]
fn vertical_rail_impact_uses_each_endpoints_gravity_state() {
    run(r#"
        workspace.Gravity=60
        local q,b=body(0)
        a.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        b.CFrame=a.CFrame
        local model=Instance.new("Model",workspace)
        q.Name="HumanoidRootPart"
        q.Parent=model
        model.PrimaryPart=q
        local hum=Instance.new("Humanoid",model)
        hum:ChangeState(Enum.HumanoidStateType.Flying)
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.75
            j.LowerLimit,j.UpperLimit=0,5
            for _,fixed in {true,false} do
                p.Anchored=fixed
                for _,rev in {false,true} do
                    local lower,upper=if fixed then a else b,if fixed then b else a
                    j.Attachment0,j.Attachment1=if rev then upper else lower,if rev then lower else upper
                    j.LowerLimit,j.UpperLimit=if rev then -5 else 0,if rev then 0 else 5
                    p.CFrame=CFrame.new(0,50,0)
                    q.CFrame=p.CFrame
                    p.AssemblyLinearVelocity=if fixed then Vector3.zero else v(0,-8,0)
                    q.AssemblyLinearVelocity=if fixed then v(0,-8,0) else Vector3.zero
                    step()
                    assert(hum:GetState()==Enum.HumanoidStateType.Flying)
                    local relative=upper.Parent.AssemblyLinearVelocity-lower.Parent.AssemblyLinearVelocity
                    near(relative,v(0,6,0),cls.." rebound")
                    if not fixed then
                        near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity,v(0,-9,0),"momentum")
                        q.CFrame=p.CFrame
                        p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
                        j.ActuatorType=Enum.ActuatorType.Motor
                        j.MotorMaxAcceleration,j.MotorMaxForce=1000,480
                        j.Velocity=if rev then -10 else 10
                        step()
                        near(p.AssemblyLinearVelocity,Vector3.zero,"weight balanced")
                        near(q.AssemblyLinearVelocity,v(0,-1,0),"motor reaction")
                        j.ActuatorType=Enum.ActuatorType.None
                    end
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn vertical_rail_drive_must_overcome_weight_to_leave_stop() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        a.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        b.CFrame=a.CFrame
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.75
            j.LowerLimit,j.UpperLimit=0,5
            j.MotorMaxAcceleration,j.Speed=1000,10
            for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                j.ActuatorType=mode
                for _,rev in {false,true} do
                    j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                    local sign=if rev then -1 else 1
                    j.LowerLimit,j.UpperLimit=math.min(0,5*sign),math.max(0,5*sign)
                    j.Velocity,j.TargetPosition=10*sign,4*sign
                    q.Position=p.Position
                    q.AssemblyLinearVelocity=Vector3.zero
                    j.MotorMaxForce,j.ServoMaxForce=240,240
                    step()
                    near(q.AssemblyLinearVelocity,Vector3.zero,"underpowered")
                    j.MotorMaxForce,j.ServoMaxForce=960,960
                    step()
                    near(q.AssemblyLinearVelocity,v(0,1,0),cls.." lift")
                    near(q.Position,p.Position+v(0,1/60,0),"lift travel")
                    q.CFrame=p.CFrame
                    q.AssemblyLinearVelocity=v(0,-8,0)
                    step()
                    near(q.AssemblyLinearVelocity,v(0,6,0),cls.." impact before drive")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn offset_rails_sleep_at_vertical_stops_and_release_in_both_orders() {
    for class in ["PrismaticConstraint","CylindricalConstraint"] {
        for reverse in [false,true] {
            let (lua,ctx,sched) = tests::setup_world(Vec::new());
            lua.globals().set("kind",class).unwrap();
            lua.globals().set("reverse",reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 60
                local base = Instance.new("Part",workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,0)
                tip = Instance.new("Part",workspace)
                tip.CanCollide = false
                tip.Position = Vector3.new(2,47,0)
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                a.Axis,b.Axis = Vector3.yAxis,Vector3.yAxis
                b.Position = Vector3.new(-2,0,0)
                rail = Instance.new(kind,workspace)
                rail.LimitsEnabled,rail.LowerLimit,rail.UpperLimit = true,-3,3
                rail.Attachment0,rail.Attachment1 = if reverse then b else a,if reverse then a else b
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,10,1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
            lua.load("assert((tip.Position-Vector3.new(2,47,0)).Magnitude < 1e-5)").exec().unwrap();
            assert_eq!(before,state.borrow().runs,"{class} kept stepping, reverse={reverse}");
            lua.load("rail.LimitsEnabled=false").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
            lua.load("assert(tip.Position.Y < 47 and tip.AssemblyLinearVelocity.Y < 0)").exec().unwrap();
        }
    }
}

#[test]
fn resting_rail_supports_gravity_without_repeated_restitution() {
    run(r#"
        workspace.Gravity=196.2
        p.Anchored=true
        local q,b=body(0)
        a.CFrame=CFrame.Angles(0,0,math.pi/2)
        b.CFrame=a.CFrame
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.75
            j.LowerLimit,j.UpperLimit=-2,2
            for _,rev in {false,true} do
                j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                q.Position=p.Position-v(0,2,0)
                q.AssemblyLinearVelocity=Vector3.zero
                for i=1,10 do
                    step()
                    near(q.Position,p.Position-v(0,2,0),"resting position")
                    near(q.AssemblyLinearVelocity,Vector3.zero,"resting speed")
                end
                near(j:GetDebugAppliedForce(if rev then 0 else 1),v(0,q.AssemblyMass*workspace.Gravity,0),"support")
                q.AssemblyLinearVelocity=v(0,12,0)
                step()
                near(q.AssemblyLinearVelocity,v(0,12-workspace.Gravity/60,0),"release")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn flying_rail_sweep_reaches_floor_on_return_leg() {
    run(r#"
        workspace.Gravity=14400
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local model=Instance.new("Model",workspace)
        q.Name="HumanoidRootPart"
        q.Parent=model
        model.PrimaryPart=q
        local hum=Instance.new("Humanoid",model)
        hum:ChangeState(Enum.HumanoidStateType.Flying)
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(4,.25,4)
        floor.Position=p.Position-v(0,1.5,0)
        floor.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
        a.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        b.CFrame=a.CFrame
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,1
            j.LowerLimit,j.UpperLimit=-5,1
            j.Attachment0,j.Attachment1=a,b
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(0,240,0)
            step()
            near(q.Position,p.Position-v(0,1.25,0),cls.." floor contact")
            near(q.AssemblyLinearVelocity,Vector3.zero,cls.." inelastic floor")
            j:Destroy()
        end
    "#);
}

#[test]
fn braking_rail_reaches_stop_before_motor_or_servo_can_halt_it() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(.5,.5,.5)
        q.CanCollide=true
        local post=body(0)
        post.Anchored,post.CanCollide=true,true
        post.Size=v(.5,4,4)
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.Attachment0,j.Attachment1=a,b
            j.LimitsEnabled,j.Restitution=true,0
            j.LowerLimit,j.UpperLimit=-.75,.75
            j.MotorMaxForce,j.ServoMaxForce=1e6,14400*q.AssemblyMass
            j.MotorMaxAcceleration=14400
            j.Speed,j.Velocity=0,0
            for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                j.ActuatorType=mode
                for _,sign in {-1,1} do
                    post.Position=p.Position+v(1.5*sign,0,0)
                    q.CFrame=p.CFrame
                    q.AssemblyLinearVelocity=v(240*sign,0,0)
                    step()
                    near(q.Position,p.Position+v(.75*sign,0,0),cls.." braking distance")
                    near(q.AssemblyLinearVelocity,Vector3.zero,"braking speed")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn upward_slider_catches_upper_stop_before_gravity_reverses_motion() {
    run(r#"
        p.Anchored=true
        workspace.Gravity=14400
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local ceiling=body(0)
        ceiling.Size=v(4,.25,4)
        ceiling.Anchored,ceiling.CanCollide=true,true
        ceiling.Position=p.Position+v(0,1.5,0)
        a.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        b.CFrame=a.CFrame
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,0
            for _,rev in {false,true} do
                j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                j.LowerLimit,j.UpperLimit=if rev then -.75 else -8,if rev then 8 else .75
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(0,240,0)
                step()
                -- At 1/240 the solver moves 180/240 studs and arrests
                -- the launch. Gravity then acts for the remaining 1/80.
                near(q.Position,p.Position-v(0,1.5,0),cls.." return position")
                near(q.AssemblyLinearVelocity,v(0,-180,0),cls.." return speed")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn gravity_driven_slider_stops_before_floor_in_both_orders() {
    run(r#"
        p.Anchored=true
        workspace.Gravity=7200
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local floor=body(0)
        floor.Size=v(4,.25,4)
        floor.CanCollide=true
        floor.Anchored=true
        floor.Position=p.Position-v(0,1.4,0)
        floor.CustomPhysicalProperties=PhysicalProperties.new(1,0,1,1,100)
        a.CFrame=CFrame.Angles(0,0,math.pi/2)
        b.CFrame=a.CFrame
        for _,class in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(class,workspace)
            j.LimitsEnabled,j.Restitution=true,0
            j.LowerLimit,j.UpperLimit=-1,1
            for _,rev in {false,true} do
                j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                q.Position=p.Position
                q.AssemblyLinearVelocity=Vector3.zero
                step()
                near(q.Position,p.Position-v(0,1,0),"gravity stop")
                near(q.AssemblyLinearVelocity,Vector3.zero,"unreachable floor")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn powered_slider_cannot_push_a_post_outside_its_travel() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local post=body(0)
        post.Size=v(.25,4,.25)
        post.CanCollide=true
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.Attachment0,j.Attachment1=a,b
            j.LimitsEnabled,j.Restitution=true,0
            j.LowerLimit,j.UpperLimit=-2,2
            j.MotorMaxForce,j.ServoMaxForce=1e7,1e7
            j.MotorMaxAcceleration,j.Speed=1e6,120
            for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                j.ActuatorType=mode
                for _,sign in {-1,1} do
                    j.MotorMaxAcceleration=if sign<0 then 6000 else 1e6
                    j.Velocity,j.TargetPosition=120*sign,8*sign
                    q.Position=p.Position+v(sign,0,0)
                    q.AssemblyLinearVelocity=Vector3.zero
                    post.Position=p.Position+v(2.4*sign,0,0)
                    post.AssemblyLinearVelocity=Vector3.zero
                    step()
                    near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
                    near(q.Position,p.Position+v(2*sign,0,0),"powered travel")
                    near(q.AssemblyLinearVelocity,Vector3.zero,"at stop")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn rail_turnaround_hits_a_body_falling_into_the_sweep() {
    run(r#"
        workspace.Gravity=14400
        p.Anchored=true
        local q,b=body(0)
        local falling=body(0)
        q.Size,falling.Size=v(.25,.25,.25),v(.25,.25,.25)
        q.CanCollide,falling.CanCollide=true,true
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.Attachment0,j.Attachment1=a,b
            j.LimitsEnabled,j.Restitution=true,1
            j.LowerLimit,j.UpperLimit=-1,1
            for _,sign in {-1,1} do
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(120*sign,0,0)
                falling.CFrame=p.CFrame+v(sign,1.2,0)
                falling.AssemblyLinearVelocity=Vector3.zero
                step()
                assert(falling.AssemblyLinearVelocity.Y>-239,cls.." missed contact: "..falling.AssemblyLinearVelocity.Y)
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn rail_reversal_sweeps_velocity_driven_crossings() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        q.Size,q.CanCollide=Vector3.one*.25,true
        for _,mode in {"legacy","vector","line","plane","reference","rocket","homing"} do
            local target,att=body(0)
            target.Size,target.CanCollide=Vector3.one*.25,true
            target.Position=v(1,51.2,0)
            local rocket=mode=="rocket" or mode=="homing"
            local drive=Instance.new(if rocket then "RocketPropulsion" elseif mode=="legacy" then "BodyVelocity" else "LinearVelocity",target)
            if rocket then
                drive.CartoonFactor,drive.ThrustD=0,0
                drive.MaxSpeed,drive.MaxThrust=120,1e6
                drive.TargetOffset=v(1,-50,0)
                if mode=="homing" then
                    drive.Target=p
                end
                drive:Fire()
            elseif mode=="legacy" then
                drive.MaxForce=v(0,1e6,0)
                drive.P=1e6
                drive.Velocity=v(0,-120,0)
            else
                drive.Attachment0=att
                drive.RelativeTo=Enum.ActuatorRelativeTo.World
                drive.ForceLimitsEnabled=false
                if mode=="line" then
                    drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                    drive.LineDirection=Vector3.yAxis
                    drive.LineVelocity=-120
                elseif mode=="plane" then
                    drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Plane
                    drive.PrimaryTangentAxis=Vector3.xAxis
                    drive.SecondaryTangentAxis=Vector3.yAxis
                    drive.PlaneVelocity=Vector2.new(0,-120)
                else
                    drive.VectorVelocity=v(0,-120,0)
                    if mode=="reference" then
                        drive.Attachment1=a
                        drive.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
                    end
                end
            end
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            step()
            assert(target.Position.Y>49.21,mode.." missed crossing "..target.Position.Y)
            -- A later crossing at x=1.5 is beyond the stop. An
            -- unconstrained outward sweep would hit it at 1/80 s.
            target.CFrame=p.CFrame+v(1.5,1.5,0)
            if rocket then drive.TargetOffset=v(1.5,-50,0) end
            target.AssemblyLinearVelocity=Vector3.zero
            target.AssemblyAngularVelocity=Vector3.zero
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            q.AssemblyAngularVelocity=Vector3.zero
            step()
            near(target.Position,p.Position+v(1.5,-.5,0),mode.." unreachable target")
            near(q.Position,p.Position,mode.." rebound travel")
            target:Destroy()
        end
    "#)
}

#[test]
fn rail_reversal_excludes_position_drives_beyond_stop() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        q.Size,q.CanCollide=Vector3.one*.25,true
        for _,mode in {"AlignPosition","BodyPosition","reaction"} do
            local target,att=body(1.5)
            target.Size,target.CanCollide=Vector3.one*.25,true
            target.Position=v(1.5,51.5,0)
            local other,ref=body(1.5)
            other.Size=target.Size
            other.Position=target.Position-v(0,120,0)
            local drive=Instance.new(if mode=="reaction" then "AlignPosition" else mode,target)
            drive.Position=target.Position-v(0,120,0)
            if mode=="reaction" then
                drive.Attachment0,drive.Attachment1=ref,att
                drive.ReactionForceEnabled=true
                drive.MaxVelocity=240
                drive.MaxForce=1e6
            elseif mode=="AlignPosition" then
                drive.Attachment0=att
                drive.Mode=Enum.PositionAlignmentMode.OneAttachment
                drive.MaxVelocity=120
                drive.MaxForce=1e6
            else
                drive.MaxForce=v(0,1e6,0)
                drive.P,drive.D=10000,10000
            end
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            q.AssemblyAngularVelocity=Vector3.zero
            step()
            assert(target.Position.Y<49.6,mode.." did not cross rail")
            assert(math.abs(target.Position.X-1.5)<.001,mode.." phantom hit "..target.Position.X)
            near(q.Position,p.Position,mode.." rebound travel")
            other:Destroy()
            target:Destroy()
        end
    "#)
}

#[test]
fn rail_turnaround_hits_a_body_accelerating_into_the_sweep() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local falling,att=body(0)
        q.Size,falling.Size=Vector3.one*.25,Vector3.one*.25
        q.CanCollide,falling.CanCollide=true,true
        for _,kind in {"BodyForce","VectorForce","BodyThrust"} do
            local force=Instance.new(kind,falling)
            if kind=="VectorForce" then
                force.Attachment0=att
                force.RelativeTo=Enum.ActuatorRelativeTo.World
                force.ApplyAtCenterOfMass=true
            end
            force.Force=v(0,-14400,0)*falling.AssemblyMass
            for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
                local j=Instance.new(cls,workspace)
                j.Attachment0,j.Attachment1=a,b
                j.LimitsEnabled,j.Restitution=true,1
                j.LowerLimit,j.UpperLimit=-1,1
                for _,sign in {-1,1} do
                    q.CFrame=p.CFrame
                    q.AssemblyLinearVelocity=v(120*sign,0,0)
                    falling.CFrame=p.CFrame+v(sign,1.2,0)
                    falling.AssemblyLinearVelocity=Vector3.zero
                    falling.AssemblyAngularVelocity=Vector3.zero
                    step()
                    assert(falling.AssemblyLinearVelocity.Y>-239,kind.." "..cls.." missed contact")
                end
                j:Destroy()
            end
            force:Destroy()
        end
    "#)
}

#[test]
fn rail_turnaround_detects_offset_angular_drives() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local rail=Instance.new("PrismaticConstraint",workspace)
        rail.Attachment0,rail.Attachment1=a,b
        rail.LimitsEnabled,rail.Restitution=true,1
        rail.LowerLimit,rail.UpperLimit=-1,1
        q.Size,q.CanCollide=Vector3.one*.25,true
        local anchor,ref=body(1)
        -- The swinging body crosses the rail's extended path beyond its
        -- stop. Neither body should receive a spurious collision impulse.
        anchor.Size=Vector3.one*12
        local target,att=body(1)
        target.Size,target.CanCollide=Vector3.one*.25,true
        att.Position=v(0,0,-10)
        for _,class in {"HingeConstraint","CylindricalConstraint"} do
            local drive=Instance.new(class,workspace)
            if class=="HingeConstraint" then
                drive.ActuatorType=Enum.ActuatorType.Motor
            else
                drive.AngularActuatorType=Enum.ActuatorType.Motor
            end
            drive.MotorMaxTorque=1e6
            for _,fixed in {true,false} do
              for _,reverse in {false,true} do
                anchor.Anchored=fixed
                anchor.CFrame=CFrame.new(1.5,51.5,-10)
                anchor.AssemblyLinearVelocity=Vector3.zero
                anchor.AssemblyAngularVelocity=Vector3.zero
                drive.Attachment0,drive.Attachment1=if reverse then att else ref,if reverse then ref else att
                drive.AngularVelocity=if reverse then -12 else 12
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(120,0,0)
                q.AssemblyAngularVelocity=Vector3.zero
                target.CFrame=p.CFrame+v(1.5,1.5,0)
                target.AssemblyLinearVelocity=Vector3.zero
                target.AssemblyAngularVelocity=Vector3.zero
                step()
                local label=class.." reversed="..tostring(reverse).." fixed="..tostring(fixed)
                near(q.Position,p.Position,label)
                near(target.Position,anchor.Position+v(0,-10*math.sin(.2),10*math.cos(.2)),label)
                if not fixed then
                    near(anchor.AssemblyLinearVelocity*anchor:GetMass()+target.AssemblyLinearVelocity*target:GetMass(),Vector3.zero,label)
                end
              end
            end
            drive:Destroy()
        end
    "#)
}

#[test]
fn rail_reversal_bounds_winches_and_animation_reactions() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local rail=Instance.new("PrismaticConstraint",workspace)
        rail.Attachment0,rail.Attachment1=a,b
        rail.LimitsEnabled,rail.Restitution=true,1
        rail.LowerLimit,rail.UpperLimit=-1,1
        q.Size,q.CanCollide=Vector3.one*.25,true
        local anchor,ref=body(1.5)
        anchor.Position,anchor.Anchored=v(1.5,20,0),true
        local target,att=body(1.5)
        target.Size,target.CanCollide=Vector3.one*.25,true
        for _,class in {"RopeConstraint","AnimationConstraint"} do
            -- Exercise the direct scan for the rope and the moving-path
            -- index for animation. Keep the extra parts out of the sweep.
            if class=="AnimationConstraint" then
                for i=1,35 do
                    local extra=body(50+i*5)
                    extra.CanCollide=true
                    extra.AssemblyLinearVelocity=v(0,0,1)
                end
            end
            local drive=Instance.new(class,workspace)
            local force=target:GetMass()*14400
            if class=="RopeConstraint" then
                drive.Length,drive.WinchTarget,drive.WinchEnabled=50,1,true
                drive.WinchForce,drive.WinchSpeed=force,500
            else
                drive.IsKinematic,drive.MaxForce,drive.MaxTorque=false,force,0
            end
            for _,reverse in {false,true} do
                drive.Attachment0,drive.Attachment1=if reverse then att else ref,if reverse then ref else att
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(120,0,0)
                q.AssemblyAngularVelocity=Vector3.zero
                target.CFrame=p.CFrame+v(1.5,1.5,0)
                target.AssemblyLinearVelocity=Vector3.zero
                target.AssemblyAngularVelocity=Vector3.zero
                step()
                -- The target crosses the extended rail after the reversal.
                -- A single unsplit outward sweep would incorrectly hit it.
                near(q.Position,p.Position,class.." reversed="..tostring(reverse))
                near(target.AssemblyLinearVelocity,v(0,-240,0),class)
                near(target.Position,p.Position+v(1.5,-1.5,0),class.." split travel")
                anchor.Position=v(1,20,0)
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(120,0,0)
                q.AssemblyAngularVelocity=Vector3.zero
                target.CFrame=p.CFrame+v(1,1.2,0)
                target.AssemblyLinearVelocity=Vector3.zero
                target.AssemblyAngularVelocity=Vector3.zero
                step()
                assert(target.AssemblyLinearVelocity.Y>-239,class.." missed turnaround")
                anchor.Position=v(1.5,20,0)
            end
            drive:Destroy()
        end
    "#)
}

#[test]
fn rail_reversal_avoids_a_motorized_crossing_beyond_the_stop() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        q.Size,q.CanCollide=Vector3.one*.25,true
        local anchor,ref=body(1.5)
        anchor.Anchored=true
        local target,att=body(1.5)
        target.Size,target.CanCollide=Vector3.one*.25,true
        ref.Axis,att.Axis=Vector3.yAxis,Vector3.yAxis
        ref.SecondaryAxis,att.SecondaryAxis=Vector3.zAxis,Vector3.zAxis
        for _,class in {"PrismaticConstraint","CylindricalConstraint"} do
            local drive=Instance.new(class,workspace)
            drive.MotorMaxForce,drive.MotorMaxAcceleration=1e6,1e6
            drive.ServoMaxForce,drive.Speed=1e6,120
            for _,reverse in {false,true} do
                drive.Attachment0,drive.Attachment1=if reverse then att else ref,if reverse then ref else att
                drive.Velocity=if reverse then 120 else -120
                drive.TargetPosition=drive.Velocity
                for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                    drive.ActuatorType=mode
                    q.CFrame=p.CFrame
                    q.AssemblyLinearVelocity=v(120,0,0)
                    q.AssemblyAngularVelocity=Vector3.zero
                    target.CFrame=p.CFrame+v(1.5,1.5,0)
                    target.AssemblyLinearVelocity=Vector3.zero
                    target.AssemblyAngularVelocity=Vector3.zero
                    step()
                    local label=class.." "..tostring(mode).." reversed="..tostring(reverse)
                    near(q.Position,p.Position,label.." rebound")
                    near(target.Position,p.Position+v(1.5,-.5,0),label.." crossing")
                end
            end
            drive:Destroy()
        end
    "#)
}

#[test]
fn rail_turnaround_hits_a_body_pulled_by_a_constraint() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local falling,att=body(1)
        local anchor,ref=body(1)
        anchor.Anchored=true
        anchor.Position=v(1,10,0)
        q.Size,falling.Size=Vector3.one*.25,Vector3.one*.25
        q.CanCollide,falling.CanCollide=true,true
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        for _,mode in {"line","reaction","inverse","spring"} do
            local pull=Instance.new(if mode=="spring" then "SpringConstraint" else "LineForce",workspace)
            pull.Attachment0,pull.Attachment1=att,ref
            local force=14400*falling.AssemblyMass
            if mode=="spring" then
                pull.Stiffness,pull.Damping,pull.FreeLength=1e4,0,0
                pull.MaxForce=force
            elseif mode=="inverse" then
                pull.InverseSquareLaw,pull.MaxForce=true,force
                pull.Magnitude=force*2500
            else
                pull.Magnitude=force
                if mode=="reaction" then
                    pull.Attachment0,pull.Attachment1=ref,att
                    pull.ReactionForceEnabled=true
                    pull.ApplyAtCenterOfMass=true
                end
            end
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            q.AssemblyAngularVelocity=Vector3.zero
            falling.CFrame=p.CFrame+v(1,1.2,0)
            falling.AssemblyLinearVelocity=Vector3.zero
            falling.AssemblyAngularVelocity=Vector3.zero
            step()
            local vy=falling.AssemblyLinearVelocity.Y
            assert(vy>-239 and vy<0,mode.." crossing speed "..vy)
            pull:Destroy()
        end
    "#)
}

#[test]
fn extra_rail_impacts_preserve_isolated_world_force_travel() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size,q.CanCollide=Vector3.one*.25,true
        local post=body(1.4)
        post.Size,post.CanCollide=v(.25,4,.25),true
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        for _,gravity in {0,144} do
            workspace.Gravity=gravity
            for _,hz in {60,15} do
                q.CFrame=p.CFrame
                q.AssemblyLinearVelocity=v(120,0,0)
                local free,att=body(100)
                free.CanCollide=true
                local force=Instance.new("VectorForce",free)
                force.Attachment0=att
                force.ApplyAtCenterOfMass=true
                force.RelativeTo=Enum.ActuatorRelativeTo.World
                force.Force=v(144,72,0)*free.AssemblyMass
                local legacy=Instance.new("BodyForce",free)
                legacy.Force=v(0,0,-90)*free.AssemblyMass
                workspace:StepPhysics(1/hz)
                local accel=v(144,72-gravity,-90)
                local n=60/hz
                near(free.Position,v(100,50,0)+accel*((n+1)/(2*n*hz*hz)),"constant force travel")
                near(free.AssemblyLinearVelocity,accel/hz,"constant force speed")
                near(force:GetDebugAppliedForce(0),force.Force,"force reading")
                free:Destroy()
            end
        end
    "#)
}

#[test]
fn nearby_rail_turnarounds_preserve_unrelated_freefall_clock() {
    run(r#"
        workspace.Gravity=144
        workspace.Terrain:FillBlock(CFrame.new(200,50,0),v(16,16,16),Enum.Material.Water)
        p.Anchored=true
        local q,b=body(0)
        q.Size,q.CanCollide=Vector3.one*.25,true
        local post=body(1.4)
        post.Size,post.CanCollide=v(.25,4,.25),true
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-1,1
        for _,hz in {60,15} do
            q.CFrame=p.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            local free=body(100)
            free.CanCollide=true
            free.AssemblyLinearVelocity=v(6,3,0)
            local buoy=body(200)
            buoy.CustomPhysicalProperties=PhysicalProperties.new(.5,0,0)
            local neutral=body(204)
            workspace:StepPhysics(1/hz)
            local steps=60/hz
            local drop=144*steps*(steps+1)/(2*60*60)
            near(free.Position,v(100+6/hz,50+3/hz-drop,0),"unrelated fall "..hz)
            near(free.AssemblyLinearVelocity,v(6,3-144/hz,0),"gravity speed")
            assert(buoy.AssemblyLinearVelocity.Y>0,"lost buoyancy")
            near(neutral.Position,v(204,50,0),"neutral buoyancy position")
            near(neutral.AssemblyLinearVelocity,Vector3.zero,"neutral buoyancy speed")
            neutral:Destroy()
            buoy:Destroy()
            free:Destroy()
        end
    "#)
}

#[test]
fn isolated_rail_rebounds_do_not_substep_distant_bodies() {
    run(r#"
        workspace.Gravity=72
        p.Anchored=true
        local q,b=body(0)
        q.CanCollide=true
        local falling=body(100)
        falling.CanCollide=true
        local j=Instance.new("PrismaticConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,1
        j.LowerLimit,j.UpperLimit=-.25,.25
        q.AssemblyLinearVelocity=v(120,0,0)
        step()
        near(falling.Position,v(100,50-72/3600,0),"distant body")
        near(q.Position,p.Position,"four rebounds")
        near(q.AssemblyLinearVelocity,v(120,0,0))
    "#);
}

#[test]
fn translating_stop_launches_a_stationary_slider_into_a_post() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size,q.Shape,q.CanCollide=Vector3.one*.25,Enum.PartType.Ball,true
        local post=body(0)
        post.Size,post.CanCollide=Vector3.one*.25,true
        for _,kind in {"PrismaticConstraint","CylindricalConstraint"} do
            local joint=Instance.new(kind,workspace)
            joint.Attachment0,joint.Attachment1=a,b
            joint.LimitsEnabled,joint.Restitution=true,.5
            joint.LowerLimit,joint.UpperLimit=-3,3
            for _,sign in {-1,1} do
                q.Position,q.AssemblyLinearVelocity=p.Position+v(2*sign,0,0),Vector3.zero
                post.Position,post.AssemblyLinearVelocity=p.Position+v(sign,0,0),Vector3.zero
                p.AssemblyLinearVelocity=v(-120*sign,0,0)
                step()
                assert(post.AssemblyLinearVelocity.X*sign < -1,kind.." missed post")
                assert((q.Position.X-post.Position.X)*sign > .24,kind.." crossed post")
            end
            joint:Destroy()
        end
    "#);
}

#[test]
fn simultaneous_slider_stops_do_not_hide_later_turnarounds() {
    run(r#"
      for _,mode in {"shared","staggered","reachable"} do
        local cases={}
        for i=1,48 do
            local base,a=body(0)
            base.Anchored=true
            base.Position=v(0,50,10*i)
            local q,b=body(0)
            q.Size=v(.25,.25,.25)
            q.Shape=Enum.PartType.Ball
            q.CanCollide=true
            q.Position=base.Position
            q.AssemblyLinearVelocity=v(120,0,0)
            local post=body(0)
            post.Size=v(.25,4,.25)
            post.CanCollide=true
            local limit=if i<=24 then .5 else 1.5
            if mode~="shared" then limit+=i/256 end
            post.Position=base.Position+v(limit+(if mode=="reachable" then .2 else .4),0,0)
            local j=Instance.new(if i%2==0 then "PrismaticConstraint" else "CylindricalConstraint",workspace)
            j.Attachment0,j.Attachment1=a,b
            j.LimitsEnabled,j.Restitution=true,1
            j.LowerLimit,j.UpperLimit=-3,limit
            table.insert(cases,{base,q,post,limit,j})
        end
        step()
        for i,t in cases do
            local base,q,post,limit=unpack(t)
            if mode=="reachable" then
                assert(post.AssemblyLinearVelocity.X>0,"missed post "..i)
            else
                near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post "..i)
                near(q.Position,base.Position+v(2*limit-2,0,0),"travel "..i)
                near(q.AssemblyLinearVelocity,v(-120,0,0),"outgoing "..i)
            end
            t[5]:Destroy()
            base:Destroy()
            q:Destroy()
            post:Destroy()
        end
      end
    "#)
}

#[test]
fn slider_sweep_respects_stops_before_transferring_momentum() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.Shape=Enum.PartType.Ball
        q.CanCollide=true
        local post=body(0)
        post.Size=v(.25,4,.25)
        post.CanCollide=true
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.Attachment0,j.Attachment1=a,b
            j.LimitsEnabled=true
            j.LowerLimit,j.UpperLimit=-2,2
            for _,sign in {-1,1} do
                for _,start in {1,2} do
                    for _,e in {0,.5} do
                        j.Restitution=e
                        q.Position=p.Position+v(start*sign,0,0)
                        q.AssemblyLinearVelocity=v(120*sign,0,0)
                        post.Position=p.Position+v(2.4*sign,0,0)
                        post.AssemblyLinearVelocity=Vector3.zero
                        step()
                        near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
                        near(q.Position,p.Position+v((2-start*e)*sign,0,0),"travel")
                        near(q.AssemblyLinearVelocity,v(-120*e*sign,0,0),"outgoing")
                    end
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn offset_drawer_rebounds_along_fixed_rail_without_tipping() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(4,1,3)
        b.Position=v(1,-.5,1.5)
        local j=Instance.new("PrismaticConstraint",workspace)
        j.LimitsEnabled,j.Restitution=true,.5
        j.LowerLimit,j.UpperLimit=-2,2
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            for _,sign in {-1,1} do
                q.CFrame=p.CFrame*CFrame.new(1.75*sign,0,0)*b.CFrame:Inverse()
                q.AssemblyLinearVelocity=v(30*sign,0,0)
                step()
                near(b.WorldPosition,p.Position+v(1.875*sign,0,0),"rail")
                near(q.AssemblyLinearVelocity,v(-15*sign,0,0),"drawer speed")
                near(q.AssemblyAngularVelocity,Vector3.zero,"orientation lock")
            end
        end
    "#);
}

#[test]
fn hinge_motor_must_overcome_weight_to_leave_stop() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        b.Position=v(0,0,-2)
        q.Position=p.Position+v(0,0,2)
        local j=Instance.new("HingeConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,.75
        j.LowerAngle,j.UpperAngle=-90,0
        j.ActuatorType=Enum.ActuatorType.Motor
        j.AngularVelocity,j.MotorMaxAcceleration=-10,1e6
        -- Weight torque is 8 * 60 * 2 = 960.
        j.MotorMaxTorque=480
        step()
        near(q.AssemblyAngularVelocity,Vector3.zero,"weak motor")
        j.MotorMaxTorque=1920
        step()
        near(q.AssemblyAngularVelocity,v(-960/60/(16/3+32),0,0),"net torque")
    "#);
}

#[test]
fn offset_angular_stop_supports_weight_without_rebounding() {
    run(r#"
        workspace.Gravity=196.2
        p.Anchored=true
        local q,b=body(0)
        b.Position=v(0,0,-2)
        for _,cls in {"HingeConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            if cls=="HingeConstraint" then
                j.LimitsEnabled,j.Restitution=true,.75
            else
                j.AngularLimitsEnabled,j.AngularRestitution=true,.75
            end
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                j.LowerAngle,j.UpperAngle=if reverse then 0 else -90,if reverse then 90 else 0
                q.CFrame=p.CFrame*CFrame.new(0,0,2)
                q.AssemblyLinearVelocity,q.AssemblyAngularVelocity=Vector3.zero,Vector3.zero
                for _=1,10 do
                    step()
                    near(q.Position,p.Position+v(0,0,2),"resting arm")
                    near(q.AssemblyAngularVelocity,Vector3.zero,"resting spin")
                end
                near(j:GetDebugAppliedForce(if reverse then 0 else 1),v(0,q.AssemblyMass*workspace.Gravity,0),"weight")
                q.AssemblyAngularVelocity=v(-6,0,0)
                q.AssemblyLinearVelocity=v(0,12,0)
                step()
                assert(q.Position.Y>50.1,"failed to lift off")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn edge_hinge_rebounds_around_the_pin_with_tangential_velocity() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(6,.25,4)
        b.Position=v(0,0,-2)
        local j=Instance.new("HingeConstraint",workspace)
        j.LimitsEnabled,j.Restitution=true,.5
        j.LowerAngle,j.UpperAngle=-175,175
        for _,rev in {false,true} do
            j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
            for _,sign in {-1,1} do
                local function pose(angle)
                    return p.CFrame*CFrame.Angles(math.rad(angle*sign),0,0)*CFrame.new(0,0,2)
                end
                q.CFrame=pose(170)
                local spin=v(math.rad(1200*sign),0,0)
                q.AssemblyAngularVelocity=spin
                q.AssemblyLinearVelocity=spin:Cross(q.Position-p.Position)
                step()
                local target=pose(167.5)
                near(q.Position,target.Position,"door swing")
                near(b.WorldPosition,a.WorldPosition,"pin")
                near(q.AssemblyAngularVelocity,spin*-.5,"rebound")
                near(q.AssemblyLinearVelocity,(spin*-.5):Cross(target.Position-p.Position),"tangent")
            end
        end
    "#);
}

#[test]
fn rotating_socket_support_catches_planar_swing_before_wrap() {
    for automatic in [false,true] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity = 0
            cases = {}
            for _,kind in {"BallSocketConstraint","UniversalConstraint"} do
                for _,reverse in {false,true} do
                    for _,sign in {-1,1} do
                        for _,travel in {10,24,360} do
                            local limit = if travel==360 then 7 else 5
                            local base = Instance.new("Part",workspace)
                            base.Anchored,base.CanCollide = true,false
                            base.Position = Vector3.new(0,50,#cases*10)
                            local tip = Instance.new("Part",workspace)
                            tip.CanCollide,tip.Position = false,base.Position
                            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                            local c = Instance.new(kind,workspace)
                            if kind == "UniversalConstraint" then
                                b.CFrame = CFrame.Angles(math.pi/2,0,0)
                                c.MaxAngle = limit
                            else
                                c.UpperAngle = limit
                            end
                            c.LimitsEnabled,c.Restitution = true,if travel==10 then .5 else 1
                            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                            table.insert(cases,{base,tip,sign,travel,kind})
                        end
                    end
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity = Vector3.yAxis*math.rad(t[3]*t[4]*60) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,sign,travel,kind = unpack(t)
                -- A full turn with seven-degree stops leaves four
                -- degrees of residual rotation after 26 reflections.
                local angle = if travel==10 then 7.5 elseif travel==24 then 20 else 364
                local speed = if travel==10 then 900 else 0
                local expected = CFrame.Angles(0,math.rad(sign*angle),0).RightVector
                assert((tip.CFrame.RightVector-expected).Magnitude<.001,kind.." travel "..travel.." "..tostring(tip.CFrame.RightVector))
                assert(math.abs(math.deg(tip.AssemblyAngularVelocity.Y)-sign*speed)<.01,kind.." speed "..tip.AssemblyAngularVelocity.Y)
                assert(base.CFrame.RightVector == Vector3.xAxis)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn socket_swing_keeps_residual_angle_through_multiple_cone_hits() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        for _,cls in {"BallSocketConstraint","UniversalConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled=true
            if cls=="UniversalConstraint" then
                j.MaxAngle=5
                b.CFrame=CFrame.Angles(math.pi/2,0,0)
            else
                j.UpperAngle=5
            end
            for _,rev in {false,true} do
                j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                for _,sign in {-1,1} do
                    for _,case in {{0,8,.5,3.5,-4},{4,24,1,2,-24},{-4,12,.5,3.5,-6}} do
                        local start,travel,e,finish,rate=unpack(case)
                        j.Restitution=e
                        q.CFrame=p.CFrame*CFrame.Angles(0,math.rad(start*sign),0)
                        q.AssemblyAngularVelocity=v(0,math.rad(travel*sign)*60,0)
                        step()
                        near(b.WorldAxis,(p.CFrame*CFrame.Angles(0,math.rad(finish*sign),0)).RightVector,cls)
                        near(q.AssemblyAngularVelocity,v(0,math.rad(rate*sign)*60,0),"swing speed")
                    end
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn antiparallel_socket_cones_preserve_inward_motion_in_either_order() {
    run(r#"
        p.Anchored=true
        for _,class in ipairs({"BallSocketConstraint","UniversalConstraint"}) do
            for _,reverse in ipairs({false,true}) do
                local q,b=body(0)
                b.CFrame=CFrame.new(0,0,0,-1,0,0,0,0,1,0,1,0)
                local joint=Instance.new(class,workspace)
                joint.Attachment0,joint.Attachment1=reverse and b or a,reverse and a or b
                if class=="UniversalConstraint" then joint.MaxAngle=140 else joint.UpperAngle=140 end
                joint.LimitsEnabled,joint.Restitution=true,1
                q.AssemblyAngularVelocity=v(0,1,0)
                step()
                near(q.AssemblyAngularVelocity,v(0,1,0),class.." inward swing")
                assert(b.WorldAxis.Z>0.6,class.." wrong correction direction")
                joint:Destroy()
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn socket_twist_stop_preserves_tilt_and_rebounds_before_wrap() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("BallSocketConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.UpperAngle=true,60
        j.TwistLimitsEnabled,j.Restitution=true,.5
        j.TwistLowerAngle,j.TwistUpperAngle=-175,175
        for _,tilt in {0,35} do
            local frame=p.CFrame*CFrame.Angles(0,0,math.rad(tilt))
            for _,sign in {-1,1} do
                q.CFrame=frame*CFrame.Angles(math.rad(170*sign),0,0)
                q.AssemblyAngularVelocity=frame.RightVector*math.rad(1200*sign)
                step()
                near(q.CFrame.RightVector,frame.RightVector,"tilt")
                near(q.CFrame.UpVector,(frame*CFrame.Angles(math.rad(167.5*sign),0,0)).UpVector,"twist")
                near(q.AssemblyAngularVelocity,frame.RightVector*math.rad(-600*sign),"speed")
            end
        end
    "#);
}

#[test]
fn inclined_cylinder_rebounds_in_slide_and_twist_in_one_step() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("CylindricalConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.Restitution=true,.5
        j.LowerLimit,j.UpperLimit=-2,2
        j.AngularLimitsEnabled,j.AngularRestitution=true,.5
        j.LowerAngle,j.UpperAngle=-175,175
        for _,incline in {90,37} do
            j.InclinationAngle=incline
            local frame=p.CFrame*CFrame.Angles(0,0,math.rad(incline))
            for _,sign in {-1,1} do
                q.CFrame=frame*CFrame.Angles(math.rad(170*sign),0,0)+v(1.75*sign,0,0)
                q.AssemblyAngularVelocity=frame.RightVector*(math.rad(20*sign)*60)
                q.AssemblyLinearVelocity=v(30*sign,0,0)
                step()
                near(q.CFrame.UpVector,(frame*CFrame.Angles(math.rad(167.5*sign),0,0)).UpVector,"twist travel")
                near(q.AssemblyAngularVelocity,frame.RightVector*math.rad(-600*sign),"twist speed")
                near(q.Position,p.Position+v(1.875*sign,0,0),"slide travel")
                near(q.AssemblyLinearVelocity,v(-15*sign,0,0),"slide speed")
            end
        end
    "#);
}

#[test]
fn angular_stops_rebound_before_wrapping_and_keep_remaining_rotation() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        for _,cls in {"HingeConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            if cls=="HingeConstraint" then
                j.LimitsEnabled,j.Restitution=true,.5
            else
                j.AngularLimitsEnabled,j.AngularRestitution=true,.5
            end
            j.LowerAngle,j.UpperAngle=-175,175
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,sign in {-1,1} do
                    q.CFrame=p.CFrame*CFrame.Angles(math.rad(170*sign),0,0)
                    q.AssemblyAngularVelocity=v(math.rad(20*sign)*60,0,0)
                    step()
                    near(q.CFrame.UpVector,(p.CFrame*CFrame.Angles(math.rad(167.5*sign),0,0)).UpVector,"wrapped stop")
                    near(q.AssemblyAngularVelocity,v(math.rad(-10*sign)*60,0,0),"twist")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn spinning_cylinder_keeps_axial_rebound_travel() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("CylindricalConstraint",workspace)
        j.LimitsEnabled,j.Restitution=true,.5
        j.LowerLimit,j.UpperLimit=-2,2
        local frame=CFrame.new(0,50,0)*CFrame.Angles(.3,-.7,.4)
        local axis=frame.RightVector
        p.CFrame=frame
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            q.CFrame=frame*CFrame.new(1.75,0,0)
            q.AssemblyLinearVelocity=axis*120
            q.AssemblyAngularVelocity=axis*12
            workspace:StepPhysics(1/240)
            near(q.Position,p.Position+axis*1.875,"slide after impact")
            near(q.AssemblyLinearVelocity,axis*-60,"rebound")
            near(q.AssemblyAngularVelocity,axis*12,"independent spin")
            near(q.CFrame.UpVector,(frame*CFrame.Angles(.05,0,0)).UpVector,"rotation")
        end
    "#);
}

#[test]
fn sliding_stops_keep_remaining_travel_and_shared_momentum() {
    run(r#"
        for _,class in {"PrismaticConstraint","CylindricalConstraint"} do
            for _,reverse in {false,true} do
                p.Anchored=true
                local q,b=body(1.75)
                local j=Instance.new(class,workspace)
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                j.LimitsEnabled,j.Restitution=true,.5
                j.LowerLimit,j.UpperLimit=-2,2
                q.AssemblyLinearVelocity=v(120,0,0)
                workspace:StepPhysics(1/240)
                near(q.Position,v(1.875,50,0),class)
                near(q.AssemblyLinearVelocity,v(-60,0,0))
                -- At .75 studs/sec the first return impact must stick.
                j.LowerLimit,j.UpperLimit=-.002,.002
                q.Position=p.Position
                q.AssemblyLinearVelocity=v(1.5,0,0)
                step()
                near(q.Position,p.Position-v(.002,0,0),"resting stop")
                near(q.AssemblyLinearVelocity,Vector3.zero)
                p.Anchored=false
                q.Position=p.Position
                j.LowerLimit,j.UpperLimit=-.25,.25
                j.Restitution=1
                p.AssemblyLinearVelocity=v(-48,0,0)
                q.AssemblyLinearVelocity=v(72,0,0)
                step()
                near(p.Position,v(.2,50,0))
                near(q.Position,p.Position)
                near(p.AssemblyLinearVelocity,v(-48,0,0))
                near(q.AssemblyLinearVelocity,v(72,0,0))
                j:Destroy()
                q:Destroy()
                p.Position=v(0,50,0)
                p.AssemblyLinearVelocity=Vector3.zero
            end
        end
    "#);
}

#[test]
fn unrestricted_rails_carry_only_transverse_motion_through_frame_end() {
    run(r#"
        for _,class in {"PrismaticConstraint","CylindricalConstraint"} do
            for _,reverse in {false,true} do
                for _,dt in {1/60,1/15} do
                    local base,a=body(0)
                    local tip,b=body(4)
                    base.Anchored=reverse
                    base.AssemblyLinearVelocity=v(12,6,-3)
                    local joint=Instance.new(class,workspace)
                    joint.Attachment0,joint.Attachment1=if reverse then b else a,if reverse then a else b
                    workspace:StepPhysics(dt,{tip})
                    near(tip.Position,v(4,50,0)+v(0,6,-3)*dt,class)
                    near(tip.AssemblyLinearVelocity,v(0,6,-3),class)
                    near(base.Position,v(0,50,0),"excluded rail")
                    joint:Destroy()
                    base:Destroy()
                    tip:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn adaptive_stepping_samples_rail_and_hinge_drives() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"PrismaticConstraint","CylindricalConstraint","HingeConstraint"} do
            for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                for i,speed in {30,90,180} do
                    local p,q = Instance.new("Part",workspace),Instance.new("Part",workspace)
                    p.CanCollide,q.CanCollide = false,false
                    p.Position,q.Position = Vector3.new(0,50,0),Vector3.new(0,50,0)
                    p.Size,q.Size = Vector3.one*2,Vector3.one
                    local d = Instance.new(kind,workspace)
                    d.Attachment0,d.Attachment1 = Instance.new("Attachment",p),Instance.new("Attachment",q)
                    d.ActuatorType = mode
                    local force = q:GetMass()*speed*60
                    if kind=="HingeConstraint" then
                        d.AngularVelocity,d.MotorMaxTorque = 500,force/6
                        d.TargetAngle,d.AngularSpeed,d.ServoMaxTorque = 175,500,force/6
                        d.AngularResponsiveness = 200
                    else
                        d.Velocity,d.MotorMaxForce = 500,force
                        d.TargetPosition,d.Speed,d.ServoMaxForce = 100,500,force
                    end
                    workspace:StepPhysics(1/60)
                    local steps = 2^(i-1)
                    local drop = 144/3600*(steps+1)/(2*steps)
                    for _,part in {p,q} do
                        assert(math.abs(part.Position.Y-(50-drop))<.0001,kind.." "..tostring(mode).." "..i.." "..part.Position.Y)
                    end
                    if kind~="HingeConstraint" then
                        assert(math.abs(q.AssemblyLinearVelocity.X-speed)<.001)
                        assert(math.abs(p.AssemblyLinearVelocity.X+speed/8)<.001)
                    else
                        assert(math.abs(q.AssemblyAngularVelocity.X)>1)
                        assert(math.abs(p.AssemblyAngularVelocity.X*32+q.AssemblyAngularVelocity.X)<.001)
                    end
                    d:Destroy()
                    p:Destroy()
                    q:Destroy()
                end
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_samples_capped_springs_winches_and_animation() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"SpringConstraint","TorsionSpringConstraint","RopeConstraint","linear","angular"} do
            -- Stay inside each bucket: a horizontal speed of 120 plus
            -- gravity already exceeds the middle bucket's speed limit.
            for i,acceleration in {900,5400,18000} do
                local p,q = Instance.new("Part",workspace),Instance.new("Part",workspace)
                p.CanCollide,q.CanCollide = false,false
                p.Position,q.Position = Vector3.new(0,50,0),Vector3.new(100,50,0)
                p.Size,q.Size = Vector3.one*2,Vector3.one
                local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                local animation = kind=="linear" or kind=="angular"
                local d = Instance.new(animation and "AnimationConstraint" or kind,workspace)
                d.Attachment0,d.Attachment1 = a,b
                local force = q:GetMass()*acceleration
                if animation then
                    d.IsKinematic = false
                    d.MaxForce = kind=="linear" and force or 0
                    d.MaxTorque = kind=="angular" and force/6 or 0
                    d.Transform = CFrame.Angles(0,0,2.9)
                elseif kind=="RopeConstraint" then
                    d.Length,d.WinchTarget,d.WinchSpeed = 120,1,500
                    d.WinchEnabled,d.WinchForce = true,force
                else
                    d.Stiffness,d.Damping = 1e6,0
                    if kind=="SpringConstraint" then
                        d.FreeLength,d.MaxForce = 1,force
                    else
                        b.CFrame = CFrame.Angles(0,0,2.9)
                        d.MaxTorque = force/6
                    end
                end
                workspace:StepPhysics(1/60)
                local steps = 2^(i-1)
                local drop = 144/3600*(steps+1)/(2*steps)
                for _,part in {p,q} do
                    assert(math.abs(part.Position.Y-(50-drop))<.0001,kind.." "..i.." "..part.Position.Y)
                end
                if kind~="TorsionSpringConstraint" and kind~="angular" then
                    assert(math.abs(q.AssemblyLinearVelocity.X+acceleration/60)<.001)
                    assert(math.abs(p.AssemblyLinearVelocity.X-acceleration/480)<.001)
                else
                    assert(math.abs(q.AssemblyAngularVelocity.Z)>1)
                    assert(math.abs(p.AssemblyAngularVelocity.Z*32+q.AssemblyAngularVelocity.Z)<.001)
                end
                d:Destroy()
                p:Destroy()
                q:Destroy()
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_samples_line_force_caps_levers_and_reactions() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,case in {{"capped",2},{"lever",4},{"oneway",1},{"reaction",4},{"balanced",1}} do
            local kind,steps = case[1],case[2]
            local p,q = Instance.new("Part",workspace),Instance.new("Part",workspace)
            p.CanCollide,q.CanCollide = false,false
            p.Position,q.Position = Vector3.new(0,50,0),Vector3.new(100,50,0)
            p.Size,q.Size = Vector3.one,Vector3.one
            if kind=="reaction" or kind=="oneway" then p.Size = Vector3.one*2 end
            local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
            local d = Instance.new("LineForce",p)
            d.Attachment0,d.Attachment1 = a,b
            d.ApplyAtCenterOfMass = kind~="lever"
            d.ReactionForceEnabled = kind=="reaction"
            d.Magnitude = q:GetMass()*18000
            if kind=="capped" then
                d.InverseSquareLaw,d.MaxForce,d.Magnitude = true,p:GetMass()*7200,1e10
            elseif kind=="lever" then
                a.Position,b.Position = Vector3.zAxis,Vector3.zAxis
                d.Magnitude = p:GetMass()*3000
            elseif kind=="balanced" then
                Instance.new("BodyForce",p).Force = -Vector3.xAxis*d.Magnitude
            end
            workspace:StepPhysics(1/60)
            local drop = 144/3600*(steps+1)/(2*steps)
            assert(math.abs(p.Position.Y-(50-drop))<.0001,kind.." "..p.Position.Y)
            if kind=="reaction" then assert(math.abs(p.Position.Y-q.Position.Y)<.0001) end
            p:Destroy()
            q:Destroy()
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_tracks_velocity_reactions_on_lighter_bodies() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"LinearVelocity","AngularVelocity"} do
            for _,reaction in {false,true} do
                local p,q = Instance.new("Part",workspace),Instance.new("Part",workspace)
                p.Size,q.Size = Vector3.one*2,Vector3.one
                p.CanCollide,q.CanCollide = false,false
                p.Position,q.Position = Vector3.new(0,50,0),Vector3.new(100,50,0)
                local d = Instance.new(kind,p)
                d.Attachment0,d.Attachment1 = Instance.new("Attachment",p),Instance.new("Attachment",q)
                d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
                local cap = q:GetMass()*180*60
                if kind == "LinearVelocity" then
                    d.VelocityConstraintMode = Enum.VelocityConstraintMode.Line
                    d.LineDirection,d.LineVelocity = Vector3.xAxis,500
                    d.ForceLimitsEnabled,d.MaxForce = true,cap
                    d.ReactionForceEnabled = reaction
                else
                    d.AngularVelocity,d.MaxTorque = Vector3.yAxis*500,cap/6
                    d.ReactionTorqueEnabled = reaction
                end
                workspace:StepPhysics(1/60)
                local height = if reaction then 49.975 else 49.96
                for _,part in {p,q} do
                    assert(math.abs(part.Position.Y-height)<.0001,kind.." "..tostring(reaction).." "..part.Position.Y)
                end
                local speed = if kind=="LinearVelocity" then q.AssemblyLinearVelocity.X else q.AssemblyAngularVelocity.Y
                assert(math.abs(speed+(if reaction then 180 else 0))<.001,tostring(speed))
                p:Destroy()
                q:Destroy()
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_keeps_light_alignment_reaction_on_the_drive_clock() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        local p,q = Instance.new("Part",workspace),Instance.new("Part",workspace)
        p.Size,q.Size = Vector3.one*2,Vector3.one
        p.CanCollide,q.CanCollide = false,false
        p.Position,q.Position = Vector3.new(0,50,0),Vector3.new(100,50,0)
        local d = Instance.new("AlignPosition",p)
        d.Attachment0,d.Attachment1 = Instance.new("Attachment",p),Instance.new("Attachment",q)
        d.ApplyAtCenterOfMass,d.ReactionForceEnabled = true,true
        d.Responsiveness,d.MaxVelocity = 200,1000
        d.ForceLimitMode = Enum.ForceLimitMode.PerAxis
        d.MaxAxesForce = Vector3.xAxis*q:GetMass()*180*60
        workspace:StepPhysics(1/60)
        for _,part in {p,q} do
            assert(math.abs(part.Position.Y-49.975)<.0001,tostring(part.Position))
        end
        assert(math.abs(q.AssemblyLinearVelocity.X+180)<.001)
        assert(math.abs(p.AssemblyLinearVelocity.X-22.5)<.001)
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_previews_alignment_impulses() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"center","offset","orientation"} do
            for i,rate in {30,90,150} do
                local p = Instance.new("Part",workspace)
                p.Size,p.CanCollide = Vector3.one,false
                p.Position = Vector3.new(0,50,0)
                local a = Instance.new("Attachment",p)
                local cap = p:GetMass()*rate*60
                if kind=="orientation" then
                    local d = Instance.new("AlignOrientation",p)
                    d.Attachment0,d.Mode = a,Enum.OrientationAlignmentMode.OneAttachment
                    d.CFrame = CFrame.Angles(0,3,0)
                    d.Responsiveness,d.MaxAngularVelocity,d.MaxTorque = 200,500,cap/6
                else
                    local d = Instance.new("AlignPosition",p)
                    d.Attachment0,d.Mode = a,Enum.PositionAlignmentMode.OneAttachment
                    d.ApplyAtCenterOfMass = kind=="center"
                    if kind=="offset" then a.Position,cap = Vector3.yAxis,cap/6 end
                    d.Position = a.WorldPosition + Vector3.xAxis*100
                    d.Responsiveness,d.MaxVelocity = 200,1000
                    d.ForceLimitMode = Enum.ForceLimitMode.PerAxis
                    d.MaxAxesForce = Vector3.xAxis*cap
                end
                workspace:StepPhysics(1/60)
                local steps = 2^(i-1)
                local drop = 144/3600*(steps+1)/(2*steps)
                assert(math.abs(p.Position.Y-(50-drop))<.0001,kind.." "..rate.." "..p.Position.Y)
                p:Destroy()
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_previews_legacy_mover_limits() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"BodyVelocity","BodyAngularVelocity","BodyPosition","BodyGyro"} do
            for i,rate in {30,90,180} do
                local p = Instance.new("Part",workspace)
                p.Size,p.CanCollide = Vector3.one,false
                p.Position = Vector3.new(0,50,0)
                local drive = Instance.new(kind,p)
                drive.P = 1e6
                local cap = p:GetMass()*rate*60
                if kind == "BodyVelocity" then
                    drive.Velocity = Vector3.xAxis*500
                    drive.MaxForce = Vector3.xAxis*cap
                elseif kind == "BodyPosition" then
                    drive.Position = p.Position + Vector3.xAxis*100
                    drive.MaxForce = Vector3.xAxis*cap
                elseif kind == "BodyAngularVelocity" then
                    drive.AngularVelocity = Vector3.yAxis*500
                    drive.MaxTorque = Vector3.yAxis*cap/6
                else
                    drive.CFrame = CFrame.Angles(0,3.1,0)
                    drive.MaxTorque = Vector3.yAxis*cap/6
                end
                workspace:StepPhysics(1/60)
                local steps = 2^(i-1)
                local drop = 144/3600*(steps+1)/(2*steps)
                assert(math.abs(p.Position.Y-(50-drop))<.0001,kind.." "..rate.." "..p.Position.Y)
                p:Destroy()
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_respects_velocity_motor_impulse_limits() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        for _,kind in {"LinearVelocity","AngularVelocity"} do
            for i,rate in {30,90,180} do
                local p = Instance.new("Part",workspace)
                p.Size,p.CanCollide = Vector3.one,false
                p.Position = Vector3.new(0,50,0)
                local drive = Instance.new(kind,p)
                drive.Attachment0 = Instance.new("Attachment",p)
                drive.RelativeTo = Enum.ActuatorRelativeTo.World
                local cap = p:GetMass()*rate*60
                if kind == "LinearVelocity" then
                    drive.VelocityConstraintMode = Enum.VelocityConstraintMode.Line
                    drive.LineDirection = Vector3.xAxis
                    drive.LineVelocity = 500
                    drive.ForceLimitsEnabled = true
                    drive.MaxForce = cap
                else
                    drive.AngularVelocity = Vector3.yAxis*500
                    drive.MaxTorque = cap/6
                end
                workspace:StepPhysics(1/60)
                local steps = 2^(i-1)
                local drop = 144/3600*(steps+1)/(2*steps)
                assert(math.abs(p.Position.Y-(50-drop))<.0001,kind.." "..rate.." "..p.Position.Y)
                local speed = if kind == "LinearVelocity" then p.AssemblyLinearVelocity.X else p.AssemblyAngularVelocity.Y
                assert(math.abs(speed-rate)<.001,kind.." speed "..speed)
                p:Destroy()
            end
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_uses_net_force_and_torque_before_launch() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        local parts = {}
        for i,accel in {0,7200,18000,0,0} do
            local p = Instance.new("Part",workspace)
            p.Size,p.CanCollide = Vector3.one,false
            p.Position = Vector3.new(i*20,50,0)
            local mass = p:GetMass()
            if i == 5 then
                for _,sign in {-1,1} do
                    local t = Instance.new("BodyThrust",p)
                    t.Location = Vector3.xAxis*(sign*.5)
                    t.Force = Vector3.zAxis*(-sign*mass*18000/6)
                end
            elseif i == 4 then
                local torque = Instance.new("Torque",p)
                torque.Attachment0 = Instance.new("Attachment",p)
                torque.RelativeTo = Enum.ActuatorRelativeTo.World
                torque.Torque = Vector3.yAxis*(mass*18000/6)
            else
                for _,a in {18000,accel-18000} do
                    Instance.new("BodyForce",p).Force = Vector3.xAxis*(a*mass)
                end
            end
            parts[i] = p
        end
        workspace:StepPhysics(1/60)
        for i,steps in {1,2,4,4,4} do
            local p = parts[i]
            local drop = 144/3600*(steps+1)/(2*steps)
            assert(math.abs(p.Position.Y-(50-drop))<.0001,i.." drop "..tostring(50-p.Position.Y))
        end
        assert(math.abs(parts[2].Position.X-41.5)<.001)
        assert(math.abs(parts[3].Position.X-63.125)<.001)
        assert(math.abs(parts[4].AssemblyAngularVelocity.Y-300)<.01)
        assert(math.abs(parts[5].AssemblyAngularVelocity.Y-300)<.01)
        assert(math.abs(parts[5].Position.X-100)<.001)
        -- A faster neighbor would also refine the shared collision clock.
        -- Repeat each torque launch by itself to check its own rate choice.
        for i=1,3 do parts[i]:Destroy() end
        for i=4,5 do
            local p = parts[i]
            if i == 4 then parts[5].Parent = nil else p.Parent = workspace end
            p.CFrame = CFrame.new(0,50,0)
            p.AssemblyLinearVelocity = Vector3.zero
            p.AssemblyAngularVelocity = Vector3.zero
            workspace:StepPhysics(1/60)
            assert(math.abs(p.Position.Y-49.975)<.0001,"isolated torque "..i)
            p:Destroy()
        end
    "#).exec().unwrap();
}

#[test]
fn adaptive_stepping_separates_fast_spin_from_quiet_free_fall() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        local parts = {}
        for i,rate in {0,90,180} do
            local p = Instance.new("Part",workspace)
            p.Size,p.CanCollide = Vector3.one,false
            p.Position = Vector3.new(i*20,50,0)
            p.AssemblyAngularVelocity = Vector3.yAxis*rate
            parts[i] = p
        end
        workspace:StepPhysics(1/60)
        for i,steps in {1,2,4} do
            local p = parts[i]
            local drop = 144/3600*(steps+1)/(2*steps)
            assert(math.abs(p.Position.Y-(50-drop))<.0001, i.." drop "..tostring(50-p.Position.Y))
            assert(math.abs(p.AssemblyLinearVelocity.Y+2.4)<.0001)
        end
    "#).exec().unwrap();
}

#[test]
fn fixed_stepping_preserves_float_frame_cadence() {
    let (_,ctx,_) = tests::setup_world(Vec::new());
    let frame = (1.0_f32 / 60.) as f64;
    assert_eq!(solver_steps(&ctx, frame), 1);
    assert_eq!(solver_steps(&ctx, frame + 1e-7), 2);
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":1}}),None).unwrap();
    for hz in [30, 60, 120, 240] {
        let dt = (1.0_f32 / hz as f32) as f64;
        assert_eq!(solver_steps(&ctx, dt), 240 / hz);
        assert_eq!(solver_steps(&ctx, dt + 1e-7), 240 / hz + 1);
    }
    assert_eq!(solver_steps(&ctx, 1./90.), 3);
}

#[test]
fn fixed_stepping_rechecks_idle_line_force_without_a_frame_duration_change() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        loadPart = Instance.new("Part",workspace)
        loadPart.CanCollide = false
        loadPart.Position = Vector3.new(0,50,0)
        local base = Instance.new("Part",workspace)
        base.Anchored,base.CanCollide = true,false
        base.Position = loadPart.Position
        base.AssemblyLinearVelocity = Vector3.xAxis*12
        local line = Instance.new("LineForce",workspace)
        line.Attachment0 = Instance.new("Attachment",loadPart)
        line.Attachment1 = Instance.new("Attachment",base)
        line.Magnitude = loadPart:GetMass()*240
    "#).exec().unwrap();
    for _ in 0..8 { step_auto(&lua,&ctx,1./60.).unwrap(); }
    lua.load("assert(loadPart.AssemblyLinearVelocity == Vector3.zero)").exec().unwrap();
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":1}}),None).unwrap();
    step_auto(&lua,&ctx,1./60.).unwrap();
    lua.load("assert(math.abs(loadPart.AssemblyLinearVelocity.X-3)<.001,tostring(loadPart.AssemblyLinearVelocity))")
        .exec().unwrap();
}

#[test]
fn fixed_stepping_matches_four_automatic_quarter_frames() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        serde_json::json!({"$enum":{"type":"PhysicsSteppingMethod","value":1}}),None).unwrap();
    lua.load(r#"
        workspace.Gravity = 144
        ball = Instance.new("Part",workspace)
        ball.Position = Vector3.new(0,50,0)
        ball.AssemblyLinearVelocity = Vector3.xAxis*12
    "#).exec().unwrap();
    step_auto(&lua,&ctx,(1.0_f32/60.) as f64).unwrap();
    lua.load(r#"
        after = ball.Position
        assert(math.abs(after.Y-49.975)<.0001,tostring(after))
        ball.Position = Vector3.new(0,50,0)
        ball.AssemblyLinearVelocity = Vector3.xAxis*12
    "#).exec().unwrap();
    for _ in 0..4 { step_auto(&lua,&ctx,1./240.).unwrap(); }
    lua.load("assert((after-ball.Position).Magnitude < .0001)").exec().unwrap();
}

#[test]
fn taut_rope_rebounds_before_the_first_gravity_kick() {
    run(r#"
        workspace.Gravity = 180
        p.Anchored = true
        local q,b = body(0)
        local j = Instance.new("RopeConstraint",workspace)
        j.Length,j.Restitution = 2,.5
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1 = if reverse then b else a,if reverse then a else b
            for _,sign in {-1,1} do
                local start = p.Position + v(0,2*sign,0)
                local outgoing = v(3,-6*sign,0)
                q.Position = start
                q.AssemblyLinearVelocity = v(3,12*sign,0)
                step()
                near(q.Position,start + (outgoing - v(0,1.5,0))/60,"initial rebound travel")
                near(q.AssemblyLinearVelocity,outgoing - v(0,3,0),"initial rebound speed")
            end
        end
    "#);
}

#[test]
fn isolated_rope_rebounds_use_gravity_at_the_instant_of_impact() {
    run(r#"
        workspace.Gravity = 180
        p.Anchored = true
        local q,b = body(0)
        local j = Instance.new("RopeConstraint",workspace)
        j.Length,j.Restitution = 1,.5
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1 = if reverse then b else a,if reverse then a else b
            for _,sign in {-1,1} do
                local t = 1/120
                local g = v(0,-workspace.Gravity,0)
                local hit = v(0,sign,0)
                local launch = hit/t - g*t*.5
                local outgoing = -(launch + g*t)*j.Restitution
                q.Position = p.Position
                q.AssemblyLinearVelocity = launch
                step()
                near(q.Position,p.Position + hit + outgoing*t + g*t*t*.5,"ballistic return")
                near(q.AssemblyLinearVelocity,outgoing + g*t,"return speed")
            end
        end
    "#);
}

#[test]
fn elastic_rope_hits_reachable_posts_between_gravity_rebounds() {
    for start in [0., 0.5] {
        for vertical in [false, true] {
            run(&format!(r#"
                workspace.Gravity = 196.2
                p.Anchored = true
                local axis = if {vertical} then Vector3.yAxis else Vector3.xAxis
                local q,b = body(0)
                local post = body(0)
                post.Position = p.Position - axis*.4
                q.Size,post.Size = Vector3.one*.15,Vector3.one*.15
                q.CanCollide,post.CanCollide = true,true
                local j = Instance.new("RopeConstraint",workspace)
                j.Attachment0,j.Attachment1,j.Length,j.Restitution = a,b,.5,1
                q.Position = p.Position + axis*{start}
                q.AssemblyLinearVelocity = axis*120
                step()
                assert(post.AssemblyLinearVelocity:Dot(axis) < -20,
                    "missed post: "..tostring(post.AssemblyLinearVelocity))
            "#));
        }
    }
}

#[test]
fn repeated_rope_rebounds_do_not_sweep_beyond_the_second_catch() {
    run(r#"
        p.Anchored = true
        local q,b = body(0)
        local post = body(-.9)
        local upper = body(.9)
        upper.Size,upper.CanCollide = Vector3.one*.2,true
        q.Size,post.Size = Vector3.one*.2,Vector3.one*.2
        q.CanCollide,post.CanCollide = true,true
        local j = Instance.new("RopeConstraint",workspace)
        j.Attachment0,j.Attachment1,j.Length = a,b,.5
        for _,case in {{0,120,1,0,120},{0,180,.5,-.375,45},{.5,108,1,.3,108}} do
            local start,speed,e,finish,rate = table.unpack(case)
            j.Restitution = e
            q.Position = p.Position + v(start,0,0)
            q.AssemblyLinearVelocity = v(speed,0,0)
            step()
            near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
            near(upper.AssemblyLinearVelocity,Vector3.zero,"upper post")
            near(q.Position,p.Position + v(finish,0,0),"remaining travel")
            near(q.AssemblyLinearVelocity,v(rate,0,0),"outgoing speed")
        end
    "#);
}

#[test]
fn releasing_rope_and_spring_do_not_strike_posts_beyond_the_far_stop() {
    for kind in ["RopeConstraint", "SpringConstraint"] {
        for length in [1., 1.1] {
            run(&format!(r#"
                p.Anchored = true
                p.Position = v(16,50,0)
                local q,b = body(0)
                local post = body(14.4)
                q.Size,post.Size = Vector3.one*.2,Vector3.one*.2
                q.CanCollide,post.CanCollide = true,true
                local j = Instance.new("{kind}",workspace)
                j.Attachment0,j.Attachment1 = a,b
                if j:IsA("RopeConstraint") then
                    j.Length,j.Restitution = {length},0
                else
                    j.Stiffness,j.Damping = 0,0
                    j.LimitsEnabled,j.MaxLength,j.MinLength = true,{length},0
                end
                q.Position = p.Position + v({length},0,0)
                q.AssemblyLinearVelocity = v(-180,0,0)
                step()
                near(post.AssemblyLinearVelocity,Vector3.zero,"{kind} {length} unreachable post")
                near(q.Position,p.Position - v({length},0,0),"far stop")
                near(q.AssemblyLinearVelocity,Vector3.zero,"caught")
            "#));
        }
    }
}

#[test]
fn rounded_rope_and_spring_release_into_a_second_catch() {
    run(r#"
        p.Anchored = true
        p.Position = v(16,50,0)
        local q,b = body(0)
        for _,kind in {"RopeConstraint","SpringConstraint"} do
            local j = Instance.new(kind,workspace)
            j.Attachment0,j.Attachment1 = a,b
            if kind == "RopeConstraint" then
                j.Length,j.Restitution = 1.1,0
            else
                j.Stiffness,j.Damping = 0,0
                j.LimitsEnabled,j.MaxLength,j.MinLength = true,1.1,0
            end
            q.Position = p.Position + v(1.1,0,0)
            q.AssemblyLinearVelocity = v(-132,0,132)
            step()
            -- Half a frame along the chord to +Z, then one radian of arc.
            local s,c = math.sin(1),math.cos(1)
            near(q.Position,p.Position + v(-s,0,c)*1.1,kind.." arc")
            near(q.AssemblyLinearVelocity,v(-c,0,-s)*132,kind.." tangent")
            j:Destroy()
        end
    "#);
}

#[test]
fn rounded_rope_and_spring_stops_catch_initial_motion() {
    run(r#"
        p.Anchored = true
        p.Position = v(16,50,0)
        local q,b = body(0)
        for _,kind in {"RopeConstraint","SpringConstraint"} do
            local j = Instance.new(kind,workspace)
            j.Attachment0,j.Attachment1 = a,b
            if kind == "RopeConstraint" then
                j.Length,j.Restitution = 1.1,.5
                q.Position = p.Position + v(1.1,0,0)
                q.AssemblyLinearVelocity = v(12,0,0)
                step()
                near(q.Position,v(17,50,0),"rope travel")
                near(q.AssemblyLinearVelocity,v(-6,0,0),"rope rate")
            else
                j.Stiffness,j.Damping = 0,0
                j.LimitsEnabled,j.MaxLength,j.MinLength = true,10,1.2
                q.Position = p.Position + v(-1.2,0,0)
                q.AssemblyLinearVelocity = v(180,0,0)
                step()
                near(q.Position,v(14.8,50,0),"spring stop")
                near(q.AssemblyLinearVelocity,Vector3.zero,"spring rate")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn rounded_rail_stops_preserve_rebound_travel() {
    run(r#"
        p.Anchored = true
        p.Position = v(16,50,0)
        local q,b = body(0)
        for _,kind in {"PrismaticConstraint","CylindricalConstraint"} do
            local j = Instance.new(kind,workspace)
            j.LimitsEnabled,j.Restitution = true,.5
            j.LowerLimit,j.UpperLimit = -1.1,1.1
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1 = if reverse then b else a,if reverse then a else b
                for _,sign in {-1,1} do
                    q.Position = p.Position + v(1.1*sign,0,0)
                    q.AssemblyLinearVelocity = v(12*sign,0,0)
                    step()
                    near(q.Position,p.Position + v(sign,0,0),kind.." travel")
                    near(q.AssemblyLinearVelocity,v(-6*sign,0,0),kind.." rate")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn translating_rail_rebounds_at_the_midframe_stop() {
    for automatic in [false,true] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity = 0
            cases = {}
            for _,kind in {"PrismaticConstraint","CylindricalConstraint"} do
                for _,reverse in {false,true} do
                    for _,sign in {-1,1} do
                        local rail = Instance.new("Part",workspace)
                        rail.Anchored,rail.CanCollide = true,false
                        rail.Position = Vector3.new(0,50,#cases*10)
                        local tip = Instance.new("Part",workspace)
                        tip.CanCollide = false
                        tip.Position = rail.Position + Vector3.xAxis * (2.75*sign)
                        local a,b = Instance.new("Attachment",rail),Instance.new("Attachment",tip)
                        local c = Instance.new(kind,workspace)
                        c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                        c.LimitsEnabled,c.Restitution = true,.5
                        c.LowerLimit,c.UpperLimit = -3,3
                        table.insert(cases,{rail,tip,sign,kind})
                    end
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyLinearVelocity = Vector3.xAxis*(-30*t[3]) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,2,1./240.);
            lua.load("for _,t in cases do assert(t[2].AssemblyLinearVelocity==Vector3.zero) end").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for i,t in cases do
                local rail,tip,sign,kind = unpack(t)
                -- 0.25 studs to contact, then 1/120 s at 45 studs/s.
                assert(math.abs(tip.AssemblyLinearVelocity.X+45*sign)<.001, kind.." velocity "..tip.AssemblyLinearVelocity.X)
                assert(math.abs(tip.Position.X-2.375*sign)<.001, kind.." position "..tip.Position.X)
                assert(rail.Position.X == 0)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn moving_rails_engage_only_outward_stops_and_hold_locked_sliders() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        local function pair(cls,reverse,x,speed,expected,locked)
            local base = Instance.new("Part",workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = Vector3.new(0,50,#cases*10)
            local tip = Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide = false,false
            tip.Position = base.Position+Vector3.new(x,0,0)
            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            local c = Instance.new(cls,workspace)
            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
            c.LimitsEnabled,c.Restitution = true,.5
            c.LowerLimit,c.UpperLimit = if locked then 0 else -3,if locked then 0 else 3
            table.insert(cases,{base,tip,speed,expected,cls})
            return c
        end
        for _,cls in {"PrismaticConstraint","CylindricalConstraint"} do
            for _,reverse in {false,true} do
                for _,sign in {-1,1} do
                    pair(cls,reverse,3*sign,-4*sign,-6*sign,false)
                    pair(cls,reverse,3*sign,4*sign,0,false)
                    pair(cls,reverse,0,4*sign,4*sign,true)
                    pair(cls,reverse,0,4*sign,0,false)
                    local brake = pair(cls,reverse,0,4*sign,4*sign,false)
                    brake.ActuatorType = Enum.ActuatorType.Motor
                    brake.Velocity,brake.MotorMaxForce,brake.MotorMaxAcceleration = 0,1e6,1e6
                end
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("for _,t in cases do t[1].AssemblyLinearVelocity = Vector3.new(t[3],0,0) end")
        .exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local actual = t[2].AssemblyLinearVelocity.X
            assert(math.abs(actual-t[4])<1e-4, i.." "..t[5].." got "..actual.." expected "..t[4])
        end
    "#).exec().unwrap();
}

#[test]
fn spinning_plane_sleeps_but_tilt_through_the_load_releases_gravity() {
    let simulate = |automatic: bool, check_sleep: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity = 60
            base = Instance.new("Part", workspace)
            base.Anchored, base.CanCollide = true, false
            base.Position = Vector3.new(0, 50, 0)
            body = Instance.new("Part", workspace)
            body.CanCollide = false
            body.Position = base.Position
            local a = Instance.new("Attachment", base)
            a.Axis = Vector3.yAxis
            a.Position = Vector3.xAxis * 4
            local joint = Instance.new("PlaneConstraint", workspace)
            joint.Attachment0, joint.Attachment1 = a, Instance.new("Attachment", body)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 8, 1./60.);
        if check_sleep {
            lua.load("base.AssemblyAngularVelocity = Vector3.yAxis * 6").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 3, 1./30.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 6, 1./30.);
            assert_eq!(state.borrow().runs, before, "spinning plane kept solving");
        }
        // Tilt about the line through the load and plane origin. Neither
        // point moves, but gravity can now slide the load down the slope.
        lua.load("base.AssemblyAngularVelocity = Vector3.xAxis * 6").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load("return body.AssemblyLinearVelocity.Z").eval::<f64>().unwrap()
    };
    let reference = simulate(false, false);
    assert!(reference.abs() > 0.01, "explicit velocity: {reference}");
    for check_sleep in [false, true] {
        let speed = simulate(true, check_sleep);
        assert!((speed - reference).abs() < 1e-5, "automatic {speed}, explicit {reference}");
    }
}

#[test]
fn tangential_plane_motion_sleeps_only_when_the_reaction_stays_centered() {
    let mut reference = 0.;
    for (moving_tip, automatic) in [(true,false), (true,true), (false,true)] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.globals().set("movingTip", moving_tip).unwrap();
        lua.load(r#"
            workspace.Gravity = 60
            base = Instance.new("Part",workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = Vector3.new(0,50,0)
            body = Instance.new("Part",workspace)
            body.Size,body.CanCollide = Vector3.one,false
            body.Position = base.Position
            local a = Instance.new("Attachment",if movingTip then body else base)
            local b = Instance.new("Attachment",if movingTip then base else body)
            a.Axis = Vector3.yAxis
            local joint = Instance.new("PlaneConstraint",workspace)
            joint.Attachment0,joint.Attachment1 = a,b
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,8,1./60.);
        lua.load("base.AssemblyLinearVelocity = Vector3.xAxis * 12").exec().unwrap();
        if moving_tip {
            // The second gravity half-step acts at the displaced point.
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            lua.load("assert(body.AssemblyAngularVelocity.Z > 0.001)").exec().unwrap();
            if automatic {
                tests::pump_frames(&lua,&ctx,&sched,1,1./15.);
            } else {
                lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
            }
            let spin: f64 = lua.load("return body.AssemblyAngularVelocity.Z").eval().unwrap();
            if automatic {
                assert!((spin-reference).abs() < 1e-5, "spin={spin}, explicit={reference}");
            } else {
                assert!(spin > 0.001, "explicit spin={spin}");
                reference = spin;
            }
        } else {
            tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            assert_eq!(state.borrow().runs, before, "tangential motion kept a level plane awake");
            lua.load("base.AssemblyLinearVelocity = Vector3.yAxis * 3").exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            lua.load("assert(body.AssemblyLinearVelocity.Y > 2.9)").exec().unwrap();
        }
    }
}

#[test]
fn plane_gravity_uses_the_slide_direction_and_projected_support_point() {
    let coarse = plane_gravity_error(60);
    let fine = plane_gravity_error(240);
    assert!(coarse < 0.003 && fine < 0.001 && fine < coarse,
        "relative energy error at 60 Hz: {coarse}, 240 Hz: {fine}");
}

fn plane_gravity_error(hz: usize) -> f64 {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        for _,class in {"PlaneConstraint","Plane"} do
        for _,movingPlane in {false,true} do
            for _,mode in {"slope","wall","offset","level"} do
                local base = Instance.new("Part",workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,#cases*10)
                local body = Instance.new("Part",workspace)
                body.Size,body.CanCollide = Vector3.one,false
                body.Position = base.Position
                local a = Instance.new("Attachment",if movingPlane then body else base)
                local b = Instance.new("Attachment",if movingPlane then base else body)
                local angle = if mode=="slope" then 45 elseif mode=="wall" then 0 else 90
                a.CFrame = CFrame.Angles(0,0,math.rad(angle))
                if mode=="offset" then
                    b.Position = Vector3.xAxis*2
                elseif mode=="level" then
                    a.Position = Vector3.xAxis*2
                end
                local c = Instance.new(class,workspace)
                c.Attachment0,c.Attachment1 = a,b
                table.insert(cases,{body,a,b,mode})
            end
        end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    lua.load("workspace.Gravity = 60").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, hz / 10, 1. / hz as f64);
    lua.load(r#"
        local energyError
        for i,t in cases do
            local body,a,b,mode = unpack(t)
            local v,w = body.AssemblyLinearVelocity,body.AssemblyAngularVelocity
            local msg = i.." "..mode.." "..tostring(v).." "..tostring(w)
            assert(math.abs((b.WorldPosition-a.WorldPosition):Dot(a.WorldAxis))<.001,msg)
            if mode=="offset" then
                assert(w.Z > .1 and v.Y < -1,msg)
            elseif mode=="slope" and a.Parent==body then
                -- The moving plane slides past the fixed point. Its support
                -- develops a lever arm, so the plane must also rotate.
                assert(v.X>0 and v.Y<0 and w.Z<-.1,msg)
                local atSupport = body:GetVelocityAtPosition(b.WorldPosition)
                assert(math.abs(atSupport:Dot(a.WorldAxis))<.001,msg)
                -- Unit cube: I/m = 1/6. Allow finite-step integration error.
                local kinetic = (v:Dot(v)+w:Dot(w)/6)/2
                local drop = 60*(50-body.Position.Y)
                energyError = math.abs(kinetic-drop)/drop
            else
                local expected = if mode=="slope" then Vector3.new(3,-3,0)
                    elseif mode=="wall" then Vector3.new(0,-6,0) else Vector3.zero
                assert((v-expected).Magnitude<.001 and w.Magnitude<.001,msg)
            end
        end
        return energyError
    "#).eval().unwrap()
}

#[test]
fn rotating_planes_and_rod_cones_pick_up_idle_bodies_on_later_samples() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            local v=Vector3.new
            for _,reverse in {false,true} do
                for _,rod in {false,true} do
                    local base=Instance.new("Part",workspace)
                    base.Anchored,base.CanCollide=true,false
                    base.Position=v(0,50,#cases*20)
                    local tip=Instance.new("Part",workspace)
                    tip.CanCollide=false
                    tip.Position=base.Position+v(if rod or reverse then 5 else 0,0,0)
                    local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    local c=Instance.new(if rod then "RodConstraint" else "PlaneConstraint",workspace)
                    c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                    if rod then
                        b.CFrame=CFrame.Angles(0,math.pi,0)
                        c.Length,c.LimitsEnabled=5,true
                        c.LimitAngle0,c.LimitAngle1=if reverse then 90 else 10,if reverse then 10 else 90
                    elseif reverse then
                        a.Position=v(5,0,0)
                    end
                    table.insert(cases,{base,tip,not rod and not reverse})
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load(r#"
            for _,t in cases do
                t[1].AssemblyAngularVelocity=Vector3.new(0,0,5)
                if t[3] then t[1].AssemblyLinearVelocity=Vector3.new(0,10,0) end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load(r#"
            for i,t in cases do
                local speed=t[2].AssemblyLinearVelocity.Magnitude
                if i%2==1 then assert(speed>.001,i) else assert(speed<1e-5,i) end
            end
        "#).exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load(r#"
            local result={}
            for i,t in cases do
                local v=t[2].AssemblyLinearVelocity
                assert(v.Magnitude>.001,i.." "..tostring(v))
                table.insert(result,v)
            end
            return result
        "#).eval::<Vec<mlua::Vector>>().unwrap()
    };
    let expected = simulate(false);
    assert_eq!(simulate(true), expected);
}

#[test]
fn moving_plane_transfers_normal_travel_without_surface_drag() {
    run(r#"
        for _,reverse in {false,true} do
            for _,dt in {1/60,1/15} do
                local base,a=body(0)
                local tip,b=body(0)
                base.Anchored=reverse
                base.AssemblyLinearVelocity=v(6,12,-3)
                tip.AssemblyLinearVelocity=v(0,-2,4)
                local joint=Instance.new("PlaneConstraint",workspace)
                joint.Attachment0,joint.Attachment1=if reverse then b else a,if reverse then a else b
                workspace:StepPhysics(dt,{tip})
                if reverse then
                    -- The moving point applies its impulse off center on
                    -- the free plane. Match normal velocity at that point.
                    local point=base.Position+base.AssemblyLinearVelocity*dt
                    local n=b.WorldAxis
                    assert(math.abs(n:Dot(point-b.WorldPosition))<1e-4,"point on plane")
                    assert(math.abs(n:Dot(tip:GetVelocityAtPosition(point)-base.AssemblyLinearVelocity))<1e-4,"normal speed")
                    assert(tip.AssemblyAngularVelocity.Magnitude>.1)
                else
                    near(tip.Position,v(0,50,0)+v(6,-2,4)*dt,"plane travel")
                    near(tip.AssemblyLinearVelocity,v(6,-2,4),"plane velocity")
                end
                near(base.Position,v(0,50,0),"excluded support")
                joint:Destroy()
                base:Destroy()
                tip:Destroy()
            end
        end
    "#)
}

#[test]
fn rotating_plane_wakes_at_the_projected_point() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        base = Instance.new("Part",workspace)
        base.Anchored,base.CanCollide = true,false
        base.Position = Vector3.new(0,50,0)
        tip = Instance.new("Part",workspace)
        tip.Anchored,tip.CanCollide = false,false
        tip.Position = Vector3.new(0,53,0)
        local c = Instance.new("PlaneConstraint",workspace)
        c.Attachment0 = Instance.new("Attachment",base)
        c.Attachment1 = Instance.new("Attachment",tip)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("base.AssemblyAngularVelocity = Vector3.new(0,0,2)").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        local normal=CFrame.Angles(0,0,2/60).RightVector
        local offset=tip.Position-base.Position
        assert(math.abs(offset:Dot(normal))<1e-5)
        local speed=base.AssemblyAngularVelocity:Cross(offset):Dot(normal)
        assert((tip.AssemblyLinearVelocity-normal*speed).Magnitude<1e-4,tostring(tip.AssemblyLinearVelocity))
    "#).exec().unwrap();
}

#[test]
fn translating_spring_stops_catch_midframe_in_both_directions() {
    for reverse in [false, true] {
        for automatic in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("reverse", reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                cases = {}
                for i, spec in {{4.75,-30,4.5},{2.25,30,2.5},{.25,30,.625}} do
                    local base = Instance.new("Part",workspace)
                    base.Anchored, base.CanCollide = true,false
                    base.Position = Vector3.new(0,50,i*10)
                    local tip = Instance.new("Part",workspace)
                    tip.CanCollide = false
                    tip.Position = base.Position + Vector3.xAxis*spec[1]
                    local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    local joint = Instance.new("SpringConstraint",workspace)
                    joint.Attachment0,joint.Attachment1 = if reverse then b else a,if reverse then a else b
                    joint.Stiffness,joint.Damping = 0,0
                    joint.LimitsEnabled,joint.MaxLength = true,5
                    joint.MinLength = if i == 3 then .125 else 2
                    table.insert(cases,{base,tip,spec})
                end
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            lua.load("for _,c in cases do c[1].AssemblyLinearVelocity = Vector3.xAxis*c[3][2] end").exec().unwrap();
            if automatic {
                tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            } else {
                lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
            }
            lua.load(r#"
                for i,c in cases do
                    local base,tip,spec = unpack(c)
                    assert(math.abs(tip.Position.X-spec[3]) < 1e-5, i.." position "..tip.Position.X)
                    assert(math.abs(tip.AssemblyLinearVelocity.X-spec[2]) < 1e-5, i.." velocity "..tip.AssemblyLinearVelocity.X)
                    assert(base.Position.X == 0)
                end
            "#).exec().unwrap();
        }
    }
}

#[test]
fn moving_anchor_wakes_short_spring_after_crossing_the_tip() {
    let simulate = |automatic: bool, reverse: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("reverse", reverse).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            base = Instance.new("Part", workspace)
            base.Anchored, base.CanCollide = true, false
            base.Position = Vector3.new(0,50,0)
            tip = Instance.new("Part", workspace)
            tip.CanCollide = false
            tip.Position = Vector3.new(2^-22,50,0)
            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            local joint = Instance.new("SpringConstraint",workspace)
            joint.Attachment0,joint.Attachment1 = if reverse then b else a,if reverse then a else b
            joint.Stiffness,joint.Damping = 0,0
            joint.LimitsEnabled,joint.MinLength,joint.MaxLength = true,2^-23,1
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        // The first substep crosses the minimum. The load must stay
        // ahead of the moving pin, not reappear on the opposite side.
        lua.load("base.AssemblyLinearVelocity = Vector3.new(60*5*2^-24,0,0)").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./30.);
        } else {
            lua.load("workspace:StepPhysics(1/30)").exec().unwrap();
        }
        lua.load("return tip.Position.X").eval::<f64>().unwrap()
    };
    for reverse in [false,true] {
        let explicit = simulate(false,reverse);
        // Two substeps of five units of travel, plus two units of clearance.
        assert!((explicit - 12.*2f64.powi(-24)).abs() < 1e-12, "{explicit}");
        assert_eq!(simulate(true,reverse), explicit);
    }
}

#[test]
fn slack_stops_engage_when_a_later_substep_reaches_the_limit() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            local v=Vector3.new
            local function pair(cls,reverse,distance,speed)
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=v(0,50,#cases*20)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position+v(distance,0,0)
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                local joint=Instance.new(cls,workspace)
                joint.Attachment0,joint.Attachment1=if reverse then b else a,if reverse then a else b
                if cls=="SpringConstraint" then
                    joint.Stiffness,joint.Damping=0,0
                    joint.LimitsEnabled,joint.MinLength,joint.MaxLength=true,2,5
                else
                    joint.Length=5
                end
                table.insert(cases,{base,tip,speed})
                return joint
            end
            for _,reverse in {false,true} do
                pair("RopeConstraint",reverse,4,v(-30,0,0))
                local winch=pair("RopeConstraint",reverse,4,v(0,0,8))
                winch.WinchEnabled,winch.WinchTarget=true,4
                pair("RopeConstraint",reverse,4,v(0,0,80))
                pair("SpringConstraint",reverse,4,v(-30,0,0))
                pair("SpringConstraint",reverse,3,v(30,0,0))
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load("for _,t in cases do t[1].AssemblyLinearVelocity=t[3] end").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load("for _,t in cases do assert(t[2].AssemblyLinearVelocity==Vector3.zero) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load(r#"
            local speeds={}
            for i,t in cases do
                local speed=t[2].AssemblyLinearVelocity
                assert(speed.Magnitude>0,i)
                table.insert(speeds,speed)
            end
            return speeds
        "#).eval::<Vec<mlua::Vector>>().unwrap()
    };
    let expected = simulate(false);
    assert_eq!(simulate(true), expected);
}

#[test]
fn moving_supports_load_only_engaged_distance_stops_during_normal_frames() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        local function pair(cls, distance, speed, expected, reverse)
            local base = Instance.new("Part",workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = Vector3.new(0,50,#cases*10)
            local tip = Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide = false,false
            tip.Position = base.Position+Vector3.new(distance,0,0)
            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            local c = Instance.new(cls,workspace)
            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
            if cls == "SpringConstraint" then
                c.Stiffness,c.Damping = 0,0
                c.LimitsEnabled,c.MinLength,c.MaxLength = true,2,5
            else
                c.Length = 5
                if cls == "RopeConstraint" then c.Restitution = .5 end
            end
            table.insert(cases,{base,tip,speed,expected,cls})
            return c
        end
        for _,reverse in {false,true} do
            pair("RodConstraint",5,4,4,reverse)
            pair("RopeConstraint",5,-4,-6,reverse)
            pair("RopeConstraint",5,4,0,reverse)
            pair("RopeConstraint",4,-4,0,reverse)
            pair("SpringConstraint",2,4,4,reverse)
            pair("SpringConstraint",5,-4,-4,reverse)
            pair("SpringConstraint",2,-4,0,reverse)
            local damper = pair("SpringConstraint",3,4,nil,reverse)
            damper.FreeLength,damper.Damping,damper.MaxForce = 3,50,100
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("for _,t in cases do t[1].AssemblyLinearVelocity = Vector3.new(t[3],0,0) end")
        .exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local actual = t[2].AssemblyLinearVelocity.X
            if t[4] then
                assert(math.abs(actual-t[4])<1e-4, i.." "..t[5].." got "..actual.." expected "..t[4])
            else
                assert(actual>0 and actual<4, "damper speed "..actual)
            end
        end
    "#).exec().unwrap();
}

#[test]
fn offset_pivots_wake_aligned_hinges_and_sockets() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        base = Instance.new("Part",workspace)
        base.Anchored,base.CanCollide = true,false
        base.Position = Vector3.new(0,50,0)
        local pivot = Instance.new("Attachment",base)
        pivot.Position = Vector3.new(3,0,0)
        tips = {}
        for i,cls in {"HingeConstraint","BallSocketConstraint"} do
            local tip = Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide = false,false
            tip.Position = pivot.WorldPosition
            local joint = Instance.new(cls,workspace)
            joint.Attachment0 = Instance.new("Attachment",tip)
            joint.Attachment1 = pivot
            tips[i] = tip
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("base.AssemblyAngularVelocity = Vector3.new(0,0,2)").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for _,tip in tips do
            local arm=CFrame.Angles(0,0,2/60).RightVector*3
            assert((tip.Position-base.Position-arm).Magnitude<1e-4)
            assert((tip.AssemblyLinearVelocity-base.AssemblyAngularVelocity:Cross(arm)).Magnitude<1e-4)
        end
        assert(math.abs(tips[1].AssemblyAngularVelocity.Z-2)<1e-4)
        assert(tips[2].AssemblyAngularVelocity == Vector3.zero)
    "#).exec().unwrap();
}

#[test]
fn inclined_cylinder_gravity_uses_the_second_attachment_as_pivot() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        cases = {}
        for _,reverse in {false,true} do
            local rail = Instance.new("Part",workspace)
            rail.Position = Vector3.new(0,50,#cases*10)
            local axle = Instance.new("Part",workspace)
            axle.Position = rail.Position + Vector3.xAxis * 3
            rail.CanCollide,axle.CanCollide = false,false
            rail.Anchored,axle.Anchored = not reverse,reverse
            local a,b = Instance.new("Attachment",rail),Instance.new("Attachment",axle)
            a.CFrame = CFrame.Angles(math.pi/2,0,0)
            b.CFrame = a.CFrame * CFrame.Angles(0,0,math.pi/2)
            local c = Instance.new("CylindricalConstraint",workspace)
            c.Attachment0,c.Attachment1 = a,b
            c.InclinationAngle = 90
            c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,3,3
            table.insert(cases,{rail,axle,b})
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
    lua.load(r#"
        -- A centered axle is balanced. The moving rail hangs three studs
        -- to the left of the fixed axle and should start turning.
        assert(cases[1][2].AssemblyAngularVelocity.Magnitude < .001)
        local rail,axle,b = unpack(cases[2])
        assert(rail.AssemblyAngularVelocity.Z > .1,tostring(rail.AssemblyAngularVelocity))
        assert(rail.Position.Y < 49.95)
        assert(rail:GetVelocityAtPosition(b.WorldPosition).Magnitude < .001)
    "#).exec().unwrap();
}

#[test]
fn shallow_guides_wake_under_gravity_in_either_attachment_order() {
    for class in ["PrismaticConstraint", "CylindricalConstraint", "PlaneConstraint"] {
        for reversed in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("class", class).unwrap();
            lua.globals().set("reversed", reversed).unwrap();
            lua.load(r#"
                workspace.Gravity = 600
                local base = Instance.new("Part", workspace)
                base.Anchored, base.CanCollide = true, false
                q = Instance.new("Part", workspace)
                q.CanCollide = false
                q.Position = base.Position
                a, b = Instance.new("Attachment", base), Instance.new("Attachment", q)
                guide = Instance.new(class, workspace)
                guide.Attachment0, guide.Attachment1 = if reversed then b else a, if reversed then a else b
                function incline(angle)
                    local rotation = CFrame.Angles(0, 0, angle)
                    if class == "PlaneConstraint" then
                        rotation = rotation * CFrame.fromMatrix(Vector3.zero, Vector3.yAxis, -Vector3.xAxis)
                    end
                    a.CFrame, b.CFrame = rotation, rotation
                end
                incline(0)
            "#).exec().unwrap();
            let state = ensure_state(&lua);
            tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
            let runs = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            assert_eq!(state.borrow().runs, runs, "{class} level guide");
            lua.load("incline(5e-7)").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            let vx = lua.load("return q.AssemblyLinearVelocity.X").eval::<f64>().unwrap();
            if class == "PlaneConstraint" && reversed {
                // As the moving plane slides left, the fixed support moves
                // right of its center and produces positive Z torque.
                let wz = lua.load("return q.AssemblyAngularVelocity.Z").eval::<f64>().unwrap();
                assert!(vx < -5e-5 && wz > 0., "moving plane: vx={vx}, wz={wz}");
            } else {
                assert!((vx + 5e-5).abs() < 1e-6, "{class} reversed={reversed}: vx={vx}");
            }
        }
    }
}

#[test]
fn gravity_drives_rail_travel_and_independent_cylinder_spin() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        cases = {}
        for _,reverse in {false,true} do
            for _,mode in {"prism","cylinder","spin"} do
                local base = Instance.new("Part",workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,#cases*10)
                local q = Instance.new("Part",workspace)
                q.CanCollide = false
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",q)
                local c = Instance.new(if mode=="prism" then "PrismaticConstraint" else "CylindricalConstraint",workspace)
                c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                c.LimitsEnabled = true
                if mode == "spin" then
                    -- Slide is locked, but the offset weight can rotate about X.
                    q.Position = base.Position + Vector3.zAxis*3
                    b.Position = -Vector3.zAxis*3
                    c.LowerLimit,c.UpperLimit = 0,0
                else
                    q.Position = base.Position
                    a.CFrame = CFrame.Angles(0,0,math.pi/4)
                    b.CFrame = a.CFrame
                    c.LowerLimit,c.UpperLimit = if reverse then -2 else 0,if reverse then 0 else 2
                end
                table.insert(cases,{q,c,mode,reverse})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    lua.load(r#"
        for _,t in cases do
            local q,c,mode,reverse = unpack(t)
            if mode == "spin" then
                assert(q.AssemblyAngularVelocity.X > 0, "no spin")
            else
                assert(math.abs(q.Position.Y-50)<.0001)
                c.LowerLimit,c.UpperLimit = if reverse then 0 else -2,if reverse then 2 else 0
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load(r#"
        for _,t in cases do
            local q,c,mode,reverse = unpack(t)
            if mode ~= "spin" then
                assert((q.AssemblyLinearVelocity-Vector3.new(-3,-3,0)).Magnitude < .001,
                    mode.." "..tostring(reverse).." "..tostring(q.AssemblyLinearVelocity))
            end
        end
    "#).exec().unwrap();
}

#[test]
fn rolling_cylinder_support_wakes_after_initial_point_velocity_cancels() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for i,reverse in {false,true} do
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=Vector3.new(0,50,i*20)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position+Vector3.new(4,1,0)
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                a.Position=Vector3.yAxis
                local c=Instance.new("CylindricalConstraint",workspace)
                c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                table.insert(cases,{base,tip})
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load(r#"
            for _,pair in cases do
                pair[1].AssemblyAngularVelocity=Vector3.new(6,0,0)
                pair[1].AssemblyLinearVelocity=Vector3.new(0,0,-6)
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load(r#"
            for _,p in cases do
                local arm=CFrame.Angles(.1,0,0).UpVector
                local v=p[1].AssemblyLinearVelocity+p[1].AssemblyAngularVelocity:Cross(arm)
                assert((p[2].AssemblyLinearVelocity-v).Magnitude<1e-4)
            end
        "#).exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load(r#"
            local speeds={}
            for _,pair in cases do
                table.insert(speeds,pair[2].AssemblyLinearVelocity)
            end
            return speeds
        "#).eval::<Vec<mlua::Vector>>().unwrap()
    };
    let expected = simulate(false);
    assert!(expected.iter().all(|v| v.y() < -1.));
    assert_eq!(simulate(true), expected);
}

#[test]
fn moving_rail_wakes_an_aligned_slider_during_normal_frames() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        base = Instance.new("Part",workspace)
        base.Anchored,base.CanCollide = true,false
        base.Position = Vector3.new(0,50,0)
        q = Instance.new("Part",workspace)
        q.Anchored,q.CanCollide = false,false
        q.Position = Vector3.new(4,50,0)
        local joint = Instance.new("PrismaticConstraint",workspace)
        joint.Attachment0 = Instance.new("Attachment",base)
        joint.Attachment1 = Instance.new("Attachment",q)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("base.AssemblyAngularVelocity = Vector3.new(0,0,2)").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        assert(math.abs(q.AssemblyAngularVelocity.Z-2)<1e-4,tostring(q.AssemblyAngularVelocity))
        local axis=CFrame.Angles(0,0,2/60).RightVector
        assert((q.CFrame.RightVector-axis).Magnitude<1e-4)
        assert(math.abs((q.Position-base.Position):Cross(axis).Magnitude)<1e-4)
        local relative=q.AssemblyLinearVelocity-base.AssemblyAngularVelocity:Cross(q.Position-base.Position)
        assert(relative:Cross(axis).Magnitude<1e-4,tostring(relative))
    "#).exec().unwrap();
}

#[test]
fn prismatic_tracks_rotating_support_at_the_clamped_station() {
    run(r#"
        for i,reverse in {false,true} do
            local base,rail = body(i*20)
            local q,b = body(i*20+6)
            base.Anchored = reverse
            base.AssemblyLinearVelocity = v(0,3,0)
            base.AssemblyAngularVelocity = v(0,0,2)
            local c = Instance.new("PrismaticConstraint",workspace)
            c.Attachment0,c.Attachment1 = if reverse then b else rail,if reverse then rail else b
            c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,-4,4
            workspace:StepPhysics(1/60,{q})
            local arm=CFrame.Angles(0,0,2/60).RightVector*4
            near(q.Position,base.Position+v(0,3/60,0)+arm)
            near(q.AssemblyAngularVelocity,v(0,0,2),"rail spin")
            local carried=v(0,3,0)+v(0,0,2):Cross(arm)
            near(q.AssemblyLinearVelocity,carried-arm.Unit*carried:Dot(arm.Unit),"clamped orbital speed")
            near(c:GetDebugAppliedTorque(if reverse then 0 else 1),v(0,0,640),"rail torque")
        end
    "#)
}

#[test]
fn socket_follows_unstepped_attachment_velocity_without_moving_its_owner() {
    run(r#"
        for i,anchored in {true,false} do
            local base,pivot = body(30*i)
            local tip,socket = body(30*i+3)
            pivot.Position = v(3,0,0)
            base.Anchored = anchored
            base.AssemblyLinearVelocity = v(1,2,0)
            base.AssemblyAngularVelocity = v(0,0,2)
            local before = base.CFrame
            local joint = Instance.new("BallSocketConstraint",workspace)
            joint.Attachment0,joint.Attachment1 = pivot,socket
            workspace:StepPhysics(1/60,{tip})
            local arm=CFrame.Angles(0,0,2/60).RightVector*3
            local speed=base.AssemblyLinearVelocity+base.AssemblyAngularVelocity:Cross(arm)
            near(tip.AssemblyLinearVelocity,speed,"moving socket")
            near(joint:GetDebugAppliedForce(1),speed*480,"tip reaction")
            assert(base.CFrame == before)
            near(base.AssemblyLinearVelocity,v(1,2,0),"source velocity")
            near(base.AssemblyAngularVelocity,v(0,0,2),"source spin")
            joint.Attachment1 = nil
            workspace:StepPhysics(1/60,{tip})
            near(joint:GetDebugAppliedForce(1),Vector3.zero,"detached endpoint")
        end
    "#);
}

#[test]
fn mixed_socket_and_distance_links_transfer_load_until_a_rope_releases() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local parts,links,points = {},{},{[0]=a}
        local y = 50
        for i=1,12 do
            local q,b = body(0)
            if i%2==0 then y -= 3 end
            q.Position = v(0,y,0)
            if i==12 then q.CustomPhysicalProperties = PhysicalProperties.new(30,0,0) end
            parts[i],points[i] = q,b
        end
        for _,i in {7,2,5,8,12,1,3,10,9,4,11,6} do
            local j = Instance.new(if i%2==1 then "BallSocketConstraint" elseif i%4==0 then "RodConstraint" else "RopeConstraint",workspace)
            if i%2==0 then j.Length=3 end
            j.Attachment0,j.Attachment1 = points[i-1],points[i]
            if i%2==0 then j.Attachment0,j.Attachment1 = points[i],points[i-1] end
            links[i] = j
        end
        step()
        local load = 0
        for i=12,1,-1 do
            load += parts[i].AssemblyMass*60
            near(parts[i].AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
            near(parts[i].Position,v(0,50-3*math.floor(i/2),0),"pose "..i)
            near(links[i]:GetDebugAppliedForce(i%2),v(0,load,0),"load "..i)
        end
        links[6].Length = 4
        step()
        near(links[6]:GetDebugAppliedForce(0),Vector3.zero,"slack")
        near(parts[5].AssemblyLinearVelocity,Vector3.zero,"supported")
        near(parts[12].AssemblyLinearVelocity,v(0,-1,0),"released")
    "#);
}

#[test]
fn redundant_pivots_share_reactions_independently_of_link_order() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local q,b = body(0)
        local function join(class,x,y)
            local j = Instance.new(class,workspace)
            if class=="RodConstraint" then j.Length=0 end
            j.Attachment0,j.Attachment1 = x,y
            return j
        end
        local first = join("BallSocketConstraint",a,b)
        local second = join("RodConstraint",b,a)
        step()
        near(q.AssemblyLinearVelocity,Vector3.zero,"held")
        near(first:GetDebugAppliedForce(1),v(0,240,0),"first support")
        near(second:GetDebugAppliedForce(0),v(0,240,0),"second support")
        p.Anchored = false
        p.AssemblyLinearVelocity = v(2,0,0)
        step()
        near(q.AssemblyLinearVelocity,v(1,-1,0),"shared motion")
        near(first:GetDebugAppliedForce(1),v(240,0,0),"first impulse")
        near(second:GetDebugAppliedForce(0),v(240,0,0),"second impulse")
        second.Enabled = false
        p.Anchored = true
        p.AssemblyLinearVelocity = Vector3.zero
        q.AssemblyLinearVelocity = Vector3.zero
        step()
        near(first:GetDebugAppliedForce(1),v(0,480,0),"single support")
    "#);
}

#[test]
fn socket_ring_shares_a_three_axis_impact_across_both_paths() {
    run(r#"
        local parts,points = {p},{a}
        for i=2,32 do parts[i],points[i] = body(0) end
        for i=1,32 do
            local link = Instance.new("BallSocketConstraint",workspace)
            link.Attachment0,link.Attachment1 = points[i],points[i%32+1]
        end
        p.AssemblyLinearVelocity = v(32,8,-16)
        step()
        local shared = v(1,.25,-.5)
        for i,q in parts do
            near(q.AssemblyLinearVelocity,shared,"velocity "..i)
            near(q.Position,v(0,50,0)+shared/60,"position "..i)
        end
    "#);
}

#[test]
fn socket_chain_between_two_anchors_holds_its_interior() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local parts,last = {},a
        for i=1,24 do
            local q,b = body(0)
            q.Anchored = i==24
            local link = Instance.new("BallSocketConstraint",workspace)
            link.Attachment0,link.Attachment1 = last,b
            last,parts[i] = b,q
        end
        step()
        for i,q in parts do
            near(q.AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
            near(q.Position,p.Position,"position "..i)
        end
    "#);
}

#[test]
fn socket_branches_balance_heavy_offset_loads_across_a_shared_hub() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local hub,b = body(0)
        local function join(x,y)
            local j = Instance.new("BallSocketConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            return j
        end
        local base = join(a,b)
        local weights,joints = {},{}
        for i,x in {-3,3,-1,1} do
            local q,c = body(x)
            q.CustomPhysicalProperties = PhysicalProperties.new(if i<=2 then 30 else 10,0,0)
            local hook = Instance.new("Attachment",hub)
            hook.Position = v(x,0,0)
            joints[i] = if i%2==1 then join(hook,c) else join(c,hook)
            weights[i] = q
        end
        step()
        near(hub.AssemblyLinearVelocity,Vector3.zero,"hub velocity")
        near(hub.AssemblyAngularVelocity,Vector3.zero,"balanced torque")
        near(hub.Position,p.Position,"support position")
        local load = hub.AssemblyMass*60
        for i,q in weights do
            load += q.AssemblyMass*60
            near(q.AssemblyLinearVelocity,Vector3.zero,"payload "..i)
            near(joints[i]:GetDebugAppliedForce(i%2),v(0,q.AssemblyMass*60,0),"branch "..i)
        end
        near(base:GetDebugAppliedForce(1),v(0,load,0),"total")
    "#);
}

#[test]
fn socket_chain_transfers_an_oblique_impact_without_locking_spin() {
    run(r#"
        local parts,links = {p},{}
        for i=2,10 do
            local q,b = body(2*(i-1))
            parts[i] = q
            local tip = Instance.new("Attachment",parts[i-1])
            tip.Position,b.Position = v(1,0,0),v(-1,0,0)
            local j = Instance.new("BallSocketConstraint",workspace)
            j.Attachment0,j.Attachment1 = tip,b
            links[i] = j
        end
        p.AssemblyLinearVelocity = v(4,6,-3)
        step()
        local total = Vector3.zero
        for _,q in parts do total += q.AssemblyLinearVelocity end
        near(total,v(4,6,-3),"linear momentum")
        assert(p.AssemblyAngularVelocity.Magnitude > 0.1,"free pivot must rotate")
        for i,j in links do
            local x,y = j.Attachment0,j.Attachment1
            near(x.WorldPosition,y.WorldPosition,"pivot "..i)
            near(x.Parent:GetVelocityAtPosition(x.WorldPosition),
                y.Parent:GetVelocityAtPosition(y.WorldPosition),"speed "..i)
        end
    "#);
}

#[test]
fn socket_chain_holds_a_heavy_load_through_distinct_pivots() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local bodies,top,bottom,links = {},{},{[0]=a},{}
        for i=1,12 do
            local q,b = body(0)
            q.Position = p.Position-v(0,2*i-1,0)
            if i==12 then q.CustomPhysicalProperties = PhysicalProperties.new(30,0,0) end
            bodies[i],top[i],bottom[i] = q,b,Instance.new("Attachment",q)
            b.Position,bottom[i].Position = v(0,1,0),v(0,-1,0)
        end
        for _,i in {7,2,5,8,12,1,3,10,9,4,11,6} do
            local j = Instance.new("BallSocketConstraint",workspace)
            j.Attachment0,j.Attachment1 = bottom[i-1],top[i]
            if i%2==0 then j.Attachment0,j.Attachment1 = top[i],bottom[i-1] end
            links[i] = j
        end
        step()
        local weight = 0
        for i=12,1,-1 do
            weight += 60*bodies[i].AssemblyMass
            near(bodies[i].AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
            near(top[i].WorldPosition,bottom[i-1].WorldPosition,"pivot "..i)
            near(links[i]:GetDebugAppliedForce(i%2),v(0,weight,0),"reaction "..i)
        end
    "#);
}

#[test]
fn mechanical_loads_isolate_gravity_and_accumulate_linked_socket_passes() {
    run(r#"
        local q,b = body(0)
        local r,c = body(0)
        local function link(x,y)
            local j = Instance.new("BallSocketConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            return j
        end
        local left,right = link(a,b), link(b,c)
        workspace.Gravity = 60
        p.AssemblyLinearVelocity = v(3,0,0)
        step()
        local free = v(0,-1,0)
        local function delta(part,initial)
            return (part.AssemblyLinearVelocity-initial-free)*480
        end
        near(left:GetDebugAppliedForce(0),delta(p,v(3,0,0)),"left")
        near(right:GetDebugAppliedForce(1),delta(r,Vector3.zero),"right")
        near(left:GetDebugAppliedForce(1)+right:GetDebugAppliedForce(0),delta(q,Vector3.zero),"shared")
        right.Enabled = false
        p.Anchored = true
        p.AssemblyLinearVelocity = Vector3.zero
        q.AssemblyLinearVelocity = Vector3.zero
        workspace:StepPhysics(1/30)
        near(left:GetDebugAppliedForce(0),v(0,-480,0),"fixed reaction")
        near(left:GetDebugAppliedForce(1),v(0,480,0),"supported load")
        near(right:GetDebugAppliedForce(1),Vector3.zero,"disabled")
    "#);
}

#[test]
fn transferred_movers_cannot_recover_loads_from_their_old_world() {
    run(r#"
        local preview = Instance.new("WorldModel", workspace)
        local folder = Instance.new("Folder", preview)
        p.Parent = folder
        local f = Instance.new("VectorForce", p)
        f.Attachment0 = a
        f.Force = v(8,0,0)
        local t = Instance.new("Torque", p)
        t.Attachment0 = a
        t.Torque = v(0,0,16)
        local m = Instance.new("BodyPosition", p)
        m.Position = p.Position + v(0,5,0)
        preview:StepPhysics(1/60)
        assert(f:GetDebugAppliedForce(0).Magnitude > 7)
        assert(t:GetDebugAppliedTorque(0).Magnitude > 15)
        assert(m:GetLastForce().Magnitude > 0)
        local q = body(30)
        folder.Parent = workspace
        workspace:StepPhysics(1/60, {q})
        folder.Parent = preview
        near(f:GetDebugAppliedForce(0), Vector3.zero, "old force")
        near(t:GetDebugAppliedTorque(0), Vector3.zero, "old torque")
        near(m:GetLastForce(), Vector3.zero, "old servo")
        preview:StepPhysics(1/60)
        assert(f:GetDebugAppliedForce(0).Magnitude > 7)
        assert(t:GetDebugAppliedTorque(0).Magnitude > 15)
        assert(m:GetLastForce().Magnitude > 0)
    "#)
}

#[test]
fn constraint_debug_loads_measure_world_forces_moments_and_limited_drives() {
    run(r#"
        local f = Instance.new("VectorForce",p)
        f.Attachment0 = a
        f.RelativeTo = Enum.ActuatorRelativeTo.World
        a.Position = v(0,2,0)
        f.Force = v(8,0,0)
        local t = Instance.new("Torque",p)
        t.Attachment0 = a
        t.RelativeTo = Enum.ActuatorRelativeTo.World
        t.Torque = v(0,0,16)
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0),"applied force")
        near(f:GetDebugAppliedTorque(0),v(0,0,-16),"lever moment")
        near(t:GetDebugAppliedTorque(0),v(0,0,16),"counter torque")
        near(p.AssemblyAngularVelocity,Vector3.zero,"balanced torque")
        assert(not pcall(function() f:GetDebugAppliedForce(2) end))
        local q = body(30)
        f.Force = Vector3.zero
        workspace:StepPhysics(1/60,{q})
        near(f:GetDebugAppliedForce(0),v(8,0,0),"unselected")
        workspace:StepPhysics(1/60,{p})
        near(f:GetDebugAppliedForce(0),Vector3.zero,"cleared force")
        f.Enabled,t.Enabled = false,false
        local lv = linear()
        lv.RelativeTo = Enum.ActuatorRelativeTo.World
        lv.ForceLimitsEnabled = true
        lv.MaxForce = 24
        lv.VectorVelocity = v(100,0,0)
        step()
        near(lv:GetDebugAppliedForce(0),v(24,0,0),"capped drive")
        near(f:GetDebugAppliedForce(0),Vector3.zero,"disabled")
    "#);
}

#[test]
fn legacy_part_velocity_tracks_spin_impulses_and_steps() {
    run(r#"
        p.Velocity = v(6,0,0)
        near(p.AssemblyLinearVelocity,v(6,0,0),"legacy linear write")
        near(p.Velocity,v(6,0,0),"non-spinning velocity")
        near(p.RotVelocity,Vector3.zero,"initial spin")
        step()
        assert(math.abs(p.Position.X-.1)<.001)
        local q = body(6.1)
        q.AssemblyLinearVelocity = p.Velocity
        local w = Instance.new("WeldConstraint",workspace)
        w.Part0,w.Part1 = p,q
        p.RotVelocity = v(0,0,2)
        near(q.AssemblyAngularVelocity,v(0,0,2),"legacy spin write")
        near(q.RotVelocity,p.AssemblyAngularVelocity,"legacy spin read")
        near(p.Velocity,v(6,-6,0),"left velocity")
        near(q.Velocity,v(6,6,0),"right velocity")
        p:ApplyImpulse(v(0,16,0))
        step()
        for _,part in {p,q} do
            near(part.Velocity,part:GetVelocityAtPosition(part.Position),"stepped velocity")
        end
        assert(not pcall(function() p.RotVelocity = v(0,math.huge,0) end))
    "#);
}

#[test]
fn anchor_changes_preserve_spin_and_restore_the_surviving_anchors_motion() {
    run(r#"
        local q = body(6)
        local w = Instance.new("WeldConstraint",workspace)
        w.Part0,w.Part1 = p,q
        p.AssemblyLinearVelocity = v(1,8,0)
        p.AssemblyAngularVelocity = v(0,0,2)
        local left,right = p:GetVelocityAtPosition(p.Position),p:GetVelocityAtPosition(q.Position)
        p.Anchored = true
        near(q.AssemblyLinearVelocity,left,"first anchor")
        near(q:GetVelocityAtPosition(q.Position),right,"tip after anchoring")
        q.Anchored = true
        assert(p.AssemblyRootPart ~= q.AssemblyRootPart)
        near(p.AssemblyLinearVelocity,left,"original anchor")
        near(q.AssemblyLinearVelocity,right,"second anchor")
        q.AssemblyLinearVelocity = v(99,0,0)
        q.AssemblyAngularVelocity = Vector3.zero
        q.Anchored = false
        assert(q.AssemblyRootPart == p)
        near(q.AssemblyLinearVelocity,left,"rejoined translation")
        near(q.AssemblyAngularVelocity,v(0,0,2),"rejoined spin")
    "#);
}

#[test]
fn unanchoring_preserves_point_motion_when_the_root_changes() {
    run(r#"
        local pin,q = body(0),body(6)
        pin.Anchored = true
        q.RootPriority = 100
        pin.AssemblyLinearVelocity = v(3,4,0)
        pin.AssemblyAngularVelocity = v(0,0,2)
        local weld = Instance.new("WeldConstraint",workspace)
        weld.Part0,weld.Part1 = pin,q
        local tip = pin:GetVelocityAtPosition(q.Position)
        pin.Anchored = false
        assert(pin.AssemblyRootPart == q)
        near(q.AssemblyLinearVelocity,v(3,10,0),"new center")
        near(q.AssemblyAngularVelocity,v(0,0,2),"spin")
        near(q:GetVelocityAtPosition(pin.Position),v(3,4,0),"old center")
        near(q:GetVelocityAtPosition(q.Position),tip,"tip")
    "#);
}

#[test]
fn released_fragment_inherits_preexisting_anchor_motion_at_its_center() {
    run(r#"
        for i,spin in {0,2,-2,0} do
            local pin = body(30*i)
            pin.Anchored = true
            local base = if i==4 then Vector3.zero else v(3,4,0)
            pin.AssemblyLinearVelocity = base
            pin.AssemblyAngularVelocity = v(0,0,spin)
            local a,b = body(30*i+4),body(30*i+8)
            local function weld(x,y)
                local w = Instance.new("WeldConstraint",workspace)
                w.Part0,w.Part1 = x,y
                return w
            end
            weld(a,b)
            if i>=3 then
                a.AssemblyLinearVelocity = v(-9,0,1)
                a.AssemblyAngularVelocity = v(1,0,0)
            end
            local cut = weld(pin,a)
            for _,part in {a,b} do
                near(part.AssemblyLinearVelocity,base,"welded translation")
                near(part.AssemblyAngularVelocity,v(0,0,spin),"welded spin")
            end
            local expected = pin:GetVelocityAtPosition(a.Position:Lerp(b.Position,.5))
            near(expected,base+v(0,6*spin,0),"anchor point velocity")
            if i==1 then cut.Enabled = false
            elseif i==2 then cut:Destroy()
            elseif i==3 then pin.Parent = nil
            else cut.Parent = nil end
            for _,part in {a,b} do
                near(part.AssemblyLinearVelocity,expected,"released translation")
                near(part.AssemblyAngularVelocity,v(0,0,spin),"released spin")
            end
            near(pin.AssemblyLinearVelocity,base,"anchor unchanged")
            if i==3 then
                pin.Parent = workspace
                near(b.AssemblyLinearVelocity,base,"reparented anchor")
                near(b.AssemblyAngularVelocity,v(0,0,spin),"reparented spin")
            end
        end
    "#);
}

#[test]
fn releasing_stationary_anchored_chain_wakes_only_the_free_fragment() {
    for release in ["joint.Enabled=false", "joint:Destroy()", "anchor:Destroy()", "joint.Parent=nil",
        "joint.Parent=workspace; anchor:Destroy()", "anchor.Parent=nil",
        "anchor.Anchored=false", "joint.Parent=holder; holder.Parent=nil"] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity = 100
            local function box(x)
                local p = Instance.new("Part",workspace)
                p.Size = Vector3.one*2
                p.Position = Vector3.new(x,50,0)
                return p
            end
            local function weld(a,b)
                local w = Instance.new("WeldConstraint",a)
                w.Part0,w.Part1 = a,b
                return w
            end
            anchor,link,wall,untouched = box(0),box(4),box(8),box(12)
            anchor.Anchored = true
            joint = weld(anchor,link)
            weld(link,wall)
            holder = Instance.new("Folder",workspace)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load("assert(wall.Position.Y==50)").exec().unwrap();
        lua.load(release).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load(r#"
            assert(wall.Position.Y<49.6,"fragment did not fall")
            assert(math.abs(link.Position.Y-wall.Position.Y)<.001)
            assert(untouched.Position.Y==50)
            if anchor.Parent and anchor.Anchored then assert(anchor.Position.Y==50) end
            if anchor.Parent and not anchor.Anchored then
                assert(math.abs(anchor.Position.Y-wall.Position.Y)<.001)
            end
        "#).set_name(release).exec().unwrap();
    }
}

#[test]
fn pinned_members_do_not_spend_manual_work_budget() {
    run(r#"
        local parts = {p}
        local anchor = body(100)
        anchor.Anchored = true
        for i=1,18 do
            local q = body(100+i*5)
            local weld = Instance.new("WeldConstraint",q)
            weld.Part0,weld.Part1 = anchor,q
            table.insert(parts,q)
        end
        p.AssemblyLinearVelocity = v(1,0,0)
        workspace:StepPhysics(60,parts)
        workspace:StepPhysics(60)
        near(p.Position,v(120,50,0),"free body")
        near(parts[2].Position,v(105,50,0),"pinned body")
        anchor.Anchored = false
        anchor.AssemblyLinearVelocity = v(1,0,0)
        for _,selection in {parts,{parts[2]},{anchor},{anchor,parts[2]},false} do
            local ok,msg = pcall(function() workspace:StepPhysics(60,selection or nil) end)
            assert(not ok and string.find(msg,"work limit"),tostring(msg))
            near(anchor.Position,v(100,50,0),"rejected assembly")
        end
        -- A shorter step fits, even when every member is selected.
        table.insert(parts,anchor)
        workspace:StepPhysics(30,parts)
        near(anchor.Position,v(130,50,0),"welded root")
        near(parts[2].Position,v(135,50,0),"welded member")
        -- Splitting the selected member must immediately release its budget.
        parts[2].WeldConstraint:Destroy()
        parts[2].AssemblyLinearVelocity = v(1,0,0)
        workspace:StepPhysics(60,{parts[2]})
        near(parts[2].Position,v(195,50,0),"detached member")
        near(anchor.Position,v(130,50,0),"unselected assembly")
    "#);
}

#[test]
fn breaking_idle_rigid_support_releases_only_the_detached_branch() {
    for release in ["joint.Enabled=false", "joint:Destroy()", "joint.Part1=nil", "anchor:Destroy()"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=60
            local function part(x, fixed)
                local p=Instance.new("Part",workspace)
                p.Anchored,p.CanCollide=fixed,false
                p.Position=Vector3.new(x,50,0)
                return p
            end
            local function link(a,b)
                local w=Instance.new("WeldConstraint",workspace)
                w.Part0,w.Part1=a,b
                return w
            end
            anchor=part(0,true)
            bob,tip=part(4,false),part(8,false)
            joint=link(anchor,bob)
            link(bob,tip)
            fixed=part(16,false)
            link(part(12,true),fixed)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        lua.load("assert(bob.Position.Y==50 and tip.Position.Y==50)").exec().unwrap();
        lua.load(release).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        assert!(lua.load("return bob.Position.Y<50 and tip.Position.Y==bob.Position.Y and fixed.Position.Y==50")
            .eval::<bool>().unwrap(), "{release}");
    }
}

#[test]
fn anchored_weld_chain_blocks_motion_until_detached() {
    let (lua,ctx,sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local function box(x,z)
            local p = Instance.new("Part",workspace)
            p.Size = Vector3.one*2
            p.Position = Vector3.new(x,50,z)
            p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
            return p
        end
        local function weld(a,b)
            local w = Instance.new("WeldConstraint",a)
            w.Part0,w.Part1 = a,b
            return w
        end
        anchor,link,wall = box(6,8),box(6,4),box(6,0)
        anchor.Anchored = true
        joint = weld(anchor,link)
        weld(link,wall)
        moving = box(0,0)
        function launch()
            moving.Position = Vector3.new(0,50,0)
            moving.AssemblyLinearVelocity = Vector3.xAxis*40
        end
        function stopped()
            assert(math.abs(moving.Position.X-4)<.01,"missed welded wall: "..moving.Position.X)
            assert(moving:GetTouchingParts()[1]==wall,"wrong contact")
            assert(not wall.Anchored and wall.Position.X==6)
        end
        launch()
        workspace:StepPhysics(.2)
        stopped()
        launch()
        workspace:StepPhysics(.2,{moving,wall})
        stopped()
        launch()
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,12,1./60.);
    lua.load(r#"
        stopped()
        joint.Enabled = false
        launch()
        workspace:StepPhysics(.2)
        assert(wall.Position.X>6.1,"detached wall stayed fixed")
    "#).exec().unwrap();
}

#[test]
fn overloaded_frame_keeps_deferred_solids_and_welded_members_in_the_scene() {
    let (lua,ctx,sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        setphysicsenabled(true)
        local function box(x,z)
            local p = Instance.new("Part",workspace)
            p.Size = Vector3.one*2
            p.Position = Vector3.new(x,50,z)
            p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
            return p
        end
        moving = box(0,0)
        moving.AssemblyLinearVelocity = Vector3.xAxis*40
        for i=1,511 do
            local p = box(0,i*5)
            p.CanCollide,p.CanTouch = false,false
        end
        support = box(6,-5)
        wall = box(6,0)
        wall.CanTouch = false
        local weld = Instance.new("WeldConstraint",support)
        weld.Part0,weld.Part1 = support,wall
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,0.25);
    lua.load(r#"
        assert(math.abs(moving.Position.X-4)<.01,"missed deferred wall: "..moving.Position.X)
        assert(wall.Position.X==6 and support.Position.X==6)
        assert(#moving:GetTouchingParts()==0)
        support.AssemblyLinearVelocity = Vector3.xAxis*8
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,0.25);
    lua.load(r#"
        assert(math.abs(wall.Position.X-8)<.01,"deferred wall stayed fixed")
        assert(math.abs(support.Position.X-wall.Position.X)<.001,"split welded assembly")
    "#).exec().unwrap();
}

#[test]
fn automatic_frames_advance_late_bodies_and_share_overloaded_frames() {
    let (lua,ctx,sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        parts = {}
        for i=1,530 do
            local p = Instance.new("Part",workspace)
            p.CanCollide,p.CanTouch = false,false
            p.Position = Vector3.new(0,50,i*4)
            p.AssemblyLinearVelocity = Vector3.xAxis*6
            parts[i] = p
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        for i,p in parts do
            assert(math.abs(p.Position.X-.2)<.001,"normal frame skipped "..i)
        end
        assert(workspace:GetPhysicsThrottling()==100)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,0.25);
    lua.load(r#"
        for i,p in parts do
            assert(p.Position.X>1.69,"overload starved "..i)
        end
        assert(workspace:GetPhysicsThrottling()==97,workspace:GetPhysicsThrottling())
        workspace:StepPhysics(.01,{parts[1]})
        assert(workspace:GetPhysicsThrottling()==97)
        for i=2,#parts do parts[i]:Destroy() end
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,0.5);
    lua.load("assert(workspace:GetPhysicsThrottling()==50)").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
    lua.load("assert(workspace:GetPhysicsThrottling()==100)").exec().unwrap();
}

#[test]
fn manual_step_reaches_late_bodies_with_water_and_socket_chains() {
    run(r#"
        workspace.Terrain:FillBlock(CFrame.new(0,8,0),v(4,4,4),Enum.Material.Water)
        local parts = {}
        for i=1,520 do
            local q = body(i*5)
            q.CanTouch = false
            q.AssemblyLinearVelocity = v(6,0,0)
            parts[i] = q
        end
        for i=518,519 do
            local c = Instance.new("BallSocketConstraint",workspace)
            c.Attachment0 = parts[i].Attachment
            c.Attachment1 = parts[i+1].Attachment
        end
        for _,selection in {parts,false} do
            local ok,msg = pcall(function() workspace:StepPhysics(2,selection or nil) end)
            assert(not ok and string.find(msg,"work limit"),tostring(msg))
            near(parts[1].Position,v(5,50,0),"partial step")
            near(parts[520].Position,v(2600,50,0),"partial socket step")
        end
        workspace:StepPhysics(1/60,parts)
        for i=1,517 do
            near(parts[i].Position,v(i*5+.1,50,0),"filtered body "..i)
        end
        assert((parts[518].Position-parts[520].Position).Magnitude < .01,"late sockets")
        workspace:StepPhysics(1/60)
        near(parts[517].Position,v(2585.2,50,0),"unfiltered body")
    "#);
}

#[test]
fn long_steps_check_work_before_mutation_and_only_charge_selected_bodies() {
    run(r#"
        p.AssemblyLinearVelocity = v(1,0,0)
        local parts = {p}
        for i=1,18 do
            local q = body(100+i*5)
            table.insert(parts,q)
        end
        for _,selection in {parts, false} do
            local ok,msg = pcall(function()
                workspace:StepPhysics(60,selection or nil)
            end)
            assert(not ok and string.find(msg,"work limit"),tostring(msg))
            near(p.Position,v(0,50,0),"failed preflight")
        end
        workspace:StepPhysics(60,{p,p})
        near(p.Position,v(60,50,0),"full duration")
        near(parts[2].Position,v(105,50,0),"unselected")
    "#);
}

#[test]
fn manual_pose_batches_include_standalone_kinematic_animation_constraints() {
    run(r#"
        local pin, base = body(20)
        local arm, tip = body(20)
        pin.Anchored = true
        local link = Instance.new("AnimationConstraint", pin)
        link.Attachment0, link.Attachment1 = base, tip
        link.IsKinematic = true
        link.Transform = CFrame.new(0,3,0)
        workspace:StepPhysics(1/60, {p})
        near(arm.Position, v(20,50,0), "skipped animation")
        workspace:StepPhysics(1/60, {arm})
        near(arm.Position, v(20,53,0), "selected animation")
        base.Position = v(0,1,0)
        workspace:StepPhysics(1/60, {pin})
        near(arm.Position, v(20,54,0), "socket edit")
    "#);
}

#[test]
fn manual_pose_batches_preserve_unselected_rigs_and_other_worlds() {
    run(r#"
        local preview = Instance.new("WorldModel", workspace)
        local function rig(scene, x)
            local pin = Instance.new("Part", scene)
            pin.Anchored = true
            pin.Position = v(x,50,0)
            local arm = Instance.new("Part", scene)
            arm.Position = pin.Position
            local motor = Instance.new("Motor6D", pin)
            motor.Part0, motor.Part1 = pin, arm
            motor.Transform = CFrame.new(0,3,0)
            return arm, motor
        end
        local a = rig(workspace, 20)
        local b, motor = rig(workspace, 40)
        local c = rig(preview, 60)
        workspace:StepPhysics(1/60, {})
        assert(a.Position.Y == 50 and b.Position.Y == 50 and c.Position.Y == 50, "empty selection")
        workspace:StepPhysics(1/60, {a})
        assert(a.Position.Y == 53 and b.Position.Y == 50 and c.Position.Y == 50, "selected rig")
        motor.Transform = CFrame.new(0,5,0)
        workspace:StepPhysics(1/60)
        assert(b.Position.Y == 55 and c.Position.Y == 50, "pending target overwritten")
        preview:StepPhysics(1/60)
        assert(c.Position.Y == 53, "preview target lost")
    "#);
}

#[test]
fn filtered_motor_chain_tracks_splits_and_rejoins_without_stepping_other_rigs() {
    run(r#"
        local function chain(x)
            local base = body(x)
            base.Anchored = true
            local prev, motors = base, {}
            for i=1,8 do
                local part = body(x)
                part.CanCollide = false
                local motor = Instance.new("Motor6D", prev)
                motor.Part0, motor.Part1 = prev, part
                motor.MaxVelocity, motor.DesiredAngle = .01, 1
                motors[i], prev = motor, part
            end
            return motors, prev
        end
        local motors, tip = chain(30)
        local other, endPart = chain(60)
        local function check(list, first, last, expected)
            for i=first,last do
                assert(math.abs(list[i].CurrentAngle - expected) < .0001, i)
            end
        end
        workspace:StepPhysics(1/60, {tip})
        check(motors,1,8,.01)
        check(other,1,8,0)
        motors[4].Enabled = false
        workspace:StepPhysics(1/60, {tip})
        check(motors,1,4,.01)
        check(motors,5,8,.02)
        motors[4].Enabled = true
        workspace:StepPhysics(1/60, {tip,tip,endPart})
        check(motors,1,4,.02)
        check(motors,5,8,.03)
        check(other,1,8,.01)
    "#);
}

#[test]
fn long_manual_step_advances_motion_and_motors_for_the_same_duration() {
    run(r#"
        local q = body(30)
        local pin = body(60)
        local arm = body(60)
        pin.Anchored = true
        local motor = Instance.new("Motor6D", pin)
        motor.Part0,motor.Part1 = pin,arm
        motor.MaxVelocity = .005
        motor.DesiredAngle = 2
        p.AssemblyLinearVelocity = v(4,0,0)
        q.AssemblyLinearVelocity = v(4,0,0)
        workspace:StepPhysics(3.25,{p,arm})
        near(p.Position,v(13,50,0),"long step")
        near(q.Position,v(30,50,0),"unselected")
        assert(math.abs(motor.CurrentAngle-.975)<.001, motor.CurrentAngle)
        for i=1,13 do workspace:StepPhysics(.25,{q}) end
        near(q.Position-p.Position,v(30,0,0),"split steps")
        local before = motor.CurrentAngle
        assert(not pcall(function() workspace:StepPhysics(1e30) end),"unbounded step")
        near(p.Position,v(13,50,0),"rejected step")
        assert(motor.CurrentAngle==before)
    "#);
}

#[test]
fn explicit_steps_include_received_drives_and_joints_only_for_selected_parts() {
    let mut nodes = Vec::new();
    for (id, x, anchored) in [("Driven",0,false), ("Pin",20,true), ("Bob",30,false)] {
        nodes.push(json!({
            "id":id,"name":id,"class_name":"Part","parent":"ws","server_owned":true,
            "properties":{"Anchored":anchored,"CanCollide":false,"CanTouch":true,
                "Size":{"$vector3":[2,2,2]},"Position":{"$vector3":[x,50,0]},
                "CFrame":{"$cframe":{"position":[x,50,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}
        }));
        nodes.push(json!({
            "id":format!("att{id}"),"name":"Socket","class_name":"Attachment",
            "parent":id,"server_owned":true,"properties":{"Position":{"$vector3":[0,0,0]}}
        }));
    }
    nodes.push(json!({
        "id":"drive","name":"Drive","class_name":"LinearVelocity","parent":"Driven","server_owned":true,
        "properties":{"Enabled":true,"Attachment0":{"$ref":"attDriven"},"ForceLimitsEnabled":false,
            "RelativeTo":{"$enum":{"type":"ActuatorRelativeTo","name":"World","value":2}},
            "VelocityConstraintMode":2,"VectorVelocity":{"$vector3":[10,0,0]}}
    }));
    nodes.push(json!({
        "id":"rod","name":"Rod","class_name":"RodConstraint","parent":"Pin","server_owned":true,
        "properties":{"Enabled":true,"Attachment0":{"$ref":"attPin"},"Attachment1":{"$ref":"attBob"},"Length":4}
    }));
    let (lua,ctx,sched) = tests::setup_world(nodes);
    lua.load("workspace.Gravity = 0").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        local p,b,r = workspace.Driven,workspace.Bob,workspace.Pin.Rod
        assert(p.Drive.Active and r.Active)
        assert(p.Position.X == 0 and b.Position.X == 30, "automatic step adopted snapshot")
        workspace:StepPhysics(.1,{p})
        assert(math.abs(p.Position.X-1)<.001, "drive ignored: "..p.Position.X)
        assert(b.Position.X == 30, "unselected joint stepped")
        workspace:StepPhysics(.1,{b})
        assert(math.abs(r.CurrentDistance-4)<.001, "rod ignored: "..r.CurrentDistance)
        assert(math.abs(p.Position.X-1)<.001, "unselected drive stepped")
        local preview = Instance.new("WorldModel", workspace)
        workspace.Pin.Parent = preview
        p.Drive.Enabled = false
        p.AssemblyLinearVelocity = Vector3.zero
        b.Position = Vector3.new(30,50,0)
        b.AssemblyLinearVelocity = Vector3.zero
        assert(not r.Active and not p.Drive.Active)
        workspace:StepPhysics(.1)
        assert(math.abs(p.Position.X-1)<.001, "disabled drive stepped")
        assert(math.abs(b.Position.X-30)<.001, "cross-world rod stepped")
        workspace.Bob.Parent = preview
        assert(r.Active)
        preview:StepPhysics(.1)
        assert(math.abs(r.CurrentDistance-4)<.001, "preview rod ignored")
    "#).exec().unwrap();
}

#[test]
fn braking_at_stops_respects_force_torque_and_acceleration_budgets() {
    run(r#"
        p.Anchored=true
        for _,angular in {false,true} do
            local q,b=body(0)
            local c=Instance.new("CylindricalConstraint",q)
            c.Attachment0,c.Attachment1=a,b
            c[angular and "AngularActuatorType" or "ActuatorType"]=Enum.ActuatorType.Motor
            c[angular and "AngularLimitsEnabled" or "LimitsEnabled"]=true
            c[angular and "LowerAngle" or "LowerLimit"]=0
            c[angular and "UpperAngle" or "UpperLimit"]=10
            c[angular and "AngularVelocity" or "Velocity"]=-10
            local k=angular and "AssemblyAngularVelocity" or "AssemblyLinearVelocity"
            local cap=angular and "MotorMaxTorque" or "MotorMaxForce"
            local accel=angular and "MotorMaxAngularAcceleration" or "MotorMaxAcceleration"
            -- Mass 8 and axial inertia 16/3. In 1/240 s the first
            -- impulse can brake by 1, the second by only 0.5.
            for _,limited in {false,true} do
                q.CFrame=p.CFrame
                q[k]=v(4,0,0)
                c[cap]=angular and 1280 or 1920
                c[accel]=limited and 120 or 10000
                workspace:StepPhysics(1/240)
                near(q[k],v(limited and 3.5 or 3,0,0),cap)
            end
            q:Destroy()
        end
    "#);
}

#[test]
fn powered_stops_do_not_launch_stationary_bodies_but_release_inward() {
    run(r#"
        p.Anchored=true
        for _,class in {"PrismaticConstraint","HingeConstraint","CylindricalConstraint"} do
            for _,angular in {false,true} do
                if angular and class=="PrismaticConstraint" or not angular and class=="HingeConstraint" then continue end
                for _,fixed in {true,false} do
                    for _,direction in {-1,1} do
                        for _,mode in {Enum.ActuatorType.Motor,Enum.ActuatorType.Servo} do
                            local left,x=body(0)
                            left.Anchored=fixed
                            local right,y=body(0)
                            local c=Instance.new(class,left)
                            c.Attachment0,c.Attachment1=x,y
                            local spin=angular and class=="CylindricalConstraint"
                            c[spin and "AngularActuatorType" or "ActuatorType"]=mode
                            c[spin and "AngularLimitsEnabled" or "LimitsEnabled"]=true
                            c[spin and "AngularRestitution" or "Restitution"]=1
                            c[angular and "LowerAngle" or "LowerLimit"]=direction==1 and -20 or 0
                            c[angular and "UpperAngle" or "UpperLimit"]=direction==1 and 0 or 20
                            c[angular and "MotorMaxTorque" or "MotorMaxForce"]=1e6
                            c[angular and "ServoMaxTorque" or "ServoMaxForce"]=1e6
                            c[angular and "AngularSpeed" or "Speed"]=8
                            local function drive(d)
                                c[angular and "AngularVelocity" or "Velocity"]=8*d
                                c[angular and "TargetAngle" or "TargetPosition"]=10*d
                                workspace:StepPhysics(1/240)
                                local k=angular and "AssemblyAngularVelocity" or "AssemblyLinearVelocity"
                                return (right[k]-left[k]).X
                            end
                            local label=class.." "..tostring(mode).." "..tostring(fixed).." "..direction
                            local blocked=drive(direction)
                            assert(math.abs(blocked)<.001,label.." launched "..blocked)
                            local velocity=angular and "AssemblyAngularVelocity" or "AssemblyLinearVelocity"
                            right[velocity]=v(-4*direction,0,0)
                            local braking=drive(direction)
                            assert(math.abs(braking)<.001,label.." failed to brake "..braking)
                            for _,command in {0,-direction,direction} do
                                left.CFrame,right.CFrame=p.CFrame,p.CFrame
                                left[velocity]=Vector3.zero
                                right[velocity]=v(4*direction,0,0)
                                local impact=drive(command)
                                assert(math.abs(impact+4*direction)<.01,label.." impact "..impact.." command "..command)
                            end
                            assert(drive(-direction)*direction<-.1,label.." stuck")
                            left:Destroy()
                            right:Destroy()
                        end
                    end
                end
            end
        end
    "#);
}

#[test]
fn automatic_terrain_drives_sleep_without_motion_and_wake_when_reenabled() {
    for (class, angular) in [
        ("PrismaticConstraint", false),
        ("CylindricalConstraint", false),
        ("CylindricalConstraint", true),
        ("HingeConstraint", true),
    ] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("class",class).unwrap();
        lua.globals().set("angular",angular).unwrap();
        let joint = lua.load(r#"
            workspace.Gravity=0
            p=Instance.new("Part",workspace)
            p.Position=Vector3.new(0,50,0)
            p.CanCollide=false
            c=Instance.new(class,workspace)
            c.Attachment0=Instance.new("Attachment",workspace.Terrain)
            c.Attachment0.Position=p.Position
            c.Attachment1=Instance.new("Attachment",p)
            mode=angular and class=="CylindricalConstraint" and "AngularActuatorType" or "ActuatorType"
            accel=mode=="AngularActuatorType" and "MotorMaxAngularAcceleration" or "MotorMaxAcceleration"
            speed=angular and "AngularSpeed" or "Speed"
            gain=angular and "AngularResponsiveness" or "LinearResponsiveness"
            c[mode]=Enum.ActuatorType.Motor
            c[angular and "MotorMaxTorque" or "MotorMaxForce"]=1000
            c[angular and "AngularVelocity" or "Velocity"]=2
            c[accel]=0
            return c
        "#).eval::<Value>().unwrap();
        let id = world::instance_id(&joint).unwrap();
        let awake = || mechanical_constraint_wants_wake(&ctx, &id, class,
            &read_ref(&ctx,&id,"Attachment0").unwrap(), &read_ref(&ctx,&id,"Attachment1").unwrap());
        assert!(!awake(),"{class} zero acceleration");
        lua.load("c[accel]=100").exec().unwrap();
        assert!(awake());
        lua.load(r#"
            c[mode]=Enum.ActuatorType.Servo
            c[angular and "ServoMaxTorque" or "ServoMaxForce"]=1000
            c[angular and "TargetAngle" or "TargetPosition"]=10
            c[speed]=0
        "#).exec().unwrap();
        assert!(!awake(),"{class} zero speed");
        lua.load("c[speed]=2; c[gain]=0").exec().unwrap();
        assert!(!awake(),"{class} zero gain");
        lua.load("c.Attachment0.Position=Vector3.new(0,51,0)").exec().unwrap();
        assert!(awake(),"{class} displaced pin still needs correction");
        lua.load("c.Attachment0.Position=Vector3.new(0,50,0)").exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        lua.load("c[gain]=20").exec().unwrap();
        lua.load(r#"
            c[mode=="AngularActuatorType" and "AngularLimitsEnabled" or "LimitsEnabled"]=true
            c[angular and "LowerAngle" or "LowerLimit"]=-20
            c[angular and "UpperAngle" or "UpperLimit"]=0
        "#).exec().unwrap();
        assert!(!awake(),"{class} drive blocked by upper stop");
        lua.load("c[mode=='AngularActuatorType' and 'AngularLimitsEnabled' or 'LimitsEnabled']=false").exec().unwrap();
        if angular {
            lua.load("c.TargetAngle=360").exec().unwrap();
            assert!(!awake(),"{class} equivalent angle");
            lua.load("c.TargetAngle=10").exec().unwrap();
        }
        assert!(awake());
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        lua.load("assert((angular and c.CurrentAngle or c.CurrentPosition) > .01,class)").exec().unwrap();
    }
}

#[test]
fn terrain_attachments_provide_fixed_constraint_endpoints() {
    run(r#"
        local pin = Instance.new("Attachment",workspace.Terrain)
        pin.Position = v(10,50,0)
        local rod = Instance.new("RodConstraint",p)
        rod.Attachment0,rod.Attachment1 = a,pin
        rod.Length = 4
        assert(math.abs(rod.CurrentDistance-10)<.001,tostring(rod.CurrentDistance))
        step()
        near(p.Position,v(6,50,0),"terrain pin")
        near(pin.WorldPosition,v(10,50,0),"fixed endpoint")
        local inner = Instance.new("Attachment",pin)
        inner.Position = v(3,0,0)
        rod.Attachment0,rod.Attachment1 = inner,a
        workspace:StepPhysics(1/60,{p})
        near(p.Position,v(9,50,0),"nested terrain pin")
        near(inner.WorldPosition,v(13,50,0),"nested fixed endpoint")
        assert(math.abs(rod.CurrentDistance-4)<.001)
    "#);
}

#[test]
fn constraint_readings_follow_stationary_attachments_without_a_step() {
    run(r#"
        local q,b = body(4)
        p.Anchored, q.Anchored = true, true
        local function joint(class)
            local c = Instance.new(class,p)
            c.Attachment0, c.Attachment1 = a,b
            return c
        end
        local rope = joint("RopeConstraint")
        local rod = joint("RodConstraint")
        local spring = joint("SpringConstraint")
        local slider = joint("PrismaticConstraint")
        local cylinder = joint("CylindricalConstraint")
        local hinge = joint("HingeConstraint")
        local torsion = joint("TorsionSpringConstraint")
        local function check(length,position,angle)
            assert(math.abs(rope.CurrentDistance-length)<.001,"rope")
            assert(math.abs(rod.CurrentDistance-length)<.001,"rod")
            assert(math.abs(spring.CurrentLength-length)<.001,"spring")
            assert(math.abs(slider.CurrentPosition-position)<.001,"slider")
            assert(math.abs(cylinder.CurrentPosition-position)<.001,"cylinder slide")
            assert(math.abs(cylinder.CurrentAngle-angle)<.001,"cylinder angle")
            assert(math.abs(hinge.CurrentAngle-angle)<.001,"hinge")
            assert(math.abs(torsion.CurrentAngle-math.abs(angle))<.001,"torsion")
        end
        check(4,4,0)
        b.CFrame = CFrame.new(-7,4,0)*CFrame.Angles(math.rad(35),0,0)
        check(5,-3,35)
        q.CFrame = CFrame.new(10,50,0)
        check(5,3,35)
        rope.Attachment1 = nil
        assert(rope.CurrentDistance == 0)
    "#);
}

#[test]
fn direct_bone_constraint_applies_animated_force_at_the_moving_tip() {
    run(r#"
        local bone = Instance.new("Bone",p)
        bone.CFrame = CFrame.new(1,0,0)
        bone.Transform = CFrame.new(1,0,0)*CFrame.Angles(0,0,math.pi/2)
        local f = Instance.new("VectorForce",p)
        f.Attachment0 = bone
        f.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
        f.Force = v(480,0,0)
        near(bone.WorldPosition,v(1,50,0))
        near(bone.TransformedWorldCFrame.Position,v(2,50,0))
        step()
        near(p.AssemblyLinearVelocity,v(0,1,0))
        near(p.AssemblyAngularVelocity,v(0,0,3))
    "#);
}

#[test]
fn nested_bone_endpoint_tracks_parent_and_tip_in_physical_socket() {
    run(r#"
        p.Anchored = true
        local q,b = body(12)
        local base = Instance.new("Bone",p)
        base.Position = v(2,0,0)
        base.Transform = CFrame.Angles(0,0,math.pi/2)
        local tip = Instance.new("Bone",base)
        tip.Position = v(1,0,0)
        tip.Transform = CFrame.new(2,0,0)
        local socket = Instance.new("BallSocketConstraint",workspace)
        socket.Attachment0,socket.Attachment1 = tip,b
        step()
        near(q.Position,v(2,53,0))
        tip.Transform = CFrame.new(4,0,0)
        step()
        near(q.Position,v(2,55,0))
        near(tip.WorldPosition,v(3,50,0))
    "#);
}

#[test]
fn rigid_bone_endpoint_updates_without_changing_rest_frame() {
    run(r#"
        p.Anchored = true
        local q,b = body(12)
        local bone = Instance.new("Bone",p)
        bone.Position = v(3,0,0)
        local joint = Instance.new("RigidConstraint",workspace)
        joint.Attachment0,joint.Attachment1 = bone,b
        step()
        near(q.Position,v(3,50,0))
        bone.Transform = CFrame.new(1,2,3)*CFrame.Angles(0,0,math.pi/2)
        step()
        near(q.Position,v(4,52,3))
        near(b.WorldAxis,v(0,1,0))
        near(bone.WorldPosition,v(3,50,0))
        bone.Transform = CFrame.identity
        step()
        near(q.Position,v(3,50,0))
    "#);
}

#[test]
fn legacy_motor6d_advances_once_per_frame_and_stops_signaling_at_goal() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.Anchored = true
        p.CFrame = CFrame.new(0,50,0)
        q = Instance.new("Part",workspace)
        m = Instance.new("Motor6D",p)
        m.Part0,m.Part1 = p,q
        m.MaxVelocity = .125
        m.DesiredAngle = -.25
        count = 0
        m:GetPropertyChangedSignal("CurrentAngle"):Connect(function() count += 1 end)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    lua.load(r#"
        assert(count == 2,count)
        assert(math.abs(m.CurrentAngle+.25)<.001)
        assert((q.CFrame.RightVector-Vector3.new(math.cos(.25),-math.sin(.25),0)).Magnitude < .001)
        m.MaxVelocity = 0
        m.DesiredAngle = 1
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load("assert(count == 2 and math.abs(m.CurrentAngle+.25)<.001)").exec().unwrap();
}

#[test]
fn legacy_motor_steps_local_angle_with_speed_filter_and_stop() {
    run(r#"
        p.Anchored = true
        local q = body(3)
        local r = body(12)
        local m = Instance.new("Motor",p)
        m.Part0,m.Part1 = p,q
        m.C0 = CFrame.new(1,0,0)
        m.C1 = CFrame.new(-2,0,0)
        m.MaxVelocity = .25
        m:SetDesiredAngle(.6)
        workspace:StepPhysics(1/60,{r})
        assert(m.CurrentAngle == 0)
        step()
        assert(math.abs(m.CurrentAngle-.25)<.001,tostring(m.CurrentAngle))
        near(q.Position,v(1+2*math.cos(.25),50+2*math.sin(.25),0))
        m.Enabled = false
        step()
        assert(math.abs(m.CurrentAngle-.25)<.001)
        m.Enabled = true
        workspace:StepPhysics(1/30)
        assert(math.abs(m.CurrentAngle-.6)<.001,tostring(m.CurrentAngle))
        m.DesiredAngle = -.5
        workspace:StepPhysics(1/120)
        assert(math.abs(m.CurrentAngle-.475)<.001)
    "#);
}

#[test]
fn rigid_constraint_joins_rotated_sockets_and_releases_on_disable() {
    run(r#"
        local q,b = body(12)
        p.RootPriority = 100
        a.CFrame = CFrame.new(3,0,0)*CFrame.Angles(0,0,math.pi/2)
        b.Position = v(1,0,0)
        local j = Instance.new("RigidConstraint",workspace)
        j.Attachment0,j.Attachment1 = a,b
        step()
        assert(j.Active and q.AssemblyRootPart == p,"joint registration")
        local connected = p:GetConnectedParts(true)
        assert(#connected == 2 and connected[1] == p and connected[2] == q,"connected")
        assert(math.abs(p.AssemblyMass-16) < .001)
        near(a.WorldPosition,b.WorldPosition)
        near(a.WorldAxis,b.WorldAxis)
        near(q.Position,v(3,49,0))
        a.Position = v(6,0,0)
        step()
        near(q.Position,v(6,49,0))
        p.Position = v(10,50,0)
        near(q.Position,v(16,49,0))
        j.Enabled = false
        step()
        assert(q.AssemblyRootPart == q and not j.Active)
        p.CFrame = CFrame.new(20,50,0)
        near(q.Position,v(16,49,0))
        j.Enabled = true
        step()
        near(a.WorldPosition,b.WorldPosition)
    "#);
}

#[test]
fn rigid_socket_stops_at_independent_spatial_ancestors() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        root = Instance.new("Part", workspace)
        root.Anchored = true
        root.Position = Vector3.yAxis*50
        tip = Instance.new("Part", workspace)
        tip.CanCollide = false
        carrier = Instance.new("Folder", root)
        socket = Instance.new("Attachment", carrier)
        joint = Instance.new("RigidConstraint", workspace)
        joint.Attachment0 = socket
        joint.Attachment1 = Instance.new("Attachment", tip)
    "#).exec().unwrap();
    for class in ["Model", "Camera"] {
        lua.globals().set("kind", class).unwrap();
        lua.load(r#"
            assert(joint.Active)
            local barrier = Instance.new(kind, root)
            local pose = CFrame.new(1, 25, 3)
            if kind == "Model" then barrier.WorldPivot = pose else barrier.CFrame = pose end
            carrier.Parent = barrier
            assert((socket.WorldPosition-pose.Position).Magnitude < .001, kind)
            assert(not joint.Active, kind.." should isolate the attachment")
            assert(tip.AssemblyRootPart == tip)
            tip.Position = Vector3.yAxis*12
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load(r#"
            assert(math.abs(tip.Position.Y-12)<.001)
            carrier.Parent = root
            assert(joint.Active)
            assert((socket.WorldPosition-root.Position).Magnitude < .001)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(math.abs(tip.Position.Y-50)<.001)").exec().unwrap();
    }
}

#[test]
fn deep_rigid_socket_tracks_ancestor_edits_and_reparenting() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local function anchor(y)
            local p = Instance.new("Part", workspace)
            p.Anchored = true
            p.Position = Vector3.yAxis*y
            return p
        end
        base, other = anchor(50), anchor(80)
        tip = Instance.new("Part", workspace)
        tip.CanCollide = false
        carrier = Instance.new("Folder", base)
        offset = Instance.new("Bone", base)
        offset.Position = Vector3.yAxis*7
        socket = Instance.new("Attachment", carrier)
        local last = socket
        for i=1,270 do
            last = Instance.new("Attachment", last)
            last.Position = Vector3.xAxis/128
        end
        local joint = Instance.new("RigidConstraint", workspace)
        joint.Attachment0 = last
        joint.Attachment1 = Instance.new("Attachment", tip)
    "#).exec().unwrap();
    for (edit, y) in [("", 50), ("socket.Position = Vector3.yAxis*3", 53),
                      ("carrier.Parent = offset", 60), ("carrier.Parent = base", 53),
                      ("socket.Parent = other", 83), ("socket.Position = Vector3.zero", 80)] {
        lua.load(edit).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.globals().set("expected", y).unwrap();
        lua.load(r#"
            assert((tip.Position-Vector3.new(270/128,expected,0)).Magnitude < .001,
                tostring(tip.Position).." expected Y "..expected)
        "#).exec().unwrap();
    }
}

#[test]
fn rigid_constraint_follows_nested_socket_and_rewires_on_frames() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        p = Instance.new("Part",workspace)
        p.Anchored = true
        p.CanCollide = false
        p.CFrame = CFrame.new(0,50,0)
        q = Instance.new("Part",workspace)
        q.CanCollide = false
        bone = Instance.new("Bone",p)
        bone.Position = Vector3.new(0,4,0)
        a = Instance.new("Attachment",bone)
        a.Position = Vector3.new(1,0,0)
        b = Instance.new("Attachment",q)
        j = Instance.new("RigidConstraint",workspace)
        j.Attachment0,j.Attachment1 = b,a
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        assert((q.Position-Vector3.new(1,54,0)).Magnitude < .001,tostring(q.Position))
        bone.Transform = CFrame.new(0,3,0)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        assert((q.Position-Vector3.new(1,57,0)).Magnitude < .001,tostring(q.Position))
        local c = Instance.new("Attachment",p)
        c.Position = Vector3.new(5,0,0)
        j.Attachment1 = c
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load("assert((q.Position-Vector3.new(5,50,0)).Magnitude < .001,tostring(q.Position))")
        .exec().unwrap();
}

#[test]
fn rolling_supports_wake_pins_and_transformed_animation_goals() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for _,class in {"AnimationConstraint","BallSocketConstraint","HingeConstraint"} do
                for _,reverse in {false,true} do
                    local base=Instance.new("Part",workspace)
                    base.Anchored,base.CanCollide=true,false
                    base.Position=Vector3.new(0,50,#cases*20)
                    local tip=Instance.new("Part",workspace)
                    tip.CanCollide=false
                    tip.Position=base.Position+Vector3.new(0,5,0)
                    local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    local joint=Instance.new(class,workspace)
                    joint.Attachment0,joint.Attachment1=if reverse then b else a,if reverse then a else b
                    a.Position=Vector3.new(0,5,0)
                    if class=="AnimationConstraint" then
                        joint.IsKinematic=false
                        joint.AngularStrength=0
                        if not reverse then
                            a.Position=Vector3.new(0,2,0)
                            joint.Transform=CFrame.new(0,3,0)
                        end
                    end
                    table.insert(cases,{base,tip})
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load(r#"
            for _,pair in cases do
                pair[1].AssemblyAngularVelocity=Vector3.new(2,0,0)
                pair[1].AssemblyLinearVelocity=Vector3.new(0,0,-10)
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load(r#"
            for i,pair in cases do
                local speed=pair[2].AssemblyLinearVelocity
                if i<=2 then
                    assert(speed==Vector3.zero)
                else
                    assert(math.abs(speed.Y+10*math.sin(2/60))<1e-4)
                end
            end
        "#).exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15)").exec().unwrap();
        }
        lua.load(r#"
            local result={}
            for i,pair in cases do
                local velocity=pair[2].AssemblyLinearVelocity
                assert(velocity.Y<0,i.." "..tostring(velocity))
                table.insert(result,velocity)
            end
            return result
        "#).eval::<Vec<mlua::Vector>>().unwrap()
    };
    let expected = simulate(false);
    assert_eq!(simulate(true), expected);
}

#[test]
fn physical_animation_follows_moving_supports_and_offset_targets() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        cases={}
        local v=Vector3.new
        local function pair(reverse,offset,linear,angular,velocity,spin,expected)
            local base=Instance.new("Part",workspace)
            base.Anchored,base.CanCollide=true,false
            base.Position=v(0,50,#cases*10)
            local tip=Instance.new("Part",workspace)
            tip.Anchored,tip.CanCollide=false,false
            tip.Position=base.Position+offset
            local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
            local j=Instance.new("AnimationConstraint",workspace)
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            j.Transform=CFrame.new(if reverse then -offset else offset)
            j.IsKinematic=false
            j.LinearStrength,j.AngularStrength=linear,angular
            table.insert(cases,{base,tip,velocity,spin,expected})
        end
        local zero=Vector3.zero
        for _,reverse in {false,true} do
            pair(reverse,zero,0,1,zero,v(0,0,2),"spin")
            pair(reverse,zero,1,0,v(0,4,0),zero,"move")
            pair(reverse,zero,1,0,zero,v(0,0,2),"still")
            pair(reverse,zero,0,1,v(0,4,0),zero,"still")
        end
        pair(false,v(2,0,0),1,0,zero,v(0,0,2),"move")
        pair(false,v(2,0,0),1,0,v(0,-4,0),v(0,0,2),"still")
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load(r#"
        for _,t in cases do
            t[1].AssemblyLinearVelocity=t[3]
            t[1].AssemblyAngularVelocity=t[4]
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local v,w=t[2].AssemblyLinearVelocity,t[2].AssemblyAngularVelocity
            if t[5]=="spin" then assert(w.Z>0 and v.Magnitude==0,i.." "..tostring(w))
            elseif t[5]=="move" then assert(v.Y>0 and w.Magnitude==0,i.." "..tostring(v))
            else assert(v.Magnitude==0 and w.Magnitude==0,i) end
        end
    "#).exec().unwrap();
}

#[test]
fn welded_supports_wake_free_animation_and_distance_loads_in_both_orders() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=60
        cases={}
        for _,class in {"AnimationConstraint","RopeConstraint","RodConstraint","SpringConstraint"} do
            for _,reverse in {false,true} do
                local function part(x)
                    local p=Instance.new("Part",workspace)
                    p.Position=Vector3.new(x,50,#cases*10)
                    p.CanCollide=false
                    return p
                end
                local base,hub,endPart,tip=part(-4),part(-2),part(0),part(4)
                base.Anchored=true
                local function weld(a,b)
                    local w=Instance.new("WeldConstraint",workspace)
                    w.Part0,w.Part1=a,b
                end
                weld(base,hub)
                weld(hub,endPart)
                local a,b=Instance.new("Attachment",endPart),Instance.new("Attachment",tip)
                local j=Instance.new(class,workspace)
                if class=="AnimationConstraint" then
                    j.IsKinematic=false
                    j.MaxForce=1
                    j.Transform=CFrame.new(if reverse then -4 else 4,0,0)
                elseif class=="SpringConstraint" then j.FreeLength=4
                else j.Length=4 end
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                table.insert(cases,{endPart,tip,j})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,case in cases do
            local hub,tip,j=unpack(case)
            assert(hub.Position.Y==50 and hub.AssemblyLinearVelocity.Y==0)
            assert(tip.AssemblyLinearVelocity.Y<0,j.ClassName.." "..i)
        end
    "#).exec().unwrap();
}

#[test]
fn anchored_alignment_reports_the_support_lever_not_the_driver_lever() {
    run(r#"
        local q,b = body(10)
        q.Anchored=true
        b.Position=v(0,2,0)
        local d=Instance.new("AlignPosition",p)
        d.Attachment0,d.Attachment1=a,b
        d.ReactionForceEnabled=true
        d.MaxForce=48
        step()
        local force=d:GetDebugAppliedForce(0)
        assert(force.Magnitude>47)
        near(d:GetDebugAppliedForce(1),-force,"anchor reaction")
        near(d:GetDebugAppliedTorque(0),Vector3.zero,"centered driver")
        near(d:GetDebugAppliedTorque(1),b.Position:Cross(-force),"anchor lever")
        q.AssemblyAngularVelocity=v(0,0,4)
        workspace:StepPhysics(.1)
        local arm=CFrame.Angles(0,0,4*(.1-1/60))*b.Position
        near(d:GetDebugAppliedTorque(1),arm:Cross(d:GetDebugAppliedForce(1)),"rotating lever")
        d.ApplyAtCenterOfMass=true
        workspace:StepPhysics(.1)
        near(d:GetDebugAppliedTorque(1),Vector3.zero,"centered support")
    "#);
}

#[test]
fn line_reports_anchored_torque_about_assembly_center_in_either_order() {
    run(r#"
        local q,b=body(10)
        q.Anchored=true
        local line=Instance.new("LineForce",workspace)
        line.Magnitude=48
        line.ReactionForceEnabled=true
        a.Position,b.Position=v(0,1,0),v(0,1,0)
        for _,side in {1,0} do
            p.CFrame=CFrame.new(0,50,0)
            p.AssemblyAngularVelocity,p.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
            line.Attachment0,line.Attachment1=if side==1 then a else b,if side==1 then b else a
            workspace:StepPhysics(1/240)
            near(line:GetDebugAppliedForce(side),v(-48,0,0),"anchor force")
            near(line:GetDebugAppliedTorque(side),v(0,0,48),"anchor torque")
        end
        q.AssemblyLinearVelocity=v(0,6,0)
        q.AssemblyAngularVelocity=v(0,0,4)
        workspace:StepPhysics(.1)
        local arm=CFrame.Angles(0,0,4*(.1-1/60))*b.Position
        near(line:GetDebugAppliedTorque(0),arm:Cross(line:GetDebugAppliedForce(0)),"moving anchor")
        line.ApplyAtCenterOfMass=true
        workspace:StepPhysics(.1)
        near(line:GetDebugAppliedTorque(0),Vector3.zero,"centered line")
    "#);
}

#[test]
fn filtered_line_reports_only_the_selected_end_in_either_order() {
    run(r#"
        local q,b=body(10)
        local line=Instance.new("LineForce",workspace)
        line.Attachment0,line.Attachment1=a,b
        line.Magnitude=48
        line.ReactionForceEnabled=true
        a.Position,b.Position=v(0,1,0),v(0,1,0)
        for _,side in {0,1} do
            p.CFrame,q.CFrame=CFrame.new(0,50,0),CFrame.new(10,50,0)
            p.AssemblyAngularVelocity,q.AssemblyAngularVelocity=Vector3.zero,Vector3.zero
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
            local selected = if side==0 then p else q
            local omitted = if side==0 then q else p
            workspace:StepPhysics(1/240,{selected})
            local force = v(if side==0 then 48 else -48,0,0)
            near(line:GetDebugAppliedForce(side),force,"selected force")
            near(line:GetDebugAppliedTorque(side),v(0,1,0):Cross(force),"selected torque")
            near(omitted.AssemblyLinearVelocity,Vector3.zero,"excluded speed")
            near(line:GetDebugAppliedForce(1-side),Vector3.zero,"excluded force")
            near(line:GetDebugAppliedTorque(1-side),Vector3.zero,"excluded torque")
        end
    "#);
}

#[test]
fn filtered_drive_support_selection_follows_a_weld_chain() {
    run(r#"
        local anchor = body(10)
        anchor.Anchored = true
        local mid = body(12)
        local tip,b = body(14)
        local function weld(x,y)
            local w = Instance.new("WeldConstraint",x)
            w.Part0,w.Part1 = x,y
            return w
        end
        weld(anchor,mid)
        local link = weld(mid,tip)
        local d = linear()
        d.Attachment1 = b
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        d.VectorVelocity = v(20,0,0)
        d.ReactionForceEnabled = true
        d.ForceLimitsEnabled = true
        d.MaxForce = 24
        for _,part in {tip,anchor,mid} do
            workspace:StepPhysics(1/60,{p,part})
            near(d:GetDebugAppliedForce(1),v(-24,0,0),"welded support")
            near(tip.Position,v(14,50,0),"pinned tip")
            workspace:StepPhysics(1/60,{part})
            near(d:GetDebugAppliedForce(1),Vector3.zero,"welded receiver only")
            near(d:GetDebugAppliedForce(0),v(24,0,0),"driver not stepped")
        end
        workspace:StepPhysics(1/60,{p})
        near(d:GetDebugAppliedForce(1),Vector3.zero,"excluded chain")
        link.Enabled=false
        workspace:StepPhysics(1/60,{p,anchor})
        near(d:GetDebugAppliedForce(1),Vector3.zero,"disconnected tip")
        link.Enabled=true
        workspace:StepPhysics(1/60,{p,anchor})
        near(d:GetDebugAppliedForce(1),v(-24,0,0),"reconnected tip")
    "#);
}

#[test]
fn anchored_drive_support_reports_load_only_when_included() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        local drive = linear()
        drive.Attachment1 = b
        drive.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        drive.VectorVelocity = v(20,0,0)
        drive.ForceLimitsEnabled = true
        drive.MaxForce = 24
        drive.ReactionForceEnabled = true
        local spin = Instance.new("AngularVelocity",p)
        spin.Attachment0,spin.Attachment1 = a,b
        spin.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        spin.AngularVelocity = v(10,0,0)
        spin.MaxTorque = 12
        spin.ReactionTorqueEnabled = true
        for _,mode in {"all","excluded","included","disabled"} do
            local enabled = mode~="disabled"
            drive.ReactionForceEnabled,spin.ReactionTorqueEnabled = enabled,enabled
            if mode=="all" then step() else
                workspace:StepPhysics(1/60,if mode=="excluded" then {p} else {p,q})
            end
            local sign = if enabled and mode~="excluded" then -1 else 0
            near(drive:GetDebugAppliedForce(0),v(24,0,0),"primary")
            near(drive:GetDebugAppliedForce(1),v(24*sign,0,0),mode.." force")
            near(spin:GetDebugAppliedTorque(1),v(12*sign,0,0),mode.." torque")
            near(q.Position,v(10,50,0),"support")
            near(q.AssemblyAngularVelocity,Vector3.zero,"support spin")
        end
    "#);
}

#[test]
fn stepping_only_the_drive_receiver_retires_its_previous_reaction() {
    run(r#"
        local q,b=body(10)
        local other=body(30)
        local d=linear()
        d.Attachment1=b
        d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        d.VectorVelocity=v(20,0,0)
        d.ForceLimitsEnabled=true
        d.MaxForce=24
        d.ReactionForceEnabled=true
        local spin=Instance.new("AngularVelocity",p)
        spin.Attachment0,spin.Attachment1=a,b
        spin.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        spin.AngularVelocity=v(10,0,0)
        spin.MaxTorque=12
        spin.ReactionTorqueEnabled=true
        for _,anchored in {false,true} do
            q.Anchored=anchored
            step()
            workspace:StepPhysics(1/60,{other})
            near(d:GetDebugAppliedForce(1),v(-24,0,0),"untouched force")
            near(spin:GetDebugAppliedTorque(1),v(-12,0,0),"untouched torque")
            local speed=q.AssemblyLinearVelocity
            workspace:StepPhysics(1/60,{q})
            near(q.AssemblyLinearVelocity,speed,"no new impulse")
            near(d:GetDebugAppliedForce(1),Vector3.zero,"stale receiver force")
            near(spin:GetDebugAppliedTorque(1),Vector3.zero,"stale receiver torque")
            near(d:GetDebugAppliedForce(0),v(24,0,0),"unselected driver")
            near(spin:GetDebugAppliedTorque(0),v(12,0,0),"unselected motor")
            step()
            d.Attachment1=Instance.new("Attachment",other)
            workspace:StepPhysics(1/60,{q})
            d.Attachment1=b
            near(d:GetDebugAppliedForce(1),Vector3.zero,"rewired receiver")
        end
    "#);
}

#[test]
fn disabling_reaction_hides_only_the_second_body_load() {
    run(r#"
        local q,b = body(10)
        local d = linear()
        d.Attachment1 = b
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        d.VectorVelocity = v(20,0,0)
        d.ForceLimitsEnabled = true
        d.MaxForce = 24
        d.ReactionForceEnabled = true
        local spin = Instance.new("AngularVelocity",p)
        spin.Attachment0,spin.Attachment1 = a,b
        spin.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        spin.AngularVelocity = v(10,0,0)
        spin.MaxTorque = 12
        spin.ReactionTorqueEnabled = true
        step()
        near(d:GetDebugAppliedForce(1),v(-24,0,0),"force reaction")
        near(spin:GetDebugAppliedTorque(1),v(-12,0,0),"torque reaction")
        d.ReactionForceEnabled = false
        spin.ReactionTorqueEnabled = false
        near(d:GetDebugAppliedForce(1),Vector3.zero,"disabled force reaction")
        near(spin:GetDebugAppliedTorque(1),Vector3.zero,"disabled torque reaction")
        near(d:GetDebugAppliedForce(0),v(24,0,0),"primary force")
        near(spin:GetDebugAppliedTorque(0),v(12,0,0),"primary torque")
        step()
        d.ReactionForceEnabled = true
        spin.ReactionTorqueEnabled = true
        near(d:GetDebugAppliedForce(1),Vector3.zero,"no reaction in previous step")
        near(spin:GetDebugAppliedTorque(1),Vector3.zero,"no torque in previous step")
    "#);
}

#[test]
fn received_world_round_trip_retires_only_displaced_loads() {
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        preview=Instance.new("WorldModel",workspace)
        folder=Instance.new("Folder",workspace)
        sibling=Instance.new("Folder",workspace)
        p=Instance.new("Part",folder)
        p.Position=Vector3.new(0,50,0)
        a=Instance.new("Attachment",p)
        f=Instance.new("VectorForce",p)
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Attachment0=a
        f.Force=Vector3.xAxis*8
        m=Instance.new("BodyPosition",p)
        m.Position=p.Position+Vector3.yAxis*5
        function check(force,servo)
            assert(f:GetDebugAppliedForce(0).X==force,"constraint")
            assert((m:GetLastForce().Magnitude>0)==servo,"servo")
        end
        function sample()
            workspace:StepPhysics(1/60)
            check(8,true)
        end
        sample()
    "#).exec().unwrap();
    let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
    let reparent = |node: &str, away: &str, back: &str| {
        let start = ctx.borrow().sequence;
        world::apply_delta_with_lua(&lua,&ctx,&json!({
            "version":1,"delta":true,"sequence":start+2,"actions":[
                {"kind":"set","id":id(node),"sequence":start+1,"fields":{"Parent":{"$ref":id(away)}}},
                {"kind":"set_property","id":id(node),"sequence":start+2,"property":"Parent","value":{"$ref":id(back)}}
            ]
        }),None).unwrap();
    };
    reparent("folder","sibling","workspace");
    lua.load("check(8,true)").exec().unwrap();
    reparent("folder","preview","workspace");
    lua.load("check(0,false); sample()").exec().unwrap();
    reparent("p","preview","folder");
    lua.load("check(0,false); sample()").exec().unwrap();
    reparent("f","preview","p");
    lua.load("check(0,true); sample()").exec().unwrap();
    reparent("m","sibling","p");
    lua.load("check(8,false)").exec().unwrap();
}

#[test]
fn received_attachment_ancestry_round_trip_invalidates_only_changed_owners() {
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        q=Instance.new("Part",workspace)
        p.Position=Vector3.new(0,50,0)
        q.Position=Vector3.new(30,50,0)
        base=Instance.new("Attachment",p)
        other=Instance.new("Attachment",p)
        tip=Instance.new("Attachment",base)
        f=Instance.new("VectorForce",p)
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Attachment0=tip
        f.Force=Vector3.xAxis*8
        workspace:StepPhysics(1/60)
        assert(f:GetDebugAppliedForce(0).X==8)
    "#).exec().unwrap();
    let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
    let reparent = |node: &str,away: &str,back: &str| {
        let start = ctx.borrow().sequence;
        world::apply_delta_with_lua(&lua,&ctx,&json!({
            "version":1,"delta":true,"sequence":start+2,"actions":[
                {"kind":"set","id":id(node),"sequence":start+1,"fields":{"Parent":{"$ref":id(away)}}},
                {"kind":"set_property","id":id(node),"sequence":start+2,"property":"Parent","value":{"$ref":id(back)}}
            ]
        }),None).unwrap();
    };
    reparent("tip","other","base");
    lua.load("assert(f:GetDebugAppliedForce(0).X==8,'same owner')").exec().unwrap();
    // The intermediate mount itself changes owners while the socket is
    // riding it. Neither final parent alone reveals this displacement.
    let start = ctx.borrow().sequence;
    world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":start+4,"actions":[
            {"kind":"set","id":id("tip"),"sequence":start+1,"fields":{"Parent":id("other")}},
            {"kind":"set","id":id("other"),"sequence":start+2,"fields":{"Parent":id("q")}},
            {"kind":"set","id":id("other"),"sequence":start+3,"fields":{"Parent":id("p")}},
            {"kind":"set","id":id("tip"),"sequence":start+4,"fields":{"Parent":id("base")}}
        ]
    }),None).unwrap();
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'temporary mount')").exec().unwrap();
    lua.load("workspace:StepPhysics(1/60); assert(f:GetDebugAppliedForce(0).X==8)").exec().unwrap();
    reparent("base","q","p");
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'stale nested load')").exec().unwrap();
    lua.load("workspace:StepPhysics(1/60); assert(f:GetDebugAppliedForce(0).X==8)").exec().unwrap();
    reparent("tip","q","base");
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'stale direct load')").exec().unwrap();
}

#[test]
fn recreated_force_and_socket_ids_do_not_inherit_solver_samples() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        p.Position=Vector3.new(0,50,0)
        kept=Instance.new("VectorForce",p)
        kept.Attachment0=Instance.new("Attachment",p)
        kept.RelativeTo=Enum.ActuatorRelativeTo.World
        kept.Force=Vector3.yAxis*4
    "#).exec().unwrap();
    let part = world::instance_id(&lua.globals().get::<Value>("p").unwrap()).unwrap();
    let folder = json!({"id":"mount","parent":part,"class_name":"Folder","name":"Mount"});
    let socket = json!({"id":"socket","parent":"mount","class_name":"Attachment","name":"Socket",
        "properties":{"Position":{"$vector3":[0,0,0]}}});
    let drive = json!({"id":"drive","parent":part,"class_name":"VectorForce","name":"Drive",
        "properties":{"Attachment0":{"$ref":"socket"},"Enabled":true,"ApplyAtCenterOfMass":true,
            "RelativeTo":{"$enum":{"type":"ActuatorRelativeTo","name":"World","value":2}},
            "Force":{"$vector3":[8,0,0]}}});
    let apply = |mut actions: Vec<Json>| {
        let mut sequence = ctx.borrow().sequence;
        for action in &mut actions {
            sequence += 1;
            action["sequence"] = json!(sequence);
        }
        world::apply_delta_with_lua(&lua,&ctx,&json!({
            "version":1,"delta":true,"sequence":sequence,"actions":actions
        }),None).unwrap();
    };
    apply(vec![json!({"kind":"create","node":folder}),json!({"kind":"create","node":socket}),json!({"kind":"create","node":drive})]);
    for node in [&drive,&socket,&folder] {
        lua.load("workspace:StepPhysics(1/60); assert(p.Drive:GetDebugAppliedForce(0).X==8)").exec().unwrap();
        let mut actions = vec![json!({"kind":"destroy","id":node["id"]}),json!({"kind":"create","node":node})];
        if node == &folder { actions.push(json!({"kind":"create","node":socket})); }
        apply(actions);
        lua.load(r#"
            assert(p.Drive:GetDebugAppliedForce(0)==Vector3.zero,"inherited old sample")
            assert(kept:GetDebugAppliedForce(0).Y==4,"lost unrelated sample")
        "#).exec().unwrap();
    }
    lua.load("workspace:StepPhysics(1/60); assert(p.Drive:GetDebugAppliedForce(0).X==8)").exec().unwrap();
}

#[test]
fn received_socket_round_trip_retires_only_displaced_loads() {
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        p.Position=Vector3.new(0,50,0)
        a=Instance.new("Attachment",p)
        b=Instance.new("Attachment",p)
        f=Instance.new("VectorForce",p)
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Attachment0=a
        f.Force=Vector3.xAxis*8
        workspace:StepPhysics(1/60)
        assert(f:GetDebugAppliedForce(0).X==8)
    "#).exec().unwrap();
    let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
    let (f,a,b) = (id("f"),id("a"),id("b"));
    let start = ctx.borrow().sequence;
    assert!(world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":start+2,"actions":[
            {"kind":"set","id":f,"sequence":start+1,"fields":{"Enabled":false}},
            {"kind":"set","id":f,"sequence":start+2,"fields":{"archivable":123}}
        ]
    }),None).is_err());
    lua.load("assert(f:GetDebugAppliedForce(0).X==8,'rolled back edit')").exec().unwrap();
    let round_trip = |key: &str, first: Json, last: Json| {
        let start = ctx.borrow().sequence;
        world::apply_delta_with_lua(&lua,&ctx,&json!({
            "version":1,"delta":true,"sequence":start+2,"actions":[
                {"kind":"set","id":f,"sequence":start+1,"fields":{(key):first}},
                {"kind":"set_property","id":f,"sequence":start+2,"property":key,"value":last}
            ]
        }),None).unwrap();
    };
    round_trip("Attachment1",json!({"$ref":b}),Json::Null);
    lua.load("assert(f:GetDebugAppliedForce(0).X==8,'unused socket')").exec().unwrap();
    round_trip("Attachment0",json!({"$ref":b}),json!({"$ref":a}));
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'restored old socket load')").exec().unwrap();
    lua.load("workspace:StepPhysics(1/60); assert(f:GetDebugAppliedForce(0).X==8)").exec().unwrap();
    round_trip("Enabled",json!(false),json!(true));
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'restored disabled load')").exec().unwrap();
    lua.load("workspace:StepPhysics(1/60); assert(f:GetDebugAppliedForce(0).X==8)").exec().unwrap();
    round_trip("RelativeTo",json!({"$enum":{"type":"ActuatorRelativeTo","value":1}}),json!(2));
    lua.load("assert(f:GetDebugAppliedForce(0)==Vector3.zero,'restored reference load')").exec().unwrap();
}

#[test]
fn torque_loads_ignore_unused_sockets_and_clear_on_reference_changes() {
    run(r#"
        local q,b=body(10)
        local torque=Instance.new("Torque",p)
        torque.Attachment0=a
        torque.RelativeTo=Enum.ActuatorRelativeTo.World
        torque.Torque=v(0,0,16)
        step()
        torque.Attachment1=b
        near(torque:GetDebugAppliedTorque(0),v(0,0,16),"unused reference")
        torque.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        near(torque:GetDebugAppliedTorque(0),Vector3.zero,"new reference")
        step()
        near(torque:GetDebugAppliedTorque(0),v(0,0,16),"rebound torque")
        torque.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
        near(torque:GetDebugAppliedTorque(0),Vector3.zero,"detached reference")
        torque.Enabled=false
        b.CFrame=CFrame.Angles(0,0,math.pi/2)
        local drive=Instance.new("AlignOrientation",p)
        drive.Attachment0,drive.Attachment1=a,b
        drive.ReactionTorqueEnabled=true
        drive.MaxTorque=32
        step()
        near(drive:GetDebugAppliedTorque(1),v(0,0,-32),"alignment reaction")
        drive.Mode=Enum.OrientationAlignmentMode.OneAttachment
        near(drive:GetDebugAppliedTorque(1),Vector3.zero,"old reaction")
        near(drive:GetDebugAppliedTorque(0),Vector3.zero,"old torque")
    "#);
}

#[test]
fn loads_follow_active_endpoint_modes_not_just_socket_ids() {
    run(r#"
        local q,b=body(10)
        local f=Instance.new("VectorForce",p)
        f.Attachment0,f.Attachment1=a,b
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Force=v(8,0,0)
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0))
        f.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        near(f:GetDebugAppliedForce(0),Vector3.zero,"new reference")
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0))
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        near(f:GetDebugAppliedForce(0),Vector3.zero,"removed reference")
        f.Enabled=false
        local align=Instance.new("AlignPosition",p)
        align.Attachment0,align.Attachment1=a,b
        align.ReactionForceEnabled=true
        align.MaxForce=40
        step()
        near(align:GetDebugAppliedForce(1),v(-40,0,0),"target reaction")
        align.Mode=Enum.PositionAlignmentMode.OneAttachment
        near(align:GetDebugAppliedForce(1),Vector3.zero,"no target")
        near(align:GetDebugAppliedForce(0),Vector3.zero,"old alignment")
    "#);
}

#[test]
fn received_weld_release_cannot_restore_loads_between_steps() {
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local function part(x)
            local p=Instance.new("Part",workspace)
            p.Position=Vector3.new(x,50,0)
            p.CanCollide=false
            return p,Instance.new("Attachment",p)
        end
        local p,a=part(0)
        local q,b=part(10)
        local mid=part(5)
        local fixed=Instance.new("WeldConstraint",workspace)
        fixed.Part0,fixed.Part1=p,mid
        link=Instance.new("WeldConstraint",workspace)
        link.Enabled=false
        link.Part0,link.Part1=mid,q
        line=Instance.new("LineForce",workspace)
        line.Attachment0,line.Attachment1=a,b
        line.Magnitude=50
        line.ReactionForceEnabled=true
        push=Instance.new("VectorForce",p)
        push.Attachment0,push.Attachment1=a,b
        push.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        push.Force=Vector3.yAxis*5
        function check(expected)
            for side=0,1 do
                assert(math.abs(line:GetDebugAppliedForce(side).Magnitude-expected)<.001,"old load")
            end
            assert(math.abs(push:GetDebugAppliedForce(0).Magnitude-5)<.001,"direction-only load")
        end
        workspace:StepPhysics(1/60)
        check(50)
    "#).exec().unwrap();
    let link = world::instance_id(&lua.globals().get::<Value>("link").unwrap()).unwrap();
    let set = |enabled: bool| {
        let sequence = ctx.borrow().sequence + 1;
        world::apply_delta_with_lua(&lua, &ctx, &json!({
            "version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set_property","id":link,"sequence":sequence,"property":"Enabled","value":enabled}
            ]
        }),None).unwrap();
    };
    set(false);
    lua.load("check(50)").exec().unwrap();
    let start = ctx.borrow().sequence;
    assert!(world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":start+2,"actions":[
            {"kind":"set","id":link,"sequence":start+1,"fields":{"Enabled":true}},
            {"kind":"set","id":link,"sequence":start+2,"fields":{"archivable":123}}
        ]
    }),None).is_err());
    lua.load("assert(not link.Enabled); check(50)").exec().unwrap();
    set(true);
    lua.load("assert(link.Enabled)").exec().unwrap();
    set(false);
    lua.load("check(0)").exec().unwrap();
    lua.load("workspace:StepPhysics(1/60); check(50)").exec().unwrap();
}

#[test]
fn direction_only_loads_skip_topology_scans_until_pair_is_published() {
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local p,q=Instance.new("Part",workspace),Instance.new("Part",workspace)
        p.Position,q.Position=Vector3.new(0,40,0),Vector3.new(10,40,0)
        p.CanCollide,q.CanCollide=false,false
        local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
        push=Instance.new("VectorForce",p)
        push.Attachment0,push.Attachment1=a,b
        push.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        push.Force=Vector3.yAxis*5
        weld=Instance.new("WeldConstraint",workspace)
        weld.Enabled=false
        weld.Part0,weld.Part1=p,q
        workspace:StepPhysics(1/60)
        function toggle()
            for i=1,16 do
                weld.Enabled=true
                assert(push:GetDebugAppliedForce(0).Magnitude>4)
                weld.Enabled=false
            end
        end
        toggle()
        line=Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1=a,b
        line.Magnitude=50
    "#).exec().unwrap();
    let state = ensure_state(&lua);
    assert_eq!(state.borrow().load_topology_scans, 0);
    lua.load(r#"
        workspace:StepPhysics(1/60)
        assert(line:GetDebugAppliedForce(0).Magnitude>49)
        weld.Enabled=true
        weld.Enabled=false
        assert(line:GetDebugAppliedForce(0)==Vector3.zero)
    "#).exec().unwrap();
    let scans = state.borrow().load_topology_scans;
    assert!(scans > 0);
    lua.load("toggle()").exec().unwrap();
    assert_eq!(state.borrow().load_topology_scans, scans);
    assert_eq!(state.borrow().world_uid, ctx.borrow().uid);
}

#[test]
fn transient_model_join_retires_external_constraint_readings() {
    run(r#"
        local q,b=body(10)
        local line=Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1=a,b
        line.ReactionForceEnabled=true
        line.Magnitude=50
        local group=Instance.new("Model")
        local folder=Instance.new("Folder",group)
        local weld=Instance.new("WeldConstraint",folder)
        weld.Part0,weld.Part1=p,q
        step()
        near(line:GetDebugAppliedForce(0),v(50,0,0),"initial load")
        group.Parent=workspace
        assert(p.AssemblyRootPart==q.AssemblyRootPart,"model did not join")
        group.Parent=nil
        assert(p.AssemblyRootPart~=q.AssemblyRootPart,"model did not split")
        near(line:GetDebugAppliedForce(0),Vector3.zero,"stale load")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"stale reaction")
        step()
        near(line:GetDebugAppliedForce(0),v(50,0,0),"fresh load")
    "#);
}

#[test]
fn internal_welds_retire_loads_without_erasing_direction_only_forces() {
    run(r#"
        local q,b=body(10)
        local middle=body(5)
        local unrelated=body(30)
        local function joint(class)
            local d=Instance.new(class,p)
            d.Attachment0,d.Attachment1=a,b
            return d
        end
        local line=joint("LineForce")
        line.Magnitude=50
        line.ReactionForceEnabled=true
        local spin=joint("AngularVelocity")
        spin.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        spin.ReactionTorqueEnabled=true
        spin.AngularVelocity=v(0,50,0)
        spin.MaxTorque=30
        local push=joint("VectorForce")
        push.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        push.Force=v(0,10,0)
        local function weld(left,right)
            local w=Instance.new("WeldConstraint",workspace)
            w.Part0,w.Part1=left,right
            return w
        end
        weld(p,middle)
        local link=weld(middle,q)
        link.Enabled=false
        step()
        local function check(scale)
            for i=0,1 do
                local sign=if i==0 then 1 else -1
                assert(math.abs(line:GetDebugAppliedForce(i).Magnitude-50*scale)<.001,"line "..i)
                local t=spin:GetDebugAppliedTorque(i)
                assert(math.abs(t.Magnitude-30*scale)<.001 and t.Y*sign>=0,"spin "..i)
            end
            assert(math.abs(push:GetDebugAppliedForce(0).Magnitude-10)<.001,"direction only")
        end
        check(1)
        link.Enabled=true
        check(0)
        link.Enabled=false
        check(0)
        step()
        check(1)
        -- No debug getter between the weld and the unrelated step.
        link.Enabled=true
        workspace:StepPhysics(1/60,{unrelated})
        link.Enabled=false
        check(0)
        step()
        check(1)
        -- Even without a solver step or getter, a transient weld made
        -- both ends internal. Its old loads must not reappear on release.
        link.Enabled=true
        link.Enabled=false
        check(0)
        step()
        check(1)
        link.Part1=nil
        link.Enabled=true
        link.Part1=unrelated
        check(1)
        link.Part1=q
        link.Part1=nil
        check(0)
        step()
        check(1)
        link.Parent=nil
        link.Part1=q
        link.Parent=workspace
        link.Parent=nil
        check(0)
    "#);
}

#[test]
fn loads_do_not_transfer_between_sockets_on_the_same_body() {
    run(r#"
        local q,b=body(10)
        local newA=Instance.new("Attachment",p)
        local newB=Instance.new("Attachment",q)
        newA.Position=v(0,1,0)
        newB.Position=v(0,2,0)
        local f=Instance.new("VectorForce",p)
        f.Attachment0=a
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Force=v(8,0,0)
        local line=Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1=a,b
        line.Magnitude=50
        line.ReactionForceEnabled=true
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0))
        near(line:GetDebugAppliedForce(1),v(-50,0,0))
        line.ReactionForceEnabled=false
        near(line:GetDebugAppliedForce(1),Vector3.zero,"disabled line reaction")
        near(line:GetDebugAppliedForce(0),v(50,0,0),"line driver")
        line.ReactionForceEnabled=true
        line.Attachment1=newB
        near(line:GetDebugAppliedForce(0),Vector3.zero,"old line")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"old reaction")
        f.Attachment1=newB
        near(f:GetDebugAppliedForce(0),v(8,0,0),"unused reference")
        f.Attachment0=newA
        near(f:GetDebugAppliedForce(0),Vector3.zero,"old force socket")
        step()
        near(f:GetDebugAppliedTorque(0),v(0,0,-8),"new lever")
        assert(line:GetDebugAppliedForce(1).Magnitude>49)
        line.Attachment0=newA
        near(line:GetDebugAppliedTorque(1),Vector3.zero,"replaced other end")
        near(f:GetDebugAppliedTorque(0),v(0,0,-8),"separate binding")
    "#);
}

#[test]
fn restored_constraint_bindings_require_a_new_load_sample() {
    run(r#"
        local q,b=body(10)
        local r,c=body(20)
        local line=Instance.new("LineForce",workspace)
        line.Attachment0,line.Attachment1=a,b
        line.ReactionForceEnabled=true
        line.Magnitude=50
        local f=Instance.new("VectorForce",p)
        f.Attachment0=a
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        f.Force=v(8,0,0)
        step()
        near(line:GetDebugAppliedForce(1),v(-50,0,0))
        line.ReactionForceEnabled=false
        line.ReactionForceEnabled=true
        near(line:GetDebugAppliedForce(0),v(50,0,0),"primary retained")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"old reaction")
        f.Attachment1=b
        near(f:GetDebugAppliedForce(0),v(8,0,0),"unused socket")
        f.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        f.RelativeTo=Enum.ActuatorRelativeTo.World
        near(f:GetDebugAppliedForce(0),Vector3.zero,"old reference")
        step()
        assert(line:GetDebugAppliedForce(1).Magnitude>49)
        line.Enabled=false
        line.Enabled=true
        near(line:GetDebugAppliedForce(0),Vector3.zero,"re-enabled")
        step()
        line.Attachment1=b
        assert(line:GetDebugAppliedForce(0).Magnitude>49)
        line.Attachment1=c
        line.Attachment1=b
        near(line:GetDebugAppliedForce(0),Vector3.zero,"restored socket")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"restored reaction")
    "#);
}

#[test]
fn readings_do_not_follow_rebound_attachments_or_reparented_servos() {
    run(r#"
        local q,b=body(10)
        local r,c=body(20)
        local f=Instance.new("VectorForce",workspace)
        f.Attachment0=a
        f.Force=v(8,0,0)
        local line=Instance.new("LineForce",workspace)
        line.Attachment0,line.Attachment1=a,b
        line.ReactionForceEnabled=true
        line.Magnitude=50
        local servo=Instance.new("BodyPosition",p)
        servo.MaxForce=v(0,20,0)
        servo.Position=v(0,200,0)
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0))
        near(line:GetDebugAppliedForce(1),v(-50,0,0))
        near(servo:GetLastForce(),v(0,20,0))
        line.Attachment1=c
        near(line:GetDebugAppliedForce(0),Vector3.zero,"replaced target")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"replaced reaction")
        near(f:GetDebugAppliedForce(0),v(8,0,0),"unrelated binding")
        a.Parent=q
        servo.Parent=q
        near(f:GetDebugAppliedForce(0),Vector3.zero,"moved socket")
        near(servo:lastForce(),Vector3.zero,"moved servo")
        step()
        near(f:GetDebugAppliedForce(0),v(8,0,0))
        near(servo:GetLastForce(),v(0,20,0))
        assert(line:GetDebugAppliedForce(1).Magnitude>49)
        a.Parent=nil
        near(line:GetDebugAppliedForce(1),Vector3.zero,"detached source")
        near(f:GetDebugAppliedForce(0),Vector3.zero,"detached socket")
    "#);
}

#[test]
fn transient_parent_changes_retire_only_displaced_loads() {
    run(r#"
        local q=body(20)
        local folder=Instance.new("Folder",p)
        a.Parent=folder
        local f=Instance.new("VectorForce",workspace)
        f.Attachment0=a
        f.Force=v(8,0,0)
        local m=Instance.new("BodyPosition",p)
        m.MaxForce=v(0,12,0)
        m.Position=v(0,200,0)
        local rig=Instance.new("Model",workspace)
        p.Parent=rig
        local preview=Instance.new("WorldModel",workspace)
        step()
        rig.Parent=Instance.new("Folder",workspace)
        folder.Parent=Instance.new("Folder",p)
        near(f:GetDebugAppliedForce(0),v(8,0,0),"same part")
        near(m:GetLastForce(),v(0,12,0),"same root")
        folder.Parent=q
        folder.Parent=p
        near(f:GetDebugAppliedForce(0),Vector3.zero,"socket returned")
        near(m:GetLastForce(),v(0,12,0),"independent servo")
        step()
        m.Parent=q
        m.Parent=p
        near(m:GetLastForce(),Vector3.zero,"servo returned")
        near(f:GetDebugAppliedForce(0),v(8,0,0),"independent socket")
        step()
        rig.Parent=preview
        rig.Parent=workspace
        near(f:GetDebugAppliedForce(0),Vector3.zero,"part returned")
        near(m:GetLastForce(),Vector3.zero,"rig returned")
        step()
        f.Parent=nil
        f.Parent=workspace
        near(f:GetDebugAppliedForce(0),Vector3.zero,"constraint returned")
    "#);
}

#[test]
fn detached_controls_do_not_recover_loads_after_their_body_steps() {
    run(r#"
        local q=body(30)
        local f=Instance.new("VectorForce",p)
        f.Attachment0=a
        f.Force=v(24,0,0)
        local m=Instance.new("BodyPosition",p)
        m.MaxForce=v(0,12,0)
        m.Position=v(0,200,0)
        for _,mode in {"filtered","reparent","full"} do
            step()
            near(f:GetDebugAppliedForce(0),v(24,0,0),"active force")
            near(m:GetLastForce(),v(0,12,0),"active servo")
            local parent=if mode=="reparent" then q else nil
            f.Parent,m.Parent=parent,parent
            if parent then f.Attachment0=Instance.new("Attachment",q) end
            if mode=="full" then step() else workspace:StepPhysics(1/60,{p}) end
            f.Parent,m.Parent=p,p
            f.Attachment0=a
            near(f:GetDebugAppliedForce(0),Vector3.zero,mode.." detached force")
            near(m:GetLastForce(),Vector3.zero,mode.." detached servo")
        end
    "#);
}

#[test]
fn applied_loads_belong_to_the_world_that_stepped_the_rig() {
    run(r#"
        local outer=Instance.new("WorldModel",workspace)
        local inner=Instance.new("WorldModel",outer)
        local rig=Instance.new("Model",workspace)
        p.Parent=rig
        local force=Instance.new("VectorForce",p)
        force.Attachment0=a
        force.RelativeTo=Enum.ActuatorRelativeTo.World
        force.Force=v(25,0,0)
        local torque=Instance.new("Torque",p)
        torque.Attachment0=a
        torque.RelativeTo=Enum.ActuatorRelativeTo.World
        torque.Torque=v(0,1,0)
        local servo=Instance.new("BodyPosition",p)
        servo.MaxForce=v(0,20,0)
        servo.Position=v(0,200,0)
        local function check(scale)
            near(force:GetDebugAppliedForce(0),v(25*scale,0,0),"force")
            near(torque:GetDebugAppliedTorque(0),v(0,scale,0),"torque")
            near(servo:GetLastForce(),v(0,20*scale,0),"servo")
        end
        step()
        check(1)
        for _,root in {outer,inner,workspace} do
            rig.Parent=root
            check(0)
            root:StepPhysics(1/60)
            check(1)
            rig.Parent=Instance.new("Folder",root)
            check(1)
        end
        rig.Parent=nil
        check(0)
    "#);
}

#[test]
fn idle_welds_clear_applied_loads_without_erasing_preview_or_arrival_state() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local function rig(root)
            local p=Instance.new("Part",root)
            p.Position=Vector3.new(0,50,0)
            p.CanCollide=false
            local a=Instance.new("Attachment",p)
            local f=Instance.new("VectorForce",p)
            f.Attachment0=a
            f.Force=Vector3.new(10,0,0)
            local t=Instance.new("Torque",p)
            t.Attachment0=a
            t.Torque=Vector3.new(0,1,0)
            local m=Instance.new("BodyPosition",p)
            m.Position=p.Position
            return p,f,t,m
        end
        preview=Instance.new("WorldModel",workspace)
        q,pf,pt,pm=rig(preview)
        preview:StepPhysics(1/60)
        p,f,t,m=rig(workspace)
        arrived=0
        m.ReachedTarget:Connect(function() arrived+=1 end)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load(r#"
        assert(f:GetDebugAppliedForce(0).Magnitude>9 and t:GetDebugAppliedTorque(0).Magnitude>0)
        assert(m:GetLastForce().Magnitude>0 and arrived==1)
        previous=pm:lastForce()
        m.Parent=nil
        local base=Instance.new("Part",workspace)
        base.Anchored=true
        weld=Instance.new("WeldConstraint",workspace)
        weld.Part0,weld.Part1=base,p
    "#).exec().unwrap();
    let before = ensure_state(&lua).borrow().runs;
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    assert_eq!(ensure_state(&lua).borrow().runs, before);
    lua.load(r#"
        assert(f:GetDebugAppliedForce(0)==Vector3.zero,"pinned force")
        assert(t:GetDebugAppliedTorque(0)==Vector3.zero,"pinned torque")
        m.Parent=p
        assert(m:lastForce()==Vector3.zero,"pinned servo")
        assert(pf:GetDebugAppliedForce(0).Magnitude>9 and pt:GetDebugAppliedTorque(0).Magnitude>0)
        assert(pm:GetLastForce()==previous)
        weld.Enabled=false
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load(r#"
        assert(f:GetDebugAppliedForce(0).Magnitude>9 and t:GetDebugAppliedTorque(0).Magnitude>0)
        assert(m:GetLastForce().Magnitude>0 and arrived==1)
    "#).exec().unwrap();
}

#[test]
fn pinned_movers_and_conveyor_motion_wait_for_release_without_stepping() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local v=Vector3.new
        cases={}
        for _,class in {"BodyForce","VectorForce","Torque","LinearVelocity","conveyor"} do
            local base=Instance.new("Part",workspace)
            base.Anchored=true
            base.Position=v(0,50,#cases*10)
            local tip=Instance.new("Part",workspace)
            tip.CanCollide=false
            tip.Position=base.Position+v(4,0,0)
            local weld=Instance.new("WeldConstraint",workspace)
            weld.Part0,weld.Part1=base,tip
            local drive
            if class=="conveyor" then
                base.AssemblyLinearVelocity=v(5,0,0)
            else
                drive=Instance.new(class,tip)
                if class~="BodyForce" then drive.Attachment0=Instance.new("Attachment",tip) end
                if class=="Torque" then drive.Torque=v(60,0,0)
                elseif class=="LinearVelocity" then drive.VectorVelocity=v(4,0,0)
                else drive.Force=v(60,0,0) end
            end
            table.insert(cases,{base,tip,weld,class,drive})
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load(r#"
        for _,row in cases do
            local base,tip,weld,class,drive=unpack(row)
            assert(tip.Position.X==4,class)
            if class=="conveyor" then assert(tip.AssemblyLinearVelocity.X==5)
            elseif class=="VectorForce" then drive.Force=Vector3.new(120,0,0) end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    assert_eq!(ensure_state(&lua).borrow().runs, 0);
    lua.load("for _,row in cases do row[3].Enabled=false end").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for _,row in cases do
            local base,tip,weld,class,drive=unpack(row)
            assert(base.Position.X==0)
            if class=="Torque" then assert(tip.AssemblyAngularVelocity.X>0)
            else assert(tip.AssemblyLinearVelocity.X>0,class) end
            if class=="VectorForce" then assert(drive:GetDebugAppliedForce(0).X==120) end
        end
    "#).exec().unwrap();
}

#[test]
fn welded_fixed_endpoints_stay_idle_until_the_weld_is_disabled() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local base=Instance.new("Part",workspace)
        base.Anchored=true
        local fixed=Instance.new("Part",workspace)
        fixed.Anchored=true
        tip=Instance.new("Part",workspace)
        tip.CanCollide=false
        tip.Position=Vector3.new(5,0,0)
        weld=Instance.new("WeldConstraint",workspace)
        weld.Part0,weld.Part1=base,tip
        local joint=Instance.new("SpringConstraint",workspace)
        joint.FreeLength,joint.Stiffness=1,100
        joint.Attachment0=Instance.new("Attachment",fixed)
        joint.Attachment1=Instance.new("Attachment",tip)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
    assert_eq!(ensure_state(&lua).borrow().runs, 0);
    lua.load("weld.Enabled=false").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load("assert(tip.AssemblyLinearVelocity.X<0)").exec().unwrap();
}

#[test]
fn aligned_animation_drives_wake_under_gravity_after_force_is_enabled() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=60
            cases={}
            for _,reverse in {false,true} do
                for _,mode in {"weak","strong","angular","off","rigid"} do
                    local base=Instance.new("Part",workspace)
                    base.Anchored,base.CanCollide=true,false
                    base.Position=Vector3.new(0,50,#cases*20)
                    local tip=Instance.new("Part",workspace)
                    tip.CanCollide=false
                    tip.Position=base.Position
                    local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    local joint=Instance.new("AnimationConstraint",workspace)
                    joint.Attachment0,joint.Attachment1=if reverse then b else a,if reverse then a else b
                    joint.IsKinematic=mode=="rigid"
                    joint.MaxForce,joint.MaxTorque=0,0
                    table.insert(cases,{tip,joint,mode})
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        lua.load(r#"
            for _,case in cases do
                local tip,joint,mode=unpack(case)
                assert(tip.Position.Y==50 and tip.AssemblyLinearVelocity.Y==0,mode)
                if mode=="angular" then joint.MaxTorque=1000
                elseif mode=="weak" then joint.MaxForce=1
                elseif mode~="off" then joint.MaxForce=10000 end
            end
        "#).exec().unwrap();
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.globals().set("automatic",automatic).unwrap();
        lua.load(r#"
            local speeds={}
            for _,case in cases do
                local tip,_,mode=unpack(case)
                local vy=tip.AssemblyLinearVelocity.Y
                if mode=="rigid" or mode=="off" then
                    if automatic then assert(vy==0,mode) end
                else
                    assert(vy<0,mode.." "..vy)
                    table.insert(speeds,vy)
                end
            end
            assert(speeds[1]<speeds[2] and speeds[3]<speeds[1])
            return speeds
        "#).eval::<Vec<f64>>().unwrap()
    };
    let expected = simulate(false);
    assert_eq!(simulate(true),expected);
}

#[test]
fn physical_animation_wakes_only_when_a_drive_can_apply_force() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        p = Instance.new("Part",workspace)
        q = Instance.new("Part",workspace)
        p.CFrame = CFrame.new(0,100,0)
        q.CFrame = CFrame.new(20,100,0)
        j = Instance.new("AnimationConstraint",workspace)
        j.IsKinematic = false
        j.MaxForce,j.MaxTorque = 0,0
        j.Attachment0 = Instance.new("Attachment",p)
        j.Attachment1 = Instance.new("Attachment",q)
        p.AssemblyLinearVelocity = Vector3.new(1,0,0)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load(r#"
        assert(q.Position.Y == 100 and q.AssemblyLinearVelocity.Magnitude == 0)
        j.MaxForce = 10000
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load("assert(q.AssemblyLinearVelocity.X < 0 and p.AssemblyLinearVelocity.X > 1)")
        .exec().unwrap();
}

#[test]
fn animation_mode_round_trip_retires_physical_loads() {
    for replicated in [false,true] {
        let (lua, ctx, _) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            local function body(x)
                local p=Instance.new("Part",workspace)
                p.CanCollide=false
                p.Position=Vector3.new(x,50,0)
                return Instance.new("Attachment",p)
            end
            j=Instance.new("AnimationConstraint",workspace)
            j.Attachment0,j.Attachment1=body(0),body(6)
            j.Transform=CFrame.Angles(0,0,1)
            j.MaxForce,j.MaxTorque=40,5
            j.IsKinematic=false
            workspace:StepPhysics(1/60)
            function loaded()
                for side=0,1 do
                    assert(j:GetDebugAppliedForce(side).Magnitude>1,"missing force")
                    assert(j:GetDebugAppliedTorque(side).Magnitude>1,"missing torque")
                end
            end
            loaded()
        "#).exec().unwrap();
        if replicated {
            let id = world::instance_id(&lua.globals().get::<Value>("j").unwrap()).unwrap();
            let start = ctx.borrow().sequence;
            world::apply_delta_with_lua(&lua,&ctx,&json!({
                "version":1,"delta":true,"sequence":start+2,"actions":[
                    {"kind":"set","id":id,"sequence":start+1,"fields":{"IsKinematic":true}},
                    {"kind":"set_property","id":id,"sequence":start+2,"property":"IsKinematic","value":false}
                ]
            }),None).unwrap();
        } else {
            lua.load("j.IsKinematic=false; loaded(); j.IsKinematic=true; j.IsKinematic=false").exec().unwrap();
        }
        lua.load(r#"
            for side=0,1 do
                assert(j:GetDebugAppliedForce(side)==Vector3.zero,"stale force")
                assert(j:GetDebugAppliedTorque(side)==Vector3.zero,"stale torque")
            end
            j.Transform=CFrame.new(3,0,0)*CFrame.Angles(0,0,-1)
            workspace:StepPhysics(1/60)
            loaded()
        "#).exec().unwrap();
    }
}

#[test]
fn physical_animation_joint_caps_both_reactions() {
    run(r#"
        local q,b = body(4)
        local j = Instance.new("AnimationConstraint",workspace)
        j.IsKinematic = false
        j.Attachment0,j.Attachment1 = a,b
        j.Transform = CFrame.Angles(0,0,math.pi/2)
        j.MaxForce,j.MaxTorque = 480,32
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0))
        near(q.AssemblyLinearVelocity,v(-1,0,0))
        near(p.AssemblyAngularVelocity,v(0,0,-.1))
        near(q.AssemblyAngularVelocity,v(0,0,.1))
        assert(p.AssemblyRootPart ~= q.AssemblyRootPart)
    "#);
}

#[test]
fn physical_animation_joint_tracks_local_transform_and_releases_axes() {
    run(r#"
        local q,b = body(4)
        p.Anchored = true
        a.CFrame = CFrame.Angles(0,0,math.pi/2)
        local j = Instance.new("AnimationConstraint",workspace)
        j.IsKinematic = false
        j.Attachment0,j.Attachment1 = a,b
        j.Transform = CFrame.new(2,0,0)*CFrame.Angles(0,math.pi/3,0)
        j.MaxForce,j.MaxTorque = 1e6,1e6
        j.LinearStrength,j.AngularStrength = 0,0
        step()
        near(q.Position,v(4,50,0))
        near(q.AssemblyAngularVelocity,v(0,0,0))
        j.LinearStrength = 1
        for i=1,12 do step() end
        near(b.WorldPosition,v(0,52,0))
        near(b.WorldAxis,v(1,0,0))
        j.AngularStrength = 1
        for i=1,12 do step() end
        near(b.WorldAxis,(a.WorldCFrame*j.Transform).RightVector)
        near(b.WorldSecondaryAxis,(a.WorldCFrame*j.Transform).UpVector)
    "#);
}

#[test]
fn opposing_legacy_velocity_drives_cancel_in_either_order() {
    run(r#"
        for _,sign in {-1,1} do
            local function drive(speed)
                local m = Instance.new("BodyVelocity",p)
                m.MaxForce = v(960,0,0)
                m.P = 1250
                m.Velocity = v(speed,0,0)
                return m
            end
            local left,right = drive(sign),drive(-sign)
            step()
            near(p.AssemblyLinearVelocity,Vector3.zero)
            left:Destroy()
            right:Destroy()
        end
    "#);
}

#[test]
fn damped_followers_share_a_leader_with_multiple_passive_servos() {
    run(r#"
        local q,b=body(10)
        local r,c=body(20)
        local function damp(part,rate)
            local s=Instance.new("BodyPosition",part)
            s.P,s.D=0,rate
            s.MaxForce=v(1e7,0,0)
            return s
        end
        local function follow(part,attachment)
            damp(part,999520)
            local motor=Instance.new("LinearVelocity",part)
            motor.Attachment0,motor.Attachment1=attachment,c
            motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            motor.ReactionForceEnabled=false
            motor.ForceLimitsEnabled=false
            motor.VectorVelocity=v(1,0,0)
            return motor
        end
        local left,right=follow(p,a),follow(q,b)
        local s,t=damp(r,120),damp(r,360)
        r.AssemblyLinearVelocity=v(4,0,0)
        step()
        near(r.AssemblyLinearVelocity,v(2,0,0),"damped lead")
        near(s:GetLastForce()+t:GetLastForce(),v(-960,0,0),"lead load")
        for _,m in {left,right} do
            near(m.Parent.AssemblyLinearVelocity,v(3,0,0),"shared reference speed")
            near(m:GetDebugAppliedForce(0),v(3e6,0,0),"follower load")
            near(m:GetDebugAppliedForce(1),Vector3.zero,"passive reference")
        end
        -- One brake saturates, changing the common reference. Reverse
        -- travel and cap only the left follower on the next step.
        t.MaxForce=v(120,0,0)
        r.AssemblyLinearVelocity=v(-4,0,0)
        p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
        left.ForceLimitsEnabled=true
        left.MaxForce=500000
        step()
        near(r.AssemblyLinearVelocity,v(-3,0,0),"capped brake")
        near(p.AssemblyLinearVelocity,v(-.5,0,0),"capped follower")
        near(q.AssemblyLinearVelocity,v(-2,0,0),"independent branch")
        near(s:GetLastForce(),v(360,0,0),"free brake")
        near(t:GetLastForce(),v(120,0,0),"limited brake")
    "#);
}

#[test]
fn damped_follower_tracks_final_reference_speed_without_back_driving() {
    run(r#"
        local q,b=body(10)
        local r,c=body(20)
        local function follow(part,first,second)
            local s=Instance.new("BodyPosition",part)
            s.P,s.D=0,999520
            s.MaxForce=v(1e7,0,0)
            local motor=Instance.new("LinearVelocity",part)
            motor.Attachment0,motor.Attachment1=first,second
            motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            motor.ReactionForceEnabled=false
            motor.ForceLimitsEnabled=false
            motor.VectorVelocity=v(1,0,0)
            return motor
        end
        local tail=follow(p,a,b)
        local mid=follow(q,b,c)
        local lead=Instance.new("LinearVelocity",r)
        lead.Attachment0=c
        lead.ForceLimitsEnabled=false
        lead.VectorVelocity=v(2,0,0)
        step()
        near(r.AssemblyLinearVelocity,v(2,0,0),"lead")
        near(q.AssemblyLinearVelocity,v(3,0,0),"middle")
        near(p.AssemblyLinearVelocity,v(4,0,0),"tail")
        near(tail:GetDebugAppliedForce(0),v(4e6,0,0),"tail force")
        near(mid:GetDebugAppliedForce(0),v(3e6,0,0),"middle force")
        near(mid:GetDebugAppliedForce(1),Vector3.zero,"no reaction")
        near(lead:GetDebugAppliedForce(0),v(960,0,0),"independent lead")
    "#);
}

#[test]
fn reaction_motor_balances_stiff_damping_on_both_moving_bodies() {
    run(r#"
        local q,b=body(10)
        local function damp(part,rate)
            local s=Instance.new("BodyPosition",part)
            s.P,s.D=0,rate
            s.MaxForce=v(2e6,0,0)
            return s
        end
        local first,second=damp(p,999520),damp(q,499520)
        local motor=linear()
        motor.Attachment1=b
        motor.ReactionForceEnabled=true
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        motor.VectorVelocity=v(3,0,0)
        for _,limited in {false,true} do
            motor.ForceLimitsEnabled=limited
            motor.MaxForce=500000
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
            step()
            local scale=if limited then .5 else 1
            near(p.AssemblyLinearVelocity,v(scale,0,0),"driver speed")
            near(q.AssemblyLinearVelocity,v(-2*scale,0,0),"reaction speed")
            near(motor:GetDebugAppliedForce(0),v(1e6*scale,0,0),"motor load")
            near(motor:GetDebugAppliedForce(1),v(-1e6*scale,0,0),"reaction load")
            near((first:GetLastForce()+second:GetLastForce())/60,
                (p.AssemblyLinearVelocity+q.AssemblyLinearVelocity)*8,"external impulse")
        end
        motor.Attachment0,motor.Attachment1=b,a
        motor.VectorVelocity=v(-3,0,0)
        motor.ForceLimitsEnabled=false
        p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"reverse receiver")
        near(q.AssemblyLinearVelocity,v(-2,0,0),"reverse driver")
        near(motor:GetDebugAppliedForce(0),v(-1e6,0,0),"reverse load")
        -- Only the receiver has a servo. Its row must not be treated
        -- as a second control belonging to the driver.
        second:Destroy()
        p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
        step()
        local speed=3*480/(1e6+480)
        near(p.AssemblyLinearVelocity,v(speed,0,0),"single damper")
        near(q.AssemblyLinearVelocity,v(speed-3,0,0),"undamped driver")
    "#);
}

#[test]
fn rotated_axis_caps_preserve_speed_along_the_unlimited_tangent() {
    run(r#"
        for _,axis in {Vector3.xAxis,Vector3.yAxis} do
            local s=Instance.new("BodyPosition",p)
            s.P,s.D=0,if axis.X==1 then 1000000 else 100000
            s.MaxForce=axis*2e9
        end
        local motor=linear()
        motor.ForceLimitsEnabled=true
        motor.ForceLimitMode=Enum.ForceLimitMode.PerAxis
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
        a.CFrame=CFrame.Angles(0,0,math.pi/4)
        local force=v(1000480,100480,0)
        local cap=(force.X+force.Y)/math.sqrt(2)
        motor.MaxAxesForce=v(cap,2e6,0)
        motor.MaxPlanarAxesForce=Vector2.new(cap,2e6)
        motor.PrimaryTangentAxis=Vector3.xAxis
        motor.SecondaryTangentAxis=Vector3.yAxis
        for _,plane in {false,true} do
            motor.VelocityConstraintMode=if plane then Enum.VelocityConstraintMode.Plane else Enum.VelocityConstraintMode.Vector
            for _,sign in {-1,1} do
                local goal=sign*(math.sqrt(2)+1)
                motor.VectorVelocity=v(goal,0,0)
                motor.PlaneVelocity=Vector2.new(goal,0)
                p.AssemblyLinearVelocity=v(0,0,3)
                step()
                near(p.AssemblyLinearVelocity,v(sign,sign,3),"uncapped tangent")
                near(motor:GetDebugAppliedForce(0)/1000,force*(sign/1000),"axis balance")
            end
        end
    "#);
}

#[test]
fn magnitude_limited_motor_balances_unequal_stiff_damping_axes() {
    run(r#"
        local function damp(axis,rate)
            local s=Instance.new("BodyPosition",p)
            s.P,s.D=0,rate
            s.MaxForce=axis*2e9
            return s
        end
        local x=damp(Vector3.xAxis,1000000)
        local y=damp(Vector3.yAxis,100000)
        local motor=linear()
        motor.ForceLimitsEnabled=true
        -- Required force equals damping plus mass * delta-v / dt.
        -- At the force cap it points along the remaining speed error.
        local speed=v(1,1,0)
        local force=v(1000480,100480,0)
        motor.VectorVelocity=speed+force/1000000
        motor.MaxForce=force.Magnitude
        step()
        near(p.AssemblyLinearVelocity,speed,"limited speed")
        near(motor:GetDebugAppliedForce(0)/1000,force/1000,"motor direction")
        near(x:GetLastForce()/1000,v(-1000,0,0),"x damping")
        near(y:GetLastForce()/1000,v(0,-100,0),"y damping")
        motor.VelocityConstraintMode=Enum.VelocityConstraintMode.Plane
        motor.PrimaryTangentAxis=Vector3.xAxis
        motor.SecondaryTangentAxis=Vector3.yAxis
        motor.PlaneVelocity=Vector2.new(motor.VectorVelocity.X,motor.VectorVelocity.Y)
        p.AssemblyLinearVelocity=v(0,0,3)
        step()
        near(p.AssemblyLinearVelocity,v(1,1,3),"free plane normal")
        near(motor:GetDebugAppliedForce(0)/1000,force/1000,"plane direction")
    "#);
}

#[test]
fn capped_position_servos_settle_between_opposite_saturation_limits() {
    run(r#"
        for _,sign in {-1,1} do
            local servos={}
            for i=1,3 do
                local m=Instance.new("BodyPosition",p)
                m.Position=p.Position+v(sign,-sign,0)
                m.P,m.D=10000,1000000
                m.MaxForce=v(100,100,0)
                table.insert(servos,m)
            end
            p.AssemblyLinearVelocity=Vector3.zero
            step()
            local speed=sign*30000/(480+3*(1000000+10000/60))
            near(p.AssemblyLinearVelocity,v(speed,-speed,0),"servo speed")
            for _,m in servos do
                near(m:GetLastForce(),v(speed,-speed,0)*160,"shared force")
                m:Destroy()
            end
        end
    "#);
}

#[test]
fn opposed_stiff_position_servos_balance_individual_loads_on_a_weld() {
    run(r#"
        local q=body(4)
        local w=Instance.new("WeldConstraint",p)
        w.Part0,w.Part1=p,q
        local function pull(part,sign)
            local m=Instance.new("BodyPosition",part)
            m.MaxForce=v(120000,0,0)
            m.P,m.D=100000,1000000
            m.Position=part.Position+v(sign,0,0)
            return m
        end
        local left,right=pull(p,-1),pull(q,1)
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero,"balanced motion")
        near(left:GetLastForce(),v(-100000,0,0),"left load")
        near(right:GetLastForce(),v(100000,0,0),"right load")
        left.MaxForce=v(10000,0,0)
        step()
        local speed=90000/(16*60+1000000+100000/60)
        near(p.AssemblyLinearVelocity,v(speed,0,0),"released motion")
        near(left:GetLastForce(),v(-10000,0,0),"limited load")
        near(right:GetLastForce()/1000,v((10000+960*speed)/1000,0,0),"remaining load")
    "#);
}

#[test]
fn stiff_position_damping_preserves_free_motion_on_oblique_lines_and_planes() {
    run(r#"
        local s = Instance.new("BodyPosition",p)
        s.P,s.D = 0,100000
        s.MaxForce = v(500000,0,0)
        local m = linear()
        m.LineDirection = v(1,1,0).Unit
        m.PrimaryTangentAxis = m.LineDirection
        m.SecondaryTangentAxis = Vector3.zAxis
        m.LineVelocity = math.sqrt(2)
        m.PlaneVelocity = Vector2.new(math.sqrt(2),-2)
        for _,plane in {false,true} do
            m.VelocityConstraintMode = if plane then Enum.VelocityConstraintMode.Plane else Enum.VelocityConstraintMode.Line
            p.AssemblyLinearVelocity = v(0,0,3)
            step()
            -- The motor pushes equally along x and y. Only x is damped.
            local x = 960/(100000+960)
            local force = (2-x)*480
            near(p.AssemblyLinearVelocity,v(x,2-x,plane and -2 or 3))
            near(s:GetLastForce(),v(-100000*x,0,0))
            near(m:GetDebugAppliedForce(0),v(force,force,plane and -2400 or 0))
        end
        s.MaxForce = v(500000,500000,0)
        p.AssemblyLinearVelocity = v(0,0,3)
        step()
        near(p.AssemblyLinearVelocity,v(1,1,-2))
        near(s:GetLastForce()/1000,v(-100,-100,0))
        near(m:GetDebugAppliedForce(0)/1000,v(100.48,100.48,-2.4))
        -- A capped x damper can no longer balance the full diagonal
        -- load. The unconstrained normal must be allowed to drift.
        s.MaxForce = v(480,0,0)
        p.AssemblyLinearVelocity = v(0,0,3)
        step()
        near(p.AssemblyLinearVelocity,v(.5,1.5,-2))
        near(s:GetLastForce(),v(-480,0,0))
        near(m:GetDebugAppliedForce(0),v(720,720,-2400))
    "#);
}

#[test]
fn stiff_position_damping_balances_drives_with_and_without_force_limits() {
    run(r#"
        for _,reverse in {true,false} do
            local m = reverse and linear()
            local servo = Instance.new("BodyPosition",p)
            servo.P,servo.D = 0,100000
            servo.MaxForce = v(300000,0,0)
            if not reverse then m = linear() end
            m.VectorVelocity = v(2,0,0)
            p.AssemblyLinearVelocity = Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,v(2,0,0))
            near(servo:GetLastForce(),v(-200000,0,0))
            near(m:GetDebugAppliedForce(0),v(200960,0,0))
            m.ForceLimitsEnabled = true
            m.MaxForce = 100480
            p.AssemblyLinearVelocity = Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,v(1,0,0))
            near(servo:GetLastForce(),v(-100000,0,0))
            near(m:GetDebugAppliedForce(0),v(100480,0,0))
            m.ForceLimitMode = Enum.ForceLimitMode.PerAxis
            m.MaxAxesForce = v(100480,300000,0)
            m.VectorVelocity = v(2,-2,0)
            servo.MaxForce = v(300000,300000,0)
            p.AssemblyLinearVelocity = Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,v(1,-2,0))
            near(servo:GetLastForce(),v(-100000,200000,0))
            near(m:GetDebugAppliedForce(0),v(100480,-200960,0))
            m:Destroy()
            servo:Destroy()
        end
    "#);
}

#[test]
fn legacy_position_reports_the_force_balanced_by_a_modern_drive() {
    run(r#"
        for _,reverse in {false,true} do
            local function servo()
                local s = Instance.new("BodyPosition",p)
                s.Position = p.Position + v(1,0,0)
                s.P,s.D = 480,952
                s.MaxForce = v(1000,0,0)
                return s
            end
            local m,s
            if reverse then m,s = linear(),servo() else s,m = servo(),linear() end
            m.VectorVelocity = Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,Vector3.zero)
            near(s:GetLastForce(),v(480,0,0))
            near(m:GetDebugAppliedForce(0),v(-480,0,0))
            s:Destroy()
            m:Destroy()
        end
    "#);
}

#[test]
fn legacy_velocity_respects_gain_mass_and_lift_budget() {
    run(r#"
        workspace.Gravity = 60
        local m = Instance.new("BodyVelocity",p)
        m.Velocity = v(10,10,0)
        m.MaxForce = v(1e6,480,0)
        m.P = 0
        step()
        near(p.AssemblyLinearVelocity,v(0,-1,0))
        m.P = 48
        step()
        near(p.AssemblyLinearVelocity,v(1,-1,0))
        workspace.Gravity = 0
        p.Size = v(100,100,100)
        p.AssemblyLinearVelocity = v(0,0,0)
        m.P = 1e9
        m.MaxForce = v(1e7,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(1/6,0,0))
    "#);
}

#[test]
fn filtered_position_readings_clear_only_selected_fixed_servos() {
    run(r#"
        local q=body(20)
        local function servo(part)
            local m=Instance.new("BodyPosition",part)
            m.MaxForce=v(120,0,0)
            m.Position=part.Position+v(100,0,0)
            return m
        end
        local first,second=servo(p),servo(q)
        step()
        near(first:GetLastForce(),v(120,0,0))
        near(second:GetLastForce(),v(120,0,0))
        p.Anchored,q.Anchored=true,true
        workspace:StepPhysics(1/60,{q})
        near(first:lastForce(),v(120,0,0),"unselected")
        near(second:lastForce(),Vector3.zero,"selected fixed servo")
        step()
        near(first:GetLastForce(),Vector3.zero,"unfiltered fixed servo")
    "#);
}

#[test]
fn legacy_position_reports_applied_force_with_gravity_and_weld_offset() {
    run(r#"
        local q = body(2)
        p.RootPriority = 100
        local weld = Instance.new("WeldConstraint",p)
        weld.Part0,weld.Part1 = p,q
        local m = Instance.new("BodyPosition",q)
        near(m:GetLastForce(),v(0,0,0))
        m.Position = q.Position
        step()
        near(m:lastForce(),v(0,0,0))
        workspace.Gravity = 60
        m.Position = v(20,100,20)
        m.MaxForce = v(960,480,0)
        step()
        near(m:GetLastForce(),v(960,480,0))
        near(p.AssemblyLinearVelocity,v(1,-.5,0))
        m.MaxForce = v(0,0,0)
        step()
        near(m:lastForce(),v(0,0,0))
        near(p.AssemblyLinearVelocity,v(1,-1.5,0))
    "#);
}

#[test]
fn replicated_body_position_rearms_between_physics_steps() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    let apply=|seq:u64,actions:Vec<Json>|world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":seq,"initial_replication_complete":true,
        "actions":actions}),None).unwrap();
    apply(2,vec![
        json!({"kind":"create","sequence":1,"node":{"id":"part","name":"Carrier",
            "class_name":"Part","parent":"ws","received_creation_complete":true,"properties":{"CanCollide":false}}}),
        json!({"kind":"create","sequence":2,"node":{"id":"servo","name":"Servo",
            "class_name":"BodyPosition","parent":"part","received_creation_complete":true,
            "properties":{"Position":{"$vector3":[0,50,0]},"MaxForce":{"$vector3":[0,0,0]}}}})
    ]);
    lua.load(r#"
        workspace.Gravity=0
        workspace.Carrier.Position=Vector3.new(0,50,0)
        hits=0
        workspace.Carrier.Servo.ReachedTarget:Connect(function() hits+=1 end)
    "#).exec().unwrap();
    let check=|expected:i32| {
        lua.load("workspace:StepPhysics(1/240); workspace:StepPhysics(1/240)").exec().unwrap();
        crate::rust_host::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
        assert_eq!(lua.globals().get::<i32>("hits").unwrap(),expected);
    };
    check(1);
    let same=|seq:u64|json!({"kind":"set","sequence":seq,"id":"servo","fields":{"Position":{"$vector3":[0,50,0]}}});
    apply(3,vec![same(3)]);
    check(1);
    let away=json!({"kind":"set_property","sequence":4,"id":"servo","key":"Position","value":{"$vector3":[8,50,0]}});
    apply(5,vec![away.clone(),same(5)]);
    check(2);
    apply(6,vec![away,same(6)]);
    check(2);
    apply(7,vec![json!({"kind":"set","sequence":7,"id":"servo",
        "fields":{"Position":{"$vector3":[8,50,0]}},"property":"Position","value":{"$vector3":[0,50,0]}})]);
    check(2);
    apply(9,vec![json!({"kind":"set","sequence":8,"id":"servo",
        "fields":{"Position":{"$vector3":[0,50,0]}},"property":"Position","value":{"$vector3":[8,50,0]}}),same(9)]);
    check(3);
    let legacy = |seq:u64,x:i32| json!({"kind":"set_property","sequence":seq,
        "id":"servo","key":"position","value":{"$vector3":[x,50,0]}});
    apply(11,vec![legacy(10,8),legacy(11,0)]);
    check(4);
    apply(12,vec![legacy(12,0)]);
    check(4);
    // On equal revisions the public spelling wins, even when the alias
    // is sent as a single property along with the fields map.
    apply(13,vec![json!({"kind":"set","sequence":13,"id":"servo",
        "fields":{"Position":{"$vector3":[0,50,0]}},"property":"position","value":{"$vector3":[8,50,0]}})]);
    check(4);
    apply(15,vec![json!({"kind":"set","sequence":14,"id":"servo",
        "fields":{"position":{"$vector3":[8,50,0]}}}),same(15)]);
    check(5);
}

#[test]
fn legacy_position_sweeps_fast_crossings_and_welded_arcs() {
    let (lua,_ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        hits={}
        local v=Vector3.new
        local function part(x,z)
            local p=Instance.new("Part",workspace)
            p.CanTouch,p.CanCollide=false,false
            p.Size=v(2,2,2)
            p.Position=v(x,50,z)
            return p
        end
        local function watch(name,p,goal,powered)
            local s=Instance.new("BodyPosition",p)
            s.MaxForce=powered and Vector3.one or Vector3.zero
            s.Position=goal
            s.ReachedTarget:Connect(function() hits[name]=(hits[name] or 0)+1 end)
        end
        local p=part(0,20)
        p.AssemblyLinearVelocity=v(240,0,0)
        watch("passive",p,v(.5,50,20))
        watch("active",p,v(.5,50,20),true)
        watch("nearMiss",p,v(.5,50.11,20))
        local a,b=part(-10,0),part(10,0)
        local weld=Instance.new("WeldConstraint",a)
        weld.Part0,weld.Part1=a,b
        a.AssemblyAngularVelocity=v(0,60*math.pi,0)
        local x=10*math.cos(math.pi/8)
        local z=-10*math.sin(math.pi/8)
        watch("arc",b,v(x,50,z))
        local scale=math.cos(math.pi/8)
        watch("chord",b,v(x*scale,50,z*scale))
        workspace:StepPhysics(1/240)
        workspace:StepPhysics(1/240)
    "#).exec().unwrap();
    crate::rust_host::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
    lua.load(r#"
        assert(hits.passive==1 and hits.active==1,"missed crossing")
        assert(not hits.nearMiss,"outside radius")
        assert(hits.arc==1 and not hits.chord,"incorrect welded sweep")
    "#).exec().unwrap();
}

#[test]
fn legacy_position_notifies_once_per_target_at_point_one_stud() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.CFrame = CFrame.new(0,50,0)
        local m = Instance.new("BodyPosition",p)
        m.MaxForce = Vector3.zero
        count = 0
        m.ReachedTarget:Connect(function() count += 1 end)
        local function target(x)
            m.Position = Vector3.new(x,50,0)
            workspace:StepPhysics(1/60)
            workspace:StepPhysics(1/60)
        end
        target(.11)
        target(.09)
        m.P = 42
        workspace:StepPhysics(1/60)
        target(-.05)
        m.Position = Vector3.new(10,50,0)
        target(-.05)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
    lua.load("assert(count == 3, count)").exec().unwrap();
}

#[test]
fn stiff_legacy_motors_balance_at_imposed_nonzero_spin() {
    run(r#"
        for _,reverse in {false,true} do
            p.CFrame = CFrame.new(0,50,0)
            p.AssemblyAngularVelocity = Vector3.zero
            local function brake()
                local m = Instance.new("AngularVelocity",p)
                m.Attachment0 = a
                m.RelativeTo = Enum.ActuatorRelativeTo.World
                m.MaxTorque = 10000
                m.AngularVelocity = v(0,0,2)
                return m
            end
            local m = reverse and brake()
            local g = Instance.new("BodyGyro",p)
            g.MaxTorque = v(0,0,1200)
            g.D,g.P = 100000,0
            local s = Instance.new("BodyAngularVelocity",p)
            s.MaxTorque = v(0,0,600)
            s.AngularVelocity = v(0,0,2.015625)
            s.P = 16384
            if not reverse then m = brake() end
            step()
            near(p.AssemblyAngularVelocity,v(0,0,2))
            -- Required net torque 640; damping -1200; spin drive +256.
            near(m:GetDebugAppliedTorque(0),v(0,0,1584))
            -- With the spin drive removed and damping equal to I/h,
            -- 320 torque can sustain only 0.5 rad/s from rest this step.
            s:Destroy()
            p.AssemblyAngularVelocity = Vector3.zero
            g.D = 320
            m.MaxTorque = 320
            step()
            near(p.AssemblyAngularVelocity,v(0,0,.5))
            near(m:GetDebugAppliedTorque(0),v(0,0,320))
            m:Destroy()
            g:Destroy()
        end
    "#);
}

#[test]
fn legacy_spin_and_gyro_balance_and_transfer_full_load_to_brakes() {
    run(r#"
        local function spin()
            local m = Instance.new("BodyAngularVelocity",p)
            m.AngularVelocity = v(0,0,1)
            m.P = 320
            m.MaxTorque = v(0,0,640)
            return m
        end
        local function gyro()
            local m = Instance.new("BodyGyro",p)
            m.CFrame = CFrame.Angles(0,0,-1)
            m.P,m.D = 320,320
            m.MaxTorque = v(0,0,640)
            return m
        end
        for _,reverse in {true,false} do
            local s,g
            if reverse then s,g = spin(),gyro() else g,s = gyro(),spin() end
            step()
            near(p.AssemblyAngularVelocity,Vector3.zero,"opposing torque")
            local brake = Instance.new("AngularVelocity",p)
            brake.Attachment0 = a
            brake.RelativeTo = Enum.ActuatorRelativeTo.World
            brake.AngularVelocity = Vector3.zero
            brake.MaxTorque = math.huge
            if reverse then s:Destroy() else g:Destroy() end
            step()
            near(p.AssemblyAngularVelocity,Vector3.zero)
            near(brake:GetDebugAppliedTorque(0),v(0,0,reverse and 320 or -320))
            brake:Destroy()
            if reverse then g:Destroy() else s:Destroy() end
        end
    "#);
}

#[test]
fn legacy_angular_velocity_respects_gain_and_world_torque_caps() {
    run(r#"
        local m = Instance.new("BodyAngularVelocity",p)
        m.MaxTorque = v(32,0,64)
        m.AngularVelocity = v(8,8,-8)
        p.AssemblyAngularVelocity = v(0,3,0)
        m.P = 0
        step()
        near(p.AssemblyAngularVelocity,v(0,3,0))
        m.P = 1250
        step()
        near(p.AssemblyAngularVelocity,v(.1,3,-.2))
    "#);
}

#[test]
fn legacy_gyro_damps_only_enabled_axes_and_limits_half_turn_torque() {
    run(r#"
        local m = Instance.new("BodyGyro",p)
        m.MaxTorque = v(32,0,32)
        m.CFrame = CFrame.Angles(0,0,math.pi)
        p.AssemblyAngularVelocity = v(0,3,0)
        step()
        local w = p.AssemblyAngularVelocity
        near(v(w.X,w.Y,math.abs(w.Z)),v(0,3,.1))
        m.P = 0
        m.D = 500
        p.AssemblyAngularVelocity = v(2,3,0)
        step()
        near(p.AssemblyAngularVelocity,v(1.9,3,0))
    "#);
}

#[test]
fn legacy_gyro_drives_rotated_weld_member_around_assembly_center() {
    run(r#"
        local q = body(2)
        p.RootPriority = 100
        q.CFrame = q.CFrame * CFrame.Angles(0,0,math.pi/2)
        local weld = Instance.new("WeldConstraint",p)
        weld.Part0,weld.Part1 = p,q
        local m = Instance.new("BodyGyro",q)
        m.CFrame = q.CFrame
        m.MaxTorque = v(0,0,160)
        step()
        near(p.AssemblyAngularVelocity,v(0,0,0))
        m.CFrame = CFrame.Angles(0,0,math.pi)
        step()
        near(p.AssemblyAngularVelocity,v(0,0,.1))
        near((p.Position+q.Position)/2,v(1,50,0))
    "#);
}

#[test]
fn align_orientation_signals_only_changed_axes() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        local d = Instance.new("AlignOrientation",workspace)
        x,y = 0,0
        d:GetPropertyChangedSignal("PrimaryAxis"):Connect(function() x += 1 end)
        d:GetPropertyChangedSignal("SecondaryAxis"):Connect(function() y += 1 end)
        d.PrimaryAxis = Vector3.new(0,0,4)
        d.CFrame = d.CFrame + Vector3.new(1,2,3)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
    lua.load("assert(x == 1 and y == 0, x..':'..y)").exec().unwrap();
}

#[test]
fn orientation_and_spin_share_load_without_constraining_free_twist() {
    run(r#"
        for _,reverse in {false,true} do
            local function align()
                local d = Instance.new("AlignOrientation",p)
                d.Mode = Enum.OrientationAlignmentMode.OneAttachment
                d.Attachment0 = a
                d.MaxTorque = 640
                d.CFrame = CFrame.Angles(0,0,1)
                d.MaxAngularVelocity = 1
                return d
            end
            local function motor()
                local d = Instance.new("AngularVelocity",p)
                d.Attachment0 = a
                d.RelativeTo = Enum.ActuatorRelativeTo.World
                d.AngularVelocity = v(0,0,-1)
                d.MaxTorque = 640
                return d
            end
            p.CFrame = CFrame.new(0,50,0)
            p.AssemblyAngularVelocity = Vector3.zero
            local d,m
            if reverse then m,d = motor(),align() else d,m = align(),motor() end
            step()
            near(p.AssemblyAngularVelocity,Vector3.zero)
            near(d:GetDebugAppliedTorque(0),v(0,0,640))
            near(m:GetDebugAppliedTorque(0),v(0,0,-640))
            d.CFrame = CFrame.identity
            d.AlignType = Enum.AlignType.PrimaryAxisParallel
            d.RigidityEnabled = true
            m.AngularVelocity = v(2,0,0)
            step()
            near(p.AssemblyAngularVelocity,v(2,0,0))
            near(d:GetDebugAppliedTorque(0),Vector3.zero)
            m:Destroy()
            d:Destroy()
        end
    "#);
}

#[test]
fn rigid_orientation_transmits_a_driven_supports_spin() {
    run(r#"
        local q,b = body(10)
        local d = Instance.new("AlignOrientation",p)
        d.Attachment0,d.Attachment1 = a,b
        d.ReactionTorqueEnabled = true
        d.RigidityEnabled = true
        local motor = Instance.new("AngularVelocity",q)
        motor.Attachment0 = b
        motor.RelativeTo = Enum.ActuatorRelativeTo.World
        motor.AngularVelocity = v(0,0,3)
        motor.MaxTorque = math.huge
        step()
        near(p.AssemblyAngularVelocity,v(0,0,3))
        near(q.AssemblyAngularVelocity,v(0,0,3))
        near(d:GetDebugAppliedTorque(0),v(0,0,960))
        near(d:GetDebugAppliedTorque(1),v(0,0,-960))
        near(motor:GetDebugAppliedTorque(0),v(0,0,1920))
    "#);
}

#[test]
fn align_orientation_axes_and_frame_share_one_goal() {
    run(r#"
        local d = Instance.new("AlignOrientation",p)
        d.Attachment0 = a
        d.Mode = Enum.OrientationAlignmentMode.OneAttachment
        d.RigidityEnabled = true
        d.PrimaryAxis = v(0,0,4)
        near(d.CFrame.RightVector,v(0,0,1))
        d.SecondaryAxis = v(3,0,0)
        near(d.CFrame.UpVector,v(1,0,0))
        step()
        near(a.WorldAxis,d.PrimaryAxis)
        near(a.WorldSecondaryAxis,d.SecondaryAxis)
        d.CFrame = CFrame.Angles(0,0,math.pi/2)
        near(d.PrimaryAxis,v(0,1,0))
        near(d.SecondaryAxis,v(-1,0,0))
        step()
        near(a.WorldAxis,d.PrimaryAxis)
        near(a.WorldSecondaryAxis,d.SecondaryAxis)
        d.SecondaryAxis = v(0,1,0)
        near(d.CFrame.UpVector,v(0,1,0))
        near(d.PrimaryAxis,v(1,0,0))
    "#);
}

#[test]
fn align_orientation_limits_torque_and_speed_until_rigid() {
    run(r#"
        local d = Instance.new("AlignOrientation",p)
        d.Mode = Enum.OrientationAlignmentMode.OneAttachment
        d.Attachment0 = a
        d.CFrame = CFrame.Angles(0,0,math.pi/2)
        d.MaxTorque = 32
        step()
        near(p.AssemblyAngularVelocity,v(0,0,.1))
        d.MaxTorque = 1e6
        d.MaxAngularVelocity = .5
        step()
        near(p.AssemblyAngularVelocity,v(0,0,.5))
        d.RigidityEnabled = true
        step()
        near(a.WorldAxis,v(0,1,0))
        step()
        near(p.AssemblyAngularVelocity,v(0,0,0))
    "#);
}

#[test]
fn align_orientation_reacts_on_second_attachment_and_tracks_spin() {
    run(r#"
        local q,b = body(10)
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        local d = Instance.new("AlignOrientation",p)
        d.Attachment0,d.Attachment1 = a,b
        d.ReactionTorqueEnabled = true
        d.MaxTorque = 32
        step()
        near(d:GetDebugAppliedTorque(0),v(0,0,32),"alignment torque")
        near(d:GetDebugAppliedTorque(1),v(0,0,-32),"alignment reaction")
        near(p.AssemblyAngularVelocity,v(0,0,.1))
        near(q.AssemblyAngularVelocity,v(0,0,-.1))
        d.RigidityEnabled = true
        step()
        near(a.WorldAxis,b.WorldAxis)
        d.ReactionTorqueEnabled = false
        q.AssemblyAngularVelocity = v(0,0,2)
        step()
        near(q.AssemblyAngularVelocity,v(0,0,2))
        near(a.WorldAxis,b.WorldAxis)
    "#);
}

#[test]
fn tilted_alignment_on_asymmetric_parts_applies_no_free_axis_torque() {
    run(r#"
        p.Size = v(2,4,2)
        a.CFrame = CFrame.Angles(0,0,math.pi/4)
        local axis = a.WorldAxis
        local tilt = a.WorldSecondaryAxis
        local d = Instance.new("AlignOrientation",p)
        d.Attachment0 = a
        d.Mode = Enum.OrientationAlignmentMode.OneAttachment
        d.RigidityEnabled = true
        for _,coupled in {false,true} do
            local motor
            if coupled then
                motor = Instance.new("AngularVelocity",p)
                motor.Attachment0 = a
                motor.RelativeTo = Enum.ActuatorRelativeTo.World
                motor.AngularVelocity = axis*10
                motor.MaxTorque = 24
            end
            for _,parallel in {true,false} do
                p.CFrame = CFrame.new(0,50,0)
                p.AssemblyAngularVelocity = tilt
                if parallel then
                    d.AlignType = Enum.AlignType.PrimaryAxisParallel
                    d.CFrame = a.CFrame
                else
                    d.AlignType = Enum.AlignType.PrimaryAxisPerpendicular
                    d.CFrame = CFrame.Angles(0,-math.pi/2,0)
                end
                step()
                local torque = d:GetDebugAppliedTorque(0)
                near(torque,tilt*torque:Dot(tilt),"unconstrained torque")
                assert(math.abs(p.AssemblyAngularVelocity:Dot(tilt)) < .001)
                assert(math.abs(p.AssemblyAngularVelocity:Dot(axis)) > .1)
            end
        end
    "#);
}

#[test]
fn align_orientation_axis_modes_allow_twist_and_use_attachment_origin() {
    run(r#"
        local d = Instance.new("AlignOrientation",p)
        d.Mode = Enum.OrientationAlignmentMode.OneAttachment
        d.Attachment0 = a
        d.AlignType = Enum.AlignType.PrimaryAxisParallel
        d.RigidityEnabled = true
        p.AssemblyAngularVelocity = v(3,0,0)
        step()
        near(p.AssemblyAngularVelocity,v(3,0,0))
        p.CFrame = CFrame.new(0,50,0)
        p.AssemblyAngularVelocity = v(0,0,0)
        a.Position = v(0,1,0)
        d.AlignType = Enum.AlignType.PrimaryAxisLookAt
        d.LookAtPosition = v(0,51,10)
        step()
        near(a.WorldAxis,v(0,0,1))
        p.CFrame = CFrame.new(0,50,0)
        d.AlignType = Enum.AlignType.PrimaryAxisPerpendicular
        step()
        assert(math.abs(a.WorldAxis.X) < .001)
    "#);
}

#[test]
fn cylinder_fixed_motor_uses_pivot_inertia_and_retains_slide() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        b.Position = v(0,-2,0)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.AngularActuatorType = Enum.ActuatorType.Motor
        c.AngularVelocity,c.MotorMaxTorque = 10,112
        for _,reverse in {false,true} do
            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
            q.CFrame = p.CFrame*CFrame.new(3,2,0)
            q.AssemblyAngularVelocity = Vector3.zero
            q.AssemblyLinearVelocity = v(6,0,0)
            step()
            -- I = 16/3 + 8*4, angular impulse = 112/60.
            near(q.AssemblyAngularVelocity,v(if reverse then -.05 else .05,0,0),"pivot inertia")
            near(q:GetVelocityAtPosition(b.WorldPosition),v(6,0,0),"slide")
            near(b.WorldPosition,p.Position+v(3.1,0,0),"rail")
        end
    "#);
}

#[test]
fn cylinder_angular_rebound_respects_free_and_locked_slide() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.AngularLimitsEnabled,c.AngularRestitution = true,.5
        c.LowerLimit,c.UpperLimit = 3,3
        for _,locked in {false,true} do
            c.LimitsEnabled = locked
            for _,d in {1,-1} do
                c.LowerAngle,c.UpperAngle = math.min(0,-45*d),math.max(0,-45*d)
                q.CFrame = p.CFrame*CFrame.new(3,0,-2)
                q.AssemblyAngularVelocity = v(0,4*d,0)
                q.AssemblyLinearVelocity = v(-8*d,0,0)
                workspace:StepPhysics(1/240)
                near(q.AssemblyAngularVelocity,v(0,-2*d,0),"angular rebound locked="..tostring(locked))
                near(q.AssemblyLinearVelocity,v(if locked then 4*d else -8*d,0,0),"center")
                near(q:GetVelocityAtPosition(b.WorldPosition),v(if locked then 0 else -12*d,0,0),"pivot")
            end
        end
    "#);
}

#[test]
fn angular_rebound_does_not_generate_a_second_rail_impact() {
    run(r#"
        p.Anchored=true
        for _,fixed in {true,false} do
            for _,d in {-1,1} do
                for _,side in {-1,1} do
                    local left,x=body(0)
                    left.Anchored=fixed
                    local right,y=body(0)
                    right.Position=left.Position+v(0,0,-2)
                    y.CFrame=CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
                    local c=Instance.new("CylindricalConstraint",workspace)
                    c.Attachment0,c.Attachment1=x,y
                    c.InclinationAngle=90
                    c.LimitsEnabled,c.AngularLimitsEnabled=true,true
                    c.Restitution,c.AngularRestitution=1,.5
                    c.LowerLimit,c.UpperLimit=math.min(0,-5*d*side),math.max(0,-5*d*side)
                    c.LowerAngle,c.UpperAngle=math.min(0,45*d),math.max(0,45*d)
                    -- Small penetration with separating motion is not a new impact.
                    right.Position+=v(.01*d*side,0,0)
                    local speed=(8-side)*d
                    right.AssemblyLinearVelocity=v(speed,0,0)
                    right.AssemblyAngularVelocity=v(0,-4*d,0)
                    workspace:StepPhysics(1/240)
                    local axis=x.WorldAxis
                    local relative=right:GetVelocityAtPosition(y.WorldPosition)-left:GetVelocityAtPosition(y.WorldPosition)
                    local spin=(right.AssemblyAngularVelocity-left.AssemblyAngularVelocity):Dot(y.WorldAxis)
                    local label=tostring(fixed).." "..d.." "..side
                    assert(math.abs(spin-2*d)<.001,label.." spin "..spin)
                    if side==1 then
                        near(relative,Vector3.zero,label.." resting rail")
                    else
                        assert(relative:Dot(axis)*d>1,label.." jammed")
                    end
                    if not fixed then
                        near(left.AssemblyLinearVelocity+right.AssemblyLinearVelocity,v(speed,0,0),"momentum")
                    end
                    left:Destroy()
                    right:Destroy()
                    c:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn inclined_cylinder_simultaneous_impacts_use_both_incoming_speeds() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        b.CFrame=CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c=Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1=a,b
        c.InclinationAngle=90
        c.LimitsEnabled,c.AngularLimitsEnabled=true,true
        c.Restitution,c.AngularRestitution=.5,.5
        for _,d in {1,-1} do
            c.LowerLimit,c.UpperLimit=math.min(0,-5*d),math.max(0,-5*d)
            c.LowerAngle,c.UpperAngle=math.min(0,45*d),math.max(0,45*d)
            q.CFrame=p.CFrame*CFrame.new(0,0,-2)
            q.AssemblyLinearVelocity=v(11*d,0,0)
            q.AssemblyAngularVelocity=v(0,-2*d,0)
            -- Slide at the attachment is 11 - 2*2 = 7, not the
            -- speed at the center or the speed after angular rebound.
            workspace:StepPhysics(1/240)
            near(q:GetVelocityAtPosition(b.WorldPosition),v(-3.5*d,0,0),"slide rebound")
            near(q.AssemblyAngularVelocity,v(0,d,0),"twist rebound")
            near(q.AssemblyLinearVelocity,v(-5.5*d,0,0),"center rebound")
            -- With both incoming rates positive the rail impulse alone
            -- separates the twist faster than its restitution target.
            c.LowerAngle,c.UpperAngle=math.min(0,-45*d),math.max(0,-45*d)
            q.CFrame=p.CFrame*CFrame.new(0,0,-2)
            q.AssemblyLinearVelocity=v(3*d,0,0)
            q.AssemblyAngularVelocity=v(0,2*d,0)
            workspace:StepPhysics(1/240)
            near(q:GetVelocityAtPosition(b.WorldPosition),v(-3.5*d,0,0),"released slide")
            near(q.AssemblyAngularVelocity,v(0,-2.5*d,0),"released twist")
            -- With two equal free bodies the reduced mass is 4.
            p.Anchored=false
            q.CFrame=p.CFrame*CFrame.new(0,0,-2)
            q.AssemblyLinearVelocity=v(3*d,0,0)
            q.AssemblyAngularVelocity=v(0,2*d,0)
            workspace:StepPhysics(1/240)
            near(q.AssemblyLinearVelocity+p.AssemblyLinearVelocity,v(3*d,0,0),"total momentum")
            near(q:GetVelocityAtPosition(b.WorldPosition)-p:GetVelocityAtPosition(b.WorldPosition),
                a.WorldAxis*(-3.5*d),"free slide")
            near(q.AssemblyAngularVelocity-p.AssemblyAngularVelocity,v(0,-1.9375*d,0),"free twist")
            p.Anchored=true
            p.CFrame=CFrame.new(0,50,0)
            p.AssemblyLinearVelocity,p.AssemblyAngularVelocity=Vector3.zero,Vector3.zero
        end
    "#);
}

#[test]
fn cylinder_inclined_stop_preserves_pivot_momentum() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,-3,3
        c.Restitution = .5
        c.LowerAngle,c.UpperAngle = 0,0
        for _,locked in {false,true} do
            c.AngularLimitsEnabled = locked
            for _,d in {1,-1} do
                q.CFrame = p.CFrame*CFrame.new(3*d,0,-2)
                q.AssemblyAngularVelocity = Vector3.zero
                q.AssemblyLinearVelocity = v(7*d,0,0)
                workspace:StepPhysics(1/240)
                near(q:GetVelocityAtPosition(b.WorldPosition),v(-3.5*d,0,0),"rebound")
                -- I about the pivot is 16/3 + 8*4. The slide loses 10.5 studs/s.
                near(q.AssemblyAngularVelocity,v(0,if locked then 0 else -4.5*d,0),"impact spin")
                near(q.AssemblyLinearVelocity,v(if locked then -3.5*d else 5.5*d,0,0),"center")
            end
        end
    "#);
}

#[test]
fn cylinder_impact_on_moving_rail_uses_fixed_attachment_as_pivot() {
    run(r#"
        local q,b = body(3)
        q.Anchored = true
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        p.Position = q.Position + v(0,0,-2)
        a.Position = v(-3,0,2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,-3,3
        c.Restitution = .5
        p.AssemblyLinearVelocity = v(-7,0,0)
        workspace:StepPhysics(1/240)
        near(p:GetVelocityAtPosition(b.WorldPosition),v(3.5,0,0),"moving rail rebound")
        near(p.AssemblyAngularVelocity,v(0,4.5,0),"moving rail spin")
        near(p.AssemblyLinearVelocity,v(-5.5,0,0),"moving rail center")
    "#);
}

#[test]
fn cylinder_inclined_spin_distinguishes_locked_and_free_slide() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        b.Position = v(-2,0,0)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.AngularActuatorType = Enum.ActuatorType.Motor
        c.AngularVelocity,c.MotorMaxTorque = 10,112
        for _,locked in {true,false} do
            c.LowerLimit,c.UpperLimit,c.LimitsEnabled = 3,3,locked
            q.CFrame = p.CFrame*CFrame.new(3,0,-2)*CFrame.Angles(0,math.pi/2,0)
            b.Axis = q.CFrame:VectorToObjectSpace(v(0,1,0))
            q.AssemblyAngularVelocity = Vector3.zero
            q.AssemblyLinearVelocity = Vector3.zero
            step()
            near(q.AssemblyAngularVelocity,v(0,if locked then .05 else .35,0),"inclined spin")
            if locked then
                near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"locked pivot")
            else
                assert(math.abs(q.AssemblyLinearVelocity.X)<.001,"free translation")
            end
        end
    "#);
}

#[test]
fn cylinder_free_spin_responds_to_gravity_about_an_offset_rail() {
    run(r#"
        p.Anchored = true
        workspace.Gravity = 60
        local q,b = body(3)
        q.Position = p.Position+v(3,0,2)
        b.Position = v(0,0,-2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        step()
        near(q.AssemblyAngularVelocity,v(3/7,0,0),"gravity torque")
        near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"rail velocity")
    "#);
}

#[test]
fn inclined_spin_motor_cannot_launch_an_engaged_rail_stop() {
    run(r#"
        p.Anchored=true
        for _,fixed in {true,false} do
            for _,direction in {-1,1} do
                for _,force in {0,24,100000} do
                    local left,x=body(0)
                    left.Anchored=fixed
                    local right,y=body(0)
                    right.Position=left.Position+v(0,0,-2)
                    y.CFrame=CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
                    local c=Instance.new("CylindricalConstraint",left)
                    c.Attachment0,c.Attachment1=x,y
                    c.InclinationAngle=90
                    c.LimitsEnabled,c.Restitution=true,1
                    c.LowerLimit,c.UpperLimit=math.min(0,-10*direction),math.max(0,-10*direction)
                    c.AngularActuatorType=Enum.ActuatorType.Motor
                    c.MotorMaxTorque,c.AngularVelocity=11200,10*direction
                    c.ActuatorType,c.MotorMaxForce=Enum.ActuatorType.Motor,force
                    c.Velocity=direction*5
                    workspace:StepPhysics(1/240)
                    local relative=right:GetVelocityAtPosition(y.WorldPosition)-left:GetVelocityAtPosition(x.WorldPosition)
                    local label=tostring(fixed).." force="..force.." direction="..direction
                    if fixed then
                        near(relative,Vector3.zero,label)
                    else
                        -- Both axes rotate over the step. Allow small drift
                        -- away from the stop, but no launch or net impulse.
                        assert(relative.Magnitude<.01,label.." drift "..tostring(relative))
                        near(left.AssemblyLinearVelocity+right.AssemblyLinearVelocity,Vector3.zero,label)
                    end
                    local spin=(right.AssemblyAngularVelocity-left.AssemblyAngularVelocity).Y
                    assert(spin*direction>0,label)
                    if fixed then
                        -- The stop makes the pivot inertia 16/3 + 8*4.
                        assert(math.abs(spin-direction*1.25)<.001,label.." spin="..spin)
                    end
                    c.AngularVelocity,c.Velocity=-10*direction,-5*direction
                    workspace:StepPhysics(1/240)
                    assert(c.CurrentPosition*direction<-.001,label.." jammed")
                    left:Destroy()
                    right:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn cylinder_fixed_linear_motor_shares_impulse_with_twist() {
    run(r#"
        p.Anchored = true
        local q,b = body(0)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.ActuatorType,c.AngularActuatorType = Enum.ActuatorType.Motor,Enum.ActuatorType.Motor
        c.AngularVelocity = 0
        -- Slide change = J/8 + 2*spin; spin = (2*J + K)/(16/3).
        for _,case in {{240,0,5,.125,.375},{10000,0,1,1/7,3/7},
                       {10000,10000,1,1,0},{240,160,5,.125,.25}} do
            q.CFrame = p.CFrame*CFrame.new(0,0,-2)
            q.AssemblyAngularVelocity,q.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            c.MotorMaxForce,c.MotorMaxTorque,c.Velocity = case[1],case[2],case[3]
            workspace:StepPhysics(1/240)
            near(q.AssemblyAngularVelocity,v(0,case[5],0),"offset spin")
            local slide = v(case[4]+2*case[5],0,0)
            local orbit = v(0,case[5],0):Cross(q.Position-b.WorldPosition)
            near(q.AssemblyLinearVelocity,slide+orbit,"center speed")
            near(q:GetVelocityAtPosition(b.WorldPosition),v(case[4]+2*case[5],0,0),"slide")
        end
    "#);
}

#[test]
fn cylinder_moving_rail_servo_uses_fixed_pivot_and_angular_stop() {
    run(r#"
        local q,b = body(3)
        q.Anchored = true
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        a.Position = v(-3,0,2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.ActuatorType = Enum.ActuatorType.Servo
        c.TargetPosition,c.Speed,c.ServoMaxForce = 5,1,10000
        c.LowerAngle,c.UpperAngle = 0,0
        for _,locked in {false,true} do
            c.AngularLimitsEnabled = locked
            p.CFrame = q.CFrame*CFrame.new(0,0,-2)
            p.AssemblyAngularVelocity,p.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            workspace:StepPhysics(1/240)
            near(p.AssemblyAngularVelocity,v(0,if locked then 0 else -3/7,0),"rail twist")
            local orbit = v(0,if locked then 0 else -3/7,0):Cross(p.Position-b.WorldPosition)
            near(p.AssemblyLinearVelocity,orbit-a.WorldAxis,"rail speed")
            near(p:GetVelocityAtPosition(b.WorldPosition),-a.WorldAxis,"servo speed")
        end
    "#);
}

#[test]
fn cylinder_motor_slides_along_rail_and_spins_about_inclined_axis() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.ActuatorType,c.AngularActuatorType = Enum.ActuatorType.Motor,Enum.ActuatorType.Motor
        c.MotorMaxForce,c.MotorMaxTorque = 1e6,1e6
        c.Velocity,c.AngularVelocity = 6,3
        step()
        near(c.WorldRotationAxis,v(0,1,0))
        near(b.WorldAxis,v(0,1,0))
        near(q.AssemblyLinearVelocity,v(6,0,0))
        near(q.AssemblyAngularVelocity,v(0,3,0))
        near(q.Position,v(3.1,50,0))
        assert(math.abs(c.CurrentPosition-3.1)<.001,tostring(c.CurrentPosition))
        assert(math.abs(c.CurrentAngle-math.deg(.05))<.01,tostring(c.CurrentAngle))
    "#);
}

#[test]
fn offset_alignment_and_angular_brake_share_impulses_in_either_order() {
    run(r#"
        a.Position = v(0,1,0)
        for _,reverse in {false,true} do
            for _,limit in {math.huge,160} do
                p.CFrame = CFrame.new(0,50,0)
                p.AssemblyLinearVelocity = Vector3.zero
                p.AssemblyAngularVelocity = Vector3.zero
                local function align()
                    local d = Instance.new("AlignPosition",p)
                    d.Mode = Enum.PositionAlignmentMode.OneAttachment
                    d.Attachment0 = a
                    d.Position = v(10,51,0)
                    d.MaxForce = math.huge
                    d.MaxVelocity = 1
                    return d
                end
                local function brake()
                    local m = Instance.new("AngularVelocity",p)
                    m.Attachment0 = a
                    m.RelativeTo = Enum.ActuatorRelativeTo.World
                    m.AngularVelocity = Vector3.zero
                    m.MaxTorque = limit
                    return m
                end
                local d,m
                if reverse then m,d = brake(),align() else d,m = align(),brake() end
                step()
                -- At the attachment vx - wz = 1. The brake can fully
                -- cancel the pull's torque only if it supplies 480.
                local torque = math.min(480,limit)
                local speed = (320+torque)/800
                near(p.AssemblyLinearVelocity,v(speed,0,0))
                near(p.AssemblyAngularVelocity,v(0,0,speed-1))
                near(d:GetDebugAppliedForce(0),v(480*speed,0,0))
                near(m:GetDebugAppliedTorque(0),v(0,0,torque))
                m:Destroy()
                d:Destroy()
            end
        end
    "#);
}

#[test]
fn align_position_shares_velocity_budget_and_preserves_offset_torque() {
    run(r#"
        for _,reverse in {false,true} do
            p.CFrame = CFrame.new(0,50,0)
            p.AssemblyLinearVelocity = Vector3.zero
            p.AssemblyAngularVelocity = Vector3.zero
            a.Position = v(0,1,0)
            local function align()
                local d = Instance.new("AlignPosition",p)
                d.Mode = Enum.PositionAlignmentMode.OneAttachment
                d.Attachment0 = a
                d.Position = v(10,51,0)
                d.MaxForce = 960
                d.MaxVelocity = 1
                return d
            end
            local d,m
            if reverse then m,d = linear(),align() else d,m = align(),linear() end
            m.VectorVelocity = Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,Vector3.zero)
            near(p.AssemblyAngularVelocity,v(0,0,-1))
            near(d:GetDebugAppliedTorque(0),v(0,0,-320))
            near(d:GetDebugAppliedForce(0),v(320,0,0))
            near(m:GetDebugAppliedForce(0),v(-320,0,0))
            d:Destroy()
            m:Destroy()
        end
    "#);
}

#[test]
fn align_position_reacts_to_velocity_drive_on_moving_target() {
    run(r#"
        local q,b = body(0)
        local d = Instance.new("AlignPosition",p)
        d.Attachment0,d.Attachment1 = a,b
        d.ReactionForceEnabled = true
        d.RigidityEnabled = true
        local m = Instance.new("LinearVelocity",q)
        m.Attachment0 = b
        m.ForceLimitsEnabled = false
        m.VectorVelocity = v(3,0,0)
        step()
        near(a.WorldPosition,b.WorldPosition)
        near(p.AssemblyLinearVelocity,v(3,0,0))
        near(q.AssemblyLinearVelocity,v(3,0,0))
        near(d:GetDebugAppliedForce(0),v(1440,0,0))
        near(d:GetDebugAppliedForce(1),v(-1440,0,0))
        near(m:GetDebugAppliedForce(0),v(2880,0,0))
    "#);
}

#[test]
fn align_position_uses_attachment_torque_unless_centered() {
    run(r#"
        a.Position=v(0,1,0)
        local d=Instance.new("AlignPosition",p)
        d.Mode=Enum.PositionAlignmentMode.OneAttachment
        d.Attachment0=a
        d.Position=v(10,51,0)
        d.MaxForce=48
        step()
        near(p.AssemblyLinearVelocity,v(.1,0,0))
        near(p.AssemblyAngularVelocity,v(0,0,-.15))
        p.CFrame=CFrame.new(0,50,0)
        p.AssemblyLinearVelocity=Vector3.zero
        p.AssemblyAngularVelocity=Vector3.zero
        d.ApplyAtCenterOfMass=true
        d.Position=v(10,61,0)
        step()
        near(p.AssemblyAngularVelocity,Vector3.zero)
        near(p.AssemblyLinearVelocity,v(1,1,0).Unit*.1)
    "#);
}

#[test]
fn offset_socket_follows_rotating_support_without_advancing_its_body() {
    run(r#"
      for _,t in {1/60,1/15} do
        for _,reverse in {true,false} do
            local base,pin=body(2)
            base.Anchored=reverse
            pin.Position=v(-2,0,0)
            local bob,tip=body(0)
            local joint=Instance.new("BallSocketConstraint",workspace)
            joint.Attachment0,joint.Attachment1=if reverse then tip else pin,if reverse then pin else tip
            local drift,axis=if reverse then v(0,0,-6) else v(1,2,3),v(0,3,0)
            base.AssemblyLinearVelocity,base.AssemblyAngularVelocity=drift,axis
            workspace:StepPhysics(t,{bob})
            local arm=CFrame.Angles(0,3*t,0)*pin.Position
            near(bob.Position,base.Position+drift*t+arm,"orbit")
            near(bob.AssemblyLinearVelocity,drift+axis:Cross(arm),"orbit speed")
            near(base.Position,v(2,50,0),"support")
            near(pin.WorldPosition,v(0,50,0),"pin")
            joint:Destroy()
            base:Destroy()
            bob:Destroy()
        end
      end
    "#);
}

#[test]
fn mechanical_pins_resample_support_motion_between_substeps() {
    run(r#"
        for _,class in {"RodConstraint","BallSocketConstraint","HingeConstraint","UniversalConstraint"} do
          for _,dt in {1/60,1/15} do
            for _,reverse in {false,true} do
                local base,pin=body(0)
                base.Anchored=reverse
                local offset=if class=="RodConstraint" then 4 else 0
                local bob,tip=body(offset)
                local joint=Instance.new(class,workspace)
                joint.Attachment0,joint.Attachment1=if reverse then tip else pin,if reverse then pin else tip
                if offset>0 then joint.Length=offset end
                base.AssemblyLinearVelocity=v(6,0,0)
                workspace:StepPhysics(dt,{bob})
                near(bob.Position,v(offset+6*dt,50,0),class)
                near(bob.AssemblyLinearVelocity,v(6,0,0),class)
                near(base.Position,v(0,50,0),"excluded base")
                joint:Destroy()
                base:Destroy()
                bob:Destroy()
            end
          end
        end
    "#);
}

#[test]
fn rotating_unstepped_axes_drive_forces_and_velocities_without_rotating_world_speed() {
    run(r#"
        for _,anchored in {true,false} do
            local q,b=body(10)
            q.Anchored=anchored
            b.CFrame=CFrame.Angles(0,0,math.pi/2)
            local drift,spin=v(3,2,1),v(0,0,6)
            q.AssemblyLinearVelocity,q.AssemblyAngularVelocity=drift,spin
            local total,last=Vector3.zero,nil
            for i=0,3 do
                last=CFrame.Angles(0,0,math.pi/2+i*6/60).RightVector
                total+=last
            end
            for _,class in {"VectorForce","Torque","LinearVelocity","AngularVelocity"} do
                local f,x=body(0)
                local d=Instance.new(class,f)
                d.Attachment0,d.Attachment1=x,b
                d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
                if class=="VectorForce" then
                    d.Force=v(480,0,0)
                elseif class=="Torque" then
                    d.Torque=v(320,0,0)
                elseif class=="LinearVelocity" then
                    d.VectorVelocity=v(4,0,0)
                    d.ForceLimitsEnabled=false
                else
                    d.AngularVelocity=v(4,0,0)
                    d.MaxTorque=math.huge
                end
                workspace:StepPhysics(1/15,{f})
                if class=="VectorForce" then
                    near(f.AssemblyLinearVelocity,total,class)
                elseif class=="Torque" then
                    near(f.AssemblyAngularVelocity,total,class)
                elseif class=="LinearVelocity" then
                    near(f.AssemblyLinearVelocity,drift+last*4,class)
                else
                    near(f.AssemblyAngularVelocity,spin+last*4,class)
                end
                near(q.Position,v(10,50,0),"support position")
                near(q.CFrame.RightVector,v(1,0,0),"support rotation")
                f:Destroy()
            end
            q:Destroy()
        end
    "#);
}

#[test]
fn alignment_follows_unstepped_support_through_all_substeps() {
    run(r#"
        for _,anchored in {true,false} do
            for _,spin in {0,3,-3} do
                local q,b=body(2)
                q.Anchored=anchored
                b.Position=v(-2,0,0)
                local linear=v(1,2,-3)
                q.AssemblyLinearVelocity=linear
                q.AssemblyAngularVelocity=v(0,spin,0)
                local follower,x=body(0)
                for _,class in {"AlignPosition","AlignOrientation"} do
                    local drive=Instance.new(class,follower)
                    drive.Attachment0,drive.Attachment1=x,b
                    drive.RigidityEnabled=true
                end
                local dt=1/15
                workspace:StepPhysics(dt,{follower})
                local rotation=CFrame.Angles(0,spin*dt,0)
                -- Each rigid solve removes the previous position error
                -- and advances one tangent step from the current goal.
                local h=1/60
                local function expected(t)
                    local arm=CFrame.Angles(0,spin*(t-h),0)*b.Position
                    return q.Position+linear*t+arm+v(0,spin,0):Cross(arm)*h
                end
                near(follower.Position,expected(dt),"point path")
                near(follower.AssemblyLinearVelocity,(expected(dt)-expected(dt-h))/h,"point velocity")
                near(follower.CFrame.RightVector,rotation.RightVector,"rotation path")
                near(follower.AssemblyAngularVelocity,v(0,spin,0),"spin")
                near(q.Position,v(2,50,0),"support stayed fixed")
                near(q.CFrame.RightVector,v(1,0,0),"support orientation")
                follower:Destroy()
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn alignment_tracks_unstepped_reference_point_motion_without_writing_support() {
    run(r#"
        for _,anchored in {true,false} do
            local q,b=body(2)
            q.Anchored=anchored
            b.Position=v(-2,0,0)
            q.AssemblyLinearVelocity=v(1,2,3)
            q.AssemblyAngularVelocity=v(0,2,0)
            local follower,x=body(0)
            local pos=Instance.new("AlignPosition",follower)
            pos.Attachment0,pos.Attachment1=x,b
            pos.RigidityEnabled,pos.ReactionForceEnabled=true,true
            local rot=Instance.new("AlignOrientation",follower)
            rot.Attachment0,rot.Attachment1=x,b
            rot.RigidityEnabled,rot.ReactionTorqueEnabled=true,true
            workspace:StepPhysics(1/240,{follower})
            near(follower.AssemblyLinearVelocity,v(1,2,7),"offset point speed")
            near(follower.AssemblyAngularVelocity,v(0,2,0),"support spin")
            near(q.Position,v(2,50,0),"support position")
            near(q.AssemblyLinearVelocity,v(1,2,3),"support speed")
            near(q.AssemblyAngularVelocity,v(0,2,0),"support angular speed")
            near(pos:GetDebugAppliedForce(1),Vector3.zero,"excluded reaction force")
            near(rot:GetDebugAppliedTorque(1),Vector3.zero,"excluded reaction torque")
            -- The next step must resample the reference, not reuse a
            -- cached speed or apply the reaction to a filtered body.
            follower.CFrame=p.CFrame
            q.AssemblyAngularVelocity=v(0,-3,0)
            q.AssemblyLinearVelocity=v(-2,0,1)
            workspace:StepPhysics(1/240,{follower})
            near(follower.AssemblyLinearVelocity,v(-2,0,-5),"changed point speed")
            near(follower.AssemblyAngularVelocity,v(0,-3,0),"changed spin")
            near(q.AssemblyLinearVelocity,v(-2,0,1),"unchanged support")
            near(q.AssemblyAngularVelocity,v(0,-3,0),"unchanged support spin")
            follower:Destroy()
            q:Destroy()
        end
    "#);
}

#[test]
fn align_position_rebalances_unrestricted_axes_after_force_saturation() {
    run(r#"
        local d = Instance.new("AlignPosition",p)
        d.Mode = Enum.PositionAlignmentMode.OneAttachment
        d.Attachment0 = a
        d.ForceLimitMode = Enum.ForceLimitMode.PerAxis
        d.ForceRelativeTo = Enum.ActuatorRelativeTo.Attachment0
        d.MaxVelocity = 1
        for _,angle in {0,math.pi/2} do
            local frame = CFrame.Angles(0,0,angle)
            for _,limit in {0,48,math.huge} do
                p.CFrame = CFrame.new(0,50,0)
                p.AssemblyLinearVelocity = Vector3.zero
                p.AssemblyAngularVelocity = Vector3.zero
                a.CFrame = frame*CFrame.new(1,1,0)
                d.Position = a.WorldPosition + frame.RightVector*10
                d.MaxAxesForce = v(math.huge,limit,0)
                step()
                -- At (1,1,0), the attachment's x speed changes by
                -- (5 Fx - 3 Fy) / (16 * 60) over a frame.
                local fy = math.min(limit,180)
                local fx = (960+3*fy)/5
                near(d:GetDebugAppliedForce(0),frame:VectorToWorldSpace(v(fx,fy,0)))
                near(d:GetDebugAppliedTorque(0),v(0,0,fy-fx))
            end
        end
    "#);
}

#[test]
fn align_position_uses_rotated_axis_caps_and_moving_target() {
    run(r#"
        local q,b=body(10)
        b.CFrame=CFrame.new(0,10,0)*CFrame.Angles(0,0,math.pi/2)
        local d=Instance.new("AlignPosition",p)
        d.Attachment0,d.Attachment1=a,b
        d.ForceLimitMode=Enum.ForceLimitMode.PerAxis
        d.ForceRelativeTo=Enum.ActuatorRelativeTo.Attachment1
        d.MaxAxesForce=v(48,0,0)
        d.MaxForce=0
        step()
        near(p.AssemblyLinearVelocity,v(0,.1,0))
        near(q.AssemblyLinearVelocity,Vector3.zero)
        d.RigidityEnabled=true
        q.AssemblyLinearVelocity=v(0,0,3)
        step()
        near(a.WorldPosition,b.WorldPosition)
    "#);
}

#[test]
fn align_position_shares_reaction_and_never_pulls_toward_a_missing_target() {
    run(r#"
        local q,b=body(10)
        local d=Instance.new("AlignPosition",p)
        d.Attachment0=a
        d.Position=v(-10,50,0)
        d.ReactionForceEnabled=true
        d.MaxForce=48
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero)
        d.Attachment1=b
        step()
        near(d:GetDebugAppliedForce(0),v(48,0,0),"alignment force")
        near(d:GetDebugAppliedForce(1),v(-48,0,0),"alignment reaction")
        near(p.AssemblyLinearVelocity,v(.1,0,0))
        near(q.AssemblyLinearVelocity,v(-.1,0,0))
        d.RigidityEnabled=true
        step()
        near(a.WorldPosition,b.WorldPosition)
        near(p.Position,v(5,50,0))
    "#);
}

#[test]
fn sliding_pair_shares_spin_by_inertia_without_losing_axial_travel() {
    run(r#"
        local q,b = body(4)
        q.CustomPhysicalProperties = PhysicalProperties.new(3,0,0)
        local c = Instance.new("PrismaticConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        q.AssemblyAngularVelocity = v(4,0,0)
        q.AssemblyLinearVelocity = v(3,0,0)
        step()
        near(a.WorldSecondaryAxis,b.WorldSecondaryAxis)
        near(p.AssemblyAngularVelocity,v(3,0,0))
        near(q.AssemblyAngularVelocity,v(3,0,0))
        near(q.AssemblyLinearVelocity,v(3,0,0))
        near(p.AssemblyLinearVelocity,v(0,0,0))
        assert(math.abs(c.CurrentPosition-4.05)<.001)
    "#);
}

#[test]
fn sliding_pair_converts_transverse_motion_into_orbital_rotation() {
    run(r#"
        local q,b = body(4)
        local c = Instance.new("PrismaticConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        q.AssemblyLinearVelocity = v(0,7,0)
        step()
        -- L = 8*2*7 and I = 2*(16/3 + 8*4).
        near(p.AssemblyAngularVelocity,v(0,0,1.5))
        near(q.AssemblyAngularVelocity,v(0,0,1.5))
        near(p.AssemblyLinearVelocity,v(0,.5,0))
        near(q.AssemblyLinearVelocity,v(0,6.5,0))
        near(c:GetDebugAppliedForce(0),v(0,240,0),"transverse reaction")
        near(c:GetDebugAppliedTorque(1),v(0,0,480),"slider moment")
    "#);
}

#[test]
fn cylindrical_pair_inclined_motor_only_carries_locked_slide_inertia() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.AngularActuatorType = Enum.ActuatorType.Motor
        c.AngularVelocity,c.MotorMaxTorque = 10,256
        c.LowerLimit,c.UpperLimit = 0,0
        for _,locked in {false,true} do
            c.LimitsEnabled = locked
            p.CFrame = CFrame.new(0,50,0)
            q.CFrame = p.CFrame*CFrame.new(0,0,-2)
            p.AssemblyAngularVelocity,q.AssemblyAngularVelocity = Vector3.zero,Vector3.zero
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            workspace:StepPhysics(1/240)
            near(p.AssemblyAngularVelocity,v(0,-.2,0),"rail reaction")
            near(q.AssemblyAngularVelocity,v(0,if locked then .05 else .2,0),"inclined motor")
            near(q.AssemblyLinearVelocity,v(if locked then -.05 else 0,0,0),"slide")
            near(p.AssemblyLinearVelocity,-q.AssemblyLinearVelocity,"linear momentum")
        end
    "#);
}

#[test]
fn cylindrical_pair_motor_includes_orbital_inertia_before_integration() {
    for class in ["HingeConstraint", "CylindricalConstraint"] {
        run(&r#"
            local q,b = body(0)
            q.Position = p.Position+v(0,2,0)
            b.Position = v(0,-2,0)
            local c = Instance.new("CLASS",workspace)
            c.Attachment0,c.Attachment1 = a,b
            if c:IsA("HingeConstraint") then
                c.ActuatorType = Enum.ActuatorType.Motor
            else
                c.AngularActuatorType = Enum.ActuatorType.Motor
            end
            c.AngularVelocity,c.MotorMaxTorque = 10,256
            workspace:StepPhysics(1/240)
            -- p spins about its center, q also carries the pair's orbital
            -- inertia. I0 = 16/3; I1 = 16/3 + 4*2^2.
            near(p.AssemblyAngularVelocity,v(-.2,0,0),"rail reaction")
            near(q.AssemblyAngularVelocity,v(.05,0,0),"offset response")
            near(p.AssemblyLinearVelocity,v(0,0,-.05),"rail translation")
            near(q.AssemblyLinearVelocity,v(0,0,.05),"slider translation")
            assert(math.abs(c.CurrentAngle-math.deg(.25/240))<.0001,tostring(c.CurrentAngle))
        "#.replace("CLASS", class));
    }
}

#[test]
fn cylindrical_pair_end_stop_transfers_slide_to_independent_spin() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,-3,3
        c.Restitution = .5
        c.LowerAngle,c.UpperAngle = 0,0
        for _,locked in {false,true} do
            c.AngularLimitsEnabled = locked
            for _,d in {1,-1} do
                p.CFrame = CFrame.new(0,50,0)
                a.Position = v(-3*d,0,0)
                q.CFrame = p.CFrame*CFrame.new(0,0,-2)
                p.AssemblyAngularVelocity,q.AssemblyAngularVelocity = Vector3.zero,Vector3.zero
                p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = Vector3.zero,v(7*d,0,0)
                workspace:StepPhysics(1/240)
                local pivot = b.WorldPosition
                near(q:GetVelocityAtPosition(pivot)-p:GetVelocityAtPosition(pivot),v(-3.5*d,0,0),"slide")
                near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity,v(7*d,0,0),"momentum")
                -- The stop impulse passes through p's center. For free twist
                -- only q spins: 4*2*(-10.5)/(16/3 + 4*4) = -3.9375.
                near(p.AssemblyAngularVelocity,v(0,if locked then -3.15*d else 0,0),"rail spin")
                near(q.AssemblyAngularVelocity,v(0,if locked then -3.15*d else -3.9375*d,0),"slider spin")
            end
        end
    "#);
}

#[test]
fn cylindrical_pair_preserves_orbital_momentum_and_independent_spin() {
    run(r#"
        local q,b = body(4)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        q.AssemblyLinearVelocity = v(0,7,0)
        q.AssemblyAngularVelocity = v(3,0,0)
        step()
        local spin = q.AssemblyAngularVelocity-p.AssemblyAngularVelocity
        near(spin,b.WorldAxis*3,"free spin")
        near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity,v(0,7,0),"linear momentum")
        local r = q.Position-p.Position
        local dv = q.AssemblyLinearVelocity-p.AssemblyLinearVelocity
        local angular = p.AssemblyAngularVelocity+q.AssemblyAngularVelocity
        near(r:Cross(dv)*4+angular*(16/3),v(16,0,112),"angular momentum")
        assert(p.AssemblyAngularVelocity.Z>1.49,"orbital motion")
    "#);
}

#[test]
fn cylindrical_pair_tracks_offset_spin_at_the_attachment() {
    run(r#"
        local q,b = body(4)
        q.Position = v(4,51,0)
        b.Position = v(0,-1,0)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        q.AssemblyAngularVelocity = v(3,0,0)
        step()
        local station = b.WorldPosition
        local dv = q:GetVelocityAtPosition(station)-p:GetVelocityAtPosition(station)
        near(dv:Cross(a.WorldAxis),v(0,0,0),"no transverse slip")
        local relative = q.AssemblyAngularVelocity-p.AssemblyAngularVelocity
        near(relative,b.WorldAxis*3,"offset twist")
        local r = q.Position-p.Position
        local linear = q.AssemblyLinearVelocity-p.AssemblyLinearVelocity
        local spin = p.AssemblyAngularVelocity+q.AssemblyAngularVelocity
        near(r:Cross(linear)*4+spin*(16/3),v(16,0,0),"offset momentum")
    "#);
}

#[test]
fn cylindrical_pair_linear_and_angular_motors_share_their_budgets() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.ActuatorType,c.AngularActuatorType = Enum.ActuatorType.Motor,Enum.ActuatorType.Motor
        -- For impulses J,K, rail spin = -3K/16, slider spin = 3(2J+K)/16.
        -- Slide speed is J/4 plus twice the slider spin.
        for _,case in {{10000,10000,1,0,.3,.3},{192,96,5,0,.075,.225},
                       {10000,10000,0,.5,-.4,.1}} do
            p.CFrame = CFrame.new(0,50,0)
            q.CFrame = p.CFrame*CFrame.new(0,0,-2)
            p.AssemblyAngularVelocity,q.AssemblyAngularVelocity = Vector3.zero,Vector3.zero
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            c.MotorMaxForce,c.MotorMaxTorque = case[1],case[2]
            c.Velocity,c.AngularVelocity = case[3],case[4]
            workspace:StepPhysics(1/240)
            near(p.AssemblyAngularVelocity,v(0,case[5],0),"rail spin")
            near(q.AssemblyAngularVelocity,v(0,case[6],0),"slider spin")
            near(q.AssemblyLinearVelocity,-p.AssemblyLinearVelocity,"momentum")
            local point = b.WorldPosition
            local speed = if case[1]==192 then .65 else case[3]
            near(q:GetVelocityAtPosition(point)-p:GetVelocityAtPosition(point),a.WorldAxis*speed,"slide")
        end
    "#);
}

#[test]
fn rocket_supports_welded_mass_within_thrust_budget() {
    run(r#"
        workspace.Gravity=120
        local r=Instance.new("RocketPropulsion",p)
        r.MaxThrust,r.CartoonFactor,r.ThrustD=960,0,600
        r.TargetOffset=p.Position
        r:Fire()
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero,"hold")
        local q=body(4)
        local w=Instance.new("WeldConstraint",p)
        w.Part0,w.Part1=p,q
        step()
        near(p.AssemblyLinearVelocity,v(0,-1,0),"double mass")
        r.MaxThrust=1920
        p.AssemblyLinearVelocity=Vector3.zero
        r.TargetOffset=p.Position
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero,"hold welded load")
    "#);
}

#[test]
fn arrivals_follow_rebound_instead_of_endpoint_chord() {
    let (lua,_ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local v=Vector3.new
        local function part(x,size)
            local p=Instance.new("Part",workspace)
            p.CanTouch=false
            p.CustomPhysicalProperties=PhysicalProperties.new(1,0,1)
            p.Size=size
            p.Position=v(x,50,0)
            return p
        end
        part(2.5,v(2,20,20)).Anchored=true
        local p=part(0,v(2,2,2))
        p.AssemblyLinearVelocity=v(240,0,240)
        hits={}
        for _,class in {"BodyPosition","RocketPropulsion"} do
            for _,x in {0,.5} do
                local m=Instance.new(class,p)
                local goal=v(x,50,.5)
                if class=="BodyPosition" then
                    m.MaxForce,m.Position=Vector3.zero,goal
                else
                    m.TargetRadius,m.CartoonFactor,m.MaxThrust,m.TargetOffset=.1,0,0,goal
                    m:Fire()
                end
                m.ReachedTarget:Connect(function() hits[class..x]=true end)
            end
        end
        workspace:StepPhysics(1/240)
        assert(p.AssemblyLinearVelocity.X < 0,tostring(p.Position))
    "#).exec().unwrap();
    crate::rust_host::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
    lua.load(r#"
        for _,class in {"BodyPosition","RocketPropulsion"} do
            assert(hits[class.."0.5"] and not hits[class.."0"],class)
        end
    "#).exec().unwrap();
}

#[test]
fn rocket_arrival_tracks_spinning_source_and_target() {
    let (lua, _ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local v=Vector3.new
        local function body(x,z)
            local p=Instance.new("Part",workspace)
            p.CanCollide,p.CanTouch=false,false
            p.Size=v(2,2,2)
            p.Position=v(x,50,z)
            return p
        end
        local a,b,c=body(-10,0),body(10,0),body(0,-10)
        local w=Instance.new("WeldConstraint",a)
        w.Part0,w.Part1=a,b
        a.AssemblyAngularVelocity=v(0,60*math.pi,0)
        hits={}
        local function watch(name,source,offset,target)
            local r=Instance.new("RocketPropulsion",source)
            r.MaxThrust,r.CartoonFactor,r.TargetRadius=0,0,.1
            r.TargetOffset,r.Target=offset,target
            r.ReachedTarget:Connect(function() hits[name]=true end)
            r:Fire()
        end
        watch("center",b,v(0,50,0))
        watch("source",b,c.Position)
        watch("target",c,Vector3.zero,b)
        local tiny=Instance.new("RocketPropulsion",b)
        tiny.MaxThrust,tiny.CartoonFactor,tiny.TargetRadius=0,0,.0001
        tiny.TargetOffset=v(10*math.cos(.24),50,-10*math.sin(.24))
        tiny.ReachedTarget:Connect(function() hits.tiny=true end)
        tiny:Fire()
        local follow=Instance.new("RocketPropulsion",c)
        follow.MaxThrust,follow.CartoonFactor,follow.TargetRadius=0,0,.0001
        follow.Target,follow.TargetOffset=b,c.Position-tiny.TargetOffset
        follow.ReachedTarget:Connect(function() hits.follow=true end)
        follow:Fire()
        local miss=Instance.new("RocketPropulsion",b)
        miss.MaxThrust,miss.CartoonFactor,miss.TargetRadius=0,0,.0001
        miss.TargetOffset=tiny.TargetOffset+v(0,.0002,0)
        miss.ReachedTarget:Connect(function() hits.miss=true end)
        miss:Fire()
        workspace:StepPhysics(1/60)
    "#).exec().unwrap();
    crate::rust_host::scheduler::step(
        &lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50),
    );
    lua.load(r#"
        assert(not hits.center,"chord false positive")
        assert(hits.source,"missed rotating source")
        assert(hits.target,"missed rotating target")
        assert(hits.tiny,"missed narrow arrival on rotating arm")
        assert(hits.follow,"missed narrow arrival at rotating target")
        assert(not hits.miss,"outside narrow arrival radius")
    "#).exec().unwrap();
}

#[test]
fn rocket_flight_tracks_world_offset_and_obeys_abort_and_force_caps() {
    run(r#"
        local target=body(10)
        target.Anchored=true
        target.CFrame=CFrame.new(10,50,-10)*CFrame.Angles(0,1,0)
        local rocket=Instance.new("RocketPropulsion",p)
        rocket.Target,rocket.TargetOffset=target,v(0,0,10)
        rocket.MaxThrust=192
        rocket.CartoonFactor=0
        workspace:StepPhysics(1/240)
        near(p.AssemblyLinearVelocity,v(0,0,0),"dormant")
        rocket:Fire()
        workspace:StepPhysics(1/240)
        near(p.AssemblyLinearVelocity,v(.1,0,0),"bounded force")
        near(p.AssemblyAngularVelocity,v(0,0,0),"no turning")
        rocket:Abort()
        step()
        near(p.AssemblyLinearVelocity,v(.1,0,0),"coast")
        rocket.Target=nil
        rocket.TargetOffset=v(100,50,0)
        rocket.MaxSpeed,rocket.MaxThrust=3,1e6
        rocket.CartoonFactor=1
        rocket:Fire()
        step()
        near(p.AssemblyLinearVelocity,v(3,0,0),"speed limit")
        assert(p.CFrame.LookVector.X>0,"steering")
    "#);
}

#[test]
fn rocket_follows_a_moving_part_within_one_physics_step() {
    run(r#"
        local target=body(0)
        target.AssemblyLinearVelocity=v(20,0,0)
        local r=Instance.new("RocketPropulsion",p)
        r.Target=target
        r.CartoonFactor=0
        r.MaxThrust=1e6
        r.MaxSpeed=40
        r.ThrustP=100
        r:Fire()
        workspace:StepPhysics(1/30)
        assert(p.Position.X>0 and p.Position.X<target.Position.X,tostring(p.Position))
        near(target.AssemblyLinearVelocity,v(20,0,0),"target is not pushed")
        r:Abort()
        local coast=p.AssemblyLinearVelocity
        workspace:StepPhysics(1/30)
        near(p.AssemblyLinearVelocity,coast,"aborted moving target")
    "#);
}

#[test]
fn replicated_rocket_retargets_rearm_arrival_once() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    let apply=|seq:u64,action:Json|world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":seq,"initial_replication_complete":true,
        "actions":[action]}),None).unwrap();
    apply(2,json!({"kind":"create","sequence":2,"node":{
        "id":"launcher","class_name":"Part","name":"Launcher","parent":"ws",
        "received_creation_complete":true,"properties":{"CanCollide":false}}}));
    apply(3,json!({"kind":"create","sequence":3,"node":{
        "id":"motor","class_name":"RocketPropulsion","name":"Motor","parent":"launcher",
        "received_creation_complete":true,"properties":{"Active":true,"MaxThrust":0,
        "CartoonFactor":0,"TargetRadius":0.1,"TargetOffset":{"$vector3":[0,50,0]}}}}));
    lua.load(r#"
        workspace.Gravity=0
        launcher=workspace.Launcher
        launcher.Position=Vector3.new(0,50,0)
        hits=0
        launcher.Motor.ReachedTarget:Connect(function() hits+=1 end)
    "#).exec().unwrap();
    let check=|count:i32| {
        lua.load("workspace:StepPhysics(1/240); workspace:StepPhysics(1/240)").exec().unwrap();
        crate::rust_host::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
        assert_eq!(lua.globals().get::<i32>("hits").unwrap(),count);
    };
    check(1);
    apply(4,json!({"kind":"set","sequence":4,"id":"motor","property":"MaxSpeed","value":10}));
    check(1);
    assert!(ctx.borrow_mut().apply_delta(&json!({
        "version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":5,"id":"motor","fields":{"Active":false}},
            {"kind":"set","sequence":6,"id":"motor","property":"Active"}
        ]
    }),None).is_err());
    check(1);
    apply(5,json!({"kind":"set","sequence":5,"id":"motor","property":"TargetOffset","value":{"$vector3":[10,50,0]}}));
    check(1);
    lua.load("launcher.Position=Vector3.new(10,50,0)").exec().unwrap();
    check(2);
    apply(6,json!({"kind":"set","sequence":6,"id":"motor","fields":{"TargetOffset":{"$vector3":[0,50,0]}}}));
    lua.load("launcher.Position=Vector3.new(0,50,0)").exec().unwrap();
    check(3);
    apply(7,json!({"kind":"set","sequence":7,"id":"motor","fields":{"Active":false}}));
    check(3);
    apply(8,json!({"kind":"set_property","sequence":8,"id":"motor","key":"Active","value":true}));
    check(4);
    apply(9,json!({"kind":"set","sequence":9,"id":"motor","fields":{
        "Active":true,"TargetOffset":{"$vector3":[0.0,50.0,0.0]}}}));
    check(4);
    apply(10,json!({"kind":"set","sequence":10,"id":"motor","property":"Target","value":null}));
    check(4);
    lua.load("launcher.Motor:Fire()").exec().unwrap();
    check(5);
    lua.load(r#"
        local motor=launcher.Motor
        motor.TargetOffset=motor.TargetOffset
        motor.Target=nil
    "#).exec().unwrap();
    check(5);
    lua.load("launcher.Motor:fire()").exec().unwrap();
    check(6);
    lua.load("launcher.Motor.TargetOffset=Vector3.new(20,50,0)").exec().unwrap();
    check(6);
    lua.load("launcher.Position=Vector3.new(20,50,0)").exec().unwrap();
    check(7);
}

#[test]
fn rocket_arrival_is_swept_and_rearmed_by_fire() {
    use crate::rust_host::scheduler;
    let (lua,_ctx,sched)=tests::setup_world(vec![]);
    lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        p.CanCollide=false
        p.Position=Vector3.new(0,50,0)
        p.AssemblyLinearVelocity=Vector3.new(240,0,0)
        r=Instance.new("RocketPropulsion",p)
        r.MaxThrust,r.CartoonFactor=0,0
        r.TargetOffset=Vector3.new(.5,50,0)
        r.TargetRadius=.01
        arrived=0
        r.ReachedTarget:Connect(function() arrived+=1 end)
        r:Fire()
        workspace:StepPhysics(1/240)
        workspace:StepPhysics(1/240)
    "#).exec().unwrap();
    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
    lua.load(r#"
        assert(arrived==1,arrived)
        r:Abort()
        p.AssemblyLinearVelocity=Vector3.zero
        p.Position=r.TargetOffset
        r:Fire()
        workspace:StepPhysics(1/240)
        workspace:StepPhysics(1/240)
    "#).exec().unwrap();
    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
    lua.load("assert(arrived==2,arrived)").exec().unwrap();
}

#[test]
fn received_socket_clamps_signed_cone_angles_instead_of_using_defaults() {
    for (angle, wake) in [("-inf", true), ("inf", false)] {
        let socket = physics_socket::Socket::received("BallSocketConstraint", |key| match key {
            "LimitsEnabled" => Some(json!(true)),
            "UpperAngle" => Some(json!({"$number":angle})),
            _ => None,
        });
        let tilted = axis_angle_matrix([0.,0.,1.], 0.25);
        assert_eq!(socket.wants_wake(&IDENTITY_ROT, &tilted), wake);
    }
}

#[test]
fn received_angular_motor_honors_signed_acceleration_caps() {
    for hinge in [true, false] {
        let cap = if hinge { "MotorMaxAcceleration" } else { "MotorMaxAngularAcceleration" };
        for (value, expected) in [
            (json!({"$number":"-inf"}), false),
            (json!(-1.), false),
            (json!(0.), false),
            (json!(10.), true),
            (json!({"$number":"inf"}), true),
        ] {
            let drive = cylinder::Spin::received(hinge, 1, |key| match key {
                "AngularVelocity" => Some(json!(2.)),
                "MotorMaxTorque" => Some(json!(100.)),
                k if k == cap => Some(value.clone()),
                _ => None,
            });
            assert_eq!(drive.wake(&IDENTITY_ROT, &IDENTITY_ROT), expected, "{cap}={value}");
        }
    }
}

#[test]
fn sparse_slider_servo_matches_constructor_and_respects_explicit_gain() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        let (lua, ctx, _) = tests::setup_world(vec![json!({
            "id":"rail", "class_name":class, "name":"Rail", "parent":"ws",
            "server_owned":true, "properties":{"Enabled":true}
        })]);
        let (default, _) = world::constructor_default(class, "LinearResponsiveness").unwrap();
        let gain = default.as_f64().unwrap();
        assert_eq!(gain, Rail::DEFAULT_RESPONSE);
        for (setting, expected) in [(None, gain), (Some(0.), 0.), (Some(12.), 12.)] {
            let received = Rail::received(2, (class=="CylindricalConstraint").then_some(0), |key| {
                match key {
                    "Speed" => Some(json!({"$number":"inf"})),
                    "ServoMaxForce" => Some(json!(1e6)),
                    "TargetPosition" => Some(json!(1.)),
                    "LinearResponsiveness" => setting.map(Json::from),
                    _ => None,
                }
            });
            let drive = slider::drive_limits(&received.0, 0., 1./240.).unwrap();
            assert_eq!(drive.change(0.), expected);
        }
        lua.load(r#"
            workspace.Gravity=0
            local joint=workspace.Rail
            local p=Instance.new("Part",workspace)
            p.Size=Vector3.new(2,2,2)
            p.CanCollide=false
            p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            p.Position=Vector3.new(0,50,0)
            local anchor=p:Clone()
            anchor.Anchored=true
            anchor.Parent=workspace
            joint.Attachment0=Instance.new("Attachment",anchor)
            joint.Attachment1=Instance.new("Attachment",p)
            joint.ActuatorType=Enum.ActuatorType.Servo
            joint.Speed,joint.TargetPosition,joint.ServoMaxForce=100,1,1e6
            for _,expected in {45,0,12} do
                if expected~=45 then joint.LinearResponsiveness=expected end
                p.CFrame=anchor.CFrame
                p.AssemblyLinearVelocity=Vector3.zero
                workspace:StepPhysics(1/240)
                local speed=p.AssemblyLinearVelocity.X
                assert(math.abs(speed-expected)<.001,joint.ClassName..": "..speed.." expected "..expected)
            end
        "#).exec().unwrap();
        assert!(ctx.borrow().nodes.is_live("rail"));
    }
}

#[test]
fn cylindrical_pair_linear_drive_obeys_force_acceleration_and_servo_caps() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.new(0,0,2)*CFrame.Angles(0,0,math.pi/2)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.InclinationAngle = 90
        c.Velocity,c.Speed,c.TargetPosition,c.ServoMaxForce = 5,1,4,10000
        -- Only q rotates: inverse slide mass = 1/4 + 2^2/(16/3) = 1.
        for _,case in {{192,10000,.8},{10000,60,.25},{10000,10000,1,true}} do
            c.ActuatorType = if case[4] then Enum.ActuatorType.Servo else Enum.ActuatorType.Motor
            c.MotorMaxForce,c.MotorMaxAcceleration = case[1],case[2]
            p.CFrame = CFrame.new(0,50,0)
            q.CFrame = p.CFrame*CFrame.new(0,0,-2)
            p.AssemblyAngularVelocity,q.AssemblyAngularVelocity = Vector3.zero,Vector3.zero
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            workspace:StepPhysics(1/240)
            local speed = case[3]
            near(q:GetVelocityAtPosition(b.WorldPosition)-p:GetVelocityAtPosition(b.WorldPosition),
                a.WorldAxis*speed,"slide speed")
            near(p.AssemblyAngularVelocity,Vector3.zero,"centered reaction")
            near(q.AssemblyAngularVelocity,v(0,.375*speed,0),"offset torque")
            near(q.AssemblyLinearVelocity,v(.125*speed,0,0),"center velocity")
        end
    "#);
}

#[test]
fn sliding_pair_offset_motor_caps_attachment_speed_not_center_speed() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        run(&r#"
            local q,b = body(0)
            q.Position = v(0,52,0)
            a.Position = v(0,2,0)
            local c = Instance.new("CLASS",workspace)
            c.Attachment0,c.Attachment1 = a,b
            c.ActuatorType = Enum.ActuatorType.Motor
            c.Velocity,c.MotorMaxForce = 1,10000
            workspace:StepPhysics(1/240)
            local relative = q:GetVelocityAtPosition(b.WorldPosition)-p:GetVelocityAtPosition(b.WorldPosition)
            near(relative,a.WorldAxis,"attachment speed")
            -- Inverse slide mass = 1/4 + 2^2/(32/3) = 5/8.
            near(q.AssemblyLinearVelocity,v(.2,0,0),"slider center")
            near(p.AssemblyLinearVelocity,-q.AssemblyLinearVelocity,"rail reaction")
            near(p.AssemblyAngularVelocity,v(0,0,.3),"rail rotation")
            near(q.AssemblyAngularVelocity,p.AssemblyAngularVelocity,"shared rotation")
        "#.replace("CLASS", class));
    }
}

#[test]
fn sliding_pair_offset_motor_preserves_total_momentum() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        run(&r#"
        local q,b = body(4)
        q.Position = v(4,51,0)
        a.Position = v(0,1,0)
        local c = Instance.new("CLASS",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.ActuatorType = Enum.ActuatorType.Motor
        c.Velocity,c.MotorMaxForce = 5,48
        step()
        local dp = q.Position-p.Position
        local dv = q.AssemblyLinearVelocity-p.AssemblyLinearVelocity
        local spin = p.AssemblyAngularVelocity+q.AssemblyAngularVelocity
        near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity,v(0,0,0))
        near(dp:Cross(dv)*4 + spin*(16/3),v(0,0,0))
        near(p.AssemblyAngularVelocity,q.AssemblyAngularVelocity)
        assert(spin.Z > 0)
    "#.replace("CLASS", class));
    }
}

#[test]
fn sliding_pair_rebounds_only_when_leaving_the_allowed_interval() {
    run(r#"
        local q,b = body(4)
        local c = Instance.new("PrismaticConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.LimitsEnabled,c.LowerLimit,c.UpperLimit = true,2,4
        c.Restitution = .5
        q.AssemblyLinearVelocity = v(6,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(4.5,0,0))
        near(q.AssemblyLinearVelocity,v(1.5,0,0))
        step()
        assert(c.CurrentPosition < 4)
        near(p.AssemblyLinearVelocity,v(4.5,0,0))
        near(q.AssemblyLinearVelocity,v(1.5,0,0))
    "#);
}

#[test]
fn slider_locks_an_initial_half_turn_about_an_oblique_axis() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.fromAxisAngle(v(1,2,3).Unit,math.pi)
        local c = Instance.new("PrismaticConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        step()
        near(a.WorldAxis,b.WorldAxis)
        near(a.WorldSecondaryAxis,b.WorldSecondaryAxis)
    "#);
}

#[test]
fn offset_sockets_sleep_on_blocked_torque_and_wake_when_released() {
    for kind in ["BallSocketConstraint","UniversalConstraint"] {
        for reverse in [false,true] {
            let (lua,ctx,sched) = tests::setup_world(Vec::new());
            lua.globals().set("kind",kind).unwrap();
            lua.globals().set("reverse",reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 60
                local anchor = Instance.new("Part", workspace)
                anchor.Anchored,anchor.CanCollide = true,false
                anchor.Position = Vector3.new(0,50,0)
                bob = Instance.new("Part", workspace)
                bob.Size,bob.CanCollide = Vector3.one,false
                bob.Position = anchor.Position + Vector3.zAxis * 2
                a,b = Instance.new("Attachment",anchor),Instance.new("Attachment",bob)
                b.Position = -Vector3.zAxis * 2
                joint = Instance.new(kind,workspace)
                if kind == "UniversalConstraint" then
                    b.SecondaryAxis = Vector3.zAxis
                else
                    joint.TwistLowerAngle = if reverse then 0 else -45
                    joint.TwistUpperAngle = if reverse then 45 else 0
                    joint.TwistLimitsEnabled = true
                end
                joint.Attachment0,joint.Attachment1 = if reverse then b else a,if reverse then a else b
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,10,1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
            lua.load("assert((bob.Position-Vector3.new(0,50,2)).Magnitude < 1e-5)").exec().unwrap();
            assert_eq!(before,state.borrow().runs,"{kind} kept stepping, reverse={reverse}");
            lua.load(r#"
                if kind == "UniversalConstraint" then
                    a.Axis,a.SecondaryAxis = Vector3.yAxis,Vector3.xAxis
                    b.Axis,b.SecondaryAxis = Vector3.yAxis,Vector3.zAxis
                else
                    joint.TwistLimitsEnabled = false
                end
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
            lua.load("assert(bob.Position.Y < 50 and bob.AssemblyAngularVelocity.X > .01)").exec().unwrap();
        }
    }
}

#[test]
fn socket_gravity_respects_locked_axes_and_one_sided_stops() {
    let a = IDENTITY_ROT;
    let x = [1., 0., 0.];
    let z = [0., 0., 1.];
    let (lua, ctx, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        joint = Instance.new("BallSocketConstraint",workspace)
        joint.TwistLimitsEnabled = true
        joint.TwistLowerAngle,joint.TwistUpperAngle = 0,45
        joint.LimitsEnabled,joint.UpperAngle = true,30
    "#).exec().unwrap();
    let id = ctx.borrow().nodes.class_ids_unordered(&["BallSocketConstraint"]).pop().unwrap();
    let socket = physics_socket::Socket::read(&ctx, &id, "BallSocketConstraint");
    assert!(socket.gravity_load(&a, &a, x));
    assert!(!socket.gravity_load(&a, &a, scale3(x, -1.)));
    let b = axis_angle_matrix(z, 30f64.to_radians());
    assert!(!socket.gravity_load(&a, &b, z));
    assert!(socket.gravity_load(&a, &b, scale3(z, -1.)));
    lua.load("Instance.new('UniversalConstraint',workspace)").exec().unwrap();
    let id = ctx.borrow().nodes.class_ids_unordered(&["UniversalConstraint"]).pop().unwrap();
    let universal = physics_socket::Socket::read(&ctx, &id, "UniversalConstraint");
    let b = axis_angle_matrix(x, std::f64::consts::FRAC_PI_2);
    assert!(!universal.gravity_load(&a, &b, x));
    assert!(universal.gravity_load(&a, &b, z));
}

#[test]
fn gravity_starts_offset_sockets_and_welded_pendulums_in_both_orders() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        cases = {}
        for _,cls in {"BallSocketConstraint","UniversalConstraint","HingeConstraint"} do
            for _,reverse in {false,true} do
                local function part(pos)
                    local p = Instance.new("Part",workspace)
                    p.Size = Vector3.one
                    p.CanCollide = false
                    p.Position = pos
                    return p
                end
                local base = part(Vector3.new(0,50,#cases*10))
                base.Anchored = true
                local bob = part(base.Position + Vector3.xAxis * 3)
                local hub = bob
                if cls == "HingeConstraint" then
                    hub = part(base.Position)
                    local weld = Instance.new("WeldConstraint",hub)
                    weld.Part0,weld.Part1 = hub,bob
                end
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",hub)
                b.Position = base.Position - hub.Position
                if cls == "UniversalConstraint" then
                    b.SecondaryAxis = Vector3.zAxis
                elseif cls == "HingeConstraint" then
                    a.Axis,b.Axis = Vector3.zAxis,Vector3.zAxis
                end
                local c = Instance.new(cls,workspace)
                c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                table.insert(cases,{bob,a,b,cls})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local bob,a,b,cls = unpack(t)
            assert(bob.Position.Y < 49.95 and bob.AssemblyAngularVelocity.Z < 0,
                cls.." "..i.." "..tostring(bob.Position).." "..tostring(bob.AssemblyAngularVelocity))
            assert((a.WorldPosition-b.WorldPosition).Magnitude < .001,cls)
        end
    "#).exec().unwrap();
}

#[test]
fn received_explosion_keeps_original_hits_while_waiting_for_listeners() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        for i = 0, 1 do
            local p = Instance.new("Part", workspace)
            p.Name = "Target" .. i
            p.Size = Vector3.one
            p.Anchored = true
            p.CanCollide, p.CanQuery = false, false
            p.Position = Vector3.new(3 + i * 50, 50, 0)
        end
        hits = {}
        workspace.ChildAdded:Connect(function(e)
            if not e:IsA("Explosion") then return end
            e.Hit:Connect(function(p, distance) hits[p.Name] = distance end)
            e.Position = Vector3.new(50, 50, 0)
            workspace.Target0.Position = Vector3.new(100, 50, 0)
            moved = true
        end)
    "#).exec().unwrap();
    for seq in 1..=2 {
        let actions = if seq == 1 { json!([]) } else { json!([{
            "kind":"create","sequence":2,"node":{"id":"blast","class_name":"Explosion",
            "name":"Blast","parent":"ws","received_creation_complete":true,
            "properties":{"Position":{"$vector3":[0,50,0]},"BlastRadius":4,"BlastPressure":0}}
        }]) };
        world::apply_delta_with_lua(&lua, &ctx, &json!({
            "version":1,"delta":true,"sequence":seq,"initial_replication_complete":true,
            "actions":actions
        }), None).unwrap();
    }
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load(r#"
        assert(moved)
        assert(hits.Target0 == 2.5 and not hits.Target1, tostring(hits.Target0).."/"..tostring(hits.Target1))
    "#).exec().unwrap();
}

#[test]
fn explosion_host_creates_notify_once_without_replaying_authoritative_physics() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        target=Instance.new("Part",workspace)
        target.Size=Vector3.one
        target.CFrame=CFrame.new(-7,50,0)
        hits={}
        function observe(e)
            e.Hit:Connect(function(p,d)
                assert(p==target and d==2.5)
                hits[e.Name]=(hits[e.Name] or 0)+1
            end)
        end
    "#).exec().unwrap();
    let create=|seq:u64,id:&str,parent:Option<&str>|json!({
        "kind":"create","sequence":seq,"node":{"id":id,"class_name":"Explosion",
        "name":id,"parent":parent,"received_creation_complete":true,
        "properties":{"Position":{"$vector3":[-10,50,0]},"BlastRadius":4,"BlastPressure":500000}}
    });
    let apply=|sequence:u64,actions:Vec<Json>|world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":sequence,"initial_replication_complete":true,
        "actions":actions}),None).unwrap();
    apply(1,vec![create(1,"OldEffect",Some("ws"))]);
    lua.load(r#"
        observe(workspace.OldEffect)
        attached={}
        workspace.ChildAdded:Connect(function(child)
            if child:IsA("Explosion") then attached[child.Name]=true observe(child) end
        end)
    "#).exec().unwrap();
    apply(3,vec![create(2,"NewEffect",Some("ws")),create(3,"LateEffect",None)]);
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        assert(attached.NewEffect,"no ChildAdded")
        assert(hits.NewEffect==1 and not hits.OldEffect and not hits.LateEffect,"hit count "..tostring(hits.NewEffect))
        assert(target.AssemblyLinearVelocity.Magnitude==0)
    "#).exec().unwrap();
    apply(4,vec![create(2,"NewEffect",Some("ws")),
        json!({"kind":"set","sequence":4,"id":"LateEffect","property":"Parent","value":{"$ref":"ws"}})]);
    tests::pump_frames(&lua,&ctx,&sched,33,0.1);
    lua.load(r#"
        assert(hits.NewEffect==1 and hits.LateEffect==1 and not hits.OldEffect)
        assert(workspace.NewEffect.Parent==workspace and workspace.LateEffect.Parent==workspace)
        assert(target.AssemblyLinearVelocity.Magnitude==0)
    "#).exec().unwrap();
}

#[test]
fn terrain_pending_read_uses_less_vm_heap_than_expanded_channels() {
    let (lua,ctx,sched)=tests::setup_world(vec![]);
    lua.load(r#"
        local t=workspace.Terrain
        local region=Region3.new(Vector3.zero,Vector3.one*128)
        local channels={"SolidMaterial","SolidMaterialIndex","SolidOccupancy","LiquidOccupancy"}
        function pending() return t:ReadVoxelsAsync_beta(region,4,channels) end
        function expanded() return t:ReadVoxelChannels(region,4,channels) end
    "#).exec().unwrap();
    lua.gc_collect().unwrap();
    let base=lua.used_memory();
    lua.load("op=pending()").exec().unwrap();
    lua.gc_collect().unwrap();
    let queued=lua.used_memory().saturating_sub(base);
    let before=lua.used_memory();
    lua.load("block=expanded()").exec().unwrap();
    lua.gc_collect().unwrap();
    let expanded=lua.used_memory().saturating_sub(before);
    eprintln!("terrain VM heap: queued={queued} expanded={expanded}");
    assert!(queued*20<expanded);
    lua.load("block=nil").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.gc_collect().unwrap();
    assert!(lua.used_memory().saturating_sub(base)<expanded/8);
}

#[test]
fn terrain_pending_reads_preserve_every_channel_subset_and_fragmented_runs() {
    let (lua,ctx,sched)=tests::setup_world(vec![]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local r=Region3.new(Vector3.zero,v(4,4,4096))
        local names={"LiquidOccupancy","SolidOccupancy","SolidMaterialIndex","SolidMaterial"}
        t:SetMaterialSlot(45,m.Rock,"",Color3.new())
        local mat,solid,water={},{},{}
        for z=1,1024 do
            local odd=z<=300 or z%2==1
            mat[z]=odd and 45 or 6
            solid[z]=odd and .25 or .5
            water[z]=odd and .5 or 0
        end
        t:WriteVoxelChannels(r,4,{SolidMaterialIndex={{mat}},SolidOccupancy={{solid}},LiquidOccupancy={{water}}})
        local expected=t:ReadVoxelChannels(r,4,names)
        deliveries=0
        local outside=Region3.new(v(-4,0,0),v(0,4,1028))
        t:ReadVoxelsAsync_beta(outside,4,names).Ready:Connect(function(block)
            assert(block.SolidMaterial[1][1][257]==m.Air and block.SolidOccupancy[1][1][257]==0)
            deliveries+=1
        end)
        for mask=1,15 do
            local selected={}
            for i,name in names do
                if bit32.btest(mask,2^(i-1)) then table.insert(selected,name) end
            end
            local op=t:ReadVoxelsAsync_beta(r,4,selected)
            op.Ready:Connect(function(block)
                for _,name in names do
                    if table.find(selected,name) then
                        local actual,want=block[name][1][1],expected[name][1][1]
                        for z=1,1024 do assert(actual[z]==want[z],name) end
                    else
                        assert(block[name]==nil)
                    end
                end
                deliveries+=1
            end)
        end
        t:Clear()
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,10,1./60.);
    lua.load("assert(deliveries==16,tostring(deliveries))").exec().unwrap();
}

#[test]
fn terrain_block_operations_deliver_once_and_validate_before_commit() {
    let (lua,ctx,sched)=tests::setup_world(vec![]);
    lua.load(r#"
        local t,m,v=workspace.Terrain,Enum.Material,Vector3.new
        local r=Region3.new(v(-4,4,0),v(4,8,4))
        local ids={"SolidMaterial","SolidOccupancy"}
        t:FillRegion(r,4,m.Sand)
        local read=t:ReadVoxelsAsync_beta(r,4,ids)
        late=read.Ready
        assert(read:IsA("TerrainReadOperation") and read:IsA("Object"))
        seen=0
        read.Ready:Connect(function(block)
            assert(block.Size==v(2,1,1) and block.SolidMaterial[2][1][1]==m.Sand)
            seen+=1
        end)
        local write=t:WriteVoxelsAsync_beta(r,4,ids)
        ids[1]="LiquidOccupancy"
        local b=write:GetBlock()
        b.SolidMaterial[1][1][1]=m.Rock
        b.SolidMaterial[2][1][1]=m.Water
        assert(not pcall(function() write:CommitBlock(b) end))
        assert(t:ReadVoxels(r,4)[1][1][1]==m.Sand)
        b.SolidMaterial[2][1][1]=m.Grass
        local done=write:CommitBlock(b)
        done:Connect(function() seen+=1 end)
        assert(not pcall(function() write:CommitBlock(b) end))
        assert(seen==0)
        task.spawn(function()
            local op=t:ModifyVoxelsAsync_beta(r,4,{"SolidOccupancy"})
            local data=op.Ready:Wait()
            assert(data.SolidMaterial==nil)
            data.SolidOccupancy[2][1][1]=.5
            op:CommitBlock(data):Wait()
            local iter=t:IterateVoxelsAsync_beta(r,4,{"SolidMaterial","SolidOccupancy"})
            local nextBlock=iter.Ready:Wait()
            assert(nextBlock.SolidMaterial[1][1][1]==m.Rock)
            assert(math.abs(nextBlock.SolidOccupancy[2][1][1]-.5)<.005)
            nextBlock.SolidMaterial[1][1][1]=m.Brick
            iter:CommitBlock(nextBlock):Wait()
            assert(t:ReadVoxels(r,4)[1][1][1]==m.Brick)
            seen+=1
        end)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
    lua.load(r#"
        assert(seen==3,tostring(seen))
        assert(not late:Connect(function() error("late callback") end).Connected)
        assert(not pcall(function() late:Wait() end))
    "#).exec().unwrap();
}

#[test]
fn explosion_crater_clips_received_boundaries_and_only_the_solid_layer() {
    let (lua,ctx,sched)=tests::setup_world(vec![json!({
        "id":"land","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,8,0],
            "cell_size":[4,4,4],"dimensions":[2,1,1],"occupancy":[true,true],
            "materials":[896,896]}}
    })]);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local function crater(x,y,r)
            local e=Instance.new("Explosion")
            e.Position=v(x,y,2)
            e.BlastRadius=r
            e.Parent=workspace
        end
        -- Neither cell center lies inside the sphere.
        crater(0,10,1)
        for _,x in {10,18,26} do
            t:FillBlock(CFrame.new(x,9,2),v(4,2,4),m.Rock)
            t:FillBlock(CFrame.new(x,11,2),v(4,2,4),m.Water)
        end
        crater(10,10,1)
        crater(18,11.5,.4)
        crater(26,10,4)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        local t,v,m=workspace.Terrain,Vector3.new,Enum.Material
        local function check(x,solid,liquid)
            local r=Region3.new(v(x,8,0),v(x+4,12,4))
            local c=t:ReadVoxelChannels(r,4,{"SolidMaterial","SolidOccupancy","LiquidOccupancy"})
            local s,l=c.SolidOccupancy[1][1][1],c.LiquidOccupancy[1][1][1]
            assert(c.SolidMaterial[1][1][1]==(solid>0 and m.Rock or m.Air))
            assert(math.abs(s-solid)<.004 and math.abs(l-liquid)<.004,x..": "..s.."/"..l)
        end
        local hemisphere=math.pi/96
        check(-4,1-hemisphere,0)
        check(0,1-hemisphere,0)
        check(8,.5-hemisphere,.5)
        check(16,.5,.5)
        check(24,0,.5)
    "#).exec().unwrap();
}

#[test]
fn explosion_craters_preserve_water_and_respect_mode() {
    let (lua,ctx,sched)=tests::setup_world(vec![json!({
        "id":"land","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-8,8,-4],
            "cell_size":[4,4,4],"dimensions":[3,1,1],"occupancy":[true,true,true],
            "materials":[896,2048,896]}}
    })]);
    lua.load(r#"
        local v=Vector3.new
        function check(first)
            local m=workspace.Terrain:ReadVoxels(Region3.new(v(-8,8,-4),v(4,12,0)),4)
            assert(m[1][1][1]==first,tostring(m[1][1][1]))
            assert(m[2][1][1]==Enum.Material.Water and m[3][1][1]==Enum.Material.Rock)
        end
        function blast(mode,pressure)
            local e=Instance.new("Explosion")
            e.Position=v(-6,10,-2)
            e.BlastRadius=5
            e.ExplosionType=mode
            e.BlastPressure=pressure
            e.Parent=workspace
        end
        check(Enum.Material.Rock)
        blast(Enum.ExplosionType.NoCraters,1)
        blast(Enum.ExplosionType.Craters,0)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load("check(Enum.Material.Rock); blast(Enum.ExplosionType.Craters,1)").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load("check(Enum.Material.Air)").exec().unwrap();
}

#[test]
fn explosion_inside_welded_mesh_counts_zero_distance_without_filling_gaps() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        local model=Instance.new("Model")
        for _,x in {0,12} do
            local p=Instance.new("Part",model)
            p.Size,p.Position=Vector3.one*12,Vector3.new(x,50,x)
        end
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(model)
        mesh.Anchored,mesh.Parent=true,workspace
        hits={}
        for i,pos in {Vector3.new(0,50,0),Vector3.new(12,50,12),Vector3.new(12,50,0)} do
            local e=Instance.new("Explosion")
            e.Position,e.BlastRadius,e.BlastPressure=pos,1,0
            e.Hit:Connect(function(p,d) if p==mesh then hits[i]=d end end)
            e.Parent=workspace
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
    lua.load("assert(hits[1]==0 and hits[2]==0 and hits[3]==nil)").exec().unwrap();
}

#[test]
fn explosion_hit_partial_overlap_once_without_pressure_and_unparents() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        function part(x,parent)
            local p=Instance.new("Part",parent or workspace)
            p.Size=Vector3.new(4,2,2)
            p.CFrame=CFrame.new(x,50,0)
            p.CanCollide,p.CanQuery=false,false
            return p
        end
        wall=part(1)
        wall.Anchored=true
        edge=part(5)
        far=part(7)
        nested=part(1,Instance.new("WorldModel",workspace))
        hits={}
        count=0
        e=Instance.new("Explosion")
        e.Position=Vector3.new(0,50,0)
        e.BlastRadius=4
        e.BlastPressure=0
        conn=e.Hit:Connect(function(p,d) hits[p]=d count+=1 end)
        e.Parent=Instance.new("Folder",workspace)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
    lua.load(r#"
        assert(count==2,count)
        assert(hits[wall]==0 and hits[edge]==3 and not hits[far] and not hits[nested],
            tostring(hits[wall]).."/"..tostring(hits[edge]).."/"..tostring(hits[far]).."/"..tostring(hits[nested]))
        assert(edge.AssemblyLinearVelocity.Magnitude==0)
        e.Position=far.Position
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,32,0.1);
    lua.load("assert(count==2 and e.Parent==nil and conn.Connected); e.Parent=workspace").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load("assert(count==2)").exec().unwrap();
}

#[test]
fn explosion_respects_joint_radius_fields_and_anchoring() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        function linked(x,protection)
            local model=Instance.new("Model",workspace)
            local a,b=Instance.new("Part",model),Instance.new("Part",model)
            a.Size,b.Size=Vector3.one,Vector3.one
            a.CanCollide,b.CanCollide=false,false
            a.CFrame=CFrame.new(x,50,0)
            b.CFrame=CFrame.new(x,51,0)
            b.Anchored=true
            if protection==1 then Instance.new("ForceField",model)
            elseif protection>=2 then
                Instance.new("ForceField",a)
                if protection==3 then Instance.new("ForceField",b) end
            end
            local j=Instance.new("WeldConstraint",model)
            j.Part0,j.Part1=a,b
            return j,a,b
        end
        broken,free,fixed=linked(2,0)
        shield=linked(-2,1)
        single=linked(3,2)
        both=linked(-3,3)
        outer=linked(8,0)
        local e=Instance.new("Explosion")
        e.Position=Vector3.new(0,50,0)
        e.BlastPressure=120
        e.BlastRadius=10
        e.DestroyJointRadiusPercent=.5
        e.Parent=workspace
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        assert(not broken.Parent and not single.Parent,"unprotected")
        assert(shield.Parent and both.Parent and outer.Parent,"protected")
        assert(free.AssemblyLinearVelocity.X>0 and fixed.AssemblyLinearVelocity.Magnitude==0,"motion")
    "#).exec().unwrap();
}

#[test]
fn make_joints_cap_rims_distinguish_positive_overlap_from_tangency() {
    run(r#"
        p.Shape=Enum.PartType.Cylinder
        p.Size=v(2,40,40)
        p.RightSurface=Enum.SurfaceType.Weld
        local q=body(0)
        local rot=CFrame.Angles(math.pi/32,0,0)
        for _,shape in {Enum.PartType.Block,Enum.PartType.Cylinder} do
            q.Shape=shape
            q.Size=v(2,2,1)
            for _,delta in {0,.03,-.03} do
                q.CFrame=p.CFrame*rot*CFrame.new(2,21+delta,0)
                p:MakeJoints({q})
                assert(#q:GetJoints()==(delta<0 and 1 or 0),tostring(shape).."/"..delta)
                p:BreakJoints()
            end
        end
        p.Size=v(2,8,4)
        q.Size=v(2,6,2)
        q.CFrame=p.CFrame*CFrame.new(2,4.99,0)*CFrame.Angles(math.pi/2,0,0)
        q:MakeJoints({p})
        assert(#p:GetJoints()==1)
    "#);
}

#[test]
fn make_joints_drives_steep_wedge_and_clips_both_corner_slopes() {
    run(r#"
        p.Shape=Enum.PartType.Wedge
        p.Size=v(6,8,2)
        p.CFrame=CFrame.new(0,30,0)*CFrame.Angles(.2,.7,.3)
        p.Anchored=true
        local function pad(pt,n)
            local q=body(0)
            q.Size=Vector3.one
            local normal=p.CFrame:VectorToWorldSpace(n.Unit)
            q.CFrame=CFrame.lookAt(p.CFrame:PointToWorldSpace(pt)+normal*.5,p.CFrame:PointToWorldSpace(pt))
            return q,normal
        end
        p.TopSurface=Enum.SurfaceType.Motor
        p.TopSurfaceInput=Enum.InputType.Constant
        p.TopParamB=.1
        local wheel,axis=pad(Vector3.zero,v(0,1,-4))
        local start=wheel.Position
        p:MakeJoints({wheel})
        assert(#wheel:GetJoints()==1)
        step()
        near(wheel.Position,start)
        near(wheel.AssemblyAngularVelocity,axis*6)
        p:BreakJoints()
        p.Shape=Enum.PartType.CornerWedge
        p.Size=v(6,6,6)
        local left=pad(v(-1,-1,-1),v(-1,1,0))
        local back=pad(v(1,-1,1),v(0,1,1))
        local miss=pad(v(2,2,2),v(-1,1,0))
        for _,part in {left,back,miss} do part.FrontSurface=Enum.SurfaceType.Weld end
        local before=left.CFrame
        p:MakeJoints({left,back,miss})
        assert(#left:GetJoints()==1 and #back:GetJoints()==1)
        assert(#miss:GetJoints()==0,"outside triangular patch")
        near(left.Position,before.Position)
        near(left.CFrame.RightVector,before.RightVector)
    "#);
}

#[test]
fn make_joints_wedge_back_and_part_hinge_exclude_nonplanar_contacts() {
    run(r#"
        p.BackSurface=Enum.SurfaceType.Hinge
        local wedge=body(0)
        wedge.Shape=Enum.PartType.Wedge
        wedge.CFrame=p.CFrame*CFrame.new(0,0,-2)
        local ball=body(2)
        ball.Shape=Enum.PartType.Ball
        p.RightSurface=Enum.SurfaceType.Weld
        local wheel=body(0)
        wheel.CFrame=p.CFrame*CFrame.new(0,0,2)
        wedge.BackSurface=Enum.SurfaceType.SteppingMotor
        p:MakeJoints()
        assert(#ball:GetJoints()==0)
        assert(#p:GetJoints()==2)
        assert(wedge:GetJoints()[1]:IsA("RotateP"))
        assert(wheel:GetJoints()[1]:IsA("Rotate"))
    "#);
}

#[test]
fn outsider_surface_motor_drives_only_the_external_part() {
    run(r#"
        local q=body(2)
        local other=body(-2)
        p.Anchored=true
        p.LeftSurface=Enum.SurfaceType.Weld
        p.RightSurface=Enum.SurfaceType.Motor
        p.RightSurfaceInput=Enum.InputType.Constant
        p.RightParamB=.1
        q.Shape=Enum.PartType.Cylinder
        local selection={p,other}
        workspace:JoinToOutsiders(selection,Enum.JointCreationMode.Surface)
        workspace:JoinToOutsiders(selection,Enum.JointCreationMode.Surface)
        assert(#p:GetJoints()==1 and #other:GetJoints()==0)
        local j=p:GetJoints()[1]
        assert(j:IsA("RotateV") and j.Part0==p and j.Part1==q)
        step()
        near(q.AssemblyAngularVelocity,v(6,0,0))
        workspace:UnjoinFromOutsiders(selection)
        assert(#q:GetJoints()==0)
    "#);
}

#[test]
fn outsider_surfaces_require_matching_faces_and_positive_contact_area() {
    run(r#"
        local m=Instance.new("Model",workspace)
        p.Parent=m
        local frame=CFrame.new(0,50,0)*CFrame.Angles(.2,.3,.4)
        p.CFrame=frame
        p.TopSurface=Enum.SurfaceType.Studs
        p.RightSurface=Enum.SurfaceType.Weld
        local top,edge,left=body(0),body(0),body(0)
        top.CFrame=frame*CFrame.new(0,2,0)
        top.BottomSurface=Enum.SurfaceType.Studs
        edge.CFrame=frame*CFrame.new(2,0,2)
        left.CFrame=frame*CFrame.new(-2,0,0)
        left.RightSurface=Enum.SurfaceType.Glue
        workspace:JoinToOutsiders({m},Enum.JointCreationMode.Surface)
        assert(#top:GetJoints()==0 and #edge:GetJoints()==0)
        assert(#p:GetJoints()==1 and left:GetJoints()[1]:IsA("Glue"))
        top.BottomSurface=Enum.SurfaceType.Inlet
        workspace:JoinToOutsiders({m},Enum.JointCreationMode.Surface)
        assert(#p:GetJoints()==2 and top:GetJoints()[1]:IsA("Snap"))
        workspace:UnjoinFromOutsiders({m})
        assert(#p:GetJoints()==0)
    "#);
}

#[test]
fn make_joints_filters_faces_and_drives_generated_motor() {
    run(r#"
        local q=body(2)
        local other=body(-2)
        p.Anchored=true
        p.LeftSurface=Enum.SurfaceType.Weld
        p.RightSurface=Enum.SurfaceType.Motor
        p.RightSurfaceInput=Enum.InputType.Constant
        p.RightParamB=.1
        q.Shape=Enum.PartType.Cylinder
        p:MakeJoints({q})
        p:MakeJoints({q})
        assert(#p:GetJoints()==1 and #other:GetJoints()==0, #p:GetJoints().."/"..#other:GetJoints())
        local j=p:GetJoints()[1]
        assert(j:IsA("RotateV") and j.Part0==p and j.Part1==q)
        step()
        near(q.AssemblyAngularVelocity,v(6,0,0))
        near(q.Position,v(2,50,0))
        p:BreakJoints()
        assert(#p:GetJoints()==0)
    "#);
}

#[test]
fn make_joints_model_snap_glue_weld_rejects_edges_and_gaps() {
    run(r#"
        local m=Instance.new("Model")
        p.Parent=m
        p.TopSurface=Enum.SurfaceType.Studs
        p.RightSurface=Enum.SurfaceType.Weld
        p.LeftSurface=Enum.SurfaceType.Glue
        local q=body(0)
        q.BottomSurface=Enum.SurfaceType.Inlet
        local frame=CFrame.new(1,50,0)*CFrame.Angles(.3,.6,.9)
        p.CFrame=frame
        q.CFrame=frame*CFrame.new(0,2,0)*CFrame.Angles(0,.6,0)
        local left,right,edge,gap=body(0),body(0),body(0),body(0)
        left.CFrame=frame*CFrame.new(-2,0,0)
        right.CFrame=frame*CFrame.new(2,0,0)
        edge.CFrame=frame*CFrame.new(2,0,2)
        gap.CFrame=frame*CFrame.new(-2.02,0,0)
        m:MakeJoints()
        assert(#p:GetJoints()==0)
        m.Parent=workspace
        m:MakeJoints()
        m:MakeJoints()
        assert(#p:GetJoints()==3,#p:GetJoints())
        assert(q:GetJoints()[1]:IsA("Snap"))
        assert(left:GetJoints()[1]:IsA("Glue"))
        assert(right:GetJoints()[1]:IsA("Weld"))
        assert(#edge:GetJoints()==0 and #gap:GetJoints()==0)
        assert(#p:GetConnectedParts(true)==4 and p:GetConnectedParts(true)[1]==p)
        near(right.Position,(frame*CFrame.new(2,0,0)).Position)
        m:BreakJoints()
        assert(#p:GetJoints()==0)
    "#);
}

#[test]
fn surface_motor_integrates_the_same_phase_across_frame_sizes() {
    let simulate = |kind: &str, pattern: &[bool], count: usize| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("kind", kind).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            q=Instance.new("Part",workspace)
            q.CanCollide=false
            local j=Instance.new(kind,p)
            if kind=="RotateP" then j.BaseAngle=.25 end
            j.Part0,j.Part1=p,q
            j.C0=CFrame.Angles(-math.pi/2,0,0)
            j.C1=j.C0
            p.TopParamA,p.TopParamB=.1,2*math.pi
            p.TopSurfaceInput=Enum.InputType.Sin
        "#).exec().unwrap();
        let dt = 0.25 / count as f64;
        lua.globals().set("dt", dt).unwrap();
        for &manual in pattern.iter().cycle().take(count) {
            if manual {
                lua.load("workspace:StepPhysics(dt)").exec().unwrap();
            } else {
                tests::pump_frames(&lua, &ctx, &sched, 1, dt);
            }
        }
        lua.load("return q.AssemblyAngularVelocity.Y, q.CFrame.RightVector.X, q.CFrame.RightVector.Z")
            .eval::<(f64, f64, f64)>().unwrap()
    };
    for kind in ["RotateV", "RotateP"] {
        let expected = simulate(kind, &[false], 15);
        if kind == "RotateV" {
            assert!((expected.0 - 6.).abs() < 1e-4, "{expected:?}");
        } else {
            assert!(expected.2.abs() > 0.2, "{expected:?}");
        }
        for (pattern, count) in [
            (&[false][..], 1), (&[true], 1), (&[true], 15),
            (&[true, false], 15), (&[false, true], 15),
        ] {
            let actual = simulate(kind, pattern, count);
            assert!((actual.0 - expected.0).abs() < 1e-4 &&
                (actual.1 - expected.1).hypot(actual.2 - expected.2) < 1e-4,
                "{kind} pattern={pattern:?} count={count}: {actual:?} vs {expected:?}");
        }
    }
}

#[test]
fn preview_motor_clocks_ignore_other_roots_and_workspace_overrides() {
    let (lua, _ctx, _sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        local function motor()
            local model = Instance.new("WorldModel")
            local pin = Instance.new("Part", model)
            pin.Anchored, pin.CanCollide = true, false
            local rotor = Instance.new("Part", model)
            rotor.CanCollide = false
            local joint = Instance.new("RotateV", pin)
            joint.Part0, joint.Part1 = pin, rotor
            joint.C0 = CFrame.Angles(-math.pi/2, 0, 0)
            joint.C1 = joint.C0
            pin.TopParamA, pin.TopParamB = .1, 2 * math.pi
            pin.TopSurfaceInput = Enum.InputType.Sin
            return model, rotor
        end
        local a, first = motor()
        local b, second = motor()
        workspace.DistributedGameTime = 0
        a:StepPhysics(.25)
        assert(math.abs(first.AssemblyAngularVelocity.Y - 6) < .001)
        local orientation = first.CFrame.RightVector
        workspace:StepPhysics(.125)
        for i=1,15 do b:StepPhysics(1/60) end
        assert((orientation - second.CFrame.RightVector).Magnitude < .001)
        assert(first.CFrame.RightVector == orientation)
        a:StepPhysics(.25)
        assert(first.AssemblyAngularVelocity.Magnitude < .001)
        assert(math.abs(second.AssemblyAngularVelocity.Y - 6) < .001)
        assert(workspace.DistributedGameTime == 0 and time() == 0)
    "#).exec().unwrap();
}

#[test]
fn surface_rotate_samples_the_admitted_game_clock_without_an_override() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        local p=Instance.new("Part",workspace)
        p.Anchored,p.CanCollide=true,false
        q=Instance.new("Part",workspace)
        q.CanCollide=false
        local j=Instance.new("RotateV",p)
        j.Part0,j.Part1=p,q
        j.C0=CFrame.Angles(-math.pi/2,0,0)
        j.C1=j.C0
        p.TopParamA,p.TopParamB=.1,math.pi/2
        p.TopSurfaceInput=Enum.InputType.Sin
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,60,1./60.);
    lua.load(r#"
        assert(math.abs(workspace.DistributedGameTime-1)<1e-8, tostring(workspace.DistributedGameTime))
        assert(math.abs(q.AssemblyAngularVelocity.Y-6)<.001, tostring(q.AssemblyAngularVelocity))
        workspace.DistributedGameTime=3
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
    lua.load(r#"
        assert(workspace.DistributedGameTime==3 and time()>1 and time()<2)
        assert(math.abs(q.AssemblyAngularVelocity.Y+6)<.001, tostring(q.AssemblyAngularVelocity))
    "#).exec().unwrap();
}

#[test]
fn surface_rotate_wakes_on_input_after_idle_and_zero_crossing() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        p.Anchored,p.CanCollide=true,false
        q=Instance.new("Part",workspace)
        q.CanCollide=false
        local j=Instance.new("RotateV",p)
        j.Part0,j.Part1=p,q
        j.C0=CFrame.Angles(-math.pi/2,0,0)
        j.C1=j.C0
        p.TopParamA,p.TopParamB=.1,math.pi/2
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
    lua.load("workspace.DistributedGameTime=0; p.TopSurfaceInput=Enum.InputType.Sin").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
    lua.load("assert(q.AssemblyAngularVelocity.Magnitude<.001); workspace.DistributedGameTime=1").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
    lua.load("assert(math.abs(q.AssemblyAngularVelocity.Y-6)<.001, tostring(q.AssemblyAngularVelocity))").exec().unwrap();
}

#[test]
fn surface_rotate_velocity_tracks_face_clock_and_passive_release() {
    run(r#"
        p.Anchored=true
        local q=body(-3)
        local j=Instance.new("RotateV",p)
        j.Part0,j.Part1=p,q
        j.C1=CFrame.Angles(0,-math.pi/2,0)
        j.C0=CFrame.new(-3,0,0)*j.C1
        p.RightSurfaceInput=Enum.InputType.Constant
        q.LeftSurfaceInput=Enum.InputType.Constant
        step()
        near(q.AssemblyAngularVelocity,v(0,0,0))
        p.LeftParamB=.1
        p.LeftSurfaceInput=Enum.InputType.Constant
        step()
        near(q.AssemblyAngularVelocity,v(-6,0,0))
        p.LeftSurfaceInput=Enum.InputType.NoInput
        step()
        near(q.AssemblyAngularVelocity,v(-6,0,0))
        p.LeftParamA,p.LeftParamB=.2,math.pi/2
        p.LeftSurfaceInput=Enum.InputType.Sin
        workspace.DistributedGameTime=3
        step()
        near(q.AssemblyAngularVelocity,v(12,0,0))
        workspace.DistributedGameTime=1
        step()
        near(q.AssemblyAngularVelocity,v(-12,0,0))
    "#);
}

#[test]
fn surface_rotate_position_holds_and_retargets_relative_to_base() {
    run(r#"
        p.Anchored=true
        local q=body(0)
        local j=Instance.new("RotateP",p)
        j.Part0,j.Part1=p,q
        j.BaseAngle=.25
        p.BackParamB=.5
        p.BackSurfaceInput=Enum.InputType.Constant
        for i=1,12 do step() end
        near(q.CFrame.RightVector,CFrame.Angles(0,0,.75).RightVector)
        near(q.AssemblyAngularVelocity,v(0,0,0))
        p.BackParamB=-.5
        for i=1,12 do step() end
        near(q.CFrame.RightVector,CFrame.Angles(0,0,-.25).RightVector)
    "#);
}

#[test]
fn vehicle_seat_motor_conserves_momentum_and_limits_drive_torque() {
    run(r#"
        local seat=Instance.new("VehicleSeat",workspace)
        seat.CanCollide=false
        seat.Size=p.Size
        seat.CustomPhysicalProperties=p.CustomPhysicalProperties
        seat.CFrame=p.CFrame*CFrame.new(-3,0,0)
        local axle=Instance.new("Rotate",seat)
        axle.Part0,axle.Part1=seat,p
        axle.C1=CFrame.Angles(0,math.pi/2,0)
        axle.C0=CFrame.new(3,0,0)*axle.C1
        seat.MaxSpeed,seat.Torque,seat.Throttle=20,32,1
        step()
        -- Two free cubes: Ixx = 8*(4+4)/12. One frame of 32 torque
        -- adds opposite angular velocities of 0.1 rad/s.
        near(p.AssemblyAngularVelocity,v(-.1,0,0),"wheel")
        near(seat.AssemblyAngularVelocity,v(.1,0,0),"chassis")
        near(p.AssemblyLinearVelocity,v(0,0,0))
        near(seat.AssemblyLinearVelocity,v(0,0,0))
        seat.ThrottleFloat=-1
        step()
        near(p.AssemblyAngularVelocity,v(0,0,0),"reverse wheel")
        near(seat.AssemblyAngularVelocity,v(0,0,0),"reverse chassis")
    "#);
}

#[test]
fn vehicle_drive_tracks_physical_wheel_radius_after_shape_and_size_edits() {
    run(r#"
        local seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored,seat.CanCollide=true,false
        seat.CFrame=p.CFrame*CFrame.new(-5,0,0)
        local axle=Instance.new("Rotate",seat)
        axle.Part0,axle.Part1=seat,p
        axle.C1=CFrame.Angles(0,math.pi/2,0)
        axle.C0=CFrame.new(5,0,0)*axle.C1
        seat.MaxSpeed,seat.Torque,seat.Throttle=12,1000000,1
        local function expect(radius)
            step()
            near(p.AssemblyAngularVelocity,v(-12/radius,0,0),"rolling radius "..radius)
        end
        p.Size=v(2,4,8)
        expect(4)
        p.Shape=Enum.PartType.Cylinder
        expect(2)
        p.Size=v(2,8,6)
        expect(3)
        p.Shape=Enum.PartType.Ball
        expect(1)
        p.Shape=Enum.PartType.Block
        expect(4)
    "#)
}

#[test]
fn vehicle_drive_uses_coaxial_welded_tire_until_detached() {
    run(r#"
        local seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored,seat.CanCollide=true,false
        seat.CFrame=p.CFrame*CFrame.new(-5,0,0)
        local axle=Instance.new("Rotate",seat)
        axle.Part0,axle.Part1=seat,p
        axle.C1=CFrame.Angles(0,math.pi/2,0)
        axle.C0=CFrame.new(5,0,0)*axle.C1
        seat.MaxSpeed,seat.Torque,seat.Throttle=12,1000000,1
        local tire=Instance.new("Part",workspace)
        tire.Shape=Enum.PartType.Cylinder
        tire.Size=v(1,6,6)
        tire.CFrame=p.CFrame*CFrame.new(.5,0,0)
        local weld=Instance.new("WeldConstraint",p)
        weld.Part0,weld.Part1=p,tire
        assert(seat.AreHingesDetected==1)
        step()
        near(p.AssemblyAngularVelocity,v(-4,0,0),"hub with tire")
        near(tire.AssemblyAngularVelocity,v(-4,0,0),"welded tire")
        -- An oversized visual hub must not set the rolling speed of a
        -- smaller physical tire, even when only the tire is selected.
        p.Size=v(2,10,10)
        workspace:StepPhysics(1/60,{tire})
        near(p.AssemblyAngularVelocity,v(-4,0,0),"decorative hub")
        p.CanCollide=true
        workspace:StepPhysics(1/60,{tire})
        near(p.AssemblyAngularVelocity,v(-2.4,0,0),"physical hub")
        p.CanCollide=false
        p.Size=v(2,2,2)
        tire.CanCollide=false
        step()
        near(p.AssemblyAngularVelocity,v(-12,0,0),"decorative rim")
        tire.CanCollide=true
        step()
        near(p.AssemblyAngularVelocity,v(-4,0,0),"restored tire")
        weld:Destroy()
        step()
        near(p.AssemblyAngularVelocity,v(-12,0,0),"detached hub")
        assert(seat.AreHingesDetected==1)
    "#)
}

#[test]
fn vehicle_drive_uses_the_round_capsule_rim_not_its_axial_length() {
    run(r#"
        local seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored,seat.CanCollide=true,false
        seat.CFrame=p.CFrame*CFrame.new(-5,0,0)
        local axle=Instance.new("Rotate",seat)
        axle.Part0,axle.Part1=seat,p
        axle.C1=CFrame.Angles(0,math.pi/2,0)
        axle.C0=CFrame.new(5,0,0)*axle.C1
        seat.MaxSpeed,seat.Torque,seat.Throttle=12,1000000,1
        local tire=Instance.new("Part",workspace)
        tire.Shape=Enum.PartType.Capsule
        local function attach(size,pose,radius)
            tire.Size=size
            tire.CFrame=p.CFrame*pose
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,tire
            workspace:StepPhysics(1/60,{tire})
            near(p.AssemblyAngularVelocity,v(-12/radius,0,0),"capsule "..tostring(size))
            weld:Destroy()
        end
        local aligned=CFrame.Angles(0,0,math.pi/2)
        attach(v(6,10,6),aligned,3)
        attach(v(4,1,4),aligned,2)
        attach(v(6,6,6),CFrame.Angles(.2,.4,.6),3)
        attach(v(8,4,4),CFrame.identity,2)
        attach(v(6,10,6),CFrame.identity,1)
        attach(v(6,10,4),aligned,1)
        tire.CanCollide=false
        attach(v(6,10,6),aligned,1)
    "#)
}

#[test]
fn vehicle_steering_uses_chassis_mount_before_the_axle_settles() {
    run(r#"
        local seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored,seat.CanCollide=true,false
        seat.CFrame=p.CFrame*CFrame.new(-5,0,0)
        seat.MaxSpeed,seat.Torque,seat.TurnSpeed=20,100000,2
        seat.ThrottleFloat,seat.SteerFloat=.5,.5
        local basis=CFrame.Angles(0,math.pi/2,0)
        for _,reverse in {false,true} do
            local wheel=body(0)
            local axle=Instance.new("Rotate",seat)
            local mount=CFrame.new(3,0,0)*basis
            if reverse then
                axle.Part0,axle.Part1=wheel,seat
                axle.C0,axle.C1=basis,mount
            else
                axle.Part0,axle.Part1=seat,wheel
                axle.C0,axle.C1=mount,basis
            end
            workspace:StepPhysics(1/60,{wheel})
            -- The mount is three studs from the seat even though the wheel
            -- starts five studs away. Both joint orders drive at 10-3.
            near(wheel.AssemblyAngularVelocity,v(-7,0,0),"mount steering "..tostring(reverse))
            -- Displace the hub across the axle. A welded tire is still
            -- concentric with the wheel even before the hinge corrects it.
            wheel.CFrame=CFrame.new(0,51,0)
            local tire=body(0)
            tire.CanCollide=true
            tire.Shape=Enum.PartType.Cylinder
            tire.Size=v(1,4,4)
            tire.CFrame=wheel.CFrame
            local weld=Instance.new("WeldConstraint",wheel)
            weld.Part0,weld.Part1=wheel,tire
            workspace:StepPhysics(1/60,{tire})
            near(wheel.AssemblyAngularVelocity,v(-3.5,0,0),"offset tire "..tostring(reverse))
            tire:Destroy()
            wheel:Destroy()
            axle:Destroy()
        end
    "#)
}

#[test]
fn vehicle_seat_drives_mirrored_legacy_axles_through_a_weld() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored,seat.CanCollide=true,false
        seat.CFrame=CFrame.new(0,50,0)*CFrame.Angles(0,.7,0)
        seat.MaxSpeed,seat.Torque,seat.TurnSpeed=20,100000,2
        local chassis=Instance.new("Part",workspace)
        chassis.CFrame=seat.CFrame
        chassis.CanCollide=false
        local weld=Instance.new("WeldConstraint",workspace)
        weld.Part0,weld.Part1=seat,chassis
        wheels={}
        for _,side in {-1,1} do
            local wheel=Instance.new("Part",workspace)
            wheel.CanCollide=false
            wheel.Size=Vector3.new(1,4,4)
            wheel.CFrame=seat.CFrame*CFrame.new(side*3,0,0)
            local axle=Instance.new("Rotate",chassis)
            local basis=CFrame.Angles(0,side*math.pi/2,0)
            local offset=CFrame.new(side*3,0,0)*basis
            if side==1 then
                axle.Part0,axle.Part1=chassis,wheel
                axle.C0,axle.C1=offset,basis
            else
                axle.Part0,axle.Part1=wheel,chassis
                axle.C0,axle.C1=basis,offset
            end
            wheels[side]=wheel
        end
        function speed(side,expected)
            local actual=wheels[side].AssemblyAngularVelocity:Dot(seat.CFrame.RightVector)
            assert(math.abs(actual-expected)<.001,side..": "..actual.." expected "..expected)
        end
        assert(seat.AreHingesDetected==2)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
    lua.load("seat.ThrottleFloat=.5").exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
    lua.load(r#"
        speed(-1,-5) speed(1,-5)
        seat.SteerFloat=.5
        workspace:StepPhysics(1/60)
        speed(-1,-6.5) speed(1,-3.5)
        seat.SteerFloat=0
        seat.Throttle=-1
        assert(seat.ThrottleFloat==-1 and seat.Throttle==-1)
        workspace:StepPhysics(1/60)
        speed(-1,10) speed(1,10)
        seat.Disabled=true
        seat.ThrottleFloat=1
        assert(seat.Throttle==1)
        workspace:StepPhysics(1/60)
        speed(-1,10) speed(1,10)
        seat.Disabled=false
        seat.Torque=0
        workspace:StepPhysics(1/60)
        speed(-1,10) speed(1,10)
        seat.Torque=100000
        workspace:StepPhysics(1/60)
        speed(-1,-10) speed(1,-10)
        seat.Steer=-1
        assert(seat.SteerFloat==-1)
        seat.SteerFloat=1
        assert(seat.Steer==1)
        seat.Steer=0
        assert(seat.SteerFloat==0)
    "#).exec().unwrap();
}

#[test]
fn legacy_rotate_pins_offset_wheels_and_allows_only_axial_spin() {
    run(r#"
        p.Anchored=true
        local q=body(2)
        local j=Instance.new("Rotate",workspace)
        j.Part0,j.Part1=p,q
        local axis=CFrame.Angles(0,math.pi/2,0)
        j.C0,j.C1=CFrame.new(2,0,0)*axis,axis
        q.AssemblyAngularVelocity=v(3,4,5)
        q.AssemblyLinearVelocity=v(0,1,0)
        step()
        near(q.Position,v(2,50,0),"pin")
        near(q.AssemblyAngularVelocity,v(3,0,0),"spin")
        near(q.AssemblyLinearVelocity,Vector3.zero,"stationary center")
        j.C0=CFrame.new(3,0,0)*axis
        step()
        near(q.Position,v(3,50,0),"updated socket")
        j.Enabled=false
        q.AssemblyLinearVelocity=v(0,6,0)
        step()
        near(q.Position,v(3,50.1,0),"release")
    "#);
}

#[test]
fn legacy_rotate_wakes_under_gravity_with_either_fixed_endpoint() {
    for reverse in [false,true] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.globals().set("reverse",reverse).unwrap();
        lua.load(r#"
            workspace.Gravity=60
            base=Instance.new("Part",workspace)
            base.Anchored,base.CanCollide=true,false
            base.Position=Vector3.new(0,50,0)
            wheel=Instance.new("Part",workspace)
            wheel.CanCollide=false
            wheel.Position=Vector3.new(2,50,0)
            j=Instance.new("Rotate",base)
            if reverse then
                j.Part0,j.Part1=wheel,base
                j.C0=CFrame.new(-2,0,0)
            else
                j.Part0,j.Part1=base,wheel
                j.C1=CFrame.new(-2,0,0)
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load(r#"
            assert(wheel.Position.Y<49.95 and wheel.AssemblyAngularVelocity.Z<0)
            assert(((j.Part0.CFrame*j.C0).Position-(j.Part1.CFrame*j.C1).Position).Magnitude<.001)
        "#).exec().unwrap();
    }
}

#[test]
fn sleeping_hinge_refreshes_torque_after_equal_mass_lever_changes() {
    let (lua,ctx,sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        base = Instance.new("Part", workspace)
        base.Anchored,base.CanCollide = true,false
        base.Position = Vector3.new(0,50,0)
        tip = Instance.new("Part", workspace)
        tip.CanCollide = false
        a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
        joint = Instance.new("HingeConstraint",workspace)
        joint.Attachment0,joint.Attachment1 = a,b
        function move(x)
            tip.Position = Vector3.new(x,50,0)
            b.Position = Vector3.new(-x,0,0)
        end
        function check(x)
            local weight = tip.AssemblyMass*workspace.Gravity
            local torque = joint:GetDebugAppliedTorque(0).Z
            assert(math.abs(joint:GetDebugAppliedForce(1).Y-weight)<.001)
            assert(math.abs(torque + x*weight)<.001,torque.." expected "..(-x*weight))
        end
        move(2)
    "#).exec().unwrap();
    let state = ensure_state(&lua);
    for change in ["","move(4)","workspace.Gravity=30","move(-1)"] {
        lua.load(change).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
        lua.load("check(tip.Position.X)").exec().unwrap();
        let before = state.borrow().runs;
        tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
        assert_eq!(before,state.borrow().runs,"did not settle after {change}");
    }
}

#[test]
fn unloaded_spinning_bearings_sleep_until_locked() {
    for class in ["HingeConstraint", "BallSocketConstraint", "CylindricalConstraint"] {
        for reverse in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("kind", class).unwrap();
            lua.globals().set("reverse", reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 60
                base = Instance.new("Part", workspace)
                base.Anchored, base.CanCollide = true, false
                base.Position = Vector3.new(0, 50, 0)
                body = Instance.new("Part", workspace)
                body.CanCollide = false
                body.Position = base.Position + Vector3.xAxis * 2
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",body)
                a.Position = Vector3.xAxis * 2
                joint = Instance.new(kind,workspace)
                joint.Attachment0,joint.Attachment1 = if reverse then b else a, if reverse then a else b
                base.AssemblyAngularVelocity = Vector3.xAxis * 5
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,8,1./30.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,6,1./30.);
            assert_eq!(state.borrow().runs, before, "{class} reverse={reverse} kept stepping");
            lua.load(r#"
                assert(body.AssemblyAngularVelocity.Magnitude < 1e-6)
                if kind == "HingeConstraint" then
                    joint.LowerAngle, joint.UpperAngle = 0, 0
                    joint.LimitsEnabled = true
                elseif kind == "CylindricalConstraint" then
                    joint.LowerAngle, joint.UpperAngle = 0, 0
                    joint.AngularLimitsEnabled = true
                else
                    joint.TwistLowerAngle, joint.TwistUpperAngle = 0, 0
                    joint.TwistLimitsEnabled = true
                end
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            lua.load("assert(body.AssemblyAngularVelocity.X > 4.99, kind..' '..body.AssemblyAngularVelocity.X)").exec().unwrap();
        }
    }
}

#[test]
fn rail_travel_without_load_sleeps_until_the_drive_engages() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("kind", class).unwrap();
        lua.load(r#"
            workspace.Gravity = 60
            local rail = Instance.new("Part", workspace)
            rail.Anchored, rail.CanCollide = true, false
            rail.Position = Vector3.new(0, 50, 0)
            body = Instance.new("Part", workspace)
            body.CanCollide = false
            body.Position = rail.Position + Vector3.xAxis * 4
            joint = Instance.new(kind,workspace)
            joint.Attachment0 = Instance.new("Attachment",rail)
            joint.Attachment1 = Instance.new("Attachment",body)
            rail.AssemblyLinearVelocity = Vector3.xAxis * 6
            if kind == "CylindricalConstraint" then
                rail.AssemblyAngularVelocity = Vector3.xAxis * 5
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,8,1./30.);
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua,&ctx,&sched,6,1./30.);
        assert_eq!(state.borrow().runs, before, "{class} kept stepping");
        lua.load(r#"
            assert(body.AssemblyLinearVelocity.Magnitude < 1e-6)
            joint.MotorMaxForce, joint.MotorMaxAcceleration = 1e6, 1e6
            joint.Velocity = 0
            joint.ActuatorType = Enum.ActuatorType.Motor
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        lua.load("assert(body.AssemblyLinearVelocity.X > 5.99, body.AssemblyLinearVelocity.X)").exec().unwrap();
    }
}

#[test]
fn axial_hinge_load_sleeps_until_moved_across_the_axis() {
    for reverse in [false,true] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.globals().set("reverse",reverse).unwrap();
        lua.load(r#"
            workspace.Gravity = 60
            local base = Instance.new("Part", workspace)
            base.Anchored,base.CanCollide = true,false
            base.Position = Vector3.new(0,50,0)
            tip = Instance.new("Part", workspace)
            tip.CanCollide = false
            tip.Position = Vector3.new(2,50,0)
            a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
            b.Position = Vector3.new(-2,0,0)
            joint = Instance.new("HingeConstraint",workspace)
            joint.Attachment0,joint.Attachment1 = if reverse then b else a, if reverse then a else b
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,10,1./60.);
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load("assert((tip.Position-Vector3.new(2,50,0)).Magnitude < 1e-5)").exec().unwrap();
        assert_eq!(before,state.borrow().runs,"axial load kept stepping, reverse={reverse}");
        lua.load(r#"
            a.Position = Vector3.new(0,0,-1)
            b.Position = Vector3.new(-2,0,-1)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        lua.load("assert(tip.AssemblyAngularVelocity.X > .01 and tip.Position.Y < 50)").exec().unwrap();
    }
}

#[test]
fn hinge_offset_wakes_from_gravity_in_the_normal_frame_loop() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        local p = Instance.new("Part",workspace)
        p.Anchored,p.CanCollide = true,false
        p.Position = Vector3.new(0,50,0)
        q = Instance.new("Part",workspace)
        q.CanCollide = false
        q.Position = Vector3.new(0,50,2)
        local hinge = Instance.new("HingeConstraint",workspace)
        hinge.Attachment0 = Instance.new("Attachment",p)
        hinge.Attachment1 = Instance.new("Attachment",q)
        hinge.Attachment1.Position = Vector3.new(0,0,-2)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1. / 60.);
    lua.load("assert(q.Position.Y < 49.95 and q.AssemblyAngularVelocity.X > 0)").exec().unwrap();
}

#[test]
fn hinge_motor_accounts_for_pivot_offset_and_axial_inertia() {
    run(r#"
        p.Anchored = true
        local q,b = body(0)
        q.Size = v(6,2,2)
        local hinge = Instance.new("HingeConstraint",p)
        hinge.Attachment0,hinge.Attachment1 = a,b
        hinge.ActuatorType = Enum.ActuatorType.Motor
        hinge.AngularVelocity,hinge.MotorMaxTorque = 10,96
        step()
        -- Ixx = 24*(4+4)/12 = 16
        near(q.AssemblyAngularVelocity,v(.1,0,0))
        q.CFrame = p.CFrame * CFrame.new(0,2,0)
        b.Position = v(0,-2,0)
        q.AssemblyAngularVelocity = v(0,0,0)
        q.AssemblyLinearVelocity = v(0,0,0)
        step()
        -- Parallel-axis term adds 24*4.
        near(q.AssemblyAngularVelocity,v(1.6/112,0,0))
        near(b.WorldPosition,a.WorldPosition)
        near(q:GetVelocityAtPosition(b.WorldPosition),v(0,0,0))
        hinge.MotorMaxAcceleration = 0
        step()
        near(q.AssemblyAngularVelocity,v(1.6/112,0,0))
    "#);
}

#[test]
fn hinge_gravity_drives_an_offset_pendulum_in_both_attachment_orders() {
    run(r#"
        p.Anchored = true
        workspace.Gravity = 60
        local q,b = body(0)
        b.Position = v(0,0,-2)
        local hinge = Instance.new("HingeConstraint",workspace)
        for _,reverse in {false,true} do
            hinge.Attachment0,hinge.Attachment1 = if reverse then b else a,if reverse then a else b
            q.CFrame = p.CFrame*CFrame.new(0,0,2)
            q.AssemblyAngularVelocity = v(0,0,0)
            q.AssemblyLinearVelocity = v(0,0,0)
            step()
            near(q.AssemblyAngularVelocity,v(3/7,0,0))
            for i=1,15 do step() end
            near(b.WorldPosition,a.WorldPosition)
            near(q:GetVelocityAtPosition(b.WorldPosition),v(0,0,0))
            assert(q.Position.Y < 49)
        end
    "#);
}

#[test]
fn hinge_realigns_opposed_axes_and_shares_angular_momentum() {
    run(r#"
        local q,b = body(0)
        b.CFrame = CFrame.Angles(0,math.pi,0)
        local hinge = Instance.new("HingeConstraint",workspace)
        hinge.Attachment0,hinge.Attachment1 = a,b
        step()
        near(a.WorldAxis,b.WorldAxis)
        p.CFrame,q.CFrame,b.CFrame = CFrame.new(0,50,0),CFrame.new(0,50,0),CFrame.identity
        q.CustomPhysicalProperties = PhysicalProperties.new(3,0,0)
        hinge.ActuatorType = Enum.ActuatorType.Motor
        hinge.AngularVelocity,hinge.MotorMaxTorque = 4,1e6
        step()
        near(p.AssemblyAngularVelocity,v(-3,0,0))
        near(q.AssemblyAngularVelocity,v(1,0,0))
    "#);
}

#[test]
fn rod_cones_wake_on_transverse_support_motion_at_either_end() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        cases = {}
        for _,reverse in {false,true} do
            for _,fixedCone in {false,true} do
                local base = Instance.new("Part",workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,#cases*10)
                local tip = Instance.new("Part",workspace)
                tip.Anchored,tip.CanCollide = false,false
                tip.Position = base.Position + Vector3.new(4,0,0)
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                b.Axis = -Vector3.xAxis
                local rod = Instance.new("RodConstraint",workspace)
                rod.Length,rod.LimitsEnabled = 4,true
                rod.Attachment0,rod.Attachment1 = if reverse then b else a,if reverse then a else b
                rod.LimitAngle0 = if reverse == fixedCone then 180 else 0
                rod.LimitAngle1 = 180 - rod.LimitAngle0
                table.insert(cases,{base,tip,fixedCone})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load(r#"
        for _,t in cases do
            if t[3] then t[1].AssemblyAngularVelocity = Vector3.zAxis * 2
            else t[1].AssemblyLinearVelocity = Vector3.yAxis * 8 end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local tip = t[2]
            local speed = tip.AssemblyLinearVelocity.Y
            if not t[3] then speed -= 4 * tip.AssemblyAngularVelocity.Z end
            assert(math.abs(speed-8)<.02,i.." got "..speed)
        end
    "#).exec().unwrap();
}

#[test]
fn narrow_rod_limits_wake_only_outside_the_cone_and_settle() {
    for reverse in [false,true] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.globals().set("reverse",reverse).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Position=false,Vector3.new(4,50,0)
            a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
            rod=Instance.new("RodConstraint",workspace)
            rod.Attachment0,rod.Attachment1=if reverse then b else a,if reverse then a else b
            rod.Length,rod.LimitsEnabled=4,true
            function limit(degrees)
                rod.LimitAngle0,rod.LimitAngle1=if reverse then 180 else degrees,if reverse then degrees else 180
            end
            limit(.01)
        "#).exec().unwrap();
        let state=ensure_state(&lua);
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        let before=state.borrow().runs;
        lua.load("a.CFrame=CFrame.Angles(0,.00005,0)").exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        assert_eq!(state.borrow().runs,before,"in-cone edit woke the rod");
        for angle in [0.001,0.] {
            lua.load(format!("limit({angle})")).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
            lua.load(format!(r#"
                local expected=-4*math.sin(.00005-math.rad({angle}))
                assert(math.abs(q.Position.Z-expected)<1e-7,q.Position.Z.." expected "..expected)
            "#)).exec().unwrap();
            let runs=state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
            assert_eq!(state.borrow().runs,runs,"corrected rod stayed active");
        }
    }
}

#[test]
fn rod_angle_alone_wakes_a_stationary_assembly() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.Anchored,p.CanCollide = true,false
        p.Position = Vector3.new(0,50,0)
        q = Instance.new("Part",workspace)
        q.CanCollide = false
        q.Position = Vector3.new(0,55,0)
        rod = Instance.new("RodConstraint",workspace)
        rod.Attachment0,rod.Attachment1 = Instance.new("Attachment",p),Instance.new("Attachment",q)
        rod.Length = 5
        rod.LimitAngle0,rod.LimitAngle1 = 0,180
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
    lua.load("assert(q.Position.Y == 55); rod.LimitsEnabled = true").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
    lua.load("assert((q.Position-Vector3.new(5,50,0)).Magnitude < .001)").exec().unwrap();
}

#[test]
fn rod_cones_follow_each_endpoint_and_keep_offset_pivots() {
    run(r#"
        local q,b = body(4)
        a.CFrame = CFrame.new(0,1,0) * CFrame.Angles(0,0,math.pi/2)
        b.CFrame = CFrame.new(0,1,0)
        local rod = Instance.new("RodConstraint",p)
        rod.Attachment0,rod.Attachment1 = a,b
        rod.Length,rod.LimitsEnabled = 4,true
        rod.LimitAngle0,rod.LimitAngle1 = 20,35
        step()
        near(a.WorldPosition,v(0,51,0))
        near(b.WorldPosition,v(4,51,0))
        assert(math.abs(a.WorldAxis.X-math.cos(math.rad(20)))<.0001)
        assert(math.abs(b.WorldAxis.X+math.cos(math.rad(35)))<.0001)
        assert(math.abs(rod.CurrentDistance-4)<.001)
        rod.LimitsEnabled = false
        a.CFrame = CFrame.Angles(0,0,math.pi)
        local before = a.WorldAxis
        step()
        near(a.WorldAxis,before)
    "#);
}

#[test]
fn rod_cone_blocks_only_outward_motion_at_either_fixed_end() {
    run(r#"
        local q,b = body(4)
        p.Anchored = true
        local rod = Instance.new("RodConstraint",workspace)
        rod.Length,rod.LimitsEnabled = 4,true
        for _,reverse in {false,true} do
            rod.Attachment0,rod.Attachment1 = if reverse then b else a,if reverse then a else b
            rod.LimitAngle0,rod.LimitAngle1 = if reverse then 180 else 30,if reverse then 30 else 180
            q.Position = v(0,54,0)
            q.AssemblyLinearVelocity = v(-2,0,0)
            step()
            near(q.Position,v(math.sqrt(12),52,0))
            near(q.AssemblyLinearVelocity,v(0,0,0))
            q.AssemblyLinearVelocity = v(1,-math.sqrt(3),0)
            step()
            assert(q.Position.Y<52 and q.AssemblyLinearVelocity.Y < -1.6)
        end
    "#);
}

#[test]
fn rod_zero_length_holds_all_axes_but_allows_spin() {
    run(r#"
        p.Anchored = true
        local q,b = body(0)
        local rod = Instance.new("RodConstraint",workspace)
        rod.Attachment0,rod.Attachment1 = a,b
        rod.Length = 0
        q.AssemblyLinearVelocity = v(3,2,1)
        q.AssemblyAngularVelocity = v(1,0,0)
        step()
        near(q.Position,p.Position)
        near(q.AssemblyLinearVelocity,v(0,0,0))
        near(q.AssemblyAngularVelocity,v(1,0,0))
    "#);
}

#[test]
fn cylinder_angular_motor_wakes_on_a_rotated_rail_without_linear_drive() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.Anchored,p.CanCollide = true,false
        p.CFrame = CFrame.new(0,50,0) * CFrame.Angles(0,0,math.pi/2)
        q = Instance.new("Part",workspace)
        q.CanCollide = false
        q.CFrame = p.CFrame
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = Instance.new("Attachment",p),Instance.new("Attachment",q)
        c.AngularActuatorType = Enum.ActuatorType.Motor
        c.MotorMaxTorque,c.AngularVelocity = 1e6,2
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
    lua.load(r#"
        assert((q.AssemblyAngularVelocity-Vector3.new(0,2,0)).Magnitude < .001)
        assert(q.AssemblyLinearVelocity.Magnitude < .001)
    "#).exec().unwrap();
}

#[test]
fn cylinder_force_torque_and_acceleration_budgets_are_independent() {
    run(r#"
        local q,b = body(3)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.ActuatorType,c.AngularActuatorType = Enum.ActuatorType.Motor,Enum.ActuatorType.Motor
        c.MotorMaxForce,c.MotorMaxTorque = 48,32
        c.Velocity,c.AngularVelocity = 6,-3
        step()
        near(q.AssemblyLinearVelocity,v(.1,0,0))
        near(p.AssemblyLinearVelocity,v(-.1,0,0))
        near(q.AssemblyAngularVelocity,v(-.1,0,0))
        near(p.AssemblyAngularVelocity,v(.1,0,0))
        c.MotorMaxAngularAcceleration = 3
        c.MotorMaxAcceleration = 0
        step()
        near(q.AssemblyLinearVelocity,v(.1,0,0))
        near(q.AssemblyAngularVelocity,v(-.125,0,0))
        near(p.AssemblyAngularVelocity,v(.125,0,0))
    "#);
}

#[test]
fn cylinder_servo_settles_at_distinct_linear_and_angular_targets() {
    run(r#"
        p.Anchored = true
        local q,b = body(3)
        local c = Instance.new("CylindricalConstraint",workspace)
        c.Attachment0,c.Attachment1 = a,b
        c.ActuatorType,c.AngularActuatorType = Enum.ActuatorType.Servo,Enum.ActuatorType.Servo
        c.ServoMaxForce,c.ServoMaxTorque = 1e6,1e6
        c.Speed,c.AngularSpeed = 10,5
        c.TargetPosition,c.TargetAngle = 1,-30
        for i=1,60 do step() end
        near(q.Position,v(1,50,0))
        assert(math.abs(c.CurrentAngle+30)<.01,tostring(c.CurrentAngle))
        c.AngularActuatorType,c.ActuatorType = Enum.ActuatorType.None,Enum.ActuatorType.None
        c.AngularLimitsEnabled,c.LimitsEnabled = true,true
        c.LowerAngle,c.UpperAngle = -15,15
        c.LowerLimit,c.UpperLimit = 2,4
        step()
        assert(math.abs(c.CurrentAngle+15)<.01,tostring(c.CurrentAngle))
        near(q.Position,v(2,50,0))
    "#);
}

#[test]
fn universal_joint_shares_blocked_spin_and_preserves_free_axes() {
    run(r#"
        local q,b = body(6)
        b.CFrame = CFrame.Angles(math.pi/2,0,0)
        local joint = Instance.new("UniversalConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        q.AssemblyAngularVelocity = v(4,0,0)
        step()
        near(p.Position,v(3,50,0))
        near(q.Position,p.Position)
        near(p.AssemblyAngularVelocity,v(2,0,0))
        near(q.AssemblyAngularVelocity,v(2,0,0))
        assert(math.abs(a.WorldSecondaryAxis:Dot(b.WorldSecondaryAxis)) < .0001)
        p.CFrame, q.CFrame = CFrame.new(0,50,0), CFrame.new(0,50,0)
        p.AssemblyAngularVelocity, q.AssemblyAngularVelocity = v(0,3,0),v(0,0,5)
        step()
        near(p.AssemblyAngularVelocity,v(0,3,0))
        near(q.AssemblyAngularVelocity,v(0,0,5))
    "#);
}

#[test]
fn universal_joint_keeps_offset_pivot_and_oblique_cone_together() {
    run(r#"
        local q,b = body(4)
        p.Anchored = true
        a.Position = v(1,0,0)
        b.CFrame = CFrame.new(-1,0,0) * CFrame.Angles(math.pi/2,0,0)
        local joint = Instance.new("UniversalConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        joint.LimitsEnabled, joint.MaxAngle = true,35
        q.CFrame = p.CFrame * CFrame.Angles(.5,1.2,.8)
        step()
        near(a.WorldPosition,b.WorldPosition)
        assert(math.abs(a.WorldSecondaryAxis:Dot(b.WorldSecondaryAxis)) < .0001)
        local tilt = math.deg(math.acos(a.WorldAxis:Dot(b.WorldAxis)))
        assert(tilt <= 35.001,tostring(tilt))
    "#);
}

#[test]
fn rounded_twist_boundaries_preserve_rebound_travel_in_both_directions() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        for _,cls in {"HingeConstraint","BallSocketConstraint","CylindricalConstraint"} do
            local j=Instance.new(cls,workspace)
            if cls=="CylindricalConstraint" then
                j.AngularLimitsEnabled,j.AngularRestitution=true,.5
            else
                j.LimitsEnabled,j.Restitution=true,.5
            end
            if cls=="BallSocketConstraint" then
                j.UpperAngle,j.TwistLimitsEnabled=0,true
                j.TwistLowerAngle,j.TwistUpperAngle=-30,30
            else
                j.LowerAngle,j.UpperAngle=-30,30
            end
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,sign in {-1,1} do
                    -- Float32 sine and cosine for a thirty degree rotation.
                    local s,c=sign*.5,.8660253882408142
                    q.CFrame=p.CFrame*CFrame.new(0,0,0,1,0,0,0,c,-s,0,s,c)
                    q.AssemblyAngularVelocity=v(sign*math.rad(10)*60,0,0)
                    step()
                    near(b.WorldSecondaryAxis,CFrame.Angles(sign*math.rad(25),0,0).UpVector,cls.." angle")
                    near(q.AssemblyAngularVelocity,v(-sign*math.rad(5)*60,0,0),cls.." rate")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn orbiting_support_rebounds_even_when_initial_pin_velocity_cancels() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        a.Position=v(0,2,0)
        local spin=v(6,0,0)
        local drift=-spin:Cross(a.Position)
        p.AssemblyLinearVelocity,p.AssemblyAngularVelocity=drift,spin
        for _,cls in {"HingeConstraint","BallSocketConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.5
            if cls=="HingeConstraint" then
                j.LowerAngle,j.UpperAngle=-5,5
            else
                j.UpperAngle,j.TwistLimitsEnabled=0,true
                j.TwistLowerAngle,j.TwistUpperAngle=-5,5
            end
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,offset in {0,10} do
                    b.Position=v(0,0,offset)
                    q.CFrame=a.WorldCFrame*CFrame.new(0,0,-offset)
                    local rate=v(math.rad(10)*60,0,0)
                    q.AssemblyAngularVelocity=spin+rate
                    q.AssemblyLinearVelocity=(spin+rate):Cross(q.Position-a.WorldPosition)
                    workspace:StepPhysics(1/60,{q})
                    local arm=CFrame.Angles(spin.X/60,0,0)*a.Position
                    local pose=CFrame.Angles(spin.X/60+math.rad(2.5),0,0)
                    near(b.WorldSecondaryAxis,pose.UpVector,cls.." rebound angle")
                    near(q.AssemblyAngularVelocity,spin-rate*.5,cls.." rebound rate")
                    near(b.WorldPosition,p.Position+drift/60+arm,"orbiting pivot")
                    near(q:GetVelocityAtPosition(b.WorldPosition),drift+spin:Cross(arm),"pivot speed")
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn translating_support_preserves_hinge_and_socket_twist_impact() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local drift=v(6,3,-9)
        p.AssemblyLinearVelocity=drift
        for _,cls in {"HingeConstraint","BallSocketConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.5
            if cls=="HingeConstraint" then
                j.LowerAngle,j.UpperAngle=-5,5
            else
                j.UpperAngle,j.TwistLimitsEnabled=0,true
                j.TwistLowerAngle,j.TwistUpperAngle=-5,5
            end
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,offset in {0,10} do
                    b.Position=v(0,0,offset)
                    for _,spin in {0,6,-6} do
                        local support=v(spin,0,0)
                        p.AssemblyAngularVelocity=support
                        q.CFrame=p.CFrame*CFrame.new(0,0,-offset)
                        local w=v(math.rad(10)*60,0,0)
                        q.AssemblyAngularVelocity=support+w
                        q.AssemblyLinearVelocity=drift+(support+w):Cross(q.Position-p.Position)
                        workspace:StepPhysics(1/60,{q})
                        local pose=CFrame.Angles(spin/60+math.rad(2.5),0,0)
                        near(b.WorldSecondaryAxis,pose.UpVector,cls.." moving rebound phase")
                        near(q.AssemblyAngularVelocity,support-w*.5,cls.." moving rebound rate")
                        near(q.Position,p.Position+drift/60-pose*b.Position,"arm position")
                        near(q:GetVelocityAtPosition(b.WorldPosition),drift,"pin velocity")
                    end
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn turning_support_preserves_hinge_and_socket_travel_after_twist_impact() {
    run(r#"
        p.Anchored=true
        local w=v(0,0,24)
        p.AssemblyAngularVelocity=w
        local q,b=body(0)
        for _,cls in {"HingeConstraint","BallSocketConstraint"} do
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.5
            if cls=="HingeConstraint" then
                j.LowerAngle,j.UpperAngle=-5,5
            else
                j.UpperAngle,j.TwistLimitsEnabled=0,true
                j.TwistLowerAngle,j.TwistUpperAngle=-5,5
            end
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,offset in {0,10} do
                    b.Position=v(0,0,offset)
                    for _,sign in {-1,1} do
                        q.CFrame=p.CFrame*CFrame.new(0,0,-offset)
                        local rate=sign*math.rad(10)*60
                        q.AssemblyAngularVelocity=w+v(rate,0,0)
                        q.AssemblyLinearVelocity=q.AssemblyAngularVelocity:Cross(q.Position-p.Position)
                        workspace:StepPhysics(1/60,{q})
                        local support=CFrame.Angles(0,0,w.Z/60)
                        local pose=support*CFrame.Angles(sign*math.rad(2.5),0,0)
                        near(b.WorldSecondaryAxis,pose.UpVector,cls.." rebound phase")
                        near(q.AssemblyAngularVelocity,w-support.RightVector*rate*.5,cls.." rebound rate")
                        near(q.Position,p.Position-pose*b.Position,"arm position")
                        near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"pin velocity")
                    end
                end
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn socket_step_transports_free_twist_with_turning_support() {
    run(r#"
        p.Anchored=true
        local drift,w=v(1,2,3),v(0,0,24)
        p.AssemblyLinearVelocity,p.AssemblyAngularVelocity=drift,w
        a.Position=v(3,0,0)
        local q,b=body(0)
        local j=Instance.new("BallSocketConstraint",workspace)
        j.LimitsEnabled,j.UpperAngle=true,0
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            for _,offset in {0,10} do
                b.Position=v(0,0,offset)
                for _,rate in {12,-12} do
                    q.CFrame=a.WorldCFrame*CFrame.new(0,0,-offset)
                    q.AssemblyAngularVelocity=w+v(rate,0,0)
                    local velocity=drift+w:Cross(a.Position)
                    q.AssemblyLinearVelocity=velocity+q.AssemblyAngularVelocity:Cross(q.Position-a.WorldPosition)
                    workspace:StepPhysics(1/60,{q})
                    local support=CFrame.Angles(0,0,w.Z/60)
                    local axis=support.RightVector
                    local pose=support*CFrame.Angles(rate/60,0,0)
                    near(b.WorldAxis,axis,"turning axis")
                    near(b.WorldSecondaryAxis,pose.UpVector,"twist phase")
                    near(q.Position,p.Position+drift/60+axis*3-pose*b.Position,"arm orbit")
                    near(q.AssemblyAngularVelocity,w+axis*rate,"transported twist")
                    near(b.WorldPosition,p.Position+drift/60+axis*3,"orbiting pin")
                    near(q:GetVelocityAtPosition(b.WorldPosition),drift+w:Cross(axis*3),"pin velocity")
                end
            end
        end
    "#);
}

#[test]
fn offset_socket_step_keeps_free_twist_speed_and_phase() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        b.Position=v(0,0,10)
        local j=Instance.new("BallSocketConstraint",workspace)
        j.LimitsEnabled,j.UpperAngle=true,0
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            for _,rate in {2,-2} do
                q.CFrame=p.CFrame*CFrame.new(0,0,-10)
                q.AssemblyAngularVelocity=v(rate,0,0)
                q.AssemblyLinearVelocity=v(0,10*rate,0)
                for i=1,30 do
                    step()
                    local arm=CFrame.Angles(rate*i/60,0,0)*v(0,0,-10)
                    near(q.AssemblyAngularVelocity,v(rate,0,0),"free twist")
                    near(q.Position,p.Position+arm,"phase")
                    near(q.AssemblyLinearVelocity,v(rate,0,0):Cross(arm),"tangent")
                    near(b.WorldPosition,a.WorldPosition,"pin")
                end
            end
        end
    "#);
}

#[test]
fn offset_socket_step_zero_tilt_stops_swing_but_respects_free_twist() {
    run(r#"
        p.Anchored=true
        for _,cls in {"BallSocketConstraint","UniversalConstraint"} do
            local q,b=body(0)
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,1
            if cls=="UniversalConstraint" then j.MaxAngle=0 else j.UpperAngle=0 end
            -- Put the lever along the twist axis: swing moves the center,
            -- while pure twist has no orbital integration error.
            b.CFrame=CFrame.new(10,0,0)*CFrame.Angles(math.pi/2,0,0)
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,spin in {v(0,2,0),v(2,0,0)} do
                    q.CFrame=p.CFrame*CFrame.new(-10,0,0)
                    q.AssemblyAngularVelocity=spin
                    q.AssemblyLinearVelocity=spin:Cross(q.Position-p.Position)
                    step()
                    local expected=if cls=="UniversalConstraint" then 0 else spin.X
                    near(q.AssemblyAngularVelocity,v(expected,0,0),cls.." spin")
                    near(a.WorldPosition,b.WorldPosition,"pin")
                    near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"pin speed")
                end
            end
            j:Destroy()
            q:Destroy()
        end
    "#);
}

#[test]
fn offset_socket_step_rebounds_with_tangential_velocity() {
    run(r#"
        p.Anchored=true
        for _,cls in {"BallSocketConstraint","UniversalConstraint"} do
            local q,b=body(0)
            local j=Instance.new(cls,workspace)
            j.LimitsEnabled,j.Restitution=true,.5
            if cls=="UniversalConstraint" then j.MaxAngle=30 else j.UpperAngle=30 end
            b.CFrame=CFrame.new(0,0,10)*CFrame.Angles(math.pi/2,0,0)
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                for _,start in {math.pi/6-.004, math.pi/6} do
                    q.CFrame=p.CFrame*CFrame.Angles(0,start,0)*CFrame.new(0,0,-10)
                    q.AssemblyAngularVelocity=v(0,2,0)
                    q.AssemblyLinearVelocity=q.AssemblyAngularVelocity:Cross(q.Position-p.Position)
                    step()
                    local rate=q.AssemblyAngularVelocity.Y
                    assert(math.abs(rate+1)<.01,cls.." rate="..rate)
                    local after=1/60-(math.pi/6-start)/2
                    local pose=CFrame.Angles(0,math.pi/6-after,0)
                    near(b.WorldAxis,pose.RightVector,cls.." swing phase")
                    near(q.Position,p.Position-pose*v(0,0,10),cls.." post-impact orbit")
                    near(a.WorldPosition,b.WorldPosition,"pin")
                    near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"pin speed")
                end
            end
            j:Destroy()
            q:Destroy()
        end
    "#);
}

#[test]
fn universal_joint_bounds_tilt_and_bounces_at_the_cone() {
    run(r#"
        local q,b = body(0)
        p.Anchored = true
        b.CFrame = CFrame.Angles(math.pi/2,0,0)
        local joint = Instance.new("UniversalConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        joint.LimitsEnabled, joint.MaxAngle, joint.Restitution = true,30,.5
        q.CFrame = p.CFrame * CFrame.Angles(0,math.pi/3,0)
        q.AssemblyAngularVelocity = v(0,2,0)
        step()
        near(q.AssemblyAngularVelocity,v(0,-1,0))
        local tilt = math.deg(math.acos(a.WorldAxis:Dot(b.WorldAxis)))
        assert(tilt <= 30.001 and tilt > 28,tostring(tilt))
        assert(math.abs(a.WorldSecondaryAxis:Dot(b.WorldSecondaryAxis)) < .0001)
        joint.Enabled = false
        q.AssemblyAngularVelocity = v(3,0,0)
        step()
        near(q.AssemblyAngularVelocity,v(3,0,0))
    "#);
}

#[test]
fn universal_joint_wakes_at_parallel_axes_in_the_automatic_loop() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.Anchored,p.CanCollide = true,false
        p.Position = Vector3.new(0,50,0)
        local q = Instance.new("Part",workspace)
        q.CanCollide = false
        q.Position = p.Position
        a,b = Instance.new("Attachment",p), Instance.new("Attachment",q)
        local joint = Instance.new("UniversalConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load(r#"
        assert(math.abs(a.WorldSecondaryAxis:Dot(b.WorldSecondaryAxis)) < .0001)
        assert(a.WorldAxis:Dot(b.WorldAxis) > .9999)
        assert((a.WorldPosition-b.WorldPosition).Magnitude < .001)
    "#).exec().unwrap();
}

#[test]
fn automatic_torsion_wakes_on_misalignment_and_converges_under_damping() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local p = Instance.new("Part",workspace)
        p.Anchored, p.CanCollide = true,false
        q = Instance.new("Part",workspace)
        q.CanCollide = false
        q.Size = Vector3.new(2,2,2)
        q.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
        q.Position = Vector3.new(5,50,0)
        local a = Instance.new("Attachment",p)
        local b = Instance.new("Attachment",q)
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        spring = Instance.new("TorsionSpringConstraint",workspace)
        spring.Attachment0, spring.Attachment1 = a,b
        spring.Stiffness, spring.Damping = 400,90
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load("assert(q.AssemblyAngularVelocity.Z < 0 and spring.CurrentAngle > 80)").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 90, 1. / 60.);
    lua.load(r#"
        assert(spring.CurrentAngle < .1, tostring(spring.CurrentAngle))
        assert(q.AssemblyAngularVelocity.Magnitude < .01)
        assert(q.Position == Vector3.new(5,50,0))
    "#).exec().unwrap();
}

#[test]
fn antiparallel_torsion_continues_incoming_swing_in_either_attachment_order() {
    run(r#"
        p.Anchored=true
        local q,b=body(6)
        local joint=Instance.new("TorsionSpringConstraint",workspace)
        joint.Stiffness,joint.Damping,joint.MaxTorque=1000,0,32
        for _,swap in {false,true} do
            joint.Attachment0,joint.Attachment1=if swap then b else a,if swap then a else b
            for _,sign in {-1,1} do
                for _,sine in {1e-5,0} do
                    -- Use an exact half turn, not sin(float(pi)).
                    q.CFrame=CFrame.new(6,50,0)
                    b.CFrame=CFrame.new(0,0,0,-1,sign*sine,0,-sign*sine,-1,0,0,0,1)
                    q.AssemblyAngularVelocity=v(0,0,sign)
                    step()
                    near(q.AssemblyAngularVelocity,v(0,0,sign*1.1),"swing "..sine)
                    assert(joint.CurrentAngle<180)
                end
            end
        end
    "#);
}

#[test]
fn antiparallel_torsion_stop_does_not_bounce_an_inward_swing() {
    run(r#"
        p.Anchored=true
        local q,b=body(6)
        b.CFrame=CFrame.new(0,0,0,-1,0,0,0,-1,0,0,0,1)
        local joint=Instance.new("TorsionSpringConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        joint.Stiffness,joint.Damping=0,0
        joint.LimitsEnabled,joint.MaxAngle,joint.Restitution=true,140,1
        q.AssemblyAngularVelocity=v(0,0,1)
        step()
        near(q.AssemblyAngularVelocity,v(0,0,1),"inward swing")
        assert(joint.CurrentAngle<=140.001,tostring(joint.CurrentAngle))
    "#);
}

#[test]
fn torsion_spring_caps_opposite_torques_without_pinning_positions() {
    run(r#"
        local q,b = body(10)
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        local joint = Instance.new("TorsionSpringConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        joint.Stiffness, joint.Damping, joint.MaxTorque = 1000,0,32
        step()
        near(p.AssemblyAngularVelocity,v(0,0,.1))
        near(q.AssemblyAngularVelocity,v(0,0,-.1))
        near(q.Position-p.Position,v(10,0,0))
        assert(joint.CurrentAngle < 90 and joint.CurrentAngle > 89, tostring(joint.CurrentAngle))
        joint.Enabled = false
        step()
        near(p.AssemblyAngularVelocity,v(0,0,.1))
    "#);
}

#[test]
fn torsion_stops_preserve_residual_swing_without_pinning_offset_attachments() {
    for (automatic, offset, translating) in [
        (false,false,false), (true,false,false), (false,true,false),
        (true,true,false), (false,false,true), (true,true,true),
    ] {
        let (lua,ctx,sched) = tests::setup_world(Vec::new());
        lua.globals().set("offset",offset).unwrap();
        lua.globals().set("translating",translating).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            cases = {}
            for _,reverse in {false,true} do
                for _,driveBase in {false,true} do
                    for _,sign in {-1,1} do
                        for _,travel in {10,24,360} do
                            local base = Instance.new("Part",workspace)
                            base.Anchored,base.CanCollide = true,false
                            base.Position = Vector3.new(0,50,#cases*10)
                            local tip = Instance.new("Part",workspace)
                            tip.CanCollide,tip.Position = false,base.Position+Vector3.xAxis*5
                            local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                            if offset then a.Position = Vector3.xAxis*3 end
                            b.Position = Vector3.yAxis*2
                            local c = Instance.new("TorsionSpringConstraint",workspace)
                            c.Attachment0,c.Attachment1 = if reverse then b else a,if reverse then a else b
                            c.MaxTorque,c.LimitsEnabled = 0,true
                            c.MaxAngle = if travel==360 then 7 else 5
                            c.Restitution = if travel==10 then .5 else 1
                            table.insert(cases,{base,tip,sign,travel,driveBase})
                        end
                    end
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load(r#"
            for _,t in cases do
                local driver = if t[5] then t[1] else t[2]
                if translating then t[1].AssemblyLinearVelocity = Vector3.new(7,-3,12) end
                driver.AssemblyAngularVelocity = Vector3.zAxis*math.rad(t[3]*t[4]*60)
            end
        "#).exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for i,t in cases do
                local base,tip,sign,travel,driveBase = unpack(t)
                local angle = if travel==10 then 2.5 elseif travel==24 then 4 else -4
                local speed = if travel==10 then -300 else travel*60
                if driveBase then angle,speed = travel-angle,travel*60-speed end
                local expected = CFrame.Angles(0,0,math.rad(sign*angle)).UpVector
                assert((tip.CFrame.UpVector-expected).Magnitude<.001,i.." "..tostring(tip.CFrame.UpVector))
                assert(math.abs(math.deg(tip.AssemblyAngularVelocity.Z)-sign*speed)<.01,i)
                assert(tip.AssemblyLinearVelocity == Vector3.zero)
                assert(tip.Position == base.Position + Vector3.xAxis*5)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn torsion_spring_limits_secondary_axes_and_rebounds_only_outward() {
    run(r#"
        p.Anchored = true
        local q,b = body(5)
        local joint = Instance.new("TorsionSpringConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        joint.MaxTorque, joint.LimitsEnabled = 0,true
        joint.MaxAngle, joint.Restitution = 30,.5
        b.CFrame = CFrame.Angles(math.pi/3,0,0)
        q.AssemblyAngularVelocity = v(2,0,0)
        step()
        near(q.AssemblyAngularVelocity,v(-1,0,0))
        assert(joint.CurrentAngle <= 30.001 and joint.CurrentAngle > 28)
        q.CFrame = CFrame.new(5,50,0)
        q.AssemblyAngularVelocity = v(-2,0,0)
        step()
        near(q.AssemblyAngularVelocity,v(-2,0,0))
    "#);
}

#[test]
fn torsion_spring_damps_both_swing_axes_of_an_oblong_body() {
    for cap in [1200, 3000] {
        run(&format!(r#"
            p.Anchored=true
            local q,b=body(6)
            q.Size=v(4,2,2)
            local t=Instance.new("TorsionSpringConstraint",workspace)
            t.Attachment0,t.Attachment1=a,b
            t.Stiffness,t.Damping,t.MaxTorque=0,2560,{cap}
            q.AssemblyAngularVelocity=v(1,2,1)
            workspace:StepPhysics(1/240)
            -- Free rotation after the impulse changes angular velocity but
            -- preserves world momentum. Recover the pre-rotation velocity.
            local spin=q.CFrame:VectorToObjectSpace(q.AssemblyAngularVelocity)
            local momentum=q.CFrame:VectorToWorldSpace(spin*v(32/3,80/3,80/3))
            local w=momentum/v(32/3,80/3,80/3)
            local swing=v(w.X,0,w.Z)
            local torque=t:GetDebugAppliedTorque(1)
            near(torque,-swing.Unit*math.min({cap},2560*swing.Magnitude),"final damping")
            near(torque,-t:GetDebugAppliedTorque(0),"reaction")
            assert(math.abs(w.Y-2)<.001)
            -- Ixx=32/3, Izz=80/3 at unit density.
            near(w,v(1+torque.X/2560,2,1+torque.Z/6400),"inertia")
            if {cap}==3000 then near(w,v(.5,2,5/7),"uncapped swing") end
        "#));
    }
}

#[test]
fn torsion_spring_damps_swing_but_not_axial_spin() {
    run(r#"
        p.Anchored = true
        local q,b = body(6)
        local joint = Instance.new("TorsionSpringConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        joint.Stiffness, joint.Damping = 0,1000
        q.AssemblyAngularVelocity = v(0,2,0)
        step()
        near(q.AssemblyAngularVelocity,v(0,2,0))
        q.AssemblyAngularVelocity = v(0,0,2)
        step()
        assert(q.AssemblyAngularVelocity.Z > 0 and q.AssemblyAngularVelocity.Z < 1)
    "#);
}

#[test]
fn socket_payload_turns_a_free_plane_about_the_projected_point() {
    run(r#"
        local q,b=body(0)
        local r,c=body(0)
        q.Position,r.Position=v(0,53,0),v(0,53,0)
        q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=v(3,0,0),v(3,0,0)
        local guide=Instance.new("PlaneConstraint",workspace)
        guide.Attachment0,guide.Attachment1=a,b
        local link=Instance.new("BallSocketConstraint",workspace)
        link.Attachment0,link.Attachment1=b,c
        step()
        -- The two sliders have mass 16. The plane has mass 8, inertia
        -- 16/3 and lever arm 3, so the normal impulse is 3/(1/16+1/8+27/16).
        near(p.AssemblyLinearVelocity,v(.2,0,0),"base")
        near(p.AssemblyAngularVelocity,v(0,0,-.9),"base spin")
        near(q.AssemblyLinearVelocity,v(2.9,0,0),"slider")
        near(r.AssemblyLinearVelocity,v(2.9,0,0),"payload")
        near(guide:GetDebugAppliedTorque(0),v(0,0,-288),"base torque")
    "#)
}

#[test]
fn elastic_plane_tether_distinguishes_gravity_from_an_incoming_impact() {
    run(r#"
        workspace.Gravity=240
        p.Anchored=true
        a.CFrame=CFrame.fromMatrix(Vector3.zero,v(0,1,0),v(-1,0,0))
        local q,b=body(0)
        local guide=Instance.new("PlaneConstraint",workspace)
        guide.Attachment0,guide.Attachment1=a,b
        local r,c=body(0)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Length,rope.Restitution=4,.5
        rope.Attachment0,rope.Attachment1=b,c
        r.Position=p.Position-v(0,4,0)
        step()
        near(r.AssemblyLinearVelocity,Vector3.zero,"rest")
        near(rope:GetDebugAppliedForce(1),v(0,1920,0),"rest tension")
        workspace.Gravity=0
        r.Position=p.Position-v(0,3.95,0)
        r.AssemblyLinearVelocity=v(0,-10,0)
        step()
        near(r.AssemblyLinearVelocity,v(0,5,0),"catch after drift")
        near(rope:GetDebugAppliedForce(1),v(0,7200,0),"single impact")
        workspace.Gravity=240
        step()
        near(r.Position,p.Position-v(0,3.95,0),"free arc")
        near(r.AssemblyLinearVelocity,v(0,1,0),"free speed")
        near(rope:GetDebugAppliedForce(1),Vector3.zero,"released")
    "#)
}

#[test]
fn inclined_plane_carries_passive_distance_links_and_releases_slack() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        a.CFrame=CFrame.Angles(0,0,math.pi/4)
        local q,b=body(0)
        local r,c=body(-3)
        local guide=Instance.new("PlaneConstraint",workspace)
        guide.Attachment0,guide.Attachment1=a,b
        for _,kind in {"RodConstraint","RopeConstraint","SpringConstraint"} do
            q.Position,r.Position=p.Position,p.Position-v(3,3,0)
            q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
            local link=Instance.new(kind,workspace)
            link.Attachment0,link.Attachment1=c,b
            if kind=="RopeConstraint" then link.Restitution=.5 end
            if kind=="SpringConstraint" then
                link.Stiffness,link.Damping=0,0
                link.LimitsEnabled,link.MaxLength=true,math.sqrt(18)
            else
                link.Length=math.sqrt(18)
            end
            step()
            local drift=v(15,-15,0)/3600
            near(q.Position,p.Position+drift,kind.." guide drift")
            near(r.Position,p.Position-v(3,3,0)+drift,kind.." load drift")
            near(r.AssemblyLinearVelocity,v(.5,-.5,0),kind.." velocity")
            near(link:GetDebugAppliedForce(0),v(240,240,0),kind.." tension")
            near(guide:GetDebugAppliedForce(1),v(480,480,0),kind.." support")
            if kind=="RopeConstraint" then
                link.Length=6
                step()
                near(r.Position,p.Position-v(3,3,0)+drift*3-v(0,1/120,0),"slack fall")
                near(link:GetDebugAppliedForce(0),Vector3.zero,"released")
            end
            link:Destroy()
        end
    "#)
}

#[test]
fn inclined_plane_socket_chain_uses_midpoint_gravity_and_full_reaction() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        a.CFrame=CFrame.Angles(0,0,math.pi/4)
        local q,b=body(0)
        local r,c=body(0)
        local t,d=body(0)
        t.CustomPhysicalProperties=PhysicalProperties.new(8,0,0)
        local function join(kind,x,y)
            local joint=Instance.new(kind,workspace)
            joint.Attachment0,joint.Attachment1=x,y
            return joint
        end
        local lower=join("BallSocketConstraint",c,d)
        local plane=join("PlaneConstraint",a,b)
        local upper=join("BallSocketConstraint",b,c)
        for i=1,12 do
            step()
            local time=i/60
            for _,part in {q,r,t} do
                near(part.Position,p.Position+v(15,-15,0)*time*time,"drift "..i)
                near(part.AssemblyLinearVelocity,v(30,-30,0)*time,"velocity "..i)
            end
            near(plane:GetDebugAppliedForce(1),v(2400,2400,0),"total")
            near(upper:GetDebugAppliedForce(1),v(2160,2160,0),"upper")
            near(lower:GetDebugAppliedForce(1),v(1920,1920,0),"lower")
        end
    "#)
}

#[test]
fn plane_supports_socket_payload_without_resisting_slide() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        a.CFrame=CFrame.fromMatrix(Vector3.zero,v(0,1,0),v(-1,0,0))
        local q,b=body(4)
        local r,c=body(4)
        r.CustomPhysicalProperties=PhysicalProperties.new(30,0,0)
        local guide=Instance.new("PlaneConstraint",workspace)
        guide.Attachment0,guide.Attachment1=a,b
        local link=Instance.new("BallSocketConstraint",workspace)
        link.Attachment0,link.Attachment1=b,c
        local slide=v(3,0,-6)
        q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=slide,slide
        step()
        for _,part in {q,r} do
            near(part.AssemblyLinearVelocity,slide,"slide")
            near(part.Position,v(4,50,0)+slide/60,"pose")
        end
        near(guide:GetDebugAppliedForce(1),v(0,14880,0),"combined load")
        near(link:GetDebugAppliedForce(1),v(0,14400,0),"payload")
    "#)
}

#[test]
fn glue_and_manual_glue_share_assembly_motion_and_release() {
    for class in ["Glue", "ManualGlue"] {
        run(&format!(r#"
            local q=body(4)
            p.RootPriority=100
            local joint=Instance.new("{class}",p)
            joint.C0=CFrame.new(4,0,0)
            joint.Part0,joint.Part1=p,q
            assert(q.AssemblyRootPart==p,"{class}: assembly root")
            assert(math.abs(q.AssemblyMass-16)<.001,"{class}: mass")
            assert(table.find(p:GetConnectedParts(true),q))
            q:ApplyImpulse(v(0,96,0))
            step()
            near(q.Position,p.Position+v(4,0,0))
            near(p.AssemblyLinearVelocity,v(0,6,0))
            near(q.AssemblyLinearVelocity,v(0,6,0))
            joint.Enabled=false
            assert(q.AssemblyRootPart==q and math.abs(q.AssemblyMass-8)<.001)
            q:ApplyImpulse(v(0,48,0))
            step()
            near(q.AssemblyLinearVelocity,v(0,12,0))
            near(p.AssemblyLinearVelocity,v(0,6,0))
            joint.Enabled=true
            assert(q.AssemblyRootPart==p)
            q:BreakJoints()
            assert(q.AssemblyRootPart==q and not table.find(p:GetConnectedParts(true),q))
        "#));
    }
}

#[test]
fn skateboard_specific_impulse_adds_world_velocity_without_mass_scaling() {
    run(r##"
        local board=Instance.new("SkateboardPlatform",workspace)
        board.CanCollide=false
        board.CFrame=CFrame.new(4,50,0)*CFrame.Angles(0,math.pi/2,0)
        board.Size=v(4,1,2)
        for _,density in {1,10} do
            board.CustomPhysicalProperties=PhysicalProperties.new(density,0,0)
            board.AssemblyLinearVelocity=v(1,2,3)
            local start=board.Position
            assert(select("#",board:ApplySpecificImpulse(v(5,-2,9)))==0)
            near(board.Velocity,v(6,0,12))
            step()
            near(board.Position,start+v(6,0,12)/60)
        end
        p.RootPriority=100
        local weld=Instance.new("WeldConstraint",p)
        weld.Part0,weld.Part1=p,board
        p.AssemblyLinearVelocity=v(2,3,4)
        p.AssemblyAngularVelocity=v(0,2,0)
        local before=board.Velocity
        board:ApplySpecificImpulse(v(3,1,-1))
        near(board.Velocity,before+v(3,1,-1))
        near(p.AssemblyLinearVelocity,v(5,4,3))
        near(p.AssemblyAngularVelocity,v(0,2,0))
        for _,bad in {"bad",v(math.huge,0,0),v(0,0/0,0)} do
            assert(not pcall(board.ApplySpecificImpulse,board,bad))
        end
        assert(not pcall(board.ApplySpecificImpulse,p,Vector3.one))
        near(p.AssemblyLinearVelocity,v(5,4,3))
    "##);
}

#[test]
fn plane_subclass_uses_attachment_axis_and_publishes_reaction() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(4)
        a.CFrame=CFrame.new(0,2,0)*CFrame.Angles(0,0,math.pi/2)
        local joint=Instance.new("Plane",workspace)
        assert(joint:IsA("PlaneConstraint"))
        joint.Attachment0,joint.Attachment1=a,b
        q.AssemblyLinearVelocity=v(3,0,9)
        step()
        near(q.Position,v(4.05,52,.15),"plane projection")
        near(q.AssemblyLinearVelocity,v(3,0,9),"slide")
        near(joint:GetDebugAppliedForce(1),v(0,60,0)*q.AssemblyMass,"support")
        near(joint:GetDebugAppliedForce(0),-joint:GetDebugAppliedForce(1),"reaction")
        joint.Enabled=false
        step()
        near(q.AssemblyLinearVelocity,v(3,-1,9),"released")
    "#);
}

#[test]
fn plane_constraint_uses_first_axis_and_allows_sliding_and_spinning() {
    run(r#"
        local q,b = body(4)
        p.Anchored = true
        a.CFrame = CFrame.new(0,2,0) * CFrame.Angles(0,0,math.pi/2)
        b.CFrame = CFrame.Angles(0,math.pi/2,0)
        local joint = Instance.new("PlaneConstraint",p)
        joint.Attachment0, joint.Attachment1 = a,b
        q.AssemblyLinearVelocity = v(3,-6,9)
        q.AssemblyAngularVelocity = v(0,2,0)
        step()
        near(q.Position,v(4.05,52,.15))
        near(q.AssemblyLinearVelocity,v(3,0,9))
        near(q.AssemblyAngularVelocity,v(0,2,0))
        joint.Enabled = false
        q.AssemblyLinearVelocity = v(0,6,0)
        step()
        near(q.Position,v(4.05,52.1,.15))
    "#);
}

#[test]
fn plane_gravity_split_preserves_reaction_load_and_constant_acceleration() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local q,b = body(0)
        a.CFrame = CFrame.Angles(0,0,math.pi/4)
        local joint = Instance.new("PlaneConstraint",p)
        joint.Attachment0,joint.Attachment1 = a,b
        step()
        near(q.Position,p.Position+v(15,-15,0)/3600,"midpoint drift")
        near(joint:GetDebugAppliedForce(1),v(30,30,0)*q.AssemblyMass,"support")
        near(joint:GetDebugAppliedForce(0),-joint:GetDebugAppliedForce(1),"reaction")
    "#);
}

#[test]
fn plane_constraint_shares_normal_impulse_by_mass() {
    run(r#"
        local q,b = body(4)
        q.CustomPhysicalProperties = PhysicalProperties.new(3,0,0)
        local joint = Instance.new("PlaneConstraint",workspace)
        joint.Attachment0, joint.Attachment1 = a,b
        p.AssemblyLinearVelocity = v(8,0,0)
        step()
        near(p.Position,q.Position)
        near(p.AssemblyLinearVelocity,v(2,0,0))
        near(q.AssemblyLinearVelocity,v(2,0,0))
    "#);
}

#[test]
fn simultaneous_velocity_drives_balance_oblique_axes_and_share_force_caps() {
    run(r#"
        local function line(axis,speed,cap)
            local d=linear()
            d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
            d.LineDirection=axis
            d.LineVelocity=speed
            if cap then d.ForceLimitsEnabled=true d.MaxForce=cap end
            return d
        end
        for _,reverse in {false,true} do
            local x,diag
            if reverse then diag=line(v(1,1,0).Unit,5/math.sqrt(2)) end
            x=line(Vector3.xAxis,2)
            if not reverse then diag=line(v(1,1,0).Unit,5/math.sqrt(2)) end
            p.AssemblyLinearVelocity=v(0,0,7)
            step()
            near(p.AssemblyLinearVelocity,v(2,3,7),"oblique")
            near(x:GetDebugAppliedForce(0),v(-480,0,0),"axial reaction")
            near(diag:GetDebugAppliedForce(0),v(1440,1440,0),"diagonal reaction")
            x:Destroy() diag:Destroy()
            local weak,strong
            if reverse then strong=line(Vector3.xAxis,2) end
            weak=line(Vector3.xAxis,2,120)
            if not reverse then strong=line(Vector3.xAxis,2) end
            p.AssemblyLinearVelocity=Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,v(2,0,0),"shared")
            near(weak:GetDebugAppliedForce(0),v(120,0,0),"limited")
            near(strong:GetDebugAppliedForce(0),v(840,0,0),"remaining")
            weak:Destroy() strong:Destroy()
        end
    "#);
}

#[test]
fn opposing_velocity_drives_reach_both_force_limits_at_rest() {
    run(r#"
        local left,right=linear(),linear()
        for _,d in {left,right} do
            d.ForceLimitsEnabled=true
            d.MaxForce=960
            d.VectorVelocity=v(if d==left then -1 else 1,0,0)
        end
        step()
        near(p.AssemblyLinearVelocity,Vector3.zero)
        near(left:GetDebugAppliedForce(0),v(-960,0,0))
        near(right:GetDebugAppliedForce(0),v(960,0,0))
    "#);
}

#[test]
fn velocity_drives_share_reactions_across_three_moving_bodies() {
    run(r#"
        local q,b=body(6)
        local r,c=body(12)
        for _,pair in {{a,b},{b,c}} do
            local d=Instance.new("LinearVelocity",pair[1].Parent)
            d.Attachment0,d.Attachment1=pair[1],pair[2]
            d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            d.VectorVelocity=v(3,0,0)
            d.ForceLimitsEnabled=false
            d.ReactionForceEnabled=true
        end
        step()
        near(p.AssemblyLinearVelocity,v(3,0,0),"first")
        near(q.AssemblyLinearVelocity,v(0,0,0),"shared")
        near(r.AssemblyLinearVelocity,v(-3,0,0),"last")
    "#);
}

#[test]
fn plane_drives_two_axes_but_preserves_normal_velocity_and_gravity() {
    run(r#"
        workspace.Gravity = 60
        local d = linear()
        d.VelocityConstraintMode = Enum.VelocityConstraintMode.Plane
        d.PrimaryTangentAxis = v(1,0,0)
        d.SecondaryTangentAxis = v(0,0,1)
        d.PlaneVelocity = Vector2.new(-3,6)
        d.VectorVelocity = v(100,100,100)
        p.AssemblyLinearVelocity = v(2,10,3)
        step()
        near(p.AssemblyLinearVelocity,v(-3,9,6))
        near(p.Position,v(-.05,50.15,.1))
        d.Enabled = false
        step()
        near(p.AssemblyLinearVelocity,v(-3,8,6))
    "#);
}

#[test]
fn magnitude_limits_a_single_impulse_including_gravity_and_changes_of_direction() {
    run(r#"
        local d = linear()
        d.ForceLimitsEnabled = true
        d.MaxForce = p:GetMass() * 60
        d.VectorVelocity = v(30,40,0)
        step()
        near(p.AssemblyLinearVelocity,v(.6,.8,0), "one force budget")
        workspace.Gravity = 60
        p.AssemblyLinearVelocity = v(0,0,0)
        d.VectorVelocity = v(0,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(0,0,0), "hold height")
        d.MaxForce = p:GetMass() * 30
        step()
        near(p.AssemblyLinearVelocity,v(0,-.5,0), "insufficient lift")
        d.ForceLimitsEnabled = false
        d.MaxForce = 0
        d.VectorVelocity = v(-10,15,20)
        step()
        near(p.AssemblyLinearVelocity,v(-10,15,20), "unlimited")
    "#);
}

#[test]
fn planar_and_vector_limits_follow_rotated_attachment_axes() {
    run(r#"
        a.CFrame = CFrame.Angles(0,0,math.pi/2)
        local d = linear()
        d.ForceLimitsEnabled = true
        d.ForceLimitMode = Enum.ForceLimitMode.PerAxis
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
        d.VelocityConstraintMode = Enum.VelocityConstraintMode.Plane
        d.PlaneVelocity = Vector2.new(10,20)
        local unit = p:GetMass()*60
        d.MaxPlanarAxesForce = Vector2.new(unit*2,0)
        d.MaxAxesForce = v(0,unit*3,0)
        p.AssemblyLinearVelocity = v(1,0,5)
        step()
        near(p.AssemblyLinearVelocity,v(1,2,5), "rotated plane")
        d.VelocityConstraintMode = Enum.VelocityConstraintMode.Vector
        d.VectorVelocity = v(10,20,0)
        step()
        near(p.AssemblyLinearVelocity,v(-2,2,5), "rotated vector")
    "#);
}

#[test]
fn relative_drive_reads_moving_frame_and_conserves_linear_momentum_on_reaction() {
    run(r#"
        local q,b = body(10)
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        local d = linear()
        d.Attachment1 = b
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        d.VectorVelocity = v(4,0,0)
        d.ReactionForceEnabled = false
        q.AssemblyLinearVelocity = v(0,6,0)
        step()
        near(p.AssemblyLinearVelocity,v(0,10,0), "moving reference")
        near(q.AssemblyLinearVelocity,v(0,6,0), "no reaction")
        p.AssemblyLinearVelocity = v(0,0,0)
        q.AssemblyLinearVelocity = v(0,0,0)
        d.ReactionForceEnabled = true
        step()
        near(p.AssemblyLinearVelocity,v(0,2,0), "reaction on first")
        near(q.AssemblyLinearVelocity,v(0,-2,0), "reaction on second")
    "#);
}

#[test]
fn changing_mass_and_shape_recomputes_the_next_impulse() {
    run(r#"
        local d = linear()
        d.VectorVelocity = v(60,0,0)
        d.ForceLimitsEnabled = true
        d.MaxForce = 480
        local function accelerate()
            local before = p.AssemblyLinearVelocity
            local m = p:GetMass()
            step()
            near(p.AssemblyLinearVelocity - before, v(8 / m,0,0))
        end
        accelerate()
        accelerate()
        p.Size = v(4,4,4)
        accelerate()
        p.CustomPhysicalProperties = PhysicalProperties.new(.25,0,0)
        accelerate()
        p.Shape = Enum.PartType.Ball
        accelerate()
        p.Shape = Enum.PartType.Cylinder
        accelerate()
        p.CustomPhysicalProperties = nil
        p.Material = Enum.Material.Metal
        accelerate()
    "#);
}

#[test]
fn vector_force_creates_the_same_spin_as_an_offset_impulse() {
    run(r#"
        p.Size = v(2,4,6)
        p.CFrame = p.CFrame * CFrame.Angles(.3,.2,.5)
        a.Position = v(0,2,0)
        local drive = Instance.new("VectorForce",p)
        drive.Attachment0 = a
        drive.RelativeTo = Enum.ActuatorRelativeTo.World
        drive.Force = v(1500,0,600)
        local arm = a.WorldPosition - p.AssemblyCenterOfMass
        local spin = p:TorqueToAngularAcceleration(arm:Cross(drive.Force)) / 60
        local expectedVelocity = drive.Force / (60*p:GetMass())
        local frame = p.CFrame
        step()
        near(p.AssemblyLinearVelocity,expectedVelocity)
        near(p.AssemblyAngularVelocity,spin, "off-center spin")
        drive.ApplyAtCenterOfMass = true
        p.CFrame = frame
        p.AssemblyLinearVelocity = v(0,0,0)
        p.AssemblyAngularVelocity = v(0,0,0)
        step()
        near(p.AssemblyLinearVelocity,expectedVelocity)
        near(p.AssemblyAngularVelocity,v(0,0,0), "centered force")
        drive.Enabled = false
        p:ApplyImpulseAtPosition(drive.Force / 60,a.WorldPosition)
        near(p.AssemblyAngularVelocity,spin,"instantaneous impulse")
    "#);
}

#[test]
fn torque_axes_and_angular_drive_budget_match_inertia_queries() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        b.CFrame = CFrame.Angles(0,0,math.pi/2)
        p.Size = v(2,4,6)
        local t = Instance.new("Torque",p)
        t.Attachment0 = a
        t.Attachment1 = b
        t.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        t.Torque = v(960,0,0)
        local expected = p:TorqueToAngularAcceleration(v(0,960,0))/60
        step()
        near(p.AssemblyAngularVelocity,expected,"rotated torque")
        t.Enabled = false
        p.AssemblyAngularVelocity = v(0,0,0)
        local av = Instance.new("AngularVelocity",p)
        av.Attachment0 = a
        av.RelativeTo = Enum.ActuatorRelativeTo.World
        av.AngularVelocity = v(0,20,0)
        av.MaxTorque = 960
        step()
        near(p.AssemblyAngularVelocity,expected,"torque-limited")
        av.MaxTorque = math.huge
        step()
        near(p.AssemblyAngularVelocity,v(0,20,0),"unlimited")
    "#);
}

#[test]
fn corner_wedge_angular_impulse_uses_the_same_tensor_as_the_conversion_methods() {
    run(r#"
        local wedge = Instance.new("CornerWedgePart",workspace)
        wedge.Size = v(3,5,2)
        wedge.CFrame = CFrame.new(0,80,0)*CFrame.Angles(.3,-.5,.2)
        local impulse = v(3,-2,4)
        local expected = wedge:TorqueToAngularAcceleration(impulse)
        wedge:ApplyAngularImpulse(impulse)
        near(wedge.AssemblyAngularVelocity,expected,"corner wedge")
    "#);
}

#[test]
fn legacy_thrust_applies_local_force_at_local_location() {
    run(r#"
        p.CFrame = p.CFrame * CFrame.Angles(0,0,math.pi/2)
        local thrust = Instance.new("BodyThrust",p)
        thrust.Location = v(0,1,0)
        thrust.Force = v(480,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(0,1,0),"local thrust")
        near(p.AssemblyAngularVelocity,v(0,0,-1.5),"local lever")
    "#);
}

#[test]
fn welded_child_drives_in_its_own_axes_and_spins_the_pair_about_center_of_mass() {
    run(r#"
        local q,b = body(4)
        p.RootPriority = 100
        q.CFrame = q.CFrame * CFrame.Angles(0,0,math.pi/2)
        local weld = Instance.new("WeldConstraint",p)
        weld.Part0, weld.Part1 = p,q
        local force = Instance.new("VectorForce",q)
        force.Attachment0 = b
        force.Force = v(960,0,0)
        force.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
        local expected = p:TorqueToAngularAcceleration(v(0,0,1920)) / 60
        local center = (p.Position + q.Position)/2
        step()
        near(p.AssemblyLinearVelocity,v(0,1,0),"welded direction")
        near(p.AssemblyAngularVelocity,expected,"welded lever")
        near(q.AssemblyAngularVelocity,expected,"welded passenger")
        near((p.Position+q.Position)/2,center + v(0,1/60,0),"moving center")
    "#);
}

#[test]
fn overlapping_angular_motors_share_torque_independent_of_order() {
    run(r#"
        local function motor(speed,cap)
            local d = Instance.new("AngularVelocity",p)
            d.Attachment0 = a
            d.RelativeTo = Enum.ActuatorRelativeTo.World
            d.AngularVelocity = v(0,0,speed)
            d.MaxTorque = cap
            return d
        end
        for _,reverse in {false,true} do
            p.AssemblyAngularVelocity = Vector3.zero
            local first = motor(3,reverse and math.huge or 120)
            local second = motor(3,reverse and 120 or math.huge)
            step()
            near(p.AssemblyAngularVelocity,v(0,0,3))
            near(first:GetDebugAppliedTorque(0),v(0,0,reverse and 840 or 120))
            near(second:GetDebugAppliedTorque(0),v(0,0,reverse and 120 or 840))
            first:Destroy()
            second:Destroy()
        end
        p.AssemblyAngularVelocity = Vector3.zero
        local left = motor(-1,640)
        local right = motor(1,640)
        step()
        near(p.AssemblyAngularVelocity,Vector3.zero)
        near(left:GetDebugAppliedTorque(0),v(0,0,-640))
        near(right:GetDebugAppliedTorque(0),v(0,0,640))
    "#);
}

#[test]
fn angular_motor_chain_preserves_momentum_across_unequal_inertia() {
    run(r#"
        local q,b = body(10)
        local r,c = body(20)
        r.Size = v(2,4,2)
        local function motor(x,y)
            local d = Instance.new("AngularVelocity",x.Parent)
            d.Attachment0,d.Attachment1 = x,y
            d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
            d.AngularVelocity = v(0,0,3)
            d.MaxTorque = math.huge
            d.ReactionTorqueEnabled = true
            return d
        end
        local first,second = motor(a,b),motor(b,c)
        local function inertia(part)
            return part:AngularAccelerationToTorque(Vector3.zAxis).Z
        end
        local i,j,k = inertia(p),inertia(q),inertia(r)
        local middle = 3*(k-i)/(i+j+k)
        step()
        near(p.AssemblyAngularVelocity,v(0,0,middle+3))
        near(q.AssemblyAngularVelocity,v(0,0,middle))
        near(r.AssemblyAngularVelocity,v(0,0,middle-3))
        near(first:GetDebugAppliedTorque(0),v(0,0,i*(middle+3)*60))
        near(second:GetDebugAppliedTorque(1),v(0,0,k*(middle-3)*60))
    "#);
}

#[test]
fn angular_motor_can_transfer_equal_opposite_angular_impulses() {
    run(r#"
        local q,b = body(10)
        q.Size = v(2,4,2)
        local d = Instance.new("AngularVelocity",p)
        d.Attachment0, d.Attachment1 = a,b
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        d.AngularVelocity = v(0,0,10)
        d.MaxTorque = math.huge
        d.ReactionTorqueEnabled = true
        step()
        near(p.AssemblyAngularVelocity - q.AssemblyAngularVelocity,v(0,0,10),"relative speed")
        near(p:AngularAccelerationToTorque(p.AssemblyAngularVelocity)
            + q:AngularAccelerationToTorque(q.AssemblyAngularVelocity),v(0,0,0),"momentum")
        d.ReactionTorqueEnabled = false
        local spin = q.AssemblyAngularVelocity
        d.AngularVelocity = v(0,0,-5)
        step()
        near(q.AssemblyAngularVelocity,spin,"no reaction")
        near(p.AssemblyAngularVelocity - spin,v(0,0,-5),"new speed")
        d.ReactionTorqueEnabled = true
        d.MaxTorque = 12
        d.AngularVelocity = v(0,0,10)
        step()
        near(d:GetDebugAppliedTorque(0),v(0,0,12),"motor torque")
        near(d:GetDebugAppliedTorque(1),v(0,0,-12),"motor reaction")
    "#);
}

#[test]
fn line_force_respects_reaction_inverse_square_and_caps() {
    run(r#"
        local q,b = body(10)
        local line = Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1 = a,b
        line.Magnitude = 480
        line.MaxForce = 10
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"constant ignores maximum")
        near(q.AssemblyLinearVelocity,v(0,0,0),"one way")
        near(line:GetDebugAppliedForce(0),v(480,0,0),"one-way load")
        near(line:GetDebugAppliedForce(1),Vector3.zero,"no reaction")
        p.Position=v(0,50,0)
        p.AssemblyLinearVelocity=v(0,0,0)
        line.InverseSquareLaw=true
        line.Magnitude=48000
        line.MaxForce=240
        line.ReactionForceEnabled=true
        step()
        near(p.AssemblyLinearVelocity,v(.5,0,0),"capped")
        near(q.AssemblyLinearVelocity,v(-.5,0,0),"reaction")
        near(line:GetDebugAppliedForce(1),v(-240,0,0),"capped reaction")
        p.Position=v(0,50,0)
        p.AssemblyLinearVelocity=v(0,0,0)
        q.Position=v(20,50,0)
        q.AssemblyLinearVelocity=v(0,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(.25,0,0),"twice distance")
        near(q.AssemblyLinearVelocity,v(-.25,0,0),"equal opposite")
        line.Enabled=false
        step()
        near(p.AssemblyLinearVelocity,v(.25,0,0),"disabled")
    "#);
}

#[test]
fn centered_line_tracks_unstepped_assembly_center_without_attachment_spin() {
    run(r#"
        local q,b=body(10)
        local other=body(10)
        other.Position=v(10,54,0)
        local weld=Instance.new("WeldConstraint",q)
        weld.Part0,weld.Part1=q,other
        b.Position=v(4,1,0)
        local center=v(10,52,0)
        near(q.AssemblyCenterOfMass,center,"welded center")
        local direction=(center-p.Position).Unit
        q.AssemblyAngularVelocity=v(0,0,8)
        q.AssemblyLinearVelocity=direction*3
        local line=Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1=a,b
        line.ApplyAtCenterOfMass=true
        line.Magnitude=480
        workspace:StepPhysics(1/15,{p})
        near(p.AssemblyLinearVelocity,direction*4,"center pull")
        near(q.AssemblyCenterOfMass,center,"excluded support")
    "#);
}

#[test]
fn line_force_follows_its_attachment_and_center_switch() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        a.Position=v(0,1,0)
        local line=Instance.new("LineForce",p)
        line.Attachment0,line.Attachment1 = a,b
        line.Magnitude=480
        step()
        local direction = v(10,-1,0).Unit
        near(p.AssemblyLinearVelocity,direction,"attachment direction")
        near(p.AssemblyAngularVelocity,v(0,0,-1.5*direction.X),"line torque")
        p.CFrame = CFrame.new(0,50,0)
        p.AssemblyLinearVelocity=v(0,0,0)
        p.AssemblyAngularVelocity=v(0,0,0)
        line.ApplyAtCenterOfMass=true
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"center direction")
        near(p.AssemblyAngularVelocity,v(0,0,0),"no lever")
        line.Magnitude=-480
        step()
        near(p.AssemblyLinearVelocity,v(0,0,0),"negative magnitude")
    "#);
}

#[test]
fn line_force_guards_zero_distance_and_does_not_move_an_excluded_target() {
    run(r#"
        local q,b=body(0)
        local line=Instance.new("LineForce",workspace)
        line.Attachment0,line.Attachment1 = a,b
        line.ReactionForceEnabled = true
        line.InverseSquareLaw=true
        line.Magnitude=480
        step()
        near(p.AssemblyLinearVelocity,v(0,0,0),"coincident")
        q.Position=v(1,50,0)
        workspace:StepPhysics(1/60,{p})
        near(p.AssemblyLinearVelocity,v(1,0,0),"selected only")
        near(q.AssemblyLinearVelocity,v(0,0,0),"unselected")
        local sim=Instance.new("WorldModel",workspace)
        q.Parent = sim
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"other WorldRoot")
    "#);
}

#[test]
fn line_force_follows_a_rolling_socket_at_instantaneous_rest() {
    let simulate = |automatic: bool| {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
        workspace.Gravity=0
        local v=Vector3.new
        tip=Instance.new("Part",workspace)
        tip.CanCollide=false
        tip.Position=v(0,50,0)
        base=Instance.new("Part",workspace)
        base.Anchored,base.CanCollide=true,false
        base.Position=v(10,50,0)
        local line=Instance.new("LineForce",workspace)
        line.Attachment0=Instance.new("Attachment",tip)
        line.Attachment1=Instance.new("Attachment",base)
        line.Attachment1.Position=v(-10,0,0)
        line.Magnitude=tip:GetMass()*60
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
        lua.load(r#"
        base.AssemblyAngularVelocity=Vector3.new(0,2,0)
        base.AssemblyLinearVelocity=Vector3.new(0,0,-20)
        assert(base:GetVelocityAtPosition(tip.Position).Magnitude<1e-5)
        "#).exec().unwrap();
        let before = ensure_state(&lua).borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
        assert_eq!(ensure_state(&lua).borrow().runs, before);
        if automatic {
            tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
        } else {
            lua.load("workspace:StepPhysics(1/15,{tip})").exec().unwrap();
        }
        lua.load(r#"
        local speed=tip.AssemblyLinearVelocity
        assert(speed.X>0 and speed.Z<0,tostring(speed))
        assert(base.Position==Vector3.new(10,50,0))
        return speed,tip.Position
        "#).eval::<(mlua::Vector, mlua::Vector)>().unwrap()
    };
    assert_eq!(simulate(true), simulate(false));
}

#[test]
fn coincident_line_force_only_wakes_when_its_force_points_separate() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=60
        local function pair(z,centered,offset)
            local p=Instance.new("Part",workspace)
            local q=Instance.new("Part",workspace)
            p.CanCollide,q.CanCollide=false,false
            p.Position=Vector3.new(0,100,z)
            q.Position=Vector3.new(offset,100,z)
            q.Anchored=true
            local line=Instance.new("LineForce",workspace)
            local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
            b.Position=Vector3.new(if centered then 3 else -offset,0,0)
            line.Attachment0,line.Attachment1=a,b
            line.ApplyAtCenterOfMass=centered
            line.Magnitude=p:GetMass()*60
            return p,q,b
        end
        tip,base,socket=pair(0,false,10)
        centered,anchor=pair(20,true,0)
        anchor.AssemblyAngularVelocity=Vector3.new(0,0,3)
        moving,driver=pair(40,true,0)
        orbit,rotor=pair(60,false,10)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load(r#"
        assert(tip.Position.Y==100 and centered.Position.Y==100)
        assert(moving.Position.Y==100 and orbit.Position.Y==100)
        driver.AssemblyLinearVelocity=Vector3.new(20,0,0)
        rotor.AssemblyAngularVelocity=Vector3.new(0,2,0)
        socket.Position=Vector3.zero
        anchor.Position+=Vector3.new(5,0,0)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load("assert(tip.AssemblyLinearVelocity.X>.99 and centered.AssemblyLinearVelocity.X>.99)")
        .exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./15.);
    lua.load("assert(moving.AssemblyLinearVelocity.X>0 and orbit.AssemblyLinearVelocity.Z>0)")
        .exec().unwrap();
}

#[test]
fn preview_and_unparented_drives_cannot_wake_workspace_attachments() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=60
        preview=Instance.new("WorldModel",workspace)
        local fixed=Instance.new("Part",workspace)
        fixed.Anchored=true
        local b=Instance.new("Attachment",fixed)
        cases={}
        for _,class in {"VectorForce","LineForce","SpringConstraint"} do
            for _,parent in {false,preview} do
                local p=Instance.new("Part",workspace)
                p.CanCollide=false
                p.Position=Vector3.new(20,50,#cases*10)
                local drive=Instance.new(class,parent or nil)
                drive.Attachment0=Instance.new("Attachment",p)
                if class=="VectorForce" then drive.Force=Vector3.new(60,0,0)
                else
                    drive.Attachment1=b
                    if class=="SpringConstraint" then drive.Stiffness=10 end
                end
                table.insert(cases,{p,drive})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load(r#"
        for _,row in cases do
            assert(row[1].Position.Y==50,row[2].ClassName)
            row[2].Parent=workspace
        end
    "#).exec().unwrap();
    assert_eq!(ensure_state(&lua).borrow().runs, 0);
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for _,row in cases do
            assert(row[1].Position.Y<50 and row[2]:GetDebugAppliedForce(0).Magnitude>0)
        end
    "#).exec().unwrap();
}

#[test]
fn idle_line_readings_require_connected_endpoints_and_a_force_receiver() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        cases={}
        for i=1,4 do
            local p,q=Instance.new("Part",workspace),Instance.new("Part",workspace)
            p.Position,q.Position=Vector3.new(0,50,i*10),Vector3.new(10,50,i*10)
            local line=Instance.new("LineForce",workspace)
            line.Attachment0=Instance.new("Attachment",p)
            line.Attachment1=Instance.new("Attachment",q)
            line.Magnitude=10
            table.insert(cases,{p,q,line})
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        for i,row in cases do
            local p,q,line=unpack(row)
            assert(line:GetDebugAppliedForce(0).X>9)
            p.Anchored=true
            if i==2 then line.Attachment0=nil
            elseif i==3 then line.Attachment1=nil
            elseif i==4 then line.Parent=nil end
        end
    "#).exec().unwrap();
    let before=ensure_state(&lua).borrow().runs;
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    assert_eq!(ensure_state(&lua).borrow().runs,before);
    lua.load(r#"
        for i,row in cases do
            assert(row[3]:GetDebugAppliedForce(0)==Vector3.zero,i)
            assert(row[2].AssemblyLinearVelocity==Vector3.zero)
        end
        cases[1][3].ReactionForceEnabled=true
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load("assert(cases[1][3]:GetDebugAppliedForce(1).X < -9)").exec().unwrap();
}

#[test]
fn line_force_wakes_only_the_receiving_end_until_reaction_is_enabled() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(
        r#"
        workspace.Gravity=60
        p=Instance.new("Part",workspace)
        q=Instance.new("Part",workspace)
        p.CFrame=CFrame.new(0,100,0)
        q.CFrame=CFrame.new(30,100,0)
        line=Instance.new("LineForce",workspace)
        line.Attachment0=Instance.new("Attachment",p)
        line.Attachment1=Instance.new("Attachment",q)
        line.Magnitude = p:GetMass()*60
    "#,
    )
    .exec()
    .unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load(
        r#"
        assert(p.AssemblyLinearVelocity.X > .99)
        assert(q.Position.Y == 100 and q.AssemblyLinearVelocity.Magnitude == 0)
        line.ReactionForceEnabled=true
    "#,
    )
    .exec()
    .unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
    lua.load("assert(q.AssemblyLinearVelocity.X < -.99)")
        .exec()
        .unwrap();
}

#[test]
fn opposite_levers_on_a_shared_body_reverse_the_rotational_coupling() {
    run(r#"
        p.Anchored = true
        workspace.Gravity = 60
        local mid,b = body(-1)
        local bottom,c = body(-2)
        mid.Position = p.Position-v(1,4,0)
        bottom.Position = p.Position-v(2,8,0)
        b.Position = v(1,0,0)
        local d = Instance.new("Attachment",mid)
        d.Position = v(-1,0,0)
        local top = Instance.new("RodConstraint",workspace)
        top.Attachment0,top.Attachment1,top.Length = a,b,4
        local lower = Instance.new("RodConstraint",workspace)
        lower.Attachment0,lower.Attachment1,lower.Length = c,d,4
        -- Opposite levers give 2.5x+0.5y=1 and 0.5x+3.5y=0,
        -- where x,y are signed tensions divided by the cube weight.
        near(mid.Position,v(-1,46,0))
        step()
        near(top:GetDebugAppliedForce(1),v(0,480*7/17,0),"upper tension")
        near(lower:GetDebugAppliedForce(0),v(0,-480/17,0),"compression")
        near(mid.AssemblyAngularVelocity,v(0,0,9/17),"opposed levers")
        near(bottom.AssemblyLinearVelocity,v(0,-18/17,0),"bottom")
    "#)
}

#[test]
fn offset_chains_transfer_tension_and_torque_through_distinct_attachments() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        for _,cls in {"RodConstraint","RopeConstraint"} do
            local previous, parts, links = a,{},{}
            for i=1,12 do
                local q,b = body(-1)
                q.Position = p.Position-v(1,4*i,0)
                local j = Instance.new(cls,workspace)
                j.Length = 3
                b.Position = v(1,1,0)
                j.Attachment0,j.Attachment1 = previous,b
                if i%2==0 then j.Attachment0,j.Attachment1 = b,previous end
                previous = Instance.new("Attachment",q)
                previous.Position = v(1,0,0)
                parts[i],links[i] = q,j
            end
            step()
            -- Each cube has Izz/m=2/3. An upward impulse at x=1 cancels
            -- the point's unit fall with 0.4 translation and 0.6 spin.
            for i,q in parts do
                near(q.Position,p.Position-v(1,4*i,0),"offset position "..i)
                near(q.AssemblyLinearVelocity,v(0,-.6,0),"center "..i)
                near(q.AssemblyAngularVelocity,v(0,0,.6),"spin "..i)
                near(links[i]:GetDebugAppliedForce(i%2),v(0,192*(13-i),0),"tension "..i)
                near(links[i]:GetDebugAppliedTorque(i%2),v(0,0,192*(13-i)),"torque "..i)
            end
            for i,q in parts do links[i]:Destroy() q:Destroy() end
        end
    "#)
}

#[test]
fn rope_shortened_by_neighbor_pose_correction_exerts_no_impulse() {
    run(r#"
        p.Anchored = true
        local mid,b = body(0)
        local tip,c = body(0)
        mid.Position = p.Position-v(0,5,0)
        tip.Position = mid.Position+v(0,2,0)
        local rod = Instance.new("RodConstraint",workspace)
        rod.Attachment0,rod.Attachment1,rod.Length = a,b,4
        local rope = Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1,rope.Length = b,c,2
        tip.AssemblyLinearVelocity = v(0,6,0)
        step()
        assert(math.abs(rope.CurrentDistance-1.1)<.001,rope.CurrentDistance)
        near(tip.AssemblyLinearVelocity,v(0,6,0),"unopposed velocity")
        near(rope:GetDebugAppliedForce(1),Vector3.zero,"slack force")
    "#)
}

#[test]
fn chain_restitution_uses_each_links_incoming_speed_once() {
    run(r#"
        p.Anchored = true
        local mid,b = body(4)
        local tip,c = body(8)
        for _,reverse in {false,true} do
            local top = Instance.new("RopeConstraint",workspace)
            local lower = Instance.new("RopeConstraint",workspace)
            top.Attachment0,top.Attachment1 = if reverse then b else a,if reverse then a else b
            lower.Attachment0,lower.Attachment1 = b,c
            top.Length,lower.Length = 4,4
            top.Restitution,lower.Restitution = .25,.5
            for _,speed in {0,4,.5} do
                mid.Position,tip.Position = p.Position+v(4,0,0),p.Position+v(8,0,0)
                mid.AssemblyLinearVelocity = v(speed,0,0)
                tip.AssemblyLinearVelocity = v(speed+6,0,0)
                step()
                -- The lower link always stretches at 6. The upper link
                -- only rebounds if its own incoming speed clears the threshold.
                local upper = if speed>1 then -speed*.25 else 0
                near(mid.AssemblyLinearVelocity,v(upper,0,0),"upper rebound")
                near(tip.AssemblyLinearVelocity,v(upper-3,0,0),"lower rebound")
                near(lower:GetDebugAppliedForce(1),v(-480*(speed+9-upper),0,0),"lower impulse")
                near(top:GetDebugAppliedForce(if reverse then 0 else 1),
                    v(-480*(2*speed+9-2*upper),0,0),"anchor reaction")
            end
            top:Destroy()
            lower:Destroy()
        end
    "#)
}

#[test]
fn taut_rope_releases_without_unloading_the_supporting_chain() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local parts,links,prev = {},{},a
        for i=1,12 do
            local q,b = body(0)
            q.Position = p.Position-v(0,i*3,0)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1,j.Length = prev,b,3
            parts[i],links[i],prev = q,j,b
        end
        -- The last rope doubles back upwards. All ropes start at their
        -- exact limit, but holding the last bob up would require compression.
        local tip,c = body(0)
        tip.Position = parts[12].Position+v(0,2,0)
        local endLink = Instance.new("RopeConstraint",workspace)
        endLink.Attachment0,endLink.Attachment1,endLink.Length = prev,c,2
        step()
        near(tip.AssemblyLinearVelocity,v(0,-1,0),"released tip")
        near(endLink:GetDebugAppliedForce(1),Vector3.zero,"no compression")
        assert(endLink.CurrentDistance<2,"rope stayed taut")
        for i,q in parts do
            near(q.AssemblyLinearVelocity,Vector3.zero,"support "..i)
            near(q.Position,p.Position-v(0,i*3,0),"position "..i)
            near(links[i]:GetDebugAppliedForce(1),v(0,480*(13-i),0),"load "..i)
        end
    "#)
}

#[test]
fn positive_subnanostud_rods_retain_length_and_slack_ropes_stay_slack() {
    run(r#"
        p.Anchored=true
        local length=2^-35
        local q,b=body(length)
        local rod=Instance.new("RodConstraint",q)
        rod.Length=length
        rod.Attachment0,rod.Attachment1=a,b
        local r,c=body(length*1.5)
        local rope=Instance.new("RopeConstraint",r)
        rope.Length=length
        rope.Attachment0,rope.Attachment1=b,c
        local before=q.Position.X
        step()
        assert(math.abs(q.Position.X-length)<length*.01,
            string.format("rod length=%g before=%g after=%g rope=%g",rod.Length,before,q.Position.X,r.Position.X))
        assert(math.abs(r.Position.X-length*1.5)<length*.01,"slack rope extended")
    "#)
}

#[test]
fn short_distance_links_transmit_load_without_becoming_pins() {
    run(r#"
        p.Anchored=true
        for _,class in {"RodConstraint","RopeConstraint","SpringConstraint"} do
            local last,parts=a,{}
            local length=2^-21
            for i=1,16 do
                local q,b=body(i*length)
                local j=Instance.new(class,q)
                if class=="SpringConstraint" then
                    j.MaxLength,j.MinLength=length,0
                    j.LimitsEnabled,j.Stiffness,j.Damping=true,0,0
                else
                    j.Length=length
                end
                j.Attachment0,j.Attachment1=last,b
                q.AssemblyLinearVelocity=v(1,0,0)
                parts[i],last=q,b
            end
            step()
            for i,q in parts do
                near(q.AssemblyLinearVelocity,Vector3.zero,class.." velocity "..i)
                assert(math.abs(q.Position.X-i*length)<length*.05,class.." position "..i..": "..q.Position.X)
                q:Destroy()
            end
        end
    "#)
}

#[test]
fn tiny_gap_uses_separation_not_attachment_orientation() {
    run(r#"
        p.Anchored=true
        local q,b=body(-5e-11)
        local rod=Instance.new("RodConstraint",q)
        rod.Attachment0,rod.Attachment1=a,b
        rod.Length=3
        local r,c=body(5e-11)
        local rope=Instance.new("RopeConstraint",r)
        rope.Attachment0,rope.Attachment1=a,c
        rope.Length,rope.WinchTarget=5,3
        rope.WinchSpeed,rope.WinchForce,rope.WinchResponsiveness=10,48,50
        rope.WinchEnabled=true
        step()
        near(q.Position-p.Position,v(-3,0,0),"rod direction")
        near(r.AssemblyLinearVelocity,v(.1,0,0),"winch direction")
    "#)
}

#[test]
fn coincident_distance_chains_resolve_all_links_together() {
    run(r#"
        p.Anchored=true
        for _,class in {"RodConstraint","SpringConstraint","Mixed"} do
            local last,parts=a,{}
            for i=1,12 do
                local q,b=body(0)
                local kind=if class~="Mixed" then class
                    elseif i%2==0 then "BallSocketConstraint" else "RodConstraint"
                local j=Instance.new(kind,q)
                if kind=="SpringConstraint" then
                    j.MaxLength,j.MinLength=4,2
                    j.LimitsEnabled,j.Stiffness,j.Damping=true,0,0
                elseif kind=="RodConstraint" then
                    j.Length=2
                end
                j.Attachment0,j.Attachment1=last,b
                parts[i],last=q,b
            end
            step()
            for i,q in parts do
                local n=if class=="Mixed" then math.ceil(i/2) else i
                local axis=if class=="SpringConstraint" then Vector3.yAxis else Vector3.xAxis
                near(q.Position-p.Position,axis*(n*2),class.." link "..i)
                near(q.AssemblyLinearVelocity,Vector3.zero)
                q:Destroy()
            end
        end
    "#)
}

#[test]
fn compressed_chain_expands_without_flipping_links() {
    run(r#"
        p.Anchored=true
        for _,class in {"SpringConstraint","RodConstraint","Mixed"} do
            local last,parts=a,{}
            for i=1,10 do
                local link=if class=="Mixed" then math.ceil(i/2) else i
                local q,b=body(link*5e-11)
                local kind=if class~="Mixed" then class
                    elseif i%2==0 then "BallSocketConstraint" else "RodConstraint"
                local j=Instance.new(kind,q)
                if kind=="SpringConstraint" then
                    j.MaxLength,j.MinLength=4,2
                    j.LimitsEnabled,j.Stiffness,j.Damping=true,0,0
                elseif kind=="RodConstraint" then
                    j.Length=2
                end
                if i%2==0 then
                    j.Attachment0,j.Attachment1=b,last
                else
                    j.Attachment0,j.Attachment1=last,b
                end
                parts[i],last=q,b
            end
            step()
            for i,q in parts do
                local link=if class=="Mixed" then math.ceil(i/2) else i
                near(q.Position-p.Position,v(link*2,0,0),class.." link "..i)
                near(q.AssemblyLinearVelocity,Vector3.zero)
                q:Destroy()
            end
        end
    "#)
}

#[test]
fn spring_stops_carry_long_chains_in_compression_and_tension() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        for _,sign in {-1,1} do
            local previous,parts,links = a,{},{}
            for i=1,10 do
                local q,b = body(0)
                q.Position = p.Position+v(0,sign*3*i,0)
                local j = Instance.new("SpringConstraint",workspace)
                j.Attachment0,j.Attachment1 = previous,b
                j.LimitsEnabled,j.FreeLength,j.Stiffness,j.Damping = true,3,0,0
                j.MinLength = if sign>0 or i%3==0 then 3 else 1
                j.MaxLength = if sign<0 or i%3==0 then 3 else 5
                previous,parts[i],links[i] = b,q,j
            end
            step()
            for i,q in parts do
                near(q.AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
                near(q.Position,p.Position+v(0,sign*3*i,0),"stop "..i)
                near(links[i]:GetDebugAppliedForce(1),v(0,480*(11-i),0),"support "..i)
            end
            links[8].LimitsEnabled=false
            step()
            near(parts[7].AssemblyLinearVelocity,Vector3.zero,"supported span")
            near(parts[10].AssemblyLinearVelocity,v(0,-1,0),"released span")
            for i,q in parts do links[i]:Destroy() q:Destroy() end
        end
    "#)
}

#[test]
fn linked_rod_cones_transmit_axial_load_through_a_heavy_chain() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local parts, links, points = {}, {}, {[0]=a}
        for i=1,12 do
            local q,b = body(0)
            q.Position = p.Position - v(0,3*i,0)
            if i == 12 then q.CustomPhysicalProperties = PhysicalProperties.new(30,0,0) end
            parts[i],points[i] = q,b
        end
        for _,i in {7,2,5,8,12,1,3,10,9,4,11,6} do
            local link = Instance.new("RodConstraint",workspace)
            link.Length = 3
            link.LimitsEnabled = true
            link.LimitAngle0,link.LimitAngle1 = 100,100
            link.Attachment0,link.Attachment1 = points[i-1],points[i]
            if i%2 == 0 then link.Attachment0,link.Attachment1 = points[i],points[i-1] end
            links[i] = link
        end
        step()
        local weight = 0
        for i=12,1,-1 do
            weight += 60*parts[i].AssemblyMass
            near(parts[i].AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
            near(parts[i].Position,p.Position-v(0,3*i,0),"position "..i)
            near(links[i]:GetDebugAppliedForce(i%2),v(0,weight,0),"load "..i)
        end
    "#)
}

#[test]
fn linked_rod_cone_supports_a_hanging_load_without_transverse_drift() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local mid,b = body(3)
        local bob,c = body(3)
        bob.Position -= v(0,3,0)
        local arm = Instance.new("RodConstraint",workspace)
        arm.Length = 3
        arm.Attachment0,arm.Attachment1 = a,b
        arm.LimitsEnabled = true
        arm.LimitAngle0,arm.LimitAngle1 = 0,180
        local rope = Instance.new("RopeConstraint",workspace)
        rope.Length = 3
        rope.Attachment0,rope.Attachment1 = b,c
        step()
        near(mid.AssemblyLinearVelocity,Vector3.zero,"arm velocity")
        near(bob.AssemblyLinearVelocity,Vector3.zero,"load velocity")
        near(mid.Position,p.Position+v(3,0,0),"arm pose")
        near(arm:GetDebugAppliedForce(1),v(0,960,0),"support")
    "#)
}

#[test]
fn long_distance_chains_support_unequal_weights_in_any_link_order() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local parts, points = {},{[0]=a}
        for i=1,12 do
            local q,b = body(0)
            q.CustomPhysicalProperties = PhysicalProperties.new(if i==12 then 30 else i%3+1,0,0)
            parts[i],points[i] = q,b
        end
        for _,order in {{1,2,3,4,5,6,7,8,9,10,11,12},{7,2,5,8,12,1,3,10,9,4,11,6}} do
            local links = {}
            for _,i in order do
                parts[i].Position = p.Position - v(0,3*i,0)
                local j = Instance.new(if i%3==0 then "RodConstraint" else "RopeConstraint",workspace)
                j.Length = 3
                j.Attachment0,j.Attachment1 = points[i-1],points[i]
                if i%2==0 then j.Attachment0,j.Attachment1 = points[i],points[i-1] end
                links[i] = j
            end
            step()
            local weight = 0
            for i=12,1,-1 do
                weight += 60*parts[i].AssemblyMass
                near(parts[i].AssemblyLinearVelocity,Vector3.zero,"velocity "..i)
                near(parts[i].Position,p.Position-v(0,3*i,0),"position "..i)
                near(links[i]:GetDebugAppliedForce(i%2),v(0,weight,0),"load "..i)
            end
            links[10].Length = 5
            step()
            near(links[10]:GetDebugAppliedForce(0),Vector3.zero,"slack tension")
            near(parts[9].AssemblyLinearVelocity,Vector3.zero,"upper span")
            near(parts[12].AssemblyLinearVelocity,v(0,-1,0),"released span")
            for i=1,12 do
                links[i]:Destroy()
                parts[i].AssemblyLinearVelocity = Vector3.zero
            end
        end
    "#)
}

#[test]
fn linked_distance_stops_transfer_the_full_load_to_the_anchor() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local mid,b = body(0)
        local bob,c = body(0)
        for _,cls in {"RodConstraint","RopeConstraint","BallSocketConstraint","PlaneConstraint","SpringConstraint"} do
            for _,reverse in {false,true} do
                local offset = if cls=="BallSocketConstraint" or cls=="PlaneConstraint" then 0 else 4
                mid.Position = p.Position-v(0,offset,0)
                bob.Position = mid.Position-v(0,4,0)
                mid.AssemblyLinearVelocity,bob.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
                a.Axis = Vector3.yAxis
                local top = Instance.new(cls,workspace)
                top.Attachment0,top.Attachment1 = a,b
                if cls=="SpringConstraint" then
                    top.LimitsEnabled,top.MaxLength,top.Stiffness,top.Damping = true,4,0,0
                elseif offset>0 then top.Length = 4 end
                local bottom = Instance.new(if reverse then "RodConstraint" else "RopeConstraint",workspace)
                bottom.Attachment0,bottom.Attachment1 = if reverse then c else b,if reverse then b else c
                bottom.Length = 4
                step()
                near(mid.Position,p.Position-v(0,offset,0),cls.." middle position")
                near(bob.Position,mid.Position-v(0,4,0),cls.." lower position")
                near(mid.AssemblyLinearVelocity,Vector3.zero,cls.." middle velocity")
                near(bob.AssemblyLinearVelocity,Vector3.zero,cls.." lower velocity")
                near(top:GetDebugAppliedForce(1),v(0,960,0),cls.." support")
                near(bottom:GetDebugAppliedForce(if reverse then 0 else 1),v(0,480,0),cls.." lower load")
                top:Destroy()
                bottom:Destroy()
            end
        end
    "#);
}

#[test]
fn orbiting_passive_pairs_keep_relative_energy_and_fall_together() {
    run(r#"
        workspace.Gravity = 30
        local q,b = body(5)
        q.CustomPhysicalProperties = PhysicalProperties.new(3,0,0)
        for _,cls in {"RodConstraint","RopeConstraint","SpringConstraint"} do
            for _,reverse in {false,true} do
                p.Position,q.Position = v(0,50,0),v(5,50,0)
                p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = v(2,0,-9),v(2,0,3)
                local joint = Instance.new(cls,workspace)
                joint.Attachment0,joint.Attachment1 = if reverse then b else a,if reverse then a else b
                if cls=="SpringConstraint" then
                    joint.MaxForce=0
                    joint.LimitsEnabled,joint.MinLength,joint.MaxLength=true,5,5
                else
                    joint.Length = 5
                end
                local peak = 0
                for i=1,60 do
                    step()
                    local u,w = p.AssemblyLinearVelocity,q.AssemblyLinearVelocity
                    local t = i/60
                    near((u+3*w)/4,v(2,-30*t,0),"center velocity")
                    local delta = q.Position-p.Position
                    local relative = w-u
                    assert(math.abs(delta.Magnitude-5)<.0001,cls.." length")
                    assert(math.abs(relative:Dot(delta.Unit))<.001,cls.." radial motion")
                    peak = math.max(peak,math.abs(relative:Dot(relative)/144-1))
                    near(joint:GetDebugAppliedForce(0),-joint:GetDebugAppliedForce(1),"reaction")
                end
                assert(peak<.001,cls.." energy error "..peak)
                near((p.Position+3*q.Position)/4,v(5.75,35,0),"free fall")
                near((q.Position-p.Position):Cross(q.AssemblyLinearVelocity-p.AssemblyLinearVelocity),
                    v(0,-60,0),"angular momentum")
                joint:Destroy()
            end
        end
    "#);
}

#[test]
fn rope_repeated_crossings_preserve_residual_travel() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=a,b
        rope.Length=.25
        for _,e in {1,.5} do
            rope.Restitution=e
            q.Position=p.Position
            q.AssemblyLinearVelocity=v(120,0,0)
            step()
            near(q.Position,p.Position+v(e==1 and 0 or -.0625,0,0),"radial travel")
            near(q.AssemblyLinearVelocity,v(e==1 and 120 or 30,0,0),"radial speed")
        end
        -- A square inscribed in the unit sphere: two full edges and half a third.
        rope.Length,rope.Restitution=1,1
        q.Position=p.Position+v(1,0,0)
        q.AssemblyLinearVelocity=v(-150,150,0)
        step()
        near(q.Position,p.Position+v(-.5,-.5,0),"square travel")
        near(q.AssemblyLinearVelocity,v(150,-150,0),"square speed")
    "#);
}

#[test]
fn simultaneous_rope_catches_share_the_step_budget_without_skipping_initial_hits() {
    run(r#"
      for _,saturated in {false,true} do
        local cases={}
        local dt=1/60
        local w=Vector3.zAxis*6
        local incoming=v(30,-12,0)
        for i=1,60 do
            local base,a=body(0)
            base.Position=v(0,50,i*20)
            base.Anchored=true
            base.AssemblyAngularVelocity=w
            a.Position=-Vector3.xAxis*2
            local t=({.004,.012,0})[1+(i-1)%3]
            if saturated and t~=0 then t=i*.00025 end
            local arm=CFrame.Angles(0,0,w.Z*t)*a.Position
            local hit=base.Position+arm+Vector3.xAxis*5
            local q,b=body(0)
            q.Position=hit-incoming*t
            q.AssemblyLinearVelocity=incoming
            local c=Instance.new("RopeConstraint",workspace)
            c.Attachment0,c.Attachment1=a,b
            c.Length,c.Restitution=5,.5
            local outgoing=incoming-Vector3.xAxis*(1.5*(incoming-w:Cross(arm)).X)
            table.insert(cases,{q,hit+outgoing*(dt-t),outgoing,t,base,c})
        end
        workspace:StepPhysics(dt)
        for _,case in cases do
            -- The saturated scene cannot split at every distinct time,
            -- but all immediate impacts must still get full travel.
            if not saturated or case[4]==0 then
                near(case[1].Position,case[2],"shared impact at "..case[4])
                near(case[1].AssemblyLinearVelocity,case[3],"shared speed at "..case[4])
            end
            case[6]:Destroy()
            case[5]:Destroy()
            case[1]:Destroy()
        end
      end
    "#)
}

#[test]
fn rotating_stops_apply_incoming_speed_before_the_first_flight() {
    run(r#"
        local dt=1/60
        for _,gravity in {0,60} do
            workspace.Gravity=gravity
            for _,kind in {"rope","extension","compression"} do
                for _,reverse in {false,true} do
                    local sign=if kind=="compression" then -1 else 1
                    local base,a=body(0)
                    base.Anchored=true
                    a.Position=Vector3.xAxis*(-2*sign)
                    local q,b=body(5-2*sign)
                    base.AssemblyAngularVelocity=Vector3.zAxis*6
                    local tangent=base.AssemblyAngularVelocity:Cross(a.Position)
                    q.AssemblyLinearVelocity=tangent+Vector3.xAxis*(30*sign)
                    local c=Instance.new(if kind=="rope" then "RopeConstraint" else "SpringConstraint",workspace)
                    c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                    if kind=="rope" then
                        c.Length,c.Restitution=5,.5
                    else
                        c.Stiffness,c.Damping,c.LimitsEnabled=0,0,true
                        c.MaxLength=if sign==1 then 5 else 10
                        c.MinLength=if sign==1 then 1 else 5
                    end
                    local start=q.Position
                    local after=tangent-Vector3.xAxis*(if kind=="rope" then 15 else 0)
                    local drop=Vector3.yAxis*(gravity*dt)
                    workspace:StepPhysics(dt,{q})
                    near(q.Position,start+(after-drop*.5)*dt,kind.." travel")
                    near(q.AssemblyLinearVelocity,after-drop,kind.." release")
                    c:Destroy()
                    base:Destroy()
                    q:Destroy()
                end
            end
        end
    "#)
}

#[test]
fn rotating_rope_rebounds_twice_before_frame_end() {
    run(r#"
        local dt=1/60
        for _,reverse in {false,true} do
            local base,a=body(0)
            local tip,b=body(0)
            base.Anchored=true
            a.Position=Vector3.yAxis*2
            tip.Position=a.WorldPosition
            local w=Vector3.zAxis*6
            base.AssemblyAngularVelocity=w
            local v0=Vector3.xAxis*500
            tip.AssemblyLinearVelocity=v0
            local rope=Instance.new("RopeConstraint",workspace)
            rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
            rope.Length,rope.Restitution=1.5,.75
            local function pin(t)
                return CFrame.Angles(0,0,w.Z*t)*a.Position
            end
            local time,p,speed=0,a.Position,v0
            -- Bracket each crossing separately, then integrate the
            -- remaining slack interval from the second rebound.
            for _,window in {{.002,.004},{.009,.012}} do
                local lo,hi=unpack(window)
                local function offset(t) return p+speed*(t-time)-pin(t) end
                assert(offset(lo).Magnitude<rope.Length and offset(hi).Magnitude>rope.Length)
                for _=1,26 do
                    local mid=(lo+hi)/2
                    if offset(mid).Magnitude<rope.Length then lo=mid else hi=mid end
                end
                local n=offset(hi).Unit
                p+=speed*(hi-time)
                speed-=n*((1+rope.Restitution)*(speed-w:Cross(pin(hi))):Dot(n))
                time=hi
            end
            p+=speed*(dt-time)
            assert((p-pin(dt)).Magnitude<rope.Length)
            workspace:StepPhysics(dt,{tip})
            near(tip.Position,base.Position+p,"second rebound travel")
            near(tip.AssemblyLinearVelocity,speed,"second rebound speed")
            rope:Destroy()
            tip:Destroy()
            base:Destroy()
        end
    "#)
}

#[test]
fn orbiting_spring_reaches_both_stops_in_one_frame() {
    run(r#"
        for _,reverse in {false,true} do
            local base,a=body(0)
            local q,b=body(4)
            base.Anchored=true
            a.Position=Vector3.yAxis*2
            local w=Vector3.zAxis*300
            base.AssemblyAngularVelocity=w
            local c=Instance.new("SpringConstraint",workspace)
            c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
            c.Stiffness,c.Damping,c.LimitsEnabled=0,0,true
            c.MaxLength=5.8
            local first=math.asin((c.MaxLength^2-20)/16)
            local arm=CFrame.Angles(0,0,first).UpVector*2
            local n=(Vector3.xAxis*4-arm).Unit
            local speed=n*w:Cross(arm):Dot(n)
            -- Pick a compression stop on the post-extension trajectory.
            local second=4.5
            local point=Vector3.xAxis*4+speed*((second-first)/w.Z)
            arm=CFrame.Angles(0,0,second).UpVector*2
            c.MinLength=(point-arm).Magnitude
            n=(point-arm).Unit
            speed+=n*(w:Cross(arm)-speed):Dot(n)
            workspace:StepPhysics(1/60,{q})
            near(q.AssemblyLinearVelocity,speed,"compression impulse")
            near(q.Position,base.Position+point+speed*((5-second)/w.Z),"travel after both hits")
            c:Destroy()
            base:Destroy()
            q:Destroy()
        end
    "#)
}

#[test]
fn rotating_stops_release_then_recatch_a_falling_load_from_exact_contact() {
    run(r#"
        workspace.Gravity=120
        local dt=1/60
        local g=v(0,-120,0)
        for _,kind in {"RopeConstraint","SpringConstraint"} do
            for _,reverse in {false,true} do
                local base,pin=body(0)
                base.Anchored=true
                local rope=kind=="RopeConstraint"
                -- On compression the pin must curve away after contact,
                -- otherwise a second impulse follows the initial catch.
                local x=if rope then 4 else 8
                local tip,b=body(x)
                pin.Position=if rope then v(0,-3,0) else v(4,3,0)
                local c=Instance.new(kind,workspace)
                c.Attachment0,c.Attachment1=if reverse then b else pin,if reverse then pin else b
                if rope then
                    c.Length,c.Restitution=5,.25
                else
                    c.Stiffness,c.Damping,c.LimitsEnabled=0,0,true
                    c.MaxLength,c.MinLength=16,5
                end
                -- Both contacts form 3-4-5 triangles. The tip returns to
                -- its original height when the pin crosses the reflected point.
                local angle=if rope then math.pi else 2*math.pi-2*math.atan(.75)
                local w=v(0,0,(angle+.2)/dt)
                local t=angle/w.Z
                local initial=-g*(t/2)
                base.AssemblyAngularVelocity=w
                tip.AssemblyLinearVelocity=initial
                local arm=v(pin.Position.X,-pin.Position.Y,0)
                local n=(v(x,0,0)-arm).Unit
                local relative=initial+g*t-w:Cross(arm)
                local kick=n*(-relative:Dot(n)*(if rope then 1.25 else 1))
                local expected=tip.Position+initial*dt+g*(.5*dt*dt)+kick*(dt-t)
                workspace:StepPhysics(dt,{tip})
                near(tip.AssemblyLinearVelocity,initial+g*dt+kick,kind.." recatch")
                near(tip.Position,expected,kind.." residual travel")
                c:Destroy()
                base:Destroy()
                tip:Destroy()
            end
        end
    "#)
}

#[test]
fn falling_load_hits_a_rotating_stop_before_the_anchor_returns() {
    run(r#"
        workspace.Gravity=120
        local g=v(0,-120,0)
        local dt=1/60
        for _,kind in {"RopeConstraint","SpringConstraint"} do
            for _,reverse in {false,true} do
                local base,pin=body(0)
                local tip,b=body(4)
                base.Anchored=true
                local sign=if kind=="RopeConstraint" then 1 else -1
                pin.Position=v(0,2*sign,0)
                local drift,w=v(2,-4,1),v(0,0,60*math.pi)
                local initial=v(6,3,-5)
                base.AssemblyLinearVelocity,base.AssemblyAngularVelocity=drift,w
                tip.AssemblyLinearVelocity=initial
                local c=Instance.new(kind,workspace)
                c.Attachment0,c.Attachment1=if reverse then b else pin,if reverse then pin else b
                -- Choose the stop from a known point on the ballistic path.
                local t=dt*.38
                local arm=CFrame.Angles(0,0,w.Z*t)*pin.Position
                local delta=v(4,0,0)+(initial-drift)*t+g*(.5*t*t)-arm
                if sign==1 then
                    c.Length,c.Restitution=delta.Magnitude,.5
                else
                    c.Stiffness,c.Damping,c.LimitsEnabled=0,0,true
                    c.MaxLength,c.MinLength=12,delta.Magnitude
                end
                local incoming=initial+g*t-drift-w:Cross(arm)
                local kick=delta.Unit*(-incoming:Dot(delta.Unit)*(if sign==1 then 1.5 else 1))
                local expected=tip.Position+initial*dt+g*(.5*dt*dt)+kick*(dt-t)
                workspace:StepPhysics(dt,{tip})
                near(tip.AssemblyLinearVelocity,initial+g*dt+kick,kind.." speed")
                near(tip.Position,expected,kind.." travel")
                c:Destroy()
                base:Destroy()
                tip:Destroy()
            end
        end
    "#)
}

#[test]
fn orbiting_spring_compresses_and_releases_between_samples() {
    for automatic in [false,true] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for _,reverse in {true,false} do
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=Vector3.new(0,50,#cases*10)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position+Vector3.xAxis*4
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                a.Position=-Vector3.yAxis*2
                local c=Instance.new("SpringConstraint",workspace)
                c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                c.Stiffness,c.Damping,c.LimitsEnabled=0,0,true
                c.MaxLength,c.MinLength=10,2.1
                table.insert(cases,{base,tip,c})
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity=Vector3.zAxis*(60*math.pi) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,c=unpack(t)
                local w=base.AssemblyAngularVelocity
                local theta=math.asin((20-c.MinLength^2)/16)
                local arm=CFrame.Angles(0,0,theta).UpVector*(-2)
                local normal=(Vector3.xAxis*4-arm).Unit
                local speed=normal*w:Cross(arm):Dot(normal)
                local endPos=base.Position+Vector3.xAxis*4+speed*(1/60-theta/w.Z)
                assert((tip.AssemblyLinearVelocity-speed).Magnitude<.001,tostring(tip.AssemblyLinearVelocity))
                assert((tip.Position-endPos).Magnitude<.0001)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn spinning_load_at_distance_stop_reacts_before_first_drift() {
    run(r#"
        p.Anchored=true
        a.Position=v(0,.25,0)
        for _,kind in {"rope","extension","compression"} do
            for _,reverse in {false,true} do
                local q,b=body(4)
                b.Position=a.Position
                local j=Instance.new(if kind=="rope" then "RopeConstraint" else "SpringConstraint",workspace)
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                local lower=kind=="compression"
                if kind=="rope" then
                    j.Length,j.Restitution=4,.5
                else
                    j.LimitsEnabled=true
                    j.MinLength,j.MaxLength=if lower then 4 else 0,if lower then 10 else 4
                    j.Stiffness,j.Damping=0,0
                end
                local w=if lower then 240 else -240
                q.AssemblyAngularVelocity=v(0,0,w)
                step()
                -- The contact normal is X at time zero, before rotation.
                local dv=(if kind=="rope" then 1.5 else 1)*.25*w/(1+1.5*.25^2)
                near(q.AssemblyLinearVelocity,v(dv,0,0),kind.." initial impulse")
                near(q.AssemblyAngularVelocity,v(0,0,w-1.5*.25*dv),kind.." initial spin")
                near(q.Position-p.Position,v(4+dv/60,0,0),kind.." full flight")
                j:Destroy()
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn spinning_spring_reaches_opposite_stop_after_frame_start_impact() {
    run(r#"
        p.Anchored=true
        local q,b=body(4)
        a.Position,b.Position=v(0,.25,0),v(0,.25,0)
        local j=Instance.new("SpringConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.MinLength,j.MaxLength=true,3.4,4
        j.Stiffness,j.Damping=0,0
        for _,limit in {3.4,2.9} do
            j.MinLength=limit
            local duration=1/60
            local scale=if limit>3 then 1 else 1.25
            q.CFrame=CFrame.new(p.Position+v(4,0,0))
            q.AssemblyLinearVelocity=Vector3.zero
            q.AssemblyAngularVelocity=v(0,0,-210*scale)
            workspace:StepPhysics(duration)
            -- Before scaling, the initial stop sets the center speed to -48 and spin to -192.
            local function arm(t)
                return v(.25*math.sin(192*t),.25*math.cos(192*t),0)
            end
            local function delta(t)
                return v(4-48*t,-.25,0)+arm(t)
            end
            local lo,hi=0,duration*scale
            for i=1,30 do
                local t=(lo+hi)/2
                if delta(t).Magnitude>j.MinLength then lo=t else hi=t end
            end
            local normal=delta(hi).Unit
            local lever=arm(hi):Cross(normal).Z
            local dv=(48*normal.X+192*lever)/(1+1.5*lever^2)
            local velocity=v(-48,0,0)+normal*dv
            local spin=-192+1.5*lever*dv
            local remaining=duration*scale-hi
            local pos=v(4-48*duration*scale,0,0)+normal*dv*remaining
            local r=CFrame.Angles(0,0,spin*remaining)*arm(hi)
            local d=pos+r-a.Position
            if d.Magnitude<j.MinLength then
                -- Continued compression applies another reaction at the
                -- rotated arm when the end pose is projected to the stop.
                local n=d.Unit
                pos+=n*(j.MinLength-d.Magnitude)
                local k=r:Cross(n).Z
                local correction=math.max(0,-(velocity:Dot(n)+spin*k)/(1+1.5*k*k))
                velocity+=n*correction
                spin+=1.5*k*correction
            end
            near(q.AssemblyLinearVelocity,velocity*scale,"compression impulse")
            near(q.AssemblyAngularVelocity,v(0,0,spin*scale),"compression spin")
            near(q.Position-p.Position,pos,"residual travel")
        end
    "#);
}

#[test]
fn spinning_spring_rechecks_compression_after_extension_changes_spin() {
    run(r#"
        p.Anchored=true
        local q,b=body(4)
        b.Position=v(-.25,0,0)
        local j=Instance.new("SpringConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.LimitsEnabled,j.MinLength,j.MaxLength=true,3.65,4.24
        j.Stiffness,j.Damping=0,0
        q.AssemblyAngularVelocity=v(0,0,120*math.pi)
        step()
        -- Independent two-impact solution. Compute the second crossing
        -- from the first impulse's new center velocity AND angular speed.
        local pos,vel,theta,w,left=v(4,0,0),Vector3.zero,0,120*math.pi,1/60
        local function arm(t)
            local angle=theta+t*w
            return v(-.25*math.cos(angle),-.25*math.sin(angle),0)
        end
        local function impact(t)
            local r=arm(t)
            pos,theta,left=pos+vel*t,theta+w*t,left-t
            local n=(pos+r).Unit
            local lever=r:Cross(n).Z
            local dv=-(vel:Dot(n)+w*lever)/(1+1.5*lever^2)
            vel,w=vel+n*dv,w+1.5*lever*dv
        end
        impact(math.acos((16.0625-j.MaxLength^2)/2)/w)
        local lo,hi=0,left
        for i=1,30 do
            local t=(lo+hi)/2
            if (pos+vel*t+arm(t)).Magnitude>j.MinLength then lo=t else hi=t end
        end
        impact(hi)
        near(q.AssemblyLinearVelocity,vel,"second impulse")
        near(q.AssemblyAngularVelocity,v(0,0,w),"second spin")
        near(q.Position-p.Position,pos+vel*left,"post-compression flight")
    "#);
}

#[test]
fn counter_rotating_attachments_share_distance_stop_impulses() {
    run(r#"
        for _,fixed in {false,true} do
            for _,kind in {"rope","extension","compression"} do
                for _,reverse in {false,true} do
                    local left,l=body(0)
                    local right,r=body(4)
                    left.Anchored=fixed
                    local sign=if kind=="compression" then -1 else 1
                    l.Position,r.Position=v(.25*sign,0,0),v(-.25*sign,0,0)
                    local j=Instance.new(if kind=="rope" then "RopeConstraint" else "SpringConstraint",workspace)
                    j.Attachment0,j.Attachment1=if reverse then r else l,if reverse then l else r
                    local limit=4+.48*sign
                    if kind=="rope" then
                        j.Length,j.Restitution=limit,.5
                    else
                        j.LimitsEnabled=true
                        j.MinLength,j.MaxLength=if sign<0 then limit else 0,if sign>0 then limit else 10
                        j.Stiffness,j.Damping=0,0
                    end
                    local w=120*math.pi
                    left.AssemblyAngularVelocity,right.AssemblyAngularVelocity=v(0,0,w),v(0,0,-w)
                    step()
                    -- Opposite spins cancel vertical separation. Both arms
                    -- have the same height at impact, even for a fixed pin.
                    local theta=math.acos(-.96)
                    local y=.25*sign*math.sin(theta)
                    local response=(if fixed then 1 else 2)*(1+1.5*y*y)
                    local dv=-(if kind=="rope" then 1.5 else 1)*2*w*y/response
                    near(right.AssemblyLinearVelocity,v(dv,0,0),kind.." impulse")
                    near(right.AssemblyAngularVelocity,v(0,0,-w-1.5*y*dv),kind.." spin")
                    near(right.Position,v(4+dv*(1/60-theta/w),50,0),kind.." travel")
                    if not fixed then
                        near(left.AssemblyLinearVelocity,-right.AssemblyLinearVelocity,"momentum")
                        near(left.AssemblyAngularVelocity,-right.AssemblyAngularVelocity,"spin")
                    end
                    j:Destroy()
                    left:Destroy()
                    right:Destroy()
                end
            end
        end
    "#);
}

#[test]
fn spinning_load_hits_distance_stops_between_slack_samples() {
    run(r#"
        p.Anchored=true
        for _,kind in {"rope","extension","compression"} do
            for _,reverse in {false,true} do
                local q,b=body(4)
                local sign=if kind=="compression" then 1 else -1
                b.Position=v(sign*.25,0,0)
                local j=Instance.new(if kind=="rope" then "RopeConstraint" else "SpringConstraint",workspace)
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                local limit=if sign>0 then 3.76 else 4.24
                if kind=="rope" then
                    j.Length,j.Restitution=limit,.5
                else
                    j.LimitsEnabled=true
                    j.MinLength,j.MaxLength=if sign>0 then limit else 0,if sign<0 then limit else 10
                    j.Stiffness,j.Damping=0,0
                end
                local w=120*math.pi
                q.AssemblyAngularVelocity=v(0,0,w)
                step()
                -- Both sampled poses are slack. At the first crossing,
                -- I/m = 2/3 for a uniform two-stud cube.
                local theta=math.acos((limit^2-16-.25^2)/(2*sign))
                local arm=CFrame.Angles(0,0,theta).RightVector*(sign*.25)
                local n=(v(4,0,0)+arm).Unit
                local lever=arm:Cross(n).Z
                local change=-(if kind=="rope" then 1.5 else 1)*w*lever/(1+1.5*lever^2)
                near(q.AssemblyLinearVelocity,n*change,kind.." impulse")
                near(q.AssemblyAngularVelocity,v(0,0,w+1.5*lever*change),kind.." spin")
                near(q.Position-p.Position,v(4,0,0)+n*change*(1/60-theta/w),kind.." drift")
                j:Destroy()
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn driven_spring_catches_both_stops_during_a_full_anchor_turn() {
    for automatic in [true, false] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for _,sign in {-1,1} do
                for _,reverse in {false,true} do
                    local base=Instance.new("Part",workspace)
                    base.Anchored,base.CanCollide=true,false
                    base.Position=Vector3.new(0,50,#cases*10)
                    local tip=Instance.new("Part",workspace)
                    tip.CanCollide=false
                    tip.Position=base.Position+Vector3.xAxis*(4+sign*.25)
                    local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    a.Position=Vector3.xAxis*(sign*.25)
                    local c=Instance.new("SpringConstraint",workspace)
                    c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                    c.LimitsEnabled,c.MinLength,c.MaxLength=true,3.51,4.49
                    c.FreeLength,c.Stiffness,c.Damping,c.MaxForce=4,1000,10,tip.AssemblyMass*6
                    table.insert(cases,{base,tip,c,sign})
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity=Vector3.zAxis*(120*math.pi) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,c,sign=unpack(t)
                local radius=sign*.25
                local x=4+radius
                local stop=if sign>0 then c.MaxLength else c.MinLength
                local theta=math.acos((x*x+radius*radius-stop*stop)/(2*x*radius))
                local arm=CFrame.Angles(0,0,theta).RightVector*radius
                local normal=(Vector3.xAxis*x-arm).Unit
                local w=base.AssemblyAngularVelocity
                local remaining=1/60-theta/w.Z
                -- At contact the radial speeds match. The spring then
                -- pulls away from the stop at its force cap.
                local v=normal*(w:Cross(arm):Dot(normal)-sign*6*remaining)
                assert((tip.AssemblyLinearVelocity-v).Magnitude<.002,tostring(tip.AssemblyLinearVelocity).." vs "..tostring(v))
                assert((tip.Position-base.Position-Vector3.xAxis*x-v*remaining).Magnitude<.0001)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn winched_rope_catches_a_full_anchor_turn_from_rest() {
    for automatic in [true, false] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for _,reverse in {false,true} do
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=Vector3.new(0,50,#cases*10)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position+Vector3.xAxis*4.25
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                a.Position=Vector3.xAxis*.25
                local c=Instance.new("RopeConstraint",workspace)
                c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                c.Length,c.Restitution=4.49,.5
                c.WinchTarget,c.WinchEnabled,c.WinchForce=4,true,tip.AssemblyMass*.06
                table.insert(cases,{base,tip,c})
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity=Vector3.zAxis*(120*math.pi) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,c=unpack(t)
                -- At t=0 the motor is at target and the pin moves tangentially.
                -- Both frame endpoints are slack; only the interior crosses.
                local start=Vector3.xAxis*4.25
                local theta=math.acos((4.25^2+.25^2-c.Length^2)/(2*4.25*.25))
                local arm=CFrame.Angles(0,0,theta).RightVector*.25
                local normal=(start-arm).Unit
                local w=base.AssemblyAngularVelocity
                local remaining=1/60-theta/w.Z
                local v=normal*(1.5*w:Cross(arm):Dot(normal)+.06*remaining)
                assert((tip.AssemblyLinearVelocity-v).Magnitude<.002,tostring(tip.AssemblyLinearVelocity))
                assert((tip.Position-base.Position-start-v*remaining).Magnitude<.0001)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn rotating_pin_catches_then_releases_a_slack_rope_within_one_sample() {
    for automatic in [true,false] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            for _,reverse in {false,true} do
                local base=Instance.new("Part",workspace)
                base.Anchored,base.CanCollide=true,false
                base.Position=Vector3.new(0,50,#cases*10)
                local tip=Instance.new("Part",workspace)
                tip.CanCollide=false
                tip.Position=base.Position+Vector3.xAxis*4
                local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                a.Position=Vector3.yAxis*2
                local c=Instance.new("RopeConstraint",workspace)
                c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                c.Length,c.Restitution=5.9,.5
                table.insert(cases,{base,tip,c})
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,5,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity=Vector3.zAxis*(60*math.pi) end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            for _,t in cases do
                local base,tip,c=unpack(t)
                -- Both endpoints are slack. At angle theta the squared
                -- separation is 20+16*sin(theta), peaking at 36.
                local theta=math.asin((c.Length^2-20)/16)
                local arm=CFrame.Angles(0,0,theta).UpVector*2
                local normal=(Vector3.xAxis*4-arm).Unit
                local w=base.AssemblyAngularVelocity
                local v=normal*(1.5*w:Cross(arm):Dot(normal))
                assert((tip.AssemblyLinearVelocity-v).Magnitude<.001,tostring(tip.AssemblyLinearVelocity))
                local expected=base.Position+Vector3.xAxis*4+v*(1/60-theta/w.Z)
                assert((tip.Position-expected).Magnitude<.0001)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn orbiting_anchor_engages_distance_stops_in_the_first_frame() {
  for kind in ["RopeConstraint","SpringConstraint","RodConstraint"] {
    for automatic in [true,false] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.globals().set("kind",kind).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            cases={}
            do
                for _,reverse in {false,true} do
                    local base=Instance.new("Part",workspace)
                    base.Anchored,base.CanCollide=true,false
                    base.Position=Vector3.new(0,50,#cases*10)
                    local tip=Instance.new("Part",workspace)
                    tip.CanCollide=false
                    local a,b=Instance.new("Attachment",base),Instance.new("Attachment",tip)
                    a.Position=Vector3.yAxis*2
                    b.Axis=-Vector3.xAxis
                    local rod=kind=="RodConstraint"
                    tip.Position=a.WorldPosition+Vector3.xAxis*(if rod then 5 else 4.9)
                    local c=Instance.new(kind,workspace)
                    c.Attachment0,c.Attachment1=if reverse then b else a,if reverse then a else b
                    if rod then
                        c.Length,c.LimitsEnabled,c.LimitAngle0,c.LimitAngle1=5,true,45,45
                    elseif kind=="SpringConstraint" then
                        c.Stiffness,c.Damping,c.LimitsEnabled,c.MaxLength=0,0,true,5
                    else
                        c.Length,c.Restitution=5,0
                    end
                    table.insert(cases,{base,tip,kind})
                end
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
        lua.load("for _,t in cases do t[1].AssemblyAngularVelocity=Vector3.zAxis*6 end").exec().unwrap();
        if automatic {
            tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        } else {
            lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
        }
        lua.load(r#"
            local arm=CFrame.Angles(0,0,.1).UpVector*2
            for _,t in cases do
                local base,tip,kind=unpack(t)
                local r=tip.Position-base.Position-arm
                if kind~="RodConstraint" then
                    -- The pin slows along X after contact. An upper stop
                    -- cannot push the load back out to five studs like a rod.
                    local start=Vector3.xAxis*4.9+Vector3.yAxis*2
                    local lo,hi=0,.1
                    for _=1,24 do
                        local mid=(lo+hi)/2
                        local d=start-CFrame.Angles(0,0,mid).UpVector*2
                        if d.Magnitude<5 then lo=mid else hi=mid end
                    end
                    local hit=CFrame.Angles(0,0,hi).UpVector*2
                    local n=(start-hit).Unit
                    local v=n*base.AssemblyAngularVelocity:Cross(hit):Dot(n)
                    assert((tip.AssemblyLinearVelocity-v).Magnitude<1e-4)
                    assert((tip.Position-base.Position-start-v*((.1-hi)/6)).Magnitude<1e-4)
                    assert(r.Magnitude<5)
                    continue
                end
                local relative=tip.AssemblyLinearVelocity-base.AssemblyAngularVelocity:Cross(arm)
                assert(math.abs(r.Magnitude-5)<1e-4,kind.." length "..r.Magnitude)
                assert(math.abs(relative:Dot(r.Unit))<1e-4,kind.." rate "..relative:Dot(r.Unit))
            end
        "#).exec().unwrap();
    }
  }
}

#[test]
fn translating_rope_catches_a_sleeping_load_inside_one_step() {
    for reverse in [false, true] {
        for automatic in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("reverse", reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                base = Instance.new("Part", workspace)
                base.Anchored, base.CanCollide = true, false
                base.Position = Vector3.new(0,50,0)
                body = Instance.new("Part", workspace)
                body.CanCollide = false
                body.Position = base.Position + Vector3.xAxis * 4.75
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",body)
                local rope = Instance.new("RopeConstraint",workspace)
                rope.Attachment0,rope.Attachment1 = if reverse then b else a,if reverse then a else b
                rope.Length,rope.Restitution = 5,.5
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            lua.load("base.AssemblyLinearVelocity = -Vector3.xAxis * 30").exec().unwrap();
            if automatic {
                tests::pump_frames(&lua,&ctx,&sched,2,1./240.);
                lua.load("assert(body.AssemblyLinearVelocity == Vector3.zero)").exec().unwrap();
                tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
            } else {
                lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
            }
            lua.load(r#"
                -- Taut after 1/120 s, then -45 studs/s for 1/120 s.
                assert(math.abs(body.AssemblyLinearVelocity.X + 45) < .001, body.AssemblyLinearVelocity.X)
                assert(math.abs(body.Position.X - 4.375) < .001, body.Position.X)
                assert(base.Position.X == 0)
            "#).exec().unwrap();
        }
    }
}

#[test]
fn stationary_spinning_pin_preserves_rope_impact_and_residual_travel() {
    run(r#"
        p.Anchored=true
        a.Position=v(2,0,0)
        local q,b=body(0)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Length,rope.Restitution=5,.5
        for _,reverse in {false,true} do
            rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
            for _,spin in {0,12} do
                p.AssemblyAngularVelocity=v(spin,0,0)
                q.Position=v(6.75,49.875,0)
                q.AssemblyLinearVelocity=v(120,60,0)
                workspace:StepPhysics(1/240)
                near(q.AssemblyLinearVelocity,v(-60,60,0),"impact spin="..spin)
                near(q.Position,v(6.875,50.125,0),"remaining flight spin="..spin)
            end
        end
    "#);
}

#[test]
fn rope_rebound_uses_the_impact_normal_and_remaining_step() {
    run(r#"
        p.Anchored=true
        local q,b=body(4.75)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=b,a
        rope.Length,rope.Restitution=5,.5
        q.Position=v(4.75,49.875,0)
        q.AssemblyLinearVelocity=v(120,60,0)
        workspace:StepPhysics(1/240)
        near(q.AssemblyLinearVelocity,v(-60,60,0),"impact")
        near(q.Position,v(4.875,50.125,0),"remaining flight")
    "#);
    run(r#"
        local q,b=body(4.75)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=a,b
        rope.Length,rope.Restitution=5,.5
        p.AssemblyLinearVelocity=v(-48,0,0)
        q.AssemblyLinearVelocity=v(72,0,0)
        workspace:StepPhysics(1/240)
        near(p.AssemblyLinearVelocity,v(42,0,0))
        near(q.AssemblyLinearVelocity,v(-18,0,0))
        near(p.Position,v(-.0125,50,0))
        near(q.Position,v(4.8625,50,0))
    "#);
}

#[test]
fn passive_rope_keeps_impact_restitution_and_releases_inward_motion() {
    run(r#"
        p.Anchored = true
        local q,b = body(5)
        local rope = Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1 = a,b
        rope.Length,rope.Restitution = 5,.5
        q.AssemblyLinearVelocity = v(6,0,0)
        step()
        near(q.AssemblyLinearVelocity,v(-3,0,0),"rebound")
        step()
        near(q.Position,p.Position+v(4.9,0,0),"slack")
        near(rope:GetDebugAppliedForce(1),Vector3.zero,"no slack tension")
    "#);
}

#[test]
fn pendulum_collision_refinement_preserves_distant_gravity_steps() {
    run(r#"
        workspace.Gravity=72
        p.Anchored=true
        for _,hz in {60,24,15} do
            local bob,b=body(4)
            local ball=body(0)
            for _,part in {bob,ball} do
                part.Shape=Enum.PartType.Ball
                part.Size=Vector3.one*.3
                part.CanCollide=true
            end
            local j=Instance.new("RodConstraint",workspace)
            j.Attachment0,j.Attachment1=a,b
            j.Length=4
            bob.AssemblyLinearVelocity=v(0,0,360)
            ball.Position=p.Position+v(4*math.cos(.75),-1,4*math.sin(.75))
            ball.AssemblyLinearVelocity=v(0,120,0)
            local distant=body(100)
            distant.CanCollide=true
            workspace:StepPhysics(1/hz)
            local steps=math.ceil(60/hz)
            local drop=72*(steps+1)/(2*steps*hz*hz)
            near(distant.Position,v(100,50-drop,0),"distant gravity "..hz)
            near(distant.AssemblyLinearVelocity,v(0,-72/hz,0),"distant speed")
            assert(ball.AssemblyLinearVelocity.Z>1,"missed pendulum contact")
            j:Destroy()
            bob:Destroy()
            ball:Destroy()
            distant:Destroy()
        end
    "#)
}

#[test]
fn fast_orbit_empty_interior_does_not_substep_unrelated_fall() {
    run(r#"
        workspace.Gravity=72
        p.Anchored,p.CanCollide=true,true
        local q,b=body(4)
        q.Size=v(.3,.3,.3)
        q.CanCollide=true
        local j=Instance.new("RodConstraint",workspace)
        j.Length=4
        j.Attachment0,j.Attachment1=a,b
        local falling=body(100)
        q.AssemblyLinearVelocity=v(0,0,360)
        step()
        near(falling.Position,v(100,50-72/3600,0),"unrelated integration")
        near(falling.AssemblyLinearVelocity,v(0,-1.2,0))
    "#);
}

#[test]
fn fast_orbit_reports_arc_triggers_but_not_chord_triggers() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        hits={}
        for i,solid in {false,true} do
            local center=Vector3.new(0,40*i,0)
            local function part(name,offset)
                local p=Instance.new("Part",workspace)
                p.Name=name
                p.Size=Vector3.one*.25
                p.Anchored=true
                p.CanCollide=false
                p.Position=center+offset
                return p
            end
            local pivot=part("pivot",Vector3.zero)
            local bob=part("bob",Vector3.xAxis*4)
            bob.Anchored=false
            bob.CanCollide=solid
            local mid=Vector3.new(math.cos(.75),0,math.sin(.75))*4
            part("arc",mid)
            part("chord",mid*math.cos(.75))
            local j=Instance.new("RodConstraint",workspace)
            j.Length=4
            j.Attachment0=Instance.new("Attachment",pivot)
            j.Attachment1=Instance.new("Attachment",bob)
            hits[i]={}
            bob.Touched:Connect(function(p) table.insert(hits[i],"+"..p.Name) end)
            bob.TouchEnded:Connect(function(p) table.insert(hits[i],"-"..p.Name) end)
            bob.AssemblyLinearVelocity=Vector3.zAxis*360
            workspace:StepPhysics(1/60,{bob})
            bob.AssemblyLinearVelocity=Vector3.zero
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load(r#"
        for i,list in hits do
            assert(table.concat(list,",")=="+arc,-arc",i..": "..table.concat(list,","))
        end
    "#).exec().unwrap();
}

#[test]
fn fast_orbit_transfers_momentum_to_crossing_ball() {
    run(r#"
        for _,fixed in {true,false} do
            p.Anchored=fixed
            p.Position=v(0,50,0)
            p.Size=v(.3,.3,.3)
            p.Shape=Enum.PartType.Ball
            local q,b=body(4)
            local ball=body(0)
            for _,part in {q,ball} do
                part.Size=p.Size
                part.Shape=Enum.PartType.Ball
                part.CanCollide=true
            end
            local radius=if fixed then 4 else 2
            local center=p.Position+v(4-radius,0,0)
            ball.Position=center+v(radius*math.cos(.75),-1,radius*math.sin(.75))
            ball.AssemblyLinearVelocity=v(0,120,0)
            local j=Instance.new("RodConstraint",workspace)
            j.Length=4
            j.Attachment0,j.Attachment1=a,b
            q.AssemblyLinearVelocity=v(0,0,radius*90)
            if not fixed then p.AssemblyLinearVelocity=-q.AssemblyLinearVelocity end
            step()
            assert(ball.AssemblyLinearVelocity.Z>1,"missed crossing ball, fixed="..tostring(fixed))
            assert(math.abs((q.Position-p.Position).Magnitude-4)<.001,"rod length")
            if not fixed then
                near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity+ball.AssemblyLinearVelocity,v(0,120,0))
            end
            j:Destroy()
            ball:Destroy()
            q:Destroy()
        end
    "#);
}

#[test]
fn slack_rope_checks_the_arc_and_not_the_unconstrained_path() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Shape=Enum.PartType.Ball
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local post=body(0)
        post.Anchored=true
        post.Size=v(.25,4,.25)
        post.CanCollide=true
        local j=Instance.new("RopeConstraint",workspace)
        j.Length,j.Restitution=4,0
        j.Attachment0,j.Attachment1=a,b
        -- After 1/240 s the rope goes taut at (4,0), then swings 1.5 radians.
        q.Position=p.Position+v(3,0,-2)
        q.AssemblyLinearVelocity=v(240,0,480)
        post.Position=p.Position+v(4*math.cos(.75),0,4*math.sin(.75))
        step()
        local d=q.Position-p.Position
        assert(math.atan2(d.Z,d.X)<.75,"missed post on arc: "..tostring(d))
        -- An obstacle just beyond the limit cannot be hit by a radial launch.
        q.Position=p.Position+v(3,0,0)
        q.AssemblyLinearVelocity=v(240,0,0)
        post.Position=p.Position+v(4.32,0,0)
        step()
        near(q.Position-p.Position,v(4,0,0),"false impact past rope")
        near(q.AssemblyLinearVelocity,Vector3.zero)
    "#);
}

#[test]
fn falling_orbit_hits_a_stationary_obstacle_below_the_initial_sweep() {
    run(r#"
        workspace.Gravity=64800
        local q,b=body(4)
        local post=body(0)
        post.Anchored=true
        for _,part in {p,q,post} do
            part.Size=v(.3,.3,.3)
            part.Shape=Enum.PartType.Ball
            part.CanCollide=true
        end
        local center=v(2,50,0)
        -- Three quarters of the step: 1.35 radians around a center
        -- that has fallen 5.0625 studs, well outside the initial plane.
        post.Position=center+v(2*math.cos(1.35),-5.0625,2*math.sin(1.35))
        for _,cls in {"RodConstraint","RopeConstraint"} do
            local j=Instance.new(cls,workspace)
            j.Length=4
            for _,reverse in {false,true} do
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                p.CFrame,q.CFrame=CFrame.new(0,50,0),CFrame.new(4,50,0)
                p.AssemblyLinearVelocity,q.AssemblyLinearVelocity=v(0,0,-216),v(0,0,216)
                step()
                local vy=(p.AssemblyLinearVelocity.Y+q.AssemblyLinearVelocity.Y)/2
                assert(vy>-1079,cls.." missed falling arc: "..vy)
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn fast_orbit_hits_a_post_on_the_arc_outside_the_endpoint_chord() {
    run(r#"
        p.Anchored=true
        local q,b=body(4)
        q.Size=v(.3,.3,.3)
        q.Shape=Enum.PartType.Ball
        q.CanCollide=true
        local post=body(0)
        post.Anchored=true
        post.Size=v(.3,4,.3)
        post.CanCollide=true
        post.Position=p.Position+v(4*math.cos(.75),0,4*math.sin(.75))
        local j=Instance.new("RodConstraint",workspace)
        j.Length=4
        j.Attachment0,j.Attachment1=a,b
        q.AssemblyLinearVelocity=v(0,0,360)
        step()
        local d=q.Position-p.Position
        assert(math.atan2(d.Z,d.X)<.75,"missed post: "..tostring(d))
        assert(math.abs(d.Magnitude-4)<.001,"rod length")
    "#);
}

#[test]
fn fast_passive_orbits_keep_phase_and_speed_across_step_sizes() {
    run(r#"
        p.Anchored=true
        local q,b=body(1)
        for _,class in {"RodConstraint","RopeConstraint","SpringConstraint"} do
            local j=Instance.new(class,workspace)
            if class=="SpringConstraint" then
                j.Stiffness,j.Damping=0,0
                j.LimitsEnabled,j.MinLength,j.MaxLength=true,1,1
            else
                j.Length=1
            end
            j.Attachment0,j.Attachment1=a,b
            for _,hz in {60,240} do
                q.Position=p.Position+v(1,0,0)
                q.AssemblyLinearVelocity=v(0,0,90)
                for i=1,hz/10 do workspace:StepPhysics(1/hz) end
                near(q.AssemblyLinearVelocity,v(-90*math.sin(9),0,90*math.cos(9)),class.." velocity "..hz)
                near(q.Position-p.Position,v(math.cos(9),0,math.sin(9)),class.." position "..hz)
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn translating_rod_preserves_length_and_tangential_speed_in_the_anchor_frame() {
    for automatic in [false,true] {
        for hz in [60,15] {
            let (lua,ctx,sched) = tests::setup_world(Vec::new());
            lua.globals().set("hz",hz).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                cases = {}
                for _,reverse in {false,true} do
                    for _,speed in {Vector3.xAxis*6,Vector3.zAxis*8,Vector3.new(-6,0,8)} do
                        local base = Instance.new("Part",workspace)
                        base.Anchored,base.CanCollide = true,false
                        base.Position = Vector3.new(0,50,#cases*10)
                        local tip = Instance.new("Part",workspace)
                        tip.CanCollide,tip.Position = false,base.Position+Vector3.xAxis*5
                        local a,b = Instance.new("Attachment",base),Instance.new("Attachment",tip)
                        local rod = Instance.new("RodConstraint",workspace)
                        rod.Length = 5
                        rod.Attachment0,rod.Attachment1 = if reverse then b else a,if reverse then a else b
                        table.insert(cases,{base,tip,speed,base.Position})
                    end
                end
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            lua.load("for _,t in cases do t[1].AssemblyLinearVelocity=t[3] end").exec().unwrap();
            if automatic {
                tests::pump_frames(&lua,&ctx,&sched,1,1./f64::from(hz));
            } else {
                lua.load("workspace:StepPhysics(1/hz)").exec().unwrap();
            }
            lua.load(r#"
                for i,t in cases do
                    local base,tip,speed,start = unpack(t)
                    local r = tip.Position - (start + speed/hz)
                    local v = tip.AssemblyLinearVelocity - speed
                    local theta = speed.Z/(5*hz)
                    local expected = Vector3.new(math.cos(theta),0,-math.sin(theta))*5
                    assert((r-expected).Magnitude < .00001,i.." radius "..tostring(r))
                    assert(math.abs(v.Magnitude-speed.Z)<.0001,i.." speed "..v.Magnitude)
                    assert(math.abs(v:Dot(r.Unit))<.0001,i.." radial drift")
                    assert(base.Position == start)
                end
            "#).exec().unwrap();
        }
    }
}

#[test]
fn passive_pendulums_preserve_swing_energy_and_report_tension() {
    for hz in [60, 240] {
        let (lua, _ctx, _) = tests::setup_world(Vec::new());
        lua.globals().set("hz",hz).unwrap();
        let peak: f64 = lua.load(r#"
            workspace.Gravity=60
            local worst = 0
            for _,spec in {{"RodConstraint"},{"RopeConstraint"},{"SpringConstraint",5},
                           {"SpringConstraint",0},{"SpringConstraint",2},
                           {"SpringConstraint",5,1},{"SpringConstraint",5,10}} do
                local cls,minimum,preload=unpack(spec)
                for _,reverse in {false,true} do
                    local p = Instance.new("Part",workspace)
                    p.Anchored,p.CanCollide = true,false
                    p.Position = Vector3.new(0,50,0)
                    local q = Instance.new("Part",workspace)
                    q.CanCollide = false
                    q.Position = p.Position + Vector3.new(4,-3,0)
                    local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                    local j = Instance.new(cls,workspace)
                    if cls=="SpringConstraint" then
                        j.Stiffness,j.Damping=0,0
                        j.LimitsEnabled,j.MinLength,j.MaxLength=true,minimum,5
                        if preload then j.Stiffness,j.Damping,j.FreeLength=1e6,500,preload end
                    else
                        j.Length = 5
                    end
                    j.Attachment0,j.Attachment1 = if reverse then b else a,if reverse then a else b
                    local peak = 0
                    for i=1,hz do
                        workspace:StepPhysics(1/hz,{q})
                        local v = q.AssemblyLinearVelocity
                        local r = q.Position-p.Position
                        peak = math.max(peak,math.abs(v:Dot(v)/2+60*(r.Y+3))/120)
                        assert(math.abs(r.Magnitude-5)<.0001,cls.." length")
                        assert(math.abs(v:Dot(r.Unit))<.001,cls.." radial drift")
                        local force = j:GetDebugAppliedForce(if reverse then 0 else 1)
                        assert(force:Dot(r)<0,cls.." tension")
                    end
                    worst = math.max(worst,peak)
                    assert(peak<.003,cls.." "..hz.." energy error "..peak)
                    p:Destroy()
                    q:Destroy()
                    j:Destroy()
                end
            end
            return worst
        "#).eval().unwrap();
        eprintln!("pendulum {hz} Hz peak relative energy error {peak}");
    }
}

#[test]
fn vertical_guides_sleep_at_the_stop_and_resume_when_travel_opens() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        for reverse in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.load(format!(r#"
                workspace.Gravity = 60
                local p = Instance.new("Part",workspace)
                p.Anchored,p.CanCollide = true,false
                p.Position = Vector3.new(0,50,0)
                q = Instance.new("Part",workspace)
                q.CanCollide,q.Position = false,p.Position
                local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                a.Axis,b.Axis = Vector3.yAxis,Vector3.yAxis
                if {reverse} then a,b=b,a end
                joint = Instance.new("{class}",workspace)
                joint.LowerLimit,joint.UpperLimit = -2,2
                joint.LimitsEnabled = true
                joint.Attachment0,joint.Attachment1 = a,b
            "#)).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 40, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            lua.load("assert(math.abs(q.Position.Y-48)<1e-4, q.Position.Y)").exec().unwrap();
            assert_eq!(state.borrow().runs, before, "{class} reverse={reverse}");
            lua.load("joint.LimitsEnabled=false").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            assert!(lua.load("return q.Position.Y<48 and q.AssemblyLinearVelocity.Y<0")
                .eval::<bool>().unwrap(), "{class} reverse={reverse} stayed frozen");
        }
    }
}

#[test]
fn stationary_guides_release_their_loads_in_both_orders() {
    check_stationary_guides(false);
    check_stationary_guides(true);
}

fn check_stationary_guides(impulse: bool) {
    for class in ["HingeConstraint", "BallSocketConstraint", "UniversalConstraint",
        "PrismaticConstraint", "CylindricalConstraint", "PlaneConstraint",
        "Rotate", "RotateP", "RotateV"] {
        for reverse in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.load(format!(r#"
                workspace.Gravity = 60
                local p = Instance.new("Part",workspace)
                p.Anchored,p.CanCollide = true,false
                p.Position = Vector3.new(0,50,0)
                q = Instance.new("Part",workspace)
                q.CanCollide,q.Position = false,p.Position
                local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                if {reverse} then a,b=b,a end
                if "{class}"=="PlaneConstraint" then a.Axis=Vector3.yAxis end
                if "{class}"=="UniversalConstraint" then b.SecondaryAxis=Vector3.zAxis end
                joint = Instance.new("{class}",workspace)
                if joint:IsA("JointInstance") then
                    joint.Part0,joint.Part1 = a.Parent,b.Parent
                else
                    joint.Attachment0,joint.Attachment1 = a,b
                end
            "#)).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            lua.load("assert(q.Position.Y == 50)").exec().unwrap();
            // Force an automatic solve. A vertical impulse is fully opposed
            // by these centered supports, so no continuous work remains.
            if impulse {
                lua.load("q.AssemblyLinearVelocity = Vector3.new(0,-5,0)").exec().unwrap();
                tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
                let state = ensure_state(&lua);
                let runs = state.borrow().runs;
                assert!(runs > 0 && lua.load("return math.abs(q.Position.Y-50)<1e-4 and q.AssemblyLinearVelocity.Magnitude<1e-6")
                    .eval::<bool>().unwrap(), "{class} reverse={reverse} did not settle");
                tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
                assert_eq!(state.borrow().runs, runs, "{class} reverse={reverse} kept stepping");
            }
            lua.load(if reverse { "joint.Enabled=false" } else { "joint:Destroy()" }).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            assert!(lua.load("return q.Position.Y < 50 and q.AssemblyLinearVelocity.Y < 0")
                .eval::<bool>().unwrap(), "{class} reverse={reverse}");
        }
    }
}

#[test]
fn adding_a_slack_rope_to_a_sleeping_chain_drops_then_catches_the_payload() {
    for reverse in [false, true] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("reverse", reverse).unwrap();
        lua.load(r#"
            workspace.Gravity=60
            function body(y)
                local p=Instance.new("Part",workspace)
                p.CanCollide,p.Size=false,Vector3.one*2
                p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                p.Position=Vector3.new(0,y,0)
                return Instance.new("Attachment",p)
            end
            function rope(a,b)
                local j=Instance.new("RopeConstraint",workspace)
                j.Length=4
                j.Attachment0,j.Attachment1=a,b
                return j
            end
            anchor,hub,tail=body(60),body(56),body(52)
            anchor.Parent.Anchored=true
            top=rope(anchor,hub)
            middle=rope(hub,tail)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        lua.load(r#"
            assert(math.abs(top:GetDebugAppliedForce(1).Y-960)<.01)
            payload=body(50)
            bottom=if reverse then rope(payload,tail) else rope(tail,payload)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load(r#"
            assert(payload.Parent.Position.Y<50 and payload.Parent.AssemblyLinearVelocity.Y<0)
            assert(bottom:GetDebugAppliedForce(0).Magnitude<.01)
            assert(math.abs(top:GetDebugAppliedForce(1).Y-960)<.01)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 13, 1./60.);
        lua.load("assert(payload.Parent.Position.Y>48 and payload.Parent.AssemblyLinearVelocity.Y==-15)").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load(r#"
            -- The anchor absorbs three weights plus the falling mass's momentum.
            local impact=top:GetDebugAppliedForce(1).Y
            assert(math.abs(impact-(1440+8*15*60))<.01,impact)
            assert(math.abs(payload.Parent.AssemblyLinearVelocity.Y)<.0001)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load(r#"
            assert(math.abs(payload.Parent.Position.Y-48)<.001)
            local tension=top:GetDebugAppliedForce(1).Y
            assert(math.abs(tension-1440)<.01,tension)
        "#).exec().unwrap();
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(before, state.borrow().runs, "caught chain did not settle");
    }
}

#[test]
fn branched_support_sleeps_and_rebalances_after_one_branch_detaches() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=60
        local function body(y)
            local p=Instance.new("Part",workspace)
            p.CanCollide,p.Size=false,Vector3.one*2
            p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            p.Position=Vector3.new(0,y,0)
            return Instance.new("Attachment",p)
        end
        local function link(class,a,b)
            local j=Instance.new(class,workspace)
            j.Length=math.abs(a.WorldPosition.Y-b.WorldPosition.Y)
            j.Attachment0,j.Attachment1=a,b
            return j
        end
        anchor,hub,a,b,c=body(60),body(56),body(52),body(48),body(44)
        anchor.Parent.Anchored=true
        left=link("RopeConstraint",a,hub)
        middle=link("RodConstraint",hub,b)
        right=link("RopeConstraint",hub,c)
        top=link("RopeConstraint",hub,anchor)
        function check(count)
            local force=top:GetDebugAppliedForce(0).Y
            assert(math.abs(force-480*count)<.01,force)
            assert(math.abs(left:GetDebugAppliedForce(0).Y-480)<.01)
            assert(math.abs(right:GetDebugAppliedForce(1).Y-480)<.01)
            assert(hub.Parent.Position.Y==56 and a.Parent.Position.Y==52 and c.Parent.Position.Y==44)
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load("check(4)").exec().unwrap();
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
    assert_eq!(state.borrow().runs, before, "stationary branches kept stepping");
    lua.load("middle.Enabled=false").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load("check(3); assert(b.Parent.Position.Y<48); b.Parent:Destroy()").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    let after = state.borrow().runs;
    tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
    assert_eq!(state.borrow().runs, after, "remaining branches kept stepping");
}

#[test]
fn hanging_chain_sleeps_as_a_unit_and_releases_below_a_cut() {
    for class in ["RopeConstraint", "RodConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity=60
            parts,links={{}},{{}}
            local last
            for i=0,4 do
                local p=Instance.new("Part",workspace)
                p.Anchored,p.CanCollide,p.Size=i==0,false,Vector3.one*2
                if i==4 then p.Size=Vector3.new(1,2,2) end
                p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                p.Position=Vector3.new(0,50-4*i,0)
                local a=Instance.new("Attachment",p)
                if last then
                    local joint=Instance.new("{class}",workspace)
                    joint.Length=4
                    if i%2==0 then
                        joint.Attachment0,joint.Attachment1=a,last
                    else
                        joint.Attachment0,joint.Attachment1=last,a
                    end
                    parts[i],links[i]=p,joint
                end
                last=a
            end
            function check(n)
                for i=1,n do
                    local f=links[i]:GetDebugAppliedForce(i%2).Y
                    local expected=480*(n-i+1)-(if n==4 then 240 else 0)
                    assert(math.abs(f-expected)<.01,i.." force "..f)
                    assert(math.abs(parts[i].Position.Y-(50-i*4))<.001)
                end
            end
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        lua.load("check(4)").exec().unwrap();
        let state = ensure_state(&lua);
        let runs = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(runs, state.borrow().runs, "{class} chain kept stepping");
        lua.load("other=Instance.new('Part',workspace); other.Position=Vector3.new(100,50,0)").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        assert_eq!(runs, state.borrow().runs, "unrelated edit woke {class}");
        lua.load("links[3].Parent=nil; assert(links[3]:GetDebugAppliedForce(1).Magnitude==0)").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load("check(2); assert(parts[3].Position.Y<38 and parts[4].Position.Y<34)").exec().unwrap();
    }
}

#[test]
fn stationary_rope_reacts_to_anchor_lever_changes_in_both_orders() {
    for reverse in [false, true] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity=60
            p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Size=false,Vector3.one*2
            q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            q.Position=Vector3.new(0,46,0)
            a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
            rope=Instance.new("RopeConstraint",workspace)
            rope.Length=4
            rope.Attachment0,rope.Attachment1=a,b
            side=0
            if {reverse} then rope.Attachment0,rope.Attachment1=b,a; side=1 end
            function check(z)
                local torque=rope:GetDebugAppliedTorque(side)
                assert(math.abs(torque.Z-z)<.01,tostring(torque).." expected "..z)
                assert(math.abs(rope:GetDebugAppliedForce(side).Y+480)<.01)
                assert(q.Position.Y==46)
            end
            workspace.Gravity=0
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(rope:GetDebugAppliedForce(side).Magnitude==0); workspace.Gravity=60").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
        lua.load("check(0)").exec().unwrap();
        for offset in [2, -1, 0] {
            lua.load(format!(r#"
                a.Position=Vector3.new({offset},0,0)
                p.Position=Vector3.new(0,50,0)-a.Position
            "#)).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load(format!("check({})", -480*offset)).exec().unwrap();
        }
        lua.load(r#"
            bracket=Instance.new("Part",workspace)
            bracket.CanCollide=false
            bracket.Position=p.Position
            weld=Instance.new("WeldConstraint",workspace)
            weld.Part0,weld.Part1=p,bracket
            a.Parent=bracket
            workspace:StepPhysics(1/60)
            check(0)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load("p.Position+=Vector3.xAxis*2").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("check(960)").exec().unwrap();
    }
}

#[test]
fn sleeping_chain_remeasures_every_span_after_payload_mass_changes() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        links = {}
        local prev
        for i=0,5 do
            local p = Instance.new("Part",workspace)
            p.CanCollide,p.Anchored = false,i==0
            p.Size = Vector3.one*2
            p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
            p.Position = Vector3.new(0,50-4*i,0)
            local a = Instance.new("Attachment",p)
            if prev then
                local j = Instance.new("RopeConstraint",workspace)
                j.Attachment0,j.Attachment1,j.Length = prev,a,4
                links[i] = j
            end
            prev,payload = a,p
        end
        function check(extra)
            for i,j in links do
                local force = j:GetDebugAppliedForce(1).Y
                local expected = 480*(6-i+extra)
                assert(math.abs(force-expected)<.1, i.." got "..force.." expected "..expected)
            end
        end
    "#).exec().unwrap();
    let state = ensure_state(&lua);
    for density in [1, 2, 1, 3, 1, 2] {
        if density == 3 {
            lua.load(r#"
                local mid = links[3].Attachment1.Parent
                hub = mid:Clone()
                hub:ClearAllChildren()
                hub.Massless,hub.Parent = true,workspace
                weld = Instance.new("WeldConstraint",mid)
                weld.Part0,weld.Part1 = mid,hub
                links[4].Attachment0 = Instance.new("Attachment",hub)
            "#).exec().unwrap();
        }
        lua.load(format!("payload.CustomPhysicalProperties = PhysicalProperties.new({density},0,0)")).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
        lua.load(format!("check({})", density-1)).exec().unwrap();
        lua.load("assert(math.abs(payload.Position.Y - 30) < .0001)").exec().unwrap();
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        assert_eq!(state.borrow().runs, before, "chain stayed awake");
        lua.load(r#"
            if not far then
                far = Instance.new("Part",workspace)
                far.Anchored = true
            end
            far.Position = Vector3.new(200,far.Position.Y+5,0)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        assert_eq!(state.borrow().runs, before, "unrelated edit woke chain at density {density}");
        lua.load(format!("check({})", density-1)).exec().unwrap();
    }
    lua.load("weld.Enabled = false").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load(r#"
        assert(payload.Position.Y < 30 and hub.Position.Y < 38, "load stayed suspended")
        assert(math.abs(payload.AssemblyLinearVelocity.Y - hub.AssemblyLinearVelocity.Y) < .001)
        for i,j in links do
            local force = j:GetDebugAppliedForce(1).Y
            local expected = 480*math.max(4-i,0)
            assert(math.abs(force-expected)<.1, i.." got "..force.." expected "..expected)
        end
    "#).exec().unwrap();
}

#[test]
fn sleeping_joints_follow_small_angular_edits_and_settle() {
    for kind in ["PrismaticConstraint","HingeConstraint","CylindricalConstraint",
                 "UniversalConstraint","BallSocketConstraint","twist"] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.globals().set("kind",kind).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            local q=Instance.new("Part",workspace)
            q.CanCollide,q.Position=false,p.Position
            a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
            local j=Instance.new(if kind=="twist" then "BallSocketConstraint" else kind,workspace)
            if kind=="UniversalConstraint" then b.CFrame=CFrame.Angles(math.pi/2,0,0)
            elseif kind=="twist" then
                j.TwistLowerAngle,j.TwistUpperAngle,j.TwistLimitsEnabled=0,0,true
            elseif kind=="BallSocketConstraint" then
                j.UpperAngle,j.LimitsEnabled=0,true
            end
            j.Attachment0,j.Attachment1=a,b
            function edit(angle)
                a.CFrame=if kind=="twist" or kind=="UniversalConstraint" then
                    CFrame.Angles(angle,0,0) else CFrame.Angles(0,0,angle)
            end
            function verify()
                local err=(a.WorldAxis-b.WorldAxis).Magnitude
                if kind=="UniversalConstraint" then
                    err=math.abs(a.WorldSecondaryAxis:Dot(b.WorldSecondaryAxis))
                elseif kind=="twist" then
                    err=(a.WorldSecondaryAxis-b.WorldSecondaryAxis).Magnitude
                end
                assert(err<1e-7,kind.." residual "..err)
            end
        "#).exec().unwrap();
        let state=ensure_state(&lua);
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        for angle in [0.000004,-0.000002,0.] {
            lua.load(format!("edit({angle})")).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
            lua.load("verify()").exec().unwrap();
            let before=state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
            assert_eq!(state.borrow().runs,before,"{kind} stayed awake");
        }
    }
}

#[test]
fn sleeping_pivots_correct_small_anchor_edits_without_gravity() {
    let (lua,ctx,sched)=tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity=0
        pairsToCheck={}
        for _,kind in {"HingeConstraint","BallSocketConstraint","UniversalConstraint","PlaneConstraint"} do
            for _,reverse in {false,true} do
                local p=Instance.new("Part",workspace)
                p.Anchored,p.CanCollide=true,false
                p.Position=Vector3.new(0,50,0)
                local q=Instance.new("Part",workspace)
                q.CanCollide,q.Position=false,p.Position
                local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
                if kind=="UniversalConstraint" then b.CFrame=CFrame.Angles(math.pi/2,0,0) end
                local j=Instance.new(kind,workspace)
                j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
                table.insert(pairsToCheck,{a,b,kind})
            end
        end
        function edit(x)
            for _,pair in pairsToCheck do pair[1].Position=Vector3.new(x,0,0) end
        end
        function verify()
            for _,pair in pairsToCheck do
                local gap=(pair[1].WorldPosition-pair[2].WorldPosition).Magnitude
                assert(gap<1e-8,pair[3].." gap "..gap)
            end
        end
    "#).exec().unwrap();
    let state=ensure_state(&lua);
    tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
    for offset in [0.00005,-0.000002,0.] {
        lua.load(format!("edit({offset})")).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load("verify()").exec().unwrap();
        let before=state.borrow().runs;
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        assert_eq!(state.borrow().runs,before);
    }
}

#[test]
fn sleeping_pivots_wake_for_small_resolved_gravity_arms() {
    for class in ["RopeConstraint","RodConstraint","HingeConstraint","BallSocketConstraint",
                  "CylindricalConstraint","PlaneConstraint"] {
        let (lua,ctx,sched)=tests::setup_world(Vec::new());
        lua.globals().set("kind",class).unwrap();
        lua.load(r#"
            workspace.Gravity=60
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.Size,q.CanCollide=Vector3.one*2,false
            q.Position=p.Position
            a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
            local j=Instance.new(kind,workspace)
            if kind=="RopeConstraint" or kind=="RodConstraint" then
                j.Length=4
                q.Position=Vector3.new(0,46,0)
            elseif kind=="PlaneConstraint" then
                a.Axis=Vector3.yAxis
            end
            j.Attachment0,j.Attachment1=a,b
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
        lua.load(r#"
            assert(q.AssemblyAngularVelocity.Magnitude==0,kind)
            a.Position,b.Position=Vector3.new(0,0,-.00005),Vector3.new(0,0,-.00005)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load(r#"
            local spin=q.AssemblyAngularVelocity.X
            assert(spin>.00005,kind.." spin "..spin)
        "#).exec().unwrap();
    }
}

#[test]
fn sleeping_mesh_support_tracks_collision_volume_and_center_edits() {
    let (lua,ctx,sched)=tests::setup_world(vec![json!({
        "id":"load","class_name":"MeshPart","name":"Load","parent":"ws","server_owned":true,
        "properties":{"Anchored":false,"Massless":false,"CanCollide":false,"CanTouch":false,
            "Size":{"$vector3":[6,2,4]},"CollisionFidelity":0,
            "CFrame":{"$cframe":{"position":[0,46,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}}
    })]);
    lua.load(r#"
        workspace.Gravity=60
        local anchor=Instance.new("Part",workspace)
        anchor.Anchored,anchor.CanCollide=true,false
        anchor.Position=Vector3.new(0,50,0)
        q=workspace.Load
        j=Instance.new("RopeConstraint",workspace)
        j.Attachment0,j.Attachment1=Instance.new("Attachment",anchor),Instance.new("Attachment",q)
        j.Length=4
        function check(m)
            assert(math.abs(q.Mass-m)<.001,q.Mass)
            local y=j:GetDebugAppliedForce(1).Y
            assert(math.abs(y-60*m)<.01,y.." expected "..60*m)
        end
    "#).exec().unwrap();
    let apply=|seq,fields:Json| world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":"load","fields":fields}
        ]
    }),None).unwrap();
    let state=ensure_state(&lua);
    for (seq,mode,mass) in [(0,0,32),(1,2,48),(2,0,32)] {
        if seq>0 { apply(seq,json!({"CollisionFidelity":mode})); }
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        lua.load(format!("check({mass})")).exec().unwrap();
        let runs=state.borrow().runs;
        tests::pump_frames(&lua,&ctx,&sched,3,1./60.);
        assert_eq!(state.borrow().runs,runs,"mesh failed to sleep");
    }
    apply(3,json!({"InitialSize":{"$vector3":[6,2,4]},"UnscaledVolume":32.,
        "UnscaledCofm":{"$vector3":[1,0,0]}}));
    tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
    lua.load("assert(q.AssemblyAngularVelocity.Z < -.001,q.AssemblyAngularVelocity.Z)").exec().unwrap();
}

#[test]
fn sleeping_support_keeps_its_last_load_during_unrelated_automatic_steps() {
    for class in ["RopeConstraint", "RodConstraint", "SpringConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity=60
            p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Size=false,Vector3.one*2
            q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            q.Position=Vector3.new(0,46,0)
            j=Instance.new("{class}",workspace)
            j.Attachment0,j.Attachment1=Instance.new("Attachment",p),Instance.new("Attachment",q)
            if j:IsA("SpringConstraint") then
                j.Stiffness,j.Damping,j.FreeLength=480,120,3
            else
                j.Length=4
            end
            function check(force)
                local observed=j:GetDebugAppliedForce(1)
                assert(math.abs(observed.Y-force)<.01, tostring(observed).." expected "..force)
                assert((observed+j:GetDebugAppliedForce(0)).Magnitude<.01)
            end
            check(0)
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
        lua.load("check(480)").exec().unwrap();
        let state = ensure_state(&lua);
        let runs = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        assert_eq!(state.borrow().runs, runs, "{class} repeated initial solve");
        lua.load(r#"
            check(480)
            other=Instance.new("Part",workspace)
            other.Position=Vector3.new(100,50,0)
            other.AssemblyLinearVelocity=-Vector3.yAxis
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load("assert(other.Position.Y<50); check(480)").exec().unwrap();
        if class != "SpringConstraint" {
            lua.load("q.CustomPhysicalProperties=PhysicalProperties.new(2,0,0)").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(960)").exec().unwrap();
            lua.load(r#"
                weight=q:Clone()
                weight.Position=q.Position-Vector3.yAxis*3
                weight.Parent=workspace
                weld=Instance.new("WeldConstraint",q)
                weld.Part0,weld.Part1=q,weight
            "#).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(1920); weight.Size=Vector3.new(1,2,2)").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(1440); weight.Massless=true").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(960); q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(480)").exec().unwrap();
        }
        lua.load("workspace.Gravity=120").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        if class != "SpringConstraint" {
            lua.load("check(960)").exec().unwrap();
            lua.load("workspace.Gravity=0").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("check(0)").exec().unwrap();
        }
        lua.load("j.Enabled=false").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("check(0)").exec().unwrap();
    }
}

#[test]
fn distance_loads_ignore_anchor_spin_until_the_pin_orbits() {
    for class in ["RopeConstraint", "RodConstraint", "SpringConstraint"] {
        for reverse in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("kind", class).unwrap();
            lua.globals().set("reverse", reverse).unwrap();
            lua.load(r#"
                workspace.Gravity = 60
                base = Instance.new("Part", workspace)
                base.Anchored, base.CanCollide = true, false
                base.Position = Vector3.new(0,50,0)
                body = Instance.new("Part", workspace)
                body.CanCollide, body.Size = false, Vector3.one * 2
                body.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
                body.Position = Vector3.new(2,46,0)
                local a,b = Instance.new("Attachment",base),Instance.new("Attachment",body)
                a.Position = Vector3.xAxis * 2
                joint = Instance.new(kind,workspace)
                joint.Attachment0,joint.Attachment1 = if reverse then b else a,if reverse then a else b
                if kind == "SpringConstraint" then
                    joint.Stiffness,joint.Damping,joint.FreeLength = 480,100,3
                else
                    joint.Length = 4
                end
                base.AssemblyAngularVelocity = Vector3.xAxis * 3
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,8,1./30.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua,&ctx,&sched,6,1./30.);
            assert_eq!(state.borrow().runs, before, "{class} reverse={reverse} kept stepping");
            lua.load(r#"
                assert((body.Position - Vector3.new(2,46,0)).Magnitude < 1e-5)
                base.AssemblyAngularVelocity = Vector3.zAxis * 3
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,1,1./30.);
            lua.load("assert(body.AssemblyLinearVelocity.Y > 0.1, kind..' '..body.AssemblyLinearVelocity.Y)").exec().unwrap();
        }
    }
}

#[test]
fn vertical_distance_supports_sleep_then_release_under_gravity() {
    for class in ["RopeConstraint", "RodConstraint"] {
        for (initial, release) in [
            (4, "joint:Destroy()"), (2, "joint:Destroy()"),
            (4, "joint.Enabled=false"), (4, "joint.Attachment0=replacement"),
        ] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.load(format!(r#"
                workspace.Gravity = 60
                local p = Instance.new("Part",workspace)
                p.Anchored,p.CanCollide = true,false
                p.Position = Vector3.new(0,50,0)
                q = Instance.new("Part",workspace)
                q.CanCollide = false
                q.Position = p.Position - Vector3.yAxis*{initial}
                joint = Instance.new("{class}",workspace)
                joint.Length = 4
                other = q:Clone()
                other.Parent = workspace
                replacement = Instance.new("Attachment",other)
                local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                if {initial} == 4 then a,b=b,a end
                joint.Attachment0,joint.Attachment1 = a,b
            "#)).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 60, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            let y: f64 = lua.load("return q.Position.Y").eval().unwrap();
            assert!((y - 46.).abs() < 1e-4, "{class} {initial} height {y}");
            assert_eq!(before, state.borrow().runs, "{class} {initial} still running");
            lua.load(release).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            assert!(lua.load("return q.Position.Y < 46 and q.AssemblyLinearVelocity.Y < 0")
                .eval::<bool>().unwrap(), "{class} {initial} stayed frozen after {release}");
            if release.contains("replacement") {
                let (height, speed): (f64, f64) = lua.load("return other.Position.Y, other.AssemblyLinearVelocity.Y")
                    .eval().unwrap();
                assert!(height == 46. && speed == 0., "{class} height={height} speed={speed}");
            }
        }
    }
}

#[test]
fn zero_length_distance_pins_sleep_under_gravity_and_release() {
    for class in ["RodConstraint", "RopeConstraint", "SpringConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("class", class).unwrap();
        lua.load(r#"
            workspace.Gravity = 60
            local anchor = Instance.new("Part", workspace)
            anchor.Anchored, anchor.CanCollide = true, false
            anchor.Position = Vector3.new(0, 50, 0)
            load = Instance.new("Part", workspace)
            load.CanCollide = false
            load.Position = Vector3.new(0, 48, 0)
            joint = Instance.new(class, workspace)
            if class == "SpringConstraint" then
                joint.Stiffness,joint.Damping = 0,0
                joint.LimitsEnabled,joint.MinLength,joint.MaxLength = true,0,0
            else
                joint.Length = 0
            end
            joint.Attachment0 = Instance.new("Attachment", load)
            joint.Attachment1 = Instance.new("Attachment", anchor)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        let (y, v): (f64, f64) = lua.load("return load.Position.Y, load.AssemblyLinearVelocity.Magnitude").eval().unwrap();
        assert!((y-50.).abs() < 1e-6 && v.abs() < 1e-9, "{class}: y={y} v={v}, runs={before}");
        assert_eq!(state.borrow().runs, before, "{class} kept stepping");
        lua.load("joint.Enabled = false").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(load.Position.Y < 50 and load.AssemblyLinearVelocity.Y < 0)").exec().unwrap();
    }
}

#[test]
fn fractional_distance_support_sleeps_until_length_changes() {
    for (class, direction) in [("RopeConstraint", -1), ("RodConstraint", -1), ("RodConstraint", 1)] {
        for length in [4.1, 4.2, 4.3] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("class", class).unwrap();
            lua.globals().set("length", length).unwrap();
            lua.globals().set("direction", direction).unwrap();
            lua.load(r#"
                workspace.Gravity = 60
                local function body(y)
                    local p = Instance.new("Part", workspace)
                    p.CanCollide = false
                    p.Position = Vector3.new(0,y,0)
                    return p, Instance.new("Attachment",p)
                end
                local anchor,a = body(50)
                anchor.Anchored = true
                q,b = body(50+direction*length)
                q.AssemblyLinearVelocity = Vector3.new(0,direction,0)
                joint = Instance.new(class,workspace)
                joint.Attachment0,joint.Attachment1,joint.Length = a,b,length
            "#).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            assert!(before > 0, "initial motion never solved");
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            assert_eq!(state.borrow().runs, before, "{class} {length} {direction} kept stepping");
            lua.load("joint.Length = length + 1").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("assert((q.Position.Y-50)*direction > length+.001)").exec().unwrap();
        }
    }
}

#[test]
fn fractional_rail_stops_sleep_and_release_driven_loads() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        for direction in [-1, 1] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("class", class).unwrap();
            lua.globals().set("direction", direction).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                local function body(x)
                    local p = Instance.new("Part", workspace)
                    p.CanCollide = false
                    p.Position = Vector3.new(x,10,0)
                    return p, Instance.new("Attachment",p)
                end
                local anchor,a = body(50)
                anchor.Anchored = true
                q,b = body(50 + direction * 4)
                rail = Instance.new(class,workspace)
                rail.Attachment0,rail.Attachment1 = a,b
                rail.LowerLimit,rail.UpperLimit,rail.LimitsEnabled = -4.3,4.3,true
                rail.ActuatorType = Enum.ActuatorType.Motor
                rail.MotorMaxForce,rail.Velocity = 10000,direction * 2
            "#).exec().unwrap();
            let state = ensure_state(&lua);
            tests::pump_frames(&lua, &ctx, &sched, 30, 1./60.);
            lua.load("assert(math.abs((q.Position.X-50)*direction-4.3)<1e-5)").exec().unwrap();
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            assert_eq!(state.borrow().runs, before, "{class} {direction} kept stepping at stop");
            lua.load("rail.Velocity = -direction * 0.000008").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            let speed = lua.load("return q.AssemblyLinearVelocity.X * direction").eval::<f64>().unwrap();
            assert!((speed + 8e-6).abs() < 1e-8, "{class} did not reverse: {speed}");
            lua.load("rail.Velocity = direction * 2").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            let stopped = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            assert_eq!(state.borrow().runs, stopped, "{class} did not settle after reversal");
            lua.load("rail.LimitsEnabled=false").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("assert((q.Position.X-50)*direction > 4.31)").exec().unwrap();
        }
    }
}

#[test]
fn small_angular_servo_and_stop_edits_wake_then_settle() {
    for class in ["HingeConstraint", "CylindricalConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("class", class).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            local function body()
                local p = Instance.new("Part", workspace)
                p.CanCollide = false
                p.Position = Vector3.new(0,10,0)
                return p, Instance.new("Attachment",p)
            end
            local anchor,a = body()
            anchor.Anchored = true
            q,b = body()
            joint = Instance.new(class,workspace)
            joint.Attachment0,joint.Attachment1 = a,b
            if class == "HingeConstraint" then
                joint.ActuatorType = Enum.ActuatorType.Servo
            else
                joint.AngularActuatorType = Enum.ActuatorType.Servo
            end
            joint.AngularSpeed,joint.ServoMaxTorque = 1,10000
        "#).exec().unwrap();
        let state = ensure_state(&lua);
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        for (edit, expected) in [
            ("joint.TargetAngle = .0004", 0.0004),
            ("joint.UpperAngle = .0002; if class == 'HingeConstraint' then joint.LimitsEnabled = true else joint.AngularLimitsEnabled = true end", 0.0002),
            ("joint.TargetAngle = -.0002", -0.0002),
        ] {
            lua.load(edit).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 40, 1./60.);
            let angle = lua.load("return math.deg(math.atan2(q.CFrame.UpVector.Z, q.CFrame.UpVector.Y))").eval::<f64>().unwrap();
            assert!((angle - expected).abs() < 0.000002, "{class} {edit}: angle {angle}");
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            assert_eq!(state.borrow().runs, before, "{class} kept stepping after {edit}");
        }
    }
}

#[test]
fn automatic_rails_correct_small_stop_servo_and_alignment_edits() {
    for class in ["PrismaticConstraint", "CylindricalConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("class", class).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            local function body(x)
                local p = Instance.new("Part", workspace)
                p.CanCollide = false
                p.Position = Vector3.new(x,0,0)
                return p, Instance.new("Attachment",p)
            end
            local anchor,a = body(0)
            anchor.Anchored = true
            q,b = body(1)
            rail = Instance.new(class, workspace)
            rail.Attachment0,rail.Attachment1 = a,b
            rail.LimitsEnabled,rail.LowerLimit,rail.UpperLimit = true,0,1
            step = 1/4096
        "#).exec().unwrap();
        let state = ensure_state(&lua);
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        for (edit, expected) in [
            ("rail.UpperLimit = 1-step", "Vector3.new(1-step,0,0)"),
            ("rail.LowerLimit = 1-step/2; rail.UpperLimit = 1", "Vector3.new(1-step/2,0,0)"),
            ("b.Position = Vector3.new(0,step,0)", "Vector3.new(1-step/2,-step,0)"),
            ("rail.ActuatorType = Enum.ActuatorType.Servo; rail.Speed = 1; rail.ServoMaxForce = 10000; rail.TargetPosition = 1-step/4", "Vector3.new(1-step/4,-step,0)"),
        ] {
            lua.load(edit).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 40, 1./60.);
            let error = lua.load(format!("return (q.Position-{expected}).Magnitude")).eval::<f64>().unwrap();
            assert!(error < 1e-6, "{class} {edit}: error {error}");
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            assert_eq!(state.borrow().runs, before, "{class} kept stepping after {edit}");
        }
    }
}

#[test]
fn automatic_distance_stops_follow_small_length_edits_without_pushing_slack_ropes() {
    for class in ["RodConstraint", "RopeConstraint"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("class", class).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            local function body(x)
                local p = Instance.new("Part", workspace)
                p.CanCollide = false
                p.Position = Vector3.new(x, 20, 0)
                return p, Instance.new("Attachment", p)
            end
            local anchor, a = body(0)
            anchor.Anchored = true
            q, b = body(1)
            joint = Instance.new(class, workspace)
            joint.Attachment0, joint.Attachment1, joint.Length = a, b, 1
        "#).exec().unwrap();
        let state = ensure_state(&lua);
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        let short = 1. - 1./4096.;
        for target in [short, 1.] {
            lua.globals().set("target", target).unwrap();
            lua.load("joint.Length = target").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
            let x = lua.load("return q.Position.X").eval::<f64>().unwrap();
            let expected = if class == "RopeConstraint" { short } else { target };
            assert!((x - expected).abs() < 1e-6, "{class}: position {x}, expected {expected}");
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            assert_eq!(state.borrow().runs, before, "{class} kept stepping");
        }
        lua.load("joint.Length = 0").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load("assert(math.abs(q.Position.X) < 1e-7)").exec().unwrap();
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
        assert_eq!(state.borrow().runs, before, "zero-length {class} kept stepping");
    }
}

#[test]
fn sleeping_short_springs_follow_both_distance_stops() {
    for lower in [false, true] {
        let simulate = |automatic: bool| {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("lower", lower).unwrap();
            lua.load(r#"
                workspace.Gravity = 0
                local base = Instance.new("Part", workspace)
                base.Anchored,base.CanCollide = true,false
                base.Position = Vector3.new(0,50,0)
                tip = Instance.new("Part", workspace)
                tip.CanCollide = false
                tip.Position = Vector3.new(if lower then 2^-36 else 2^-33,50,0)
                joint = Instance.new("SpringConstraint", workspace)
                joint.Attachment0 = Instance.new("Attachment", base)
                joint.Attachment1 = Instance.new("Attachment", tip)
                joint.Stiffness,joint.Damping = 0,0
                joint.LimitsEnabled,joint.MinLength,joint.MaxLength = true,0,1
            "#).exec().unwrap();
            tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
            lua.load("if lower then joint.MinLength=2^-35 else joint.MaxLength=2^-35 end").exec().unwrap();
            if automatic {
                tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
                let position = lua.load("return tip.Position.X").eval::<f64>().unwrap();
                tests::pump_frames(&lua,&ctx,&sched,6,1./60.);
                let state = ensure_state(&lua);
                let before = state.borrow().runs;
                tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
                assert_eq!(state.borrow().runs, before, "settled stop kept stepping");
                return position;
            } else {
                lua.load("workspace:StepPhysics(1/60)").exec().unwrap();
            }
            lua.load("return tip.Position.X").eval::<f64>().unwrap()
        };
        let explicit = simulate(false);
        assert!((explicit - 2f64.powi(-35)).abs() < 1e-16, "{lower}: {explicit}");
        assert_eq!(simulate(true), explicit, "lower stop: {lower}");
    }
}

#[test]
fn sleeping_winch_follows_small_target_edits_in_zero_gravity() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 0
        local function body(x)
            local p = Instance.new("Part", workspace)
            p.CanCollide = false
            p.Position = Vector3.new(x, 20, 0)
            return p, Instance.new("Attachment", p)
        end
        local anchor, a = body(0)
        anchor.Anchored = true
        q, b = body(1)
        rope = Instance.new("RopeConstraint", workspace)
        rope.Attachment0, rope.Attachment1 = a, b
        rope.Length, rope.WinchTarget, rope.WinchEnabled = 2, 1, true
    "#).exec().unwrap();
    let state = ensure_state(&lua);
    tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
    for target in [1. - 1./32768., 1.] {
        lua.globals().set("target", target).unwrap();
        lua.load("rope.WinchTarget = target").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 40, 1./60.);
        let x = lua.load("return q.Position.X").eval::<f64>().unwrap();
        assert!((x - target).abs() < 1e-6, "position {x}, target {target}");
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(state.borrow().runs, before, "settled winch did not return to sleep");
    }
}

#[test]
fn fractional_winch_target_sleeps_without_ignoring_a_force_cut() {
    for reverse in [false, true] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("reverse", reverse).unwrap();
        lua.load(r#"
            workspace.Gravity = 60
            local function body(y)
                local p = Instance.new("Part", workspace)
                p.CanCollide, p.Size = false, Vector3.one*2
                p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
                p.Position = Vector3.new(0,y,0)
                return p, Instance.new("Attachment",p)
            end
            local anchor,a = body(50)
            anchor.Anchored = true
            q,b = body(44)
            rope = Instance.new("RopeConstraint",workspace)
            rope.Attachment0,rope.Attachment1 = if reverse then b else a, if reverse then a else b
            rope.Length,rope.WinchTarget,rope.WinchForce = 10,4.1,500
            rope.WinchSpeed,rope.WinchEnabled = 12,true
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 90, 1./60.);
        lua.load("assert(math.abs(q.Position.Y-45.9)<.0001)").exec().unwrap();
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(state.borrow().runs, before, "fractional target kept stepping");
        lua.load("rope.WinchForce=470").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(q.AssemblyLinearVelocity.Y < 0 and q.Position.Y < 45.9)").exec().unwrap();
    }
}

#[test]
fn reeled_in_winch_sleeps_and_releases_when_support_disappears() {
    for release in [
        "rope:Destroy()", "rope.Enabled=false", "b:Destroy()", "p:Destroy()",
        "rope.Attachment1=nil", "rope.WinchEnabled=false", "rope.WinchTarget=6",
        "rope.WinchForce=1", "p.Anchored=false",
    ] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(r#"
            workspace.Gravity=60
            local function body(y)
                local q=Instance.new("Part",workspace)
                q.CanCollide,q.Size=false,Vector3.one*2
                q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                q.Position=Vector3.new(0,y,0)
                return q,Instance.new("Attachment",q)
            end
            p,a=body(50)
            p.Anchored=true
            q,b=body(44)
            rope=Instance.new("RopeConstraint",workspace)
            rope.Attachment0,rope.Attachment1=a,b
            rope.Length,rope.WinchTarget,rope.WinchForce=10,4,10000
            rope.WinchSpeed,rope.WinchEnabled=12,true
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 40, 1./60.);
        lua.load("assert(math.abs(q.Position.Y-46)<.0001)").exec().unwrap();
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(state.borrow().runs, before, "settled winch still active");
        assert_eq!(state.borrow().suspended.len(), 1);
        lua.load(release).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        assert!(state.borrow().suspended.is_empty(), "{release}");
        assert!(lua.load("return q.Position.Y<46 and q.AssemblyLinearVelocity.Y<0").eval::<bool>().unwrap(),"{release}");
    }
}

#[test]
fn winch_does_not_sleep_through_a_linked_payload() {
    for (welded, tandem) in [(false, false), (true, false), (true, true)] {
        check_linked_winch(welded, tandem);
    }
}

fn check_linked_winch(welded: bool, tandem: bool) {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.globals().set("welded", welded).unwrap();
    lua.globals().set("tandem", tandem).unwrap();
    lua.load(r#"
        workspace.Gravity=60
        local function body(y)
            local q=Instance.new("Part",workspace)
            q.CanCollide,q.Size=false,Vector3.one*2
            q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            q.Position=Vector3.new(0,y,0)
            return q,Instance.new("Attachment",q)
        end
        local p,a=body(50)
        p.Anchored=true
        q,b=body(46)
        r,c=body(42)
        rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=a,b
        rope.Length,rope.WinchTarget,rope.WinchForce=10,4,500
        rope.WinchSpeed=2
        rope.WinchEnabled=true
        if tandem then
            r.CustomPhysicalProperties=PhysicalProperties.new(2,0,0)
            local mount,d=body(46)
            mount.Massless=true
            local joint=Instance.new("WeldConstraint",q)
            joint.Part0,joint.Part1=q,mount
            other=rope:Clone()
            other.Attachment1,other.Parent=d,workspace
        end
        if welded then
            hub,b=body(46)
            hub.Massless=true
            weld=Instance.new("WeldConstraint",q)
            weld.Part0,weld.Part1=q,hub
        end
        rod=Instance.new("RodConstraint",workspace)
        rod.Length,rod.Attachment0,rod.Attachment1=4,b,c
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load("assert(q.Position.Y<46 and r.Position.Y<42)").exec().unwrap();
    lua.load("if welded then weld.Enabled=false else rod.Enabled=false end").exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 90, 1./60.);
    lua.load(r#"
        assert(r.Position.Y<40)
        assert(math.abs(q.Position.Y-46)<.001,q.Position.Y)
        local tension=rope:GetDebugAppliedForce(1).Y
        if tandem then
            local second=other:GetDebugAppliedForce(1).Y
            assert(tension>0 and second>0)
            tension+=second
        end
        assert(math.abs(tension-480)<.01,tension)
    "#).exec().unwrap();
}

#[test]
fn vertical_winch_sleeps_at_target_and_wakes_for_added_weight() {
    for reverse in [false,true] {
        for change in ["workspace.Gravity=70", "weight.Massless=false", "rope.WinchEnabled=false"] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("reverse",reverse).unwrap();
            lua.load(r#"
                workspace.Gravity=60
                local function body(y)
                    local q=Instance.new("Part",workspace)
                    q.CanCollide,q.Size=false,Vector3.one*2
                    q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                    q.Position=Vector3.new(0,y,0)
                    return q,Instance.new("Attachment",q)
                end
                local p,a=body(50)
                p.Anchored=true
                q,b=body(46)
                weight=body(44)
                weight.Massless=true
                local weld=Instance.new("WeldConstraint",q)
                weld.Part0,weld.Part1=q,weight
                rope=Instance.new("RopeConstraint",workspace)
                rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
                rope.Length,rope.WinchTarget,rope.WinchForce=10,4,500
                rope.WinchEnabled=true
            "#).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            assert_eq!(state.borrow().runs, before, "supported winch kept stepping");
            lua.load("assert(q.Position.Y==46)").exec().unwrap();
            lua.load(change).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("assert(q.AssemblyLinearVelocity.Y<0 and q.Position.Y<46)").exec().unwrap();
        }
    }
}

#[test]
fn weightless_joints_idle_after_an_impulse_and_wake_when_gravity_returns() {
    for class in ["RodConstraint", "RopeConstraint", "HingeConstraint", "BallSocketConstraint",
        "PrismaticConstraint", "CylindricalConstraint", "PlaneConstraint", "Rotate"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity=0
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Position=false,p.Position
            local joint=Instance.new("{class}",workspace)
            if joint:IsA("JointInstance") then
                joint.Part0,joint.Part1=p,q
            else
                local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
                if joint:IsA("RodConstraint") or joint:IsA("RopeConstraint") then
                    joint.Length=4
                    q.Position+=Vector3.xAxis*4
                elseif joint:IsA("PrismaticConstraint") or joint:IsA("CylindricalConstraint") then
                    a.Axis,b.Axis=Vector3.yAxis,Vector3.yAxis
                end
                joint.Attachment0,joint.Attachment1=a,b
            end
            q.AssemblyLinearVelocity=Vector3.xAxis*3
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 12, 1./60.);
        let state = ensure_state(&lua);
        let before = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        let speed: f64 = lua.load("return q.AssemblyLinearVelocity.Magnitude").eval().unwrap();
        assert!(before > 0 && speed < 1e-8, "{class} speed={speed}");
        assert_eq!(before, state.borrow().runs, "{class} kept stepping");
        lua.load("workspace.Gravity=60").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        let y: f64 = lua.load("return q.Position.Y").eval().unwrap();
        if matches!(class, "HingeConstraint" | "BallSocketConstraint" | "Rotate") {
            assert_eq!(y, 50., "{class}");
        } else {
            assert!(y < 50., "{class} did not fall");
        }
    }
}

#[test]
fn weightless_springs_settle_then_follow_length_and_gravity_changes() {
    for axis in ["Vector3.xAxis", "Vector3.yAxis", "Vector3.new(3,4,0).Unit"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity=0
            p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Size=false,Vector3.one*2
            q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            q.Position=p.Position-{axis}*5
            s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=Instance.new("Attachment",p),Instance.new("Attachment",q)
            s.Stiffness,s.Damping,s.FreeLength=480,120,3
        "#)).exec().unwrap();
        for length in [3., 4., 4.0005] {
            lua.load(format!("s.FreeLength={length}")).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 240, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            let (distance, speed): (f64, f64) = lua.load(
                "return (q.Position-p.Position).Magnitude,q.AssemblyLinearVelocity.Magnitude"
            ).eval().unwrap();
            assert_eq!(state.borrow().runs, before, "{axis} distance={distance} speed={speed}");
            assert!((distance-length).abs()<1e-5 && speed==0.);
        }
        lua.load("workspace.Gravity=60").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(q.AssemblyLinearVelocity.Y<0)").exec().unwrap();
    }
}

#[test]
fn damped_spring_settles_from_motion_and_wakes_for_gravity_change() {
    for gravity in [60., 61.] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.load(format!(r#"
            workspace.Gravity={gravity}
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide=true,false
            p.Position=Vector3.new(0,50,0)
            q=Instance.new("Part",workspace)
            q.CanCollide,q.Size=false,Vector3.one*2
            q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            q.Position=Vector3.new(0,47,0)
            s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=Instance.new("Attachment",p),Instance.new("Attachment",q)
            s.Stiffness,s.Damping,s.FreeLength=480,120,3
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 240, 1./60.);
        let (y, speed): (f64, f64) = lua.load("return q.Position.Y,q.AssemblyLinearVelocity.Y").eval().unwrap();
        let expected = 47. - gravity / 60.;
        assert!((y-expected).abs() < 1e-4 && speed.abs() < 1e-4, "y={y} speed={speed}");
        let state = ensure_state(&lua);
        let runs = state.borrow().runs;
        tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
        assert_eq!(state.borrow().runs, runs, "gravity={gravity} y={y} speed={speed}");
        assert_eq!(speed, 0.);
        lua.load("workspace.Gravity+=1").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(q.AssemblyLinearVelocity.Y<0)").exec().unwrap();
    }
}

#[test]
fn springs_sleep_under_weight_and_wake_when_balance_changes() {
    assert!(!balanced_spring(4., 0., f64::INFINITY, 1., 480., 480. - 1e-8, 480.));
    for (free, limited, cap) in [(3, false, 600), (3, true, 600), (5, true, 600), (1, false, 480)] {
        for reverse in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.load(format!(r#"
                workspace.Gravity=60
                local p=Instance.new("Part",workspace)
                p.Anchored,p.CanCollide=true,false
                p.Position=Vector3.new(0,50,0)
                q=Instance.new("Part",workspace)
                q.CanCollide,q.Size=false,Vector3.one*2
                q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                q.Position=Vector3.new(0,46,0)
                local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
                if {reverse} then a,b=b,a end
                s=Instance.new("SpringConstraint",workspace)
                s.Attachment0,s.Attachment1=a,b
                s.LimitsEnabled,s.MinLength,s.MaxLength={limited},2,4
                s.Stiffness,s.Damping,s.FreeLength=480,100,{free}
                s.MaxForce={cap}
            "#)).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            let state = ensure_state(&lua);
            let runs = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 10, 1./60.);
            assert_eq!(state.borrow().runs, runs, "free={free} limited={limited} reverse={reverse}");
            lua.load(r#"
                other=Instance.new("Part",workspace)
                other.Position=Vector3.new(100,50,0)
                other.AssemblyLinearVelocity=-Vector3.yAxis
            "#).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            assert!(state.borrow().runs > runs);
            assert_eq!(state.borrow().sleeping.len(), 1, "balanced load lost its sleep record");
            let side = if reverse { 0 } else { 1 };
            lua.load(format!("assert(math.abs(s:GetDebugAppliedForce({side}).Y-480)<.01)")).exec().unwrap();
            lua.load("assert(q.Position.Y==46); s.LimitsEnabled=false; s.MaxForce=200").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("assert(q.Position.Y<46 and q.AssemblyLinearVelocity.Y<0)").exec().unwrap();
        }
    }
}

#[test]
fn gravity_wakes_preloaded_stops_only_when_weight_exceeds_support() {
    for reverse in [false, true] {
        for upper in [false, true] {
            let (lua, ctx, sched) = tests::setup_world(Vec::new());
            lua.globals().set("upper", upper).unwrap();
            lua.globals().set("reverse", reverse).unwrap();
            lua.load(r#"
                workspace.Gravity=60
                local p=Instance.new("Part",workspace)
                p.Anchored,p.CanCollide=true,false
                p.Position=Vector3.new(0,50,0)
                q=Instance.new("Part",workspace)
                q.CanCollide,q.Size=false,Vector3.one*2
                q.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                q.Position=p.Position+Vector3.yAxis*(if upper then 4 else -2)
                local a,b=Instance.new("Attachment",p),Instance.new("Attachment",q)
                s=Instance.new("SpringConstraint",workspace)
                s.Attachment0,s.Attachment1=if reverse then b else a,if reverse then a else b
                s.LimitsEnabled,s.MinLength,s.MaxLength=true,2,4
                s.Stiffness,s.Damping,s.FreeLength=600,10,if upper then 5 else 1
                s.MaxForce=500
            "#).exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 5, 1./60.);
            let state = ensure_state(&lua);
            let before = state.borrow().runs;
            tests::pump_frames(&lua, &ctx, &sched, 12, 1./60.);
            assert_eq!(state.borrow().runs, before, "supported spring kept stepping");
            lua.load("s.MaxForce=400").exec().unwrap();
            tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
            lua.load("assert(q.AssemblyLinearVelocity.Y<0)").exec().unwrap();
        }
    }
}

#[test]
fn one_sided_spring_preload_balances_neighbor_until_overpowered() {
    run(r#"
        p.Anchored=true
        local q,b=body(2)
        local r,c=body(4)
        r.Anchored=true
        local stop=Instance.new("SpringConstraint",workspace)
        stop.Attachment0,stop.Attachment1=a,b
        stop.LimitsEnabled=true
        stop.Stiffness,stop.Damping,stop.MaxForce=2000,100,300
        local neighbor=Instance.new("SpringConstraint",workspace)
        neighbor.Attachment0,neighbor.Attachment1=b,c
        neighbor.Stiffness,neighbor.Damping=1000,100
        for _,sign in {-1,1} do
            q.Position=p.Position+v(2,0,0)
            q.AssemblyLinearVelocity=Vector3.zero
            stop.MinLength,stop.MaxLength=if sign<0 then 2 else 1,if sign<0 then 3 else 2
            stop.FreeLength=2+sign
            for _,load in {0,100,-100,300} do
                neighbor.FreeLength=2+sign*load/1000
                step()
                near(q.Position-p.Position,v(2,0,0),"blocked position")
                near(q.AssemblyLinearVelocity,Vector3.zero,"blocked velocity")
                near(neighbor:GetDebugAppliedForce(1),v(sign*load,0,0),"neighbor force")
                near(stop:GetDebugAppliedForce(1),v(sign*load,0,0),"net stop reaction")
            end
            neighbor.FreeLength=2+sign
            step()
            assert(sign*q.AssemblyLinearVelocity.X<0,"force above cap must release")
        end
    "#);
}

#[test]
fn locked_spring_preload_cannot_drive_a_neighbor_until_unlocked() {
    run(r#"
        p.Anchored=true
        local q,b=body(2)
        local r,c=body(4)
        local lock=Instance.new("SpringConstraint",workspace)
        lock.Attachment0,lock.Attachment1=a,b
        lock.LimitsEnabled,lock.MinLength,lock.MaxLength=true,2,2
        lock.Stiffness,lock.Damping=1e6,500
        local neighbor=Instance.new("SpringConstraint",workspace)
        neighbor.Attachment0,neighbor.Attachment1=b,c
        neighbor.Stiffness,neighbor.Damping,neighbor.FreeLength=1000,100,2
        for _,rest in {1,6} do
            lock.FreeLength=rest
            step()
            near(q.Position-p.Position,v(2,0,0),"locked position")
            near(r.AssemblyLinearVelocity,Vector3.zero,"preload leaked into neighbor")
            near(neighbor:GetDebugAppliedForce(1),Vector3.zero,"neighbor reaction")
        end
        lock.MaxLength=5
        step()
        -- The stiff spring reaches the new stop within this step.
        near(q.Position-p.Position,v(5,0,0),"new extension limit")
        near(q.AssemblyLinearVelocity,Vector3.zero,"stopped at limit")
        assert(r.AssemblyLinearVelocity.X>0,"unlock did not drive neighbor")
    "#);
}

#[test]
fn spring_preload_against_a_hard_stop_sleeps_until_released() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    let joint = lua.load(r#"
        workspace.Gravity=0
        p=Instance.new("Part",workspace)
        p.Anchored,p.CanCollide=true,false
        p.Position=Vector3.new(0,50,0)
        q=Instance.new("Part",workspace)
        q.CanCollide=false
        q.Position=p.Position+Vector3.xAxis*4
        s=Instance.new("SpringConstraint",workspace)
        s.Attachment0,s.Attachment1=Instance.new("Attachment",p),Instance.new("Attachment",q)
        s.LimitsEnabled,s.MinLength,s.MaxLength=true,2,4
        s.Stiffness,s.Damping,s.FreeLength=500,0,6
        return s
    "#).eval::<Value>().unwrap();
    let id = world::instance_id(&joint).unwrap();
    let awake = || mechanical_constraint_wants_wake(&ctx, &id, "SpringConstraint",
        &read_ref(&ctx,&id,"Attachment0").unwrap(), &read_ref(&ctx,&id,"Attachment1").unwrap());
    assert!(!awake(), "blocked by maximum");
    lua.load("s.FreeLength=1").exec().unwrap();
    assert!(awake(), "can retract");
    lua.load("q.Position=p.Position+Vector3.xAxis*2").exec().unwrap();
    assert!(!awake(), "blocked by minimum");
    lua.load("s.MaxLength=2; s.FreeLength=6").exec().unwrap();
    assert!(!awake(), "locked");
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    tests::pump_frames(&lua, &ctx, &sched, 20, 1./60.);
    assert_eq!(state.borrow().runs, before, "blocked spring kept stepping");
    lua.load("assert(q.Position.X==2); s.MaxLength=5").exec().unwrap();
    assert!(awake(), "released");
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load("assert(q.Position.X>2 and q.AssemblyLinearVelocity.X>0)").exec().unwrap();
}

#[test]
fn gravity_starts_pendulums_slack_ropes_and_unloaded_springs() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(r#"
        workspace.Gravity = 60
        cases = {}
        for _,reverse in {false,true} do
            for _,mode in {"rod","rope","slack","spring","offset","held","locked","limited","compressed"} do
                local p = Instance.new("Part",workspace)
                p.Anchored,p.CanCollide = true,false
                p.Position = Vector3.new(0,50,#cases*10)
                local q = Instance.new("Part",workspace)
                q.CanCollide,q.Size = false,Vector3.one
                local a,b = Instance.new("Attachment",p),Instance.new("Attachment",q)
                local horizontal = mode=="rod" or mode=="rope" or mode=="locked"
                q.Position = p.Position + (if horizontal then Vector3.xAxis else -Vector3.yAxis)*4
                if mode=="offset" then
                    q.Position += Vector3.xAxis*2
                    b.Position = -Vector3.xAxis*2
                end
                if mode=="compressed" then q.Position = p.Position + Vector3.yAxis*4 end
                local j = Instance.new(if mode=="spring" or mode=="limited" or mode=="compressed" then "SpringConstraint"
                    elseif mode=="rod" or mode=="locked" then "RodConstraint" else "RopeConstraint",workspace)
                j.Attachment0,j.Attachment1 = if reverse then b else a,if reverse then a else b
                if j:IsA("SpringConstraint") then
                    j.FreeLength,j.Stiffness,j.Damping = 4,50,0
                    j.LimitsEnabled = mode~="spring"
                    j.MinLength,j.MaxLength = if mode=="compressed" then 4 else 1,if mode=="compressed" then 8 else 4
                else
                    j.Length = if mode=="slack" then 8 else 4
                    if mode=="locked" then
                        j.LimitsEnabled = true
                        j.LimitAngle0,j.LimitAngle1 = if reverse then 180 else 0,if reverse then 0 else 180
                    end
                end
                table.insert(cases,{mode,q,j,q.Position})
            end
        end
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 6, 1./60.);
    lua.load(r#"
        for i,t in cases do
            local mode,q,j,start = unpack(t)
            local drop = start.Y-q.Position.Y
            local msg = mode.." "..i.." drop "..drop
            if mode=="held" or mode=="locked" or mode=="limited" or mode=="compressed" then
                assert(math.abs(drop)<.001,msg)
            elseif mode=="slack" then
                assert(math.abs(q.AssemblyLinearVelocity.Y+6)<.001,msg)
            elseif mode=="spring" then
                assert(drop>.05 and q.AssemblyLinearVelocity.Y > -6,msg)
            else
                assert(drop>.05 and math.abs(j.CurrentDistance-4)<.001,msg)
                if mode=="offset" then assert(q.AssemblyAngularVelocity.Z<0,msg) end
            end
        end
    "#).exec().unwrap();
}

#[test]
fn automatic_motion_shares_momentum_with_resting_springs_and_taut_ropes() {
    for kind in ["spring", "rope", "slack"] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("kind", kind).unwrap();
        lua.load(r#"
            workspace.Gravity = 0
            local function make(x)
                local p = Instance.new("Part",workspace)
                p.CanCollide = false
                p.Position = Vector3.new(x,50,0)
                return p,Instance.new("Attachment",p)
            end
            p,a = make(0)
            q,b = make(5)
            local j = Instance.new(if kind=="spring" then "SpringConstraint" else "RopeConstraint",p)
            j.Attachment0,j.Attachment1 = a,b
            if kind=="spring" then
                j.FreeLength,j.Damping = 5,100
            else
                j.Length = if kind=="slack" then 8 else 5
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1. / 60.);
        lua.load("q.AssemblyLinearVelocity = Vector3.new(6,0,0)").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(r#"
            local x,y=p.AssemblyLinearVelocity.X,q.AssemblyLinearVelocity.X
            assert(math.abs(x+y-6)<.001,kind..": lost momentum")
            assert(if kind=="slack" then x==0 else x>0,kind)
        "#).exec().unwrap();
    }
}

#[test]
fn linked_springs_balance_an_offset_load_with_torsion() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        q.Position=p.Position-v(0,10,0)
        a.Position,b.Position=v(1,0,0),v(1,0,0)
        local s=Instance.new("SpringConstraint",workspace)
        s.Attachment0,s.Attachment1=a,b
        s.FreeLength,s.Stiffness,s.Damping=8,240,1920
        local t=Instance.new("TorsionSpringConstraint",workspace)
        b.CFrame=CFrame.new(1,0,0)*CFrame.Angles(0,0,math.pi/2)
        t.Attachment0,t.Attachment1=a,b
        t.Stiffness,t.Damping=960/math.pi,1280
        workspace:StepPhysics(1/240)
        near(q.AssemblyAngularVelocity,Vector3.zero,"balanced twist")
        near(q.AssemblyLinearVelocity,Vector3.zero,"balanced weight")
        near(s:GetDebugAppliedTorque(1),v(0,0,480),"lever")
        near(t:GetDebugAppliedTorque(1),v(0,0,-480),"torsion")
        near(t:GetDebugAppliedForce(1),Vector3.zero,"no pinning")
    "#);
}

#[test]
fn linked_springs_resolve_a_stiff_swing_on_a_long_beam() {
    run(r#"
        p.Anchored=true
        local q,b=body(20)
        q.Size=v(16,2,2)
        local s=Instance.new("SpringConstraint",workspace)
        s.Attachment0,s.Attachment1=a,b
        s.FreeLength,s.Stiffness,s.Damping=19,240,0
        local t=Instance.new("TorsionSpringConstraint",workspace)
        t.Attachment0,t.Attachment1=a,b
        t.Stiffness,t.Damping,t.MaxTorque=0,1000000,590
        q.AssemblyAngularVelocity=v(.06,0,.001)
        workspace:StepPhysics(1/240)
        -- The linear spring acts at the center, so only the torsion
        -- impulse changes angular momentum. Izz is 32.5 times Ixx.
        local tau=t:GetDebugAppliedTorque(1)
        local swing=v(.06+tau.X/10240,0,.001+tau.Z/332800)
        assert(math.abs(tau.Magnitude-590)<.001)
        near(tau,-swing.Unit*590,"beam damping")
    "#);
}

#[test]
fn linked_springs_limit_combined_swing_torque() {
    for damping in ["0", "320"] {
        run(&r#"
        local damping=DAMPING
        p.Anchored=true
        local q,b=body(0)
        q.Position=p.Position-v(0,10,0)
        a.Position,b.Position=v(1,0,0),v(1,0,0)
        local s=Instance.new("SpringConstraint",workspace)
        s.Attachment0,s.Attachment1=a,b
        s.FreeLength,s.Stiffness,s.Damping=8,240,damping
        local t=Instance.new("TorsionSpringConstraint",workspace)
        t.Attachment0,t.Attachment1=a,b
        t.Stiffness,t.Damping,t.MaxTorque=0,1280,160
        q.AssemblyAngularVelocity=v(.25,2,0)
        workspace:StepPhysics(1/240)
        local torque=t:GetDebugAppliedTorque(1)
        assert(torque.X<0 and torque.Z<0 and math.abs(torque.Magnitude-160)<.001,tostring(torque))
        assert(math.abs(q.AssemblyAngularVelocity.Y-2)<.001)
        near(torque,-t:GetDebugAppliedTorque(0),"torque reaction")
        -- Saturated damping must oppose the final swing, and the spring
        -- must respond to that same final attachment speed.
        local w=q.AssemblyAngularVelocity
        near(torque,-v(w.X,0,w.Z).Unit*160,"saturated direction")
        local speed=q.AssemblyLinearVelocity.Y+w.Z
        near(s:GetDebugAppliedForce(1),v(0,480-(damping+1)*speed,0),"coupled force")
    "#.replace("DAMPING", damping));
    }
}

#[test]
fn linked_springs_transmit_swing_without_damping_axial_spin() {
    run(r#"
        local q,b=body(5)
        local r,c=body(10)
        for _,ends in {{a,b},{b,c}} do
            local s=Instance.new("TorsionSpringConstraint",workspace)
            s.Attachment0,s.Attachment1=ends[1],ends[2]
            s.Stiffness,s.Damping=0,1280
        end
        p.AssemblyAngularVelocity=v(0,2,8)
        workspace:StepPhysics(1/240)
        near(p.AssemblyAngularVelocity,v(0,2,5),"chain head")
        near(q.AssemblyAngularVelocity,v(0,0,2),"chain center")
        near(r.AssemblyAngularVelocity,v(0,0,1),"chain tail")
    "#);
}

#[test]
fn linked_springs_transmit_damping_through_a_chain() {
    run(r#"
        local q,b=body(5)
        local r,c=body(10)
        for _,ends in {{a,b},{b,c}} do
            local s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=ends[1],ends[2]
            s.FreeLength,s.Stiffness,s.Damping=5,0,1920
        end
        p.AssemblyLinearVelocity=v(8,0,0)
        workspace:StepPhysics(1/240)
        -- At damping*dt/mass=1 the implicit velocities solve
        -- 2x-y=8, -x+3y-z=0, -y+2z=0.
        near(p.AssemblyLinearVelocity,v(5,0,0),"chain head")
        near(q.AssemblyLinearVelocity,v(2,0,0),"chain center")
        near(r.AssemblyLinearVelocity,v(1,0,0),"chain tail")
    "#);
}

#[test]
fn linked_springs_cancel_symmetric_lever_torques() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q=body(0)
        q.Position=p.Position-v(0,10,0)
        for _,d in {-1,1} do
            local top,bottom=Instance.new("Attachment",p),Instance.new("Attachment",q)
            top.Position,bottom.Position=v(d,0,0),v(d,0,0)
            local s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=top,bottom
            s.FreeLength,s.Stiffness,s.Damping=8,120,1920
        end
        step()
        near(q.AssemblyLinearVelocity,Vector3.zero,"suspension")
        near(q.AssemblyAngularVelocity,Vector3.zero,"balanced torque")
    "#);
}

#[test]
fn linked_springs_respect_more_than_thirty_two_distinct_force_caps() {
    run(r#"
        p.Anchored=true
        local q,b=body(10)
        local springs={}
        for i=1,48 do
            local s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=a,b
            s.FreeLength,s.Stiffness,s.Damping=8,120,0
            s.MaxForce=i
            springs[i]=s
        end
        workspace:StepPhysics(1/240)
        -- Extension remains close to 2, so every spring is force limited.
        for i,s in springs do
            near(s:GetDebugAppliedForce(1),v(-i,0,0),"limited spring "..i)
        end
        near(q.AssemblyLinearVelocity,v(-1176/1920,0,0),"total impulse")
    "#);
}

#[test]
fn linked_springs_share_support_and_keep_individual_force_caps() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        local function spring(reverse)
            local s=Instance.new("SpringConstraint",workspace)
            s.Attachment0,s.Attachment1=if reverse then b else a,if reverse then a else b
            s.FreeLength,s.Stiffness,s.Damping=8,120,1920
            return s
        end
        local first,second=spring(false),spring(true)
        for _,swap in {false,true} do
            q.Position=p.Position-v(0,10,0)
            q.AssemblyLinearVelocity=Vector3.zero
            local weak,strong=if swap then second else first,if swap then first else second
            weak.MaxForce,strong.MaxForce=120,1000
            strong.Stiffness,weak.Stiffness=180,120
            workspace:StepPhysics(1/240)
            near(q.AssemblyLinearVelocity,Vector3.zero,"balanced shared load")
            near(weak:GetDebugAppliedForce(if swap then 0 else 1),v(0,120,0),"limited support")
            near(strong:GetDebugAppliedForce(if swap then 1 else 0),v(0,360,0),"remaining support")
        end
        first.Stiffness,second.Stiffness=120,120
        first.MaxForce,second.MaxForce=1000,1000
        first.Damping,second.Damping=1e6,1e6
        workspace:StepPhysics(1/240)
        near(first:GetDebugAppliedForce(1),v(0,240,0),"equal support")
        near(second:GetDebugAppliedForce(0),v(0,240,0),"equal reaction")
    "#);
}

#[test]
fn spring_holds_equilibrium_under_gravity_without_damping_drift() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        q.Position=p.Position-v(0,10,0)
        local joint=Instance.new("SpringConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        -- Extension 2 * stiffness 240 balances mass 8 * gravity 60.
        joint.FreeLength,joint.Stiffness,joint.Damping=8,240,1920
        workspace:StepPhysics(1/240)
        near(q.AssemblyLinearVelocity,Vector3.zero,"balanced spring")
        near(joint:GetDebugAppliedForce(1),v(0,480,0),"support")
        workspace:StepPhysics(.25)
        near(q.Position,p.Position-v(0,10,0),"steady extension")
        joint.MaxForce=240
        workspace:StepPhysics(1/240)
        near(q.AssemblyLinearVelocity,v(0,-.125,0),"force cap")
    "#);
}

#[test]
fn torsion_spring_damps_external_torque_in_the_same_substep() {
    run(r#"
        p.Anchored=true
        local q,b=body(6)
        local joint=Instance.new("TorsionSpringConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        joint.Stiffness,joint.Damping=0,1280
        local motor=Instance.new("Torque",q)
        motor.Attachment0=b
        motor.RelativeTo=Enum.ActuatorRelativeTo.World
        motor.Torque=v(0,128,256)
        -- Damping * dt equals Izz, so swing halves and twist is unchanged.
        workspace:StepPhysics(1/240)
        near(q.AssemblyAngularVelocity,v(0,.1,.1),"damped external swing")
        near(joint:GetDebugAppliedTorque(1),v(0,0,-128),"damper torque")
    "#);
}

#[test]
fn tiny_spring_preserves_compression_axis() {
    run(r#"
        p.Anchored=true
        for count=1,2 do
            local q,b=body(5e-7)
            for i=1,count do
                local s=Instance.new("SpringConstraint",q)
                s.Attachment0,s.Attachment1=a,b
                s.FreeLength,s.Stiffness,s.MaxForce=3,1000,48
            end
            step()
            near(q.AssemblyLinearVelocity,v(.1*count,0,0),"compressed springs "..count)
        end
    "#);
}

#[test]
fn tiny_spring_coincident_damping_follows_relative_motion() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.AssemblyLinearVelocity=v(-3,0,4)
        local s=Instance.new("SpringConstraint",q)
        s.Attachment0,s.Attachment1=a,b
        s.FreeLength,s.Stiffness,s.Damping,s.MaxForce=0,0,100,48
        step()
        near(q.AssemblyLinearVelocity,v(-2.94,0,3.92))
    "#);
}

#[test]
fn gravity_driven_distance_limits_catch_before_an_unreachable_floor() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Size=v(.25,.25,.25)
        q.CanCollide=true
        local floor=body(0)
        floor.Anchored,floor.CanCollide=true,true
        floor.Size=v(4,.25,4)
        floor.CustomPhysicalProperties=PhysicalProperties.new(1,0,1,1,100)
        for _,mode in {"rope","extension","compression"} do
            local j
            if mode=="rope" then
                j=Instance.new("RopeConstraint",workspace)
                j.Length,j.Restitution=4,0
                workspace.Gravity=28800
            else
                j=Instance.new("SpringConstraint",workspace)
                j.Stiffness,j.Damping=0,0
                j.LimitsEnabled,j.MaxLength,j.MinLength=true,4,2
                workspace.Gravity=14400
            end
            for _,rev in {false,true} do
                j.Attachment0,j.Attachment1=if rev then b else a,if rev then a else b
                local start=p.Position+v(0,if mode=="compression" then 3 else -3,0)
                q.Position=start
                q.AssemblyLinearVelocity=Vector3.zero
                floor.Position=start-v(0,1.5,0)
                step()
                near(q.Position,start-v(0,1,0),mode.." travel")
                near(q.AssemblyLinearVelocity,Vector3.zero,mode.." unreachable floor")
                -- Leave the loaded stop, then return halfway through a frame.
                q.AssemblyLinearVelocity=v(0,120,0)
                step()
                near(q.Position,start-v(0,1,0),mode.." return travel")
                near(q.AssemblyLinearVelocity,Vector3.zero,mode.." return speed")
            end
            j:Destroy()
        end
    "#);
}

#[test]
fn offset_spring_at_stop_cannot_spin_or_strike_a_post_from_preload() {
    run(r#"
        p.Anchored=true
        local q,b=body(3)
        q.Size=Vector3.one*.5
        q.CanCollide=true
        local post=body(0)
        post.Size=v(.25,4,1)
        post.CanCollide=true
        local j=Instance.new("SpringConstraint",workspace)
        j.LimitsEnabled,j.MaxLength,j.MinLength=true,4,2
        j.Stiffness,j.Damping=1e6,100
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            for _,sign in {-1,1} do
                local radius=3+sign
                local start=p.Position+v(radius,0,0)
                q.CFrame=CFrame.new(start)
                a.Position,b.Position=v(0,.125,0),v(0,.125,0)
                post.Position=start+v(sign*.5,0,0)
                j.FreeLength=radius+sign
                step()
                near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
                near(q.Position,start,"blocked position")
                near(q.CFrame.UpVector,Vector3.yAxis,"blocked rotation")
                near(q.AssemblyAngularVelocity,Vector3.zero,"blocked spin")
                near(j:GetDebugAppliedForce(1),Vector3.zero,"internal preload")
            end
        end
    "#);
}

#[test]
fn powered_spring_sweeps_only_to_the_reached_stop() {
    for sign in [-1, 1] {
        for post_distance in [0.75, 1.4] {
            run(&format!(r#"
                p.Anchored=true
                local q,b=body(3)
                q.Size=Vector3.one*.25
                q.Shape=Enum.PartType.Ball
                q.CanCollide=true
                local post=body(3+{sign}*{post_distance})
                post.Size=v(.25,4,.25)
                post.CanCollide=true
                local j=Instance.new("SpringConstraint",workspace)
                j.Attachment0,j.Attachment1=a,b
                j.LimitsEnabled,j.MaxLength,j.MinLength=true,4,2
                j.Stiffness,j.Damping,j.FreeLength=1e5,0,3+{sign}*2
                step()
                if {post_distance}>1 then
                    near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
                    near(q.Position,p.Position+v(3+{sign},0,0),"spring limit")
                    near(q.AssemblyLinearVelocity,Vector3.zero,"spring speed")
                else
                    assert(post.AssemblyLinearVelocity.X*{sign}>0,"missed reachable post")
                end
            "#));
        }
    }
}

#[test]
fn spring_stops_prevent_impacts_beyond_either_limit() {
    run(r#"
        p.Anchored=true
        local q,b=body(3)
        q.Size=v(.25,.25,.25)
        q.Shape=Enum.PartType.Ball
        q.CanCollide=true
        local post=body(0)
        post.Size=v(.25,4,.25)
        post.CanCollide=true
        local j=Instance.new("SpringConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.Stiffness,j.Damping=0,0
        j.LimitsEnabled,j.MaxLength,j.MinLength=true,4,2
        for _,case in {{-1,3},{1,3},{-1,2},{1,4}} do
            local sign,start=unpack(case)
            q.Position=p.Position+v(start,0,0)
            q.AssemblyLinearVelocity=v(sign*240,0,0)
            post.Position=p.Position+v(3+sign*1.4,0,0)
            post.AssemblyLinearVelocity=Vector3.zero
            step()
            near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
            near(q.Position,p.Position+v(3+sign,0,0),"spring limit")
            near(q.AssemblyLinearVelocity,Vector3.zero,"spring speed")
        end
    "#);
}

#[test]
fn spring_crosses_both_stops_in_one_step() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("SpringConstraint",workspace)
        j.Attachment0,j.Attachment1=a,b
        j.Stiffness,j.Damping=0,0
        j.LimitsEnabled,j.MaxLength,j.MinLength=true,2.5,1
        q.Position=p.Position+v(2,-1,0)
        q.AssemblyLinearVelocity=v(-300,300,0)
        step()
        -- Compression at (1,0), then extension at (1,sqrt(5.25)).
        local y=math.sqrt(5.25)
        local theta=math.atan2(y,1)+(4-y)/6.25
        local c,s=math.cos(theta),math.sin(theta)
        near(q.Position-p.Position,v(2.5*c,2.5*s,0))
        near(q.AssemblyLinearVelocity,v(-120*s,120*c,0))
    "#);
}

#[test]
fn passive_spring_releases_to_free_fall_then_catches_the_inner_stop() {
    run(r#"
        workspace.Gravity=72
        p.Anchored=true
        local q,b=body(0)
        local j=Instance.new("SpringConstraint",workspace)
        j.MaxForce=0
        j.LimitsEnabled,j.MinLength,j.MaxLength=true,2,5
        for _,reverse in {false,true} do
            j.Attachment0,j.Attachment1=if reverse then b else a,if reverse then a else b
            q.Position=p.Position+v(0,5,0)
            q.AssemblyLinearVelocity=Vector3.zero
            step()
            near(q.Position-p.Position,v(0,4.99,0),"released from outer stop")
            near(q.AssemblyLinearVelocity,v(0,-1.2,0),"free fall")
            q.AssemblyLinearVelocity=v(0,-480,0)
            step()
            near(q.Position-p.Position,v(0,2,0),"caught at inner stop")
            near(q.AssemblyLinearVelocity,Vector3.zero,"supported load")
        end
    "#);
}

#[test]
fn spring_and_rope_extension_stops_preserve_tangential_speed() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        for _,class in {"SpringConstraint","RopeConstraint"} do
            local j=Instance.new(class,workspace)
            j.Attachment0,j.Attachment1=a,b
            if class=="SpringConstraint" then
                j.Stiffness,j.Damping=0,0
                j.LimitsEnabled,j.MaxLength,j.MinLength=true,2,0
            else
                j.Length,j.Restitution=2,0
            end
            -- First half: reach (2,0). Second half: travel a 0.25 radian arc.
            q.Position=p.Position+v(1,-.5,0)
            q.AssemblyLinearVelocity=v(120,60,0)
            step()
            local c,s=math.cos(.25),math.sin(.25)
            near(q.Position-p.Position,v(2*c,2*s,0),class.." arc")
            near(q.AssemblyLinearVelocity,v(-60*s,60*c,0),class.." speed")
            j:Destroy()
        end
    "#);
}

#[test]
fn spring_compression_stop_catches_crossings_and_preserves_tangent() {
    run(r#"
        local q,b=body(2)
        local s=Instance.new("SpringConstraint",q)
        s.Attachment0,s.Attachment1=a,b
        s.Stiffness,s.Damping=0,0
        s.LimitsEnabled,s.MaxLength,s.MinLength=true,10,1
        p.Anchored=true
        q.AssemblyLinearVelocity=v(-240,0,0)
        step()
        near(q.Position-p.Position,v(1,0,0),"cannot swap sides")
        near(q.AssemblyLinearVelocity,Vector3.zero,"compression")
        q.Position=p.Position+v(2,-.5,0)
        q.AssemblyLinearVelocity=v(-120,60,0)
        step()
        near(q.Position-p.Position,v(1,.5,0),"remaining drift")
        near(q.AssemblyLinearVelocity,v(0,60,0),"tangent")
        q.Position=p.Position+v(2,1,0)
        q.AssemblyLinearVelocity=v(-240,0,0)
        step()
        near(q.Position-p.Position,v(-2,1,0),"grazing contact")
        p.Anchored=false
        s.Attachment0,s.Attachment1=b,a
        q.Position=p.Position+v(2,0,0)
        p.AssemblyLinearVelocity=v(90,0,0)
        q.AssemblyLinearVelocity=v(-150,0,0)
        step()
        near(q.Position-p.Position,v(1,0,0),"two free ends")
        near(p.AssemblyLinearVelocity,v(-30,0,0))
        near(q.AssemblyLinearVelocity,v(-30,0,0))
    "#);
}

#[test]
fn tiny_spring_minimum_length_separates_along_displacement() {
    run(r#"
        p.Anchored=true
        local q,b=body(-5e-7)
        local s=Instance.new("SpringConstraint",q)
        s.Attachment0,s.Attachment1=a,b
        s.Stiffness,s.Damping=0,0
        s.LimitsEnabled,s.MaxLength,s.MinLength=true,4,2
        step()
        near(q.Position-p.Position,v(-2,0,0))
    "#);
}

#[test]
fn spring_offset_applies_capped_opposite_impulses_and_torques() {
    run(r#"
        local q,b = body(10)
        a.Position,b.Position = v(0,1,0),v(0,1,0)
        local spring = Instance.new("SpringConstraint",workspace)
        spring.Attachment0,spring.Attachment1 = a,b
        spring.FreeLength,spring.Stiffness,spring.MaxForce = 3,1000,48
        step()
        near(spring:GetDebugAppliedForce(0),v(48,0,0),"spring load")
        near(spring:GetDebugAppliedForce(1),v(-48,0,0),"spring reaction")
        near(spring:GetDebugAppliedTorque(0),v(0,0,-48),"first moment")
        near(spring:GetDebugAppliedTorque(1),v(0,0,48),"second moment")
        near(p.AssemblyLinearVelocity,v(.1,0,0))
        near(q.AssemblyLinearVelocity,v(-.1,0,0))
        near(p.AssemblyAngularVelocity,v(0,0,-.15))
        near(q.AssemblyAngularVelocity,v(0,0,.15))
    "#);
}

#[test]
fn distance_stops_bounce_at_the_offset_attachment_not_the_center() {
    for class in ["RopeConstraint", "SpringConstraint"] {
        run(&format!(r#"
            p.Anchored = true
            local q,b = body(5)
            a.Position,b.Position = v(0,1,0),v(0,1,0)
            local joint = Instance.new("{class}",workspace)
            joint.Attachment0,joint.Attachment1 = a,b
            local bounce = 0
            if joint:IsA("RopeConstraint") then
                joint.Length,joint.Restitution = 5,.5
                bounce = .5
            else
                joint.LimitsEnabled,joint.MaxLength = true,5
            end
            q.AssemblyLinearVelocity = v(5,0,0)
            step()
            near(q.AssemblyLinearVelocity,v(5-2*(1+bounce),0,0))
            near(q.AssemblyAngularVelocity,v(0,0,3*(1+bounce)))
            near(q:GetVelocityAtPosition(b.WorldPosition),v(-5*bounce,0,0))
        "#));
    }
}

#[test]
fn stiff_spring_converges_without_unbounded_force_or_speed() {
    run(r#"
        p.Anchored = true
        local q,b = body(10)
        local spring = Instance.new("SpringConstraint",workspace)
        spring.Attachment0,spring.Attachment1 = a,b
        spring.FreeLength,spring.Stiffness,spring.Damping = 4,1e7,1000
        for i=1,20 do
            step()
            assert(q.AssemblyLinearVelocity.Magnitude < 361)
        end
        near(q.Position,v(4,50,0))
        near(q.AssemblyLinearVelocity,v(0,0,0))
    "#);
}

#[test]
fn branched_support_balances_offset_loads_and_releases_upward_rope() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local hub,b = body(0)
        hub.Position = v(0,45,0)
        local top = Instance.new("RodConstraint",workspace)
        top.Attachment0,top.Attachment1,top.Length = a,b,5
        local links = {}
        for _,x in {-1,1,0} do
            local at = Instance.new("Attachment",hub)
            at.Position = v(x,0,0)
            local q,c = body(x)
            q.Position = v(x,if x==0 then 48 else 42,0)
            local rope = Instance.new("RopeConstraint",workspace)
            rope.Attachment0,rope.Attachment1,rope.Length = at,c,3
            links[x] = rope
        end
        step()
        near(hub.AssemblyLinearVelocity,Vector3.zero,"held")
        near(hub.AssemblyAngularVelocity,Vector3.zero,"balanced")
        near(top:GetDebugAppliedForce(1),v(0,1440,0),"support")
        for x,j in links do
            near(j:GetDebugAppliedTorque(0),v(0,0,-480*x),"moment")
            near(j:GetDebugAppliedForce(1),v(0,480*math.abs(x),0),"branch")
        end
    "#)
}

#[test]
fn large_branch_releases_opposing_loads_and_balances_offset_torques() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local hub,b = body(0)
        hub.Position = v(0,46,0)
        local anchor = Instance.new("RodConstraint",workspace)
        anchor.Attachment0,anchor.Attachment1,anchor.Length = a,b,4
        local links = {}
        for i=1,60 do
            local x = if i%2==0 then 1 else -1
            local up = i>50
            local point = Instance.new("Attachment",hub)
            point.Position = v(x,0,0)
            local q,c = body(x)
            q.Position = hub.Position+v(x,if up then 3 else -3,0)
            q.CustomPhysicalProperties = PhysicalProperties.new(math.ceil(i/2)%3+1,0,0)
            local rope = Instance.new("RopeConstraint",workspace)
            rope.Attachment0,rope.Attachment1,rope.Length = point,c,3
            table.insert(links,{q,rope,up,x})
        end
        step()
        local total = 480
        for _,t in links do
            local q,j,up,x = unpack(t)
            local force = if up then 0 else q.AssemblyMass*60
            total += force
            near(q.AssemblyLinearVelocity,v(0,if up then -1 else 0,0),"release")
            near(j:GetDebugAppliedTorque(0),v(0,0,-x*force),"torque")
        end
        near(hub.AssemblyAngularVelocity,Vector3.zero,"balance")
        near(anchor:GetDebugAppliedForce(1),v(0,total,0),"support")
    "#)
}

#[test]
fn expanding_rope_ring_shares_tension_across_the_closing_link() {
    run(r#"
        p.Anchored = true
        local n = 60
        local points,links = {},{}
        for i=1,n do
            local angle = 2*math.pi*i/n
            local radial = v(math.cos(angle),0,math.sin(angle))
            local q,b = body(0)
            q.Position = p.Position + radial*10
            q.AssemblyLinearVelocity = radial*2
            points[i] = b
        end
        local half = math.sin(math.pi/n)
        for i=1,n do
            local j = Instance.new("RopeConstraint",workspace)
            j.Length = 20*half
            j.Attachment0,j.Attachment1 = points[i],points[i%n+1]
            links[i] = j
        end
        step()
        -- Two equal tensions supply each body's inward impulse.
        local tension = 8*2*60/(2*half)
        for i,j in links do
            near(points[i].Parent.AssemblyLinearVelocity,Vector3.zero,"ring velocity "..i)
            assert(math.abs(j.CurrentDistance-j.Length)<.0001,"ring length "..i)
            assert(math.abs(j:GetDebugAppliedForce(0).Magnitude/tension-1)<.0001,"ring tension "..i)
        end
    "#)
}

#[test]
fn socket_linked_ropes_resolve_competing_lengths_and_rebounds() {
    run(r#"
        p.Anchored=true
        local q,b=body(6)
        local r,c=body(6)
        local joint=Instance.new("BallSocketConstraint",workspace)
        joint.Attachment0,joint.Attachment1=b,c
        local function rope(tip)
            local j=Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1=a,tip
            return j
        end
        local first,second=rope(b),rope(c)
        for _,reverse in {false,true} do
            local tight,loose=if reverse then second else first,if reverse then first else second
            for _,length in {5,4} do
                tight.Length,tight.Restitution=4,.5
                loose.Length,loose.Restitution=length,1
                q.Position,r.Position=v(6,50,0),v(6,50,0)
                q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=v(6,0,0),v(6,0,0)
                step()
                local speed=if length==5 then -3 else -6
                for _,part in {q,r} do
                    near(part.Position,v(4,50,0),"catch position")
                    near(part.AssemblyLinearVelocity,v(speed,0,0),"rebound")
                end
                local active,inactive=if length==5 then tight else loose,if length==5 then loose else tight
                near(inactive:GetDebugAppliedForce(1),Vector3.zero,"released")
                near(active:GetDebugAppliedForce(1),v((speed-6)*960,0,0),"reaction")
            end
        end
    "#);
}

#[test]
fn parallel_ropes_release_the_looser_stop_before_rebound() {
    run(r#"
        p.Anchored = true
        local q,b = body(6)
        local function rope(x,y)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            return j
        end
        local first,second = rope(a,b),rope(b,a)
        for _,reverse in {false,true} do
            local tight,loose = if reverse then first else second,if reverse then second else first
            tight.Length,tight.Restitution = 4,.5
            loose.Length,loose.Restitution = 5,1
            q.Position = v(6,50,0)
            q.AssemblyLinearVelocity = v(6,0,0)
            step()
            near(q.Position,v(4,50,0),"shorter stop")
            near(q.AssemblyLinearVelocity,v(-3,0,0),"shorter rebound")
            near(loose:GetDebugAppliedForce(0),Vector3.zero,"slack")
            near(tight:GetDebugAppliedForce(if reverse then 1 else 0),v(-4320,0,0),"tight")
        end
    "#)
}

#[test]
fn redundant_anchored_ropes_share_one_impact_without_duplicate_rebound() {
    run(r#"
        p.Anchored = true
        local q,b = body(5)
        local function rope(x,y)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            j.Length,j.Restitution = 5,.5
            return j
        end
        local first,second = rope(a,b),rope(b,a)
        q.AssemblyLinearVelocity = v(6,0,0)
        step()
        near(q.AssemblyLinearVelocity,v(-3,0,0),"single rebound")
        near(first:GetDebugAppliedForce(1),v(-2160,0,0),"first half")
        near(second:GetDebugAppliedForce(0),v(-2160,0,0),"second half")
        step()
        near(first:GetDebugAppliedForce(1),Vector3.zero,"first released")
        near(second:GetDebugAppliedForce(0),Vector3.zero,"second released")
    "#)
}

#[test]
fn opposing_winches_balance_through_a_shared_socket() {
    run(r#"
        p.Anchored=true
        local q,b=body(5)
        local r,c=body(5)
        local joint=Instance.new("BallSocketConstraint",workspace)
        joint.Attachment0,joint.Attachment1=b,c
        local function motor(tip)
            local j=Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1=a,tip
            j.Length,j.WinchSpeed,j.WinchEnabled=10,2,true
            return j
        end
        local left,right=motor(b),motor(c)
        for _,reverse in {false,true} do
            local strong,weak=if reverse then right else left,if reverse then left else right
            for _,case in {{5000,-2,-2040},{600,-.5,-600},{120,0,-120}} do
                local cap,speed,force=unpack(case)
                q.Position,r.Position=v(5,50,0),v(5,50,0)
                q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
                strong.WinchTarget,strong.WinchForce=4,cap
                weak.WinchTarget,weak.WinchForce=6,120
                step()
                near(q.AssemblyLinearVelocity,v(speed,0,0),"first body")
                near(r.AssemblyLinearVelocity,v(speed,0,0),"second body")
                near(strong:GetDebugAppliedForce(1),v(force,0,0),"pull")
                near(weak:GetDebugAppliedForce(1),v(120,0,0),"opposition")
            end
        end
    "#);
}

#[test]
fn parallel_winches_with_opposing_targets_respect_the_weaker_force_cap() {
    run(r#"
        p.Anchored = true
        local q,b = body(5)
        local function winch()
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = a,b
            j.Length,j.WinchSpeed,j.WinchEnabled = 10,2,true
            return j
        end
        local first,second = winch(),winch()
        for _,reverse in {false,true} do
            local strong,weak = if reverse then second else first,if reverse then first else second
            strong.WinchTarget,strong.WinchForce = 4,5000
            weak.WinchTarget,weak.WinchForce = 6,120
            q.Position,q.AssemblyLinearVelocity = v(5,50,0),Vector3.zero
            step()
            near(q.AssemblyLinearVelocity,v(-2,0,0),"strong command")
            near(weak:GetDebugAppliedForce(1),v(120,0,0),"weak cap")
            near(strong:GetDebugAppliedForce(1),v(-1080,0,0),"counterforce")
        end
    "#)
}

#[test]
fn parallel_winches_share_the_load_and_redistribute_a_capped_reaction() {
    run(r#"
        local q,b = body(5)
        local function motor(x,y)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            j.Length,j.WinchTarget,j.WinchSpeed = 10,4,4
            j.WinchEnabled,j.WinchForce = true,10000
            return j
        end
        local left,right = motor(a,b),motor(b,a)
        for _,limit in {10000,120} do
            left.WinchForce = limit
            p.Position,q.Position = v(0,50,0),v(5,50,0)
            p.AssemblyLinearVelocity,q.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            step()
            near(p.AssemblyLinearVelocity,v(2,0,0),"first body")
            near(q.AssemblyLinearVelocity,v(-2,0,0),"second body")
            local share = math.min(480,limit)
            near(left:GetDebugAppliedForce(0),v(share,0,0),"first motor")
            near(right:GetDebugAppliedForce(1),v(960-share,0,0),"second motor")
        end
    "#)
}

#[test]
fn closed_triangle_winch_respects_both_rods_and_conserves_momentum() {
    run(r#"
        local q,b = body(3)
        local r,c = body(0)
        local function rod(x,y,length)
            local j = Instance.new("RodConstraint",workspace)
            j.Attachment0,j.Attachment1,j.Length = x,y,length
        end
        rod(a,b,3)
        rod(c,a,4)
        local motor = Instance.new("RopeConstraint",workspace)
        motor.Length,motor.WinchTarget,motor.WinchSpeed,motor.WinchEnabled = 10,4,5,true
        for _,reverse in {false,true} do
            motor.Attachment0,motor.Attachment1 = if reverse then c else b,if reverse then b else c
            for _,cap in {1e5,800} do
                p.Position,q.Position,r.Position = v(0,50,0),v(3,50,0),v(0,54,0)
                p.AssemblyLinearVelocity,q.AssemblyLinearVelocity,r.AssemblyLinearVelocity =
                    Vector3.zero,Vector3.zero,Vector3.zero
                motor.WinchForce = cap
                step()
                -- Removing the two rod directions leaves inverse mass
                -- (2 - (.6^2 + .8^2)/2)/8 along the hypotenuse.
                local force = math.min(cap,1600)
                near(motor:GetDebugAppliedForce(if reverse then 1 else 0),
                    v(-.6,.8,0)*force,"winch reaction")
                near(p.AssemblyLinearVelocity+q.AssemblyLinearVelocity+r.AssemblyLinearVelocity,
                    Vector3.zero,"momentum")
                assert(math.abs((p.Position-q.Position).Magnitude-3)<.0001)
                assert(math.abs((p.Position-r.Position).Magnitude-4)<.0001)
            end
        end
    "#)
}

#[test]
fn large_branch_network_supports_multiple_levels_and_a_capped_winch() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local hub,b = body(0)
        local motor = Instance.new("RopeConstraint",workspace)
        motor.Attachment0,motor.Attachment1 = a,b
        motor.Length,motor.WinchTarget,motor.WinchSpeed,motor.WinchEnabled = 10,4,2,true
        local parts,links = {hub},{}
        local function connect(parent,depth)
            local q,c = body(0)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = parent,c
            j.Length = 2
            table.insert(parts,q)
            table.insert(links,{j,depth})
            return c
        end
        for i=1,12 do
            local branch = connect(b,1)
            for k=1,5 do connect(branch,2) end
        end
        for _,speed in {2,-.5} do
            local force = 480*(speed+1)
            motor.WinchForce = if speed>0 then 1e6 else force*#parts
            for i,q in parts do
                local depth = if i==1 then 0 else links[i-1][2]
                q.Position,q.AssemblyLinearVelocity = v(0,45-depth*2,0),Vector3.zero
            end
            step()
            near(motor:GetDebugAppliedForce(1),v(0,force*#parts,0),"total load")
            for i,q in parts do
                near(q.AssemblyLinearVelocity,v(0,speed,0),"payload "..i)
            end
            for _,entry in links do
                local count = if entry[2]==1 then 6 else 1
                near(entry[1]:GetDebugAppliedForce(1),v(0,force*count,0),"branch load")
            end
        end
    "#)
}

#[test]
fn branching_winch_accounts_for_every_taut_payload_but_not_slack_branches() {
    run(r#"
        workspace.Gravity = 60
        p.Anchored = true
        local hub,b = body(0)
        local winch = Instance.new("RopeConstraint",workspace)
        winch.Attachment0,winch.Attachment1 = a,b
        winch.Length,winch.WinchTarget,winch.WinchSpeed,winch.WinchEnabled = 12,3,2,true
        local parts,links = {},{}
        for i=1,5 do
            local q,c = body(0)
            q.CustomPhysicalProperties = PhysicalProperties.new(i,0,0)
            local j = Instance.new(if i==2 then "RodConstraint" else "RopeConstraint",workspace)
            j.Length = if i==5 then 10 else i
            j.Attachment0,j.Attachment1 = if i%2==0 then c else b,if i%2==0 then b else c
            parts[i],links[i] = q,j
        end
        for _,case in {{1e5,2,15840},{2640,-.5,2640}} do
            hub.Position,hub.AssemblyLinearVelocity = v(0,45,0),Vector3.zero
            for i,q in parts do
                q.Position,q.AssemblyLinearVelocity = v(0,45-i,0),Vector3.zero
            end
            local cap,speed,force = unpack(case)
            winch.WinchForce = cap
            step()
            near(hub.AssemblyLinearVelocity,v(0,speed,0),"hub")
            near(winch:GetDebugAppliedForce(1),v(0,force,0),"motor")
            for i,q in parts do
                local dy = if i==5 then -1 else speed
                near(q.AssemblyLinearVelocity,v(0,dy,0),"branch "..i)
                near(links[i]:GetDebugAppliedForce(i%2),v(0,480*i*(dy+1),0),"reaction "..i)
            end
        end
    "#)
}

#[test]
fn coupled_winches_rebalance_when_one_reaches_its_force_limit() {
    run(r#"
        p.Anchored = true
        local q,b = body(5)
        local r,c = body(10)
        local function motor(x,y,cap)
            local j = Instance.new("RopeConstraint",workspace)
            j.Attachment0,j.Attachment1 = x,y
            j.Length,j.WinchEnabled,j.WinchSpeed,j.WinchForce = 10,true,4,cap
            return j
        end
        local upper,lower = motor(a,b,1e5),motor(c,b,480)
        upper.WinchTarget = 5
        for _,sign in {-1,1} do
            q.Position,r.Position = v(5,50,0),v(10,50,0)
            q.AssemblyLinearVelocity,r.AssemblyLinearVelocity = Vector3.zero,Vector3.zero
            lower.WinchTarget = 5+sign
            step()
            near(q.AssemblyLinearVelocity,Vector3.zero,"upper holds")
            near(r.AssemblyLinearVelocity,v(sign,0,0),"limited lower drive")
            near(lower:GetDebugAppliedForce(0),v(480*sign,0,0),"lower budget")
            near(upper:GetDebugAppliedForce(1),v(480*sign,0,0),"upper reaction")
        end
    "#)
}

#[test]
fn winch_drives_the_whole_linked_load_with_one_force_budget() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        local r,c=body(0)
        r.CustomPhysicalProperties=PhysicalProperties.new(3,0,0)
        local winch=Instance.new("RopeConstraint",workspace)
        winch.Attachment0,winch.Attachment1=a,b
        winch.Length,winch.WinchSpeed,winch.WinchEnabled=10,3,true
        for _,kind in {"RodConstraint","RopeConstraint","BallSocketConstraint"} do
            local link=Instance.new(kind,workspace)
            link.Attachment0,link.Attachment1=c,b
            local y=45
            if kind~="BallSocketConstraint" then
                link.Length=4
                y=41
            end
            for _,case in {{5,1e5,0,1920},{4,1e5,3,7680},{4,960,-.5,960}} do
                q.Position,r.Position=v(0,45,0),v(0,y,0)
                q.AssemblyLinearVelocity,r.AssemblyLinearVelocity=Vector3.zero,Vector3.zero
                local target,cap,speed,force=unpack(case)
                winch.WinchTarget,winch.WinchForce=target,cap
                step()
                near(q.AssemblyLinearVelocity,v(0,speed,0),kind.." winch")
                near(r.AssemblyLinearVelocity,v(0,speed,0),kind.." payload")
                near(r.Position,v(0,y+speed/60,0),kind.." displacement")
                near(winch:GetDebugAppliedForce(1),v(0,force,0),"winch force")
                near(link:GetDebugAppliedForce(0),v(0,.75*force,0),"load force")
            end
            link:Destroy()
        end
    "#)
}

#[test]
fn rope_winch_holds_gravity_and_respects_force_at_an_offset() {
    run(r#"
        workspace.Gravity=60
        p.Anchored=true
        local q,b=body(0)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Length,rope.WinchTarget,rope.WinchSpeed=15,10,6
        rope.WinchEnabled=true
        for _,reverse in {false,true} do
            rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
            local side=if reverse then 0 else 1
            q.CFrame=p.CFrame*CFrame.new(0,-10,0)
            b.Position=Vector3.zero
            q.AssemblyLinearVelocity,q.AssemblyAngularVelocity=Vector3.zero,Vector3.zero
            rope.WinchForce=480
            workspace:StepPhysics(1/240)
            near(q.AssemblyLinearVelocity,Vector3.zero,"hold")
            near(rope:GetDebugAppliedForce(side),v(0,480,0),"support")
            near(rope:GetDebugAppliedForce(1-side),v(0,-480,0),"anchor")
            rope.WinchForce=240
            workspace:StepPhysics(1/240)
            near(q.AssemblyLinearVelocity,v(0,-.125,0),"limited")
            q.CFrame=p.CFrame*CFrame.new(-2,-10,0)
            q.AssemblyLinearVelocity=Vector3.zero
            b.Position=v(2,0,0)
            rope.WinchForce=480
            workspace:StepPhysics(1/240)
            -- The inverse mass at the attachment is 1/8 + 4/(16/3).
            near(q.AssemblyLinearVelocity,v(0,-1.5/7,0),"offset center")
            near(q.AssemblyAngularVelocity,v(0,0,.75/7),"offset spin")
            near(q:GetVelocityAtPosition(b.WorldPosition),Vector3.zero,"held attachment")
            near(rope:GetDebugAppliedTorque(side),v(0,0,960/7),"lever torque")
        end
    "#);
}

#[test]
fn rope_winch_transmits_external_load_without_canceling_shared_free_fall() {
    run(r#"
        workspace.Gravity=60
        local q,b=body(10)
        q.Size=v(4,2,2)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=a,b
        rope.Length,rope.WinchTarget,rope.WinchForce=15,10,1000
        rope.WinchEnabled=true
        local force=Instance.new("VectorForce",q)
        force.Attachment0=b
        force.RelativeTo=Enum.ActuatorRelativeTo.World
        force.Force=v(720,0,0)
        workspace:StepPhysics(1/240)
        -- Shared acceleration is 720/(8+16); the winch carries 8*30.
        near(p.AssemblyLinearVelocity,v(.125,-.25,0),"light end")
        near(q.AssemblyLinearVelocity,p.AssemblyLinearVelocity,"heavy end")
        near(rope:GetDebugAppliedForce(0),v(240,0,0),"pull")
        near(rope:GetDebugAppliedForce(1),v(-240,0,0),"reaction")
        rope.WinchEnabled=false
        workspace:StepPhysics(1/240)
        near(q.AssemblyLinearVelocity-p.AssemblyLinearVelocity,v(.1875,0,0),"slack")
        near(rope:GetDebugAppliedForce(0),Vector3.zero,"no stale reading")
    "#);
}

#[test]
fn coincident_winch_drives_linked_payloads_with_one_force_limit() {
    run(r#"
        p.Anchored=true
        for _,kind in {"RodConstraint","BallSocketConstraint"} do
            local q,b=body(0)
            local r,c=body(0)
            local link=Instance.new(kind,q)
            if kind=="RodConstraint" then
                r.Position=v(0,46,0)
                link.Length=4
            end
            link.Attachment0,link.Attachment1=b,c
            local rope=Instance.new("RopeConstraint",q)
            rope.Attachment0,rope.Attachment1=a,b
            rope.Length,rope.WinchEnabled,rope.WinchForce=10,true,480
            rope.WinchTarget,rope.WinchSpeed=4,2
            step()
            near(q.AssemblyLinearVelocity,v(0,.5,0),kind.." driven")
            near(r.AssemblyLinearVelocity,v(0,.5,0),kind.." payload")
            near(rope:GetDebugAppliedForce(1),v(0,480,0),kind.." motor")
            near(link:GetDebugAppliedForce(1),v(0,240,0),kind.." reaction")
            q:Destroy()
            r:Destroy()
        end
    "#)
}

#[test]
fn coincident_winch_extends_and_brakes_along_relative_motion() {
    run(r#"
        p.Anchored=true
        for _,reverse in {false,true} do
            for _,moving in {false,true} do
                local q,b=body(0)
                local rope=Instance.new("RopeConstraint",q)
                rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
                rope.Length,rope.WinchEnabled,rope.WinchForce=10,true,480
                rope.WinchTarget,rope.WinchSpeed=4,2
                if moving then q.AssemblyLinearVelocity=v(-3,0,4) end
                step()
                local expected=if moving then v(-2.4,0,3.2) else v(0,if reverse then -1 else 1,0)
                near(q.AssemblyLinearVelocity,expected,"coincident motor")
                near(q.Position-p.Position,expected/60,"first step")
                assert(math.abs(rope:GetDebugAppliedForce(1).Magnitude-480)<.01)
                q:Destroy()
            end
        end
    "#);
}

#[test]
fn weak_winch_catches_outward_flight_before_unreachable_posts() {
    run(r#"
        p.Anchored=true
        local q,b=body(3)
        q.Shape=Enum.PartType.Ball
        q.Size=Vector3.one*.25
        q.CanCollide=true
        local post=body(4.4)
        post.Size=v(.25,4,.25)
        post.CanCollide=true
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Length,rope.Restitution=4,0
        rope.WinchEnabled,rope.WinchTarget,rope.WinchSpeed=true,2,10
        rope.WinchForce=q.AssemblyMass*60
        for _,reverse in {false,true} do
            rope.Attachment0,rope.Attachment1=if reverse then b else a,if reverse then a else b
            for _,start in {3,4} do
                q.Position=p.Position+v(start,0,0)
                q.AssemblyLinearVelocity=v(240,0,0)
                step()
                near(post.AssemblyLinearVelocity,Vector3.zero,"unreachable post")
                assert(rope.CurrentDistance<=4.0001 and rope.CurrentDistance>3.98,"rope limit")
                assert(q.AssemblyLinearVelocity.X<=.001 and q.AssemblyLinearVelocity.X>=-1.001,"reel speed")
            end
        end
        post.Position=p.Position+v(3.75,0,0)
        q.Position=p.Position+v(3,0,0)
        q.AssemblyLinearVelocity=v(240,0,0)
        step()
        assert(post.AssemblyLinearVelocity.X>0,"missed reachable post")
    "#);
}

#[test]
fn weak_winch_keeps_rope_rebound_and_remaining_travel() {
    run(r#"
        p.Anchored=true
        local q,b=body(3)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1=a,b
        rope.Length,rope.Restitution=4,.5
        rope.WinchEnabled,rope.WinchTarget,rope.WinchSpeed=true,2,10
        rope.WinchForce=q.AssemblyMass*60
        q.AssemblyLinearVelocity=v(241,0,0)
        step()
        -- Motor removes 1 stud/s. Hit at 1/240 s, then rebound for 3/240 s.
        near(q.AssemblyLinearVelocity,v(-120,0,0),"rebound speed")
        near(q.Position-p.Position,v(2.5,0,0),"remaining travel")
    "#);
}

#[test]
fn rope_winch_reels_both_ways_and_preserves_slack_when_off() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        local rope=Instance.new("RopeConstraint",p)
        rope.Attachment0,rope.Attachment1 = a,b
        rope.Length=15
        rope.WinchEnabled=true
        rope.WinchForce=1e6
        rope.WinchResponsiveness=45
        rope.WinchSpeed=6
        rope.WinchTarget=4
        step()
        near(p.AssemblyLinearVelocity,v(6,0,0),"pull")
        assert(math.abs(rope.CurrentDistance-9.9)<.001,rope.CurrentDistance)
        rope.WinchTarget=12
        step()
        near(p.AssemblyLinearVelocity,v(-6,0,0),"release")
        rope.WinchEnabled=false
        p.AssemblyLinearVelocity=v(1,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"slack")
        rope.WinchSpeed=-2
        assert(rope.WinchSpeed==0,"negative winch speed")
        rope.WinchEnabled=true
        p.AssemblyLinearVelocity=v(0,0,0)
        step()
        near(p.AssemblyLinearVelocity,v(0,0,0),"stopped")
    "#);
}

#[test]
fn rope_winch_shares_a_finite_motor_impulse_and_settles_at_target() {
    run(r#"
        local q,b = body(10)
        q.Size = v(4,2,2)
        local rope=Instance.new("RopeConstraint",workspace)
        rope.Attachment0,rope.Attachment1 = a,b
        rope.Length=20
        rope.WinchEnabled=true
        rope.WinchTarget=6
        rope.WinchSpeed=12
        rope.WinchForce=480
        step()
        near(p.AssemblyLinearVelocity,v(1,0,0),"force budget")
        near(q.AssemblyLinearVelocity,v(-.5,0,0),"opposite force")
        rope.WinchForce=1e6
        workspace:StepPhysics(1)
        assert(math.abs(rope.CurrentDistance-6)<.002,rope.CurrentDistance)
        assert(math.abs((q.Position.X*2+p.Position.X)/3-20/3)<.001)
    "#);
}

#[test]
fn ball_socket_pins_both_attachment_positions_without_locking_free_spin() {
    run(r#"
        local q,b=body(8)
        p.Anchored=true
        a.Position=v(1,2,0)
        b.Position=v(-1,0,0)
        q.AssemblyAngularVelocity=v(3,0,0)
        q.AssemblyLinearVelocity=v(0,3,2)
        local joint=Instance.new("BallSocketConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        step()
        near(a.WorldPosition,b.WorldPosition,"socket positions")
        near(q:GetVelocityAtPosition(b.WorldPosition),v(0,0,0),"socket velocity")
        assert(math.abs(q.AssemblyAngularVelocity.X-3)<.001,"free spin")
        joint.Enabled=false
        q.AssemblyLinearVelocity=v(30,0,0)
        step()
        assert((b.WorldPosition-a.WorldPosition).Magnitude>.4,"detached")
    "#)
}

#[test]
fn ball_socket_limits_swing_twist_and_bounces_only_at_outward_limit() {
    run(r#"
        local q,b=body(0)
        p.Anchored=true
        local joint=Instance.new("BallSocketConstraint",p)
        joint.Attachment0,joint.Attachment1=a,b
        joint.LimitsEnabled=true
        joint.UpperAngle=30
        joint.Restitution=.5
        q.CFrame = CFrame.new(0,50,0)*CFrame.Angles(0,0,math.rad(60))
        q.AssemblyAngularVelocity=v(0,0,4)
        step()
        assert(math.abs(a.WorldAxis:Dot(b.WorldAxis)-math.cos(math.rad(30)))<.001)
        near(q.AssemblyAngularVelocity,v(0,0,-2),"swing rebound")
        joint.TwistLimitsEnabled=true
        joint.TwistLowerAngle=-20
        joint.TwistUpperAngle=10
        q.AssemblyAngularVelocity=v(0,0,0)
        for _,case in ipairs({{-90,-20},{55,10},{-4,-4}}) do
            q.CFrame=CFrame.new(0,50,0)*CFrame.Angles(math.rad(case[1]),0,0)
            step()
            local angle=math.atan2(b.WorldSecondaryAxis.Z,b.WorldSecondaryAxis.Y)
            assert(math.abs(math.deg(angle)-case[2])<.01,math.deg(angle))
        end
    "#)
}

#[test]
fn received_socket_torque_drives_physics_and_tracks_updates() {
    check_received_socket_torque(false);
    check_received_socket_torque(true);
}

fn check_received_socket_torque(shared: bool) {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version:3, flags:0, enums:vec![], classes:vec![], properties:vec![], events:vec![],
        strings:vec![], names:vec![], lr_types:vec![], parent_property_id:0, decoded_bytes:0 };
    let context = ProjectionContext::new(&schema, Default::default()).unwrap();
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    ctx.borrow_mut().tolerate_unknown_sets = true;
    let socket = json!({
        "id":"socket","class_name":"BallSocketConstraint","name":"Socket","parent":"ws",
        "properties":{"Enabled":true}
    });
    let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":3,"nodes":[socket]})).unwrap();
    let view = SharedWorldView::projected(store.view(),context.clone());
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"set","sequence":1,"id":"socket","fields":{"MaxFrictionTorque":0}},
        {"kind":"set","sequence":2,"id":"socket","fields":{"MaxFrictionTorqueXml":32}},
        {"kind":"create","sequence":3,"node":socket}
    ]}),shared.then_some(&view)).unwrap();
    lua.load(r#"
        workspace.Gravity=0
        joint=workspace.Socket
        p=Instance.new("Part",workspace)
        p.Size=Vector3.new(2,2,2)
        p.Position=Vector3.new(0,50,0)
        p.CanCollide=false
        p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
        local anchor=p:Clone()
        anchor.Anchored=true
        anchor.Parent=workspace
        joint.Attachment0=Instance.new("Attachment",anchor)
        joint.Attachment1=Instance.new("Attachment",p)
        p.AssemblyAngularVelocity=Vector3.new(6,0,0)
        torqueChanges=0
        joint:GetPropertyChangedSignal("MaxFrictionTorque"):Connect(function() torqueChanges+=1 end)
        function check(torque, expected)
            workspace:StepPhysics(1/60)
            local speed=p.AssemblyAngularVelocity.X
            assert(math.abs(speed-expected)<.001,tostring(speed))
            assert(joint.MaxFrictionTorque==torque)
            local copy=joint:Clone()
            assert(copy.MaxFrictionTorque==torque)
            copy:Destroy()
        end
        -- I = 8*(2^2+2^2)/12, so 32 units of torque remove .1 rad/s.
        check(32,5.9)
    "#).exec().unwrap();
    for (sequence, key, torque, expected, changes) in [
        (4,"MaxFrictionTorque",0,5.9,1),
        (5,"MaxFrictionTorqueXml",64,5.7,2),
        (6,"MaxFrictionTorque",64,5.5,2),
        (7,"MaxFrictionTorqueXml",0,5.5,3),
    ] {
        let delta = json!({
            "version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"socket","fields":{(key):torque}}
            ]
        });
        store.apply_delta(&delta).unwrap();
        let view = SharedWorldView::projected(store.view(),context.clone());
        world::apply_delta_with_lua(&lua,&ctx,&delta,shared.then_some(&view)).unwrap();
        let report = crate::rust_host::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        lua.load(format!("check({torque},{expected}); assert(torqueChanges=={changes},torqueChanges)"))
            .exec().unwrap_or_else(|e| panic!("shared={shared} sequence={sequence}: {e}"));
    }
    lua.load("joint.MaxFrictionTorque=32; check(32,5.4)").exec().unwrap();
}

#[test]
fn ball_socket_friction_stops_an_offset_arm_in_one_step() {
    run(r#"
        p.Anchored=true
        local q,b=body(0)
        q.Position=p.Position-v(0,10,0)
        b.Position=v(0,10,0)
        local joint=Instance.new("BallSocketConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        joint.MaxFrictionTorque=1e8
        q.AssemblyAngularVelocity=v(2,0,0)
        q.AssemblyLinearVelocity=v(0,0,-20)
        step()
        near(q.AssemblyAngularVelocity,v(0,0,0),"offset spin")
        near(q.AssemblyLinearVelocity,v(0,0,0),"offset travel")
        near(a.WorldPosition,b.WorldPosition,"pin")
    "#)
}

#[test]
fn ball_socket_shares_corrections_and_caps_frictional_torque() {
    run(r#"
        local q,b=body(6)
        q.Size=v(4,2,2)
        local joint=Instance.new("BallSocketConstraint",workspace)
        joint.Attachment0,joint.Attachment1=a,b
        joint.MaxFrictionTorque=32
        p.AssemblyAngularVelocity=v(6,0,0)
        p.AssemblyLinearVelocity=v(6,0,0)
        step()
        near(a.WorldPosition,b.WorldPosition,"joined")
        near(p.Position,v(4+2/60,50,0),"center preserved")
        near(q.AssemblyLinearVelocity,v(2,0,0),"momentum")
        near(p.AssemblyLinearVelocity,q.AssemblyLinearVelocity,"matched speed")
        near(p.AssemblyAngularVelocity,v(5.9,0,0),"friction cap")
        near(q.AssemblyAngularVelocity,v(.05,0,0),"opposite friction")
        joint.MaxFrictionTorque=1e6
        step()
        near(p.AssemblyAngularVelocity,v(2,0,0),"settled")
        near(q.AssemblyAngularVelocity,p.AssemblyAngularVelocity,"no reversal")
    "#)
}

#[test]
fn automatic_socket_wakes_the_whole_chain_from_either_end() {
    for reverse in [false, true] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("reverse", reverse).unwrap();
        lua.load(
            r#"
            workspace.Gravity=0
            local function part()
                local p=Instance.new("Part",workspace)
                p.CFrame=CFrame.new(0,100,0)
                p.CanCollide=false
                return p,Instance.new("Attachment",p)
            end
            p,a=part()
            q,b=part()
            r,c=part()
            s,d=part()
            local function join(x,y,enabled)
                local joint=Instance.new("BallSocketConstraint",workspace)
                joint.Attachment0=x
                joint.Attachment1=y
                joint.Enabled=enabled
            end
            join(b,c,true)
            join(a,b,true)
            join(c,d,false)
            local source=if reverse then r else p
            source.AssemblyLinearVelocity=Vector3.new(6,0,0)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(r#"
            local x,y,z=p.AssemblyLinearVelocity.X,q.AssemblyLinearVelocity.X,r.AssemblyLinearVelocity.X
            assert(math.abs(x+y+z-6)<1e-4, ("lost momentum: %f, %f, %f"):format(x,y,z))
            assert(math.abs(x-2)<.001 and math.abs(y-2)<.001 and math.abs(z-2)<.001)
            assert(math.abs(p.Position.X-r.Position.X)<.0001)
            assert(math.abs(p.Position.X+q.Position.X+r.Position.X-0.1)<1e-4)
            assert(s.Position.X==0 and s.AssemblyLinearVelocity.X==0)
        "#).exec().unwrap();
    }
}

#[test]
fn moving_parts_and_clones_agree_with_script_poses_and_do_not_refire_aliases() {
    run(r#"
        p.AssemblyAngularVelocity=v(.8,1.2,-2.1)
        p.AssemblyLinearVelocity=v(1,2,3)
        for i=1,5 do
            step()
            local q=p:Clone()
            local reference=Instance.new("Part")
            reference.CFrame=p.CFrame
            for _,name in {"Position","Orientation","Rotation"} do
                assert(p[name]==reference[name], name.." read disagrees with CFrame")
                assert(p[name]==q[name], name.." not cloned")
            end
            q:Destroy()
            reference:Destroy()
            local n=0
            local c=p:GetPropertyChangedSignal("Position"):Connect(function() n+=1 end)
            p.CFrame=p.CFrame
            c:Disconnect()
            assert(n==0, "no-op frame write fired Position")
        end
    "#)
}

#[test]
fn projected_and_materialized_physics_poses_keep_independent_revisions() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::world::WorldStore;
    let snapshot = json!({"version":1,"sequence":17,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
        {"id":"part","class_name":"Part","name":"Part","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":IDENTITY_ROT}},
            "Position":{"$vector3":[20,0,0]},
            "Orientation":{"$vector3":[10,0,0]},
            "Rotation":{"$vector3":[0,0,10]}
        },"property_revisions":{"CFrame":5,"Position":8,"Orientation":4,"Rotation":5}}
    ]});
    let projection = ProjectionContext::from_parts(Default::default(), Default::default());
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    for shared in [false, true] {
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap(),
        ));
        let pose = physics_pose::Motion {
            position: [3., 2., 1.],
            rotation: IDENTITY_ROT,
            linear: [0.; 3],
            angular: [0.; 3],
        };
        pose.publish(&ctx, "part", None).unwrap();
        let get = |key| world::get_property(&ctx, "part", key).unwrap();
        assert_eq!(get("Position"), json!({"$vector3":[3.,2.,1.]}));
        for key in ["Orientation", "Rotation"] {
            assert_eq!(get(key), json!({"$vector3":[0.,0.,0.]}));
        }
        {
            let w = ctx.borrow();
            let fields = world::local_fields(&w, "part").unwrap();
            assert!(fields.contains_key("Position"), "shared={shared}");
            assert!(!fields.contains_key("Orientation"));
            assert!(!fields.contains_key("Rotation"));
        }
        {
            let mut w = ctx.borrow_mut();
            let d = w.nodes.pose_data_mut("part").unwrap();
            d.revisions.insert("CFrame".into(), 12);
        }
        pose.publish(&ctx, "part", None).unwrap();
        assert!(!world::local_fields(&ctx.borrow(), "part")
            .unwrap()
            .contains_key("Position"));
        assert_eq!(get("Position"), json!({"$vector3":[3.,2.,1.]}));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load("assert(workspace.Part.Position==Vector3.new(3,2,1))")
            .exec()
            .unwrap();
    }
}

#[test]
fn indexed_drives_resolve_welded_reference_parts_and_keep_filters() {
    run(r#"
        local checks={}
        for i=1,12 do
            local base=body(i*20)
            local passenger,b=body(i*20+4)
            base.RootPriority=99
            passenger.CFrame=passenger.CFrame*CFrame.Angles(0,0,math.pi/2)
            local weld=Instance.new("WeldConstraint",base)
            weld.Part0,weld.Part1=base,passenger
            local driven,u=body(i*20+8)
            local d=Instance.new("LinearVelocity",driven)
            d.Attachment0,d.Attachment1=u,b
            d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            d.VectorVelocity=v(i*3,0,0)
            d.ForceLimitsEnabled=false
            d.ReactionForceEnabled=true
            checks[i]={base,passenger,driven}
        end
        step()
        for i,t in checks do
            near(t[1].AssemblyLinearVelocity,v(0,-i,0),"reaction on weld")
            near(t[2].AssemblyLinearVelocity,v(0,-i,0),"reacting child")
            near(t[3].AssemblyLinearVelocity,v(0,2*i,0),"driven")
        end
        local base,passenger,driven=table.unpack(checks[4])
        local position=base.Position
        driven.AssemblyLinearVelocity=Vector3.zero
        workspace:StepPhysics(1/60,{driven})
        near(driven.AssemblyLinearVelocity,v(0,8,0),"filtered reference")
        near(base.Position,position,"filtered base unchanged")
        near(passenger.AssemblyLinearVelocity,v(0,-4,0),"filtered passenger unchanged")
    "#)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "repeatable idle CPU measurement; run explicitly"]
fn measure_warm_idle_physics() {
    fn ns() -> u64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts points to a writable timespec for the entire call.
        let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        assert_eq!(status, 0);
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }
    let (lua, ctx, _sched) = tests::setup_world(vec![]);
    step_auto(&lua, &ctx, 1. / 60.).unwrap();
    let start = ns();
    let n = 300_000;
    for _ in 0..n {
        step_auto(&lua, &ctx, 1. / 60.).unwrap();
    }
    let cost = (ns() - start) / n;
    assert_eq!(ensure_state(&lua).borrow().runs, 0);
    println!("IDLE calls={n} cpu_ns={cost}");
}

#[test]
fn replacing_the_world_in_place_resets_motion_and_old_contacts() {
    let (lua, ctx, _sched) = tests::setup_world(vec![]);
    step_auto(&lua, &ctx, 1. / 60.).unwrap();
    let state = ensure_state(&lua);
    state.borrow_mut().active_touches.insert(
        "ws".into(),
        ContactSample { boundary_hits: Default::default(), pose_cursor: (0, 0), topology: (0, 0), pairs: BTreeSet::from([("floor".into(), "part".into())]), controller_contacts: Vec::new(), live_count: Default::default(), extra_count: Default::default() },
    );
    state.borrow_mut().last_intent_sequence = 99;
    let fresh = ctx.borrow().fork_for_vm();
    ctx.replace(fresh);
    assert!(touching_parts(&lua, &ctx, "floor").is_empty());
    step_auto(&lua, &ctx, 1. / 60.).unwrap();
    let state = state.borrow();
    assert!(state.active_touches.is_empty());
    assert_eq!(state.last_intent_sequence, 0);
    assert_eq!(state.world_uid, ctx.borrow().uid);
    assert!(ctx.borrow().method_names.contains("StepPhysics"));
}

#[test]
fn passive_bounds_are_lazy_and_reused_between_filtered_steps() {
    let (lua, ctx, _sched) = tests::setup_world(vec![]);
    lua.load(
        r#"
        workspace.Gravity=0
        parts={}
        for i=1,128 do
            local p=Instance.new("Part",workspace)
            p.CanCollide=false
            p.CanTouch=i~=5
            p.CFrame=CFrame.new(10*i,100,0)
            parts[i]=p
        end
        parts[1].Touched:Connect(function() end)
        parts[2].Touched:Connect(function() end)
        workspace:StepPhysics(1/60)
    "#,
    )
    .exec()
    .unwrap();
    let state = ensure_state(&lua);
    let count = || {
        state
            .borrow()
            .scene
            .as_ref()
            .unwrap()
            .passive_bounds
            .borrow()
            .rows
            .len()
    };
    assert_eq!(count(), 0);
    lua.load("workspace:StepPhysics(1/60,{parts[2]})")
        .exec()
        .unwrap();
    assert_eq!(count(), 126);
    for _ in 0..4 {
        lua.load(
            r#"
            parts[5].CanTouch=true
            parts[1].CFrame=parts[2].CFrame
            workspace:StepPhysics(1/60,{parts[1]})
            assert(parts[1]:GetTouchingParts()[1]==parts[2])
            parts[5].CanTouch=false
            parts[1].CFrame=CFrame.new(10,100,0)
            workspace:StepPhysics(1/60,{parts[2]})
            assert(#parts[2]:GetTouchingParts()==0)
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(count(), 128);
    }
    assert_eq!(ctx.borrow().nodes.class_count(&["Part"]), 129);
}

#[test]
fn nested_force_uses_the_full_offset_and_axis_for_the_impulse() {
    run(r#"
        a.CFrame = CFrame.new(2,0,0) * CFrame.Angles(0,0,math.pi/2)
        local tip = Instance.new("Attachment", a)
        tip.Position = v(1,0,0)
        local drive = Instance.new("VectorForce",p)
        drive.Attachment0 = tip
        drive.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
        drive.Force = v(480,0,0)
        local impulse = tip.WorldCFrame:VectorToWorldSpace(drive.Force)/60
        local spin = p:TorqueToAngularAcceleration((tip.WorldPosition-p.Position):Cross(impulse))
        step()
        near(p.AssemblyLinearVelocity,impulse/p:GetMass(),"nested direction")
        near(p.AssemblyAngularVelocity,spin,"nested force arm")
    "#);
}

#[test]
fn nested_reference_follows_edits_and_reparenting_between_steps() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        b.CFrame = CFrame.Angles(0,math.pi/2,0)
        local tip = Instance.new("Attachment",b)
        tip.CFrame = CFrame.Angles(0,0,math.pi/2)
        local d = linear()
        d.Attachment1 = tip
        d.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        d.VectorVelocity = v(2,3,4)
        local function check()
            local expected = tip.WorldCFrame:VectorToWorldSpace(d.VectorVelocity)
            step()
            near(p.AssemblyLinearVelocity,expected,"reference frame")
        end
        check()
        b.CFrame = CFrame.Angles(-math.pi/2,0,0)
        check()
        tip.Parent = q
        check()
    "#);
}

#[test]
fn nested_socket_pins_both_endpoints_beyond_sixteen_ancestors() {
    run(r#"
        local q,b = body(10)
        q.Anchored = true
        b.CFrame = CFrame.new(1,2,3)*CFrame.Angles(0,0,math.pi/2)
        local pivot = Instance.new("Attachment",b)
        pivot.Position = v(2,0,0)
        a.CFrame = CFrame.Angles(0,math.pi/2,0)
        local endPoint = a
        for i=1,25 do
            endPoint = Instance.new("Attachment",endPoint)
            endPoint.Position = v(.125,0,0)
        end
        local joint = Instance.new("BallSocketConstraint",p)
        joint.Attachment0,joint.Attachment1 = pivot,endPoint
        step()
        near(endPoint.WorldPosition,pivot.WorldPosition,"deep joint")
        b.Position = v(2,1,-3)
        step()
        near(endPoint.WorldPosition,pivot.WorldPosition,"moved joint")
    "#);
}

#[test]
fn nested_bone_and_folder_use_rest_frame_and_keep_substud_leverage_far_from_origin() {
    run(r#"
        p.CFrame = CFrame.new(2^22,50,0)
        local bone = Instance.new("Bone",p)
        bone.CFrame = CFrame.new(.125,0,0) * CFrame.Angles(0,0,math.pi/2)
        bone.Transform = CFrame.new(2,3,4) * CFrame.Angles(0,0,math.pi)
        local tip = Instance.new("Attachment",Instance.new("Folder",bone))
        local f = Instance.new("VectorForce",p)
        f.Attachment0 = tip
        f.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
        f.Force = v(480,0,0)
        local spin = p:TorqueToAngularAcceleration(v(0,0,1))
        step()
        near(p.AssemblyLinearVelocity,v(0,1,0),"rest axes")
        near(p.AssemblyAngularVelocity,spin,"substud lever")
    "#)
}

#[test]
fn nested_mover_cannot_drive_an_unrelated_part_above_a_pivot() {
    run(r#"
        local model = Instance.new("Model",p)
        local tip = Instance.new("Attachment",model)
        local drive = linear()
        drive.Attachment0 = tip
        drive.VectorVelocity = v(0,5,0)
        step()
        near(p.AssemblyLinearVelocity,v(0,0,0),"no physical owner")
        tip.Parent = a
        step()
        near(p.AssemblyLinearVelocity,v(0,5,0),"physical owner")
        tip:Destroy()
        step()
        near(p.AssemblyLinearVelocity,v(0,5,0),"detached coasting")
    "#)
}

#[test]
fn automatic_socket_wakes_through_welds_but_not_across_a_fixed_assembly() {
    for (fixed, reverse) in [(false, false), (false, true), (true, false), (true, true)] {
        let (lua, ctx, sched) = tests::setup_world(Vec::new());
        lua.globals().set("fixed", fixed).unwrap();
        lua.globals().set("reverse", reverse).unwrap();
        lua.load(
            r#"
            workspace.Gravity = 0
            local function part(x)
                local p = Instance.new("Part",workspace)
                p.CFrame = CFrame.new(x,100,0)
                p.CanCollide = false
                p.CanTouch = false
                return p, Instance.new("Attachment",p)
            end
            left,a = part(-1)
            first,b = part(-1)
            second,c = part(1)
            right,d = part(1)
            local weld = Instance.new("WeldConstraint",workspace)
            weld.Part0,weld.Part1 = first,second
            first.Anchored = fixed
            local function link(u,v)
                local joint = Instance.new("BallSocketConstraint",workspace)
                joint.Attachment0,joint.Attachment1 = u,v
            end
            link(c,d)
            link(a,b)
        "#,
        )
        .exec()
        .unwrap();
        // Establish a quiet frame before injecting motion into one end only.
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(
            r#"
            local source = if reverse then right else left
            source.AssemblyLinearVelocity = Vector3.new(8,0,0)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(r#"
            local speed = if fixed then 0 else 2
            local total = 0
            for i,p in {left,first,second,right} do
                local vx = p.AssemblyLinearVelocity.X
                total += vx
                assert(math.abs(vx-speed)<.001, ("weld speed %d: %f"):format(i,vx))
                local start = if i<=2 then -1 else 1
                assert(math.abs(p.Position.X-start-speed/60)<.0001, ("weld pose %d: %f"):format(i,p.Position.X))
            end
            assert(math.abs(total-4*speed)<.0001, "linear momentum")
        "#).exec().unwrap();
    }
}
