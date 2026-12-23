use super::*;
use crate::rust_host::editable_tests::setup;

#[test]
fn clipped_cells_conserve_volume_and_remove_group_seams() -> Result<()> {
    fn volume(surface: &Surface) -> f64 {
        let mut v = 0.;
        for face in surface {
            for edge in face[1..].windows(2) {
                v += dot(face[0], cross(edge[0], edge[1])) / 6.;
            }
        }
        v
    }
    let sites = [
        (1, [-0.5, 0., 0.]),
        (1, [0.25, 0., 0.]),
        (2, [0., 0.5, 0.]),
        (3, [0., -0.25, -0.5]),
    ];
    for shape in 0..=7 {
        let source = primitives::make(shape, [2., 3., 2.], 0.25)?;
        let total = volume(&source);
        assert!(total > 0.);
        let groups = fracture::pieces(&source, &sites, false)?;
        let sum = groups.iter().map(|g| volume(&g.1)).sum::<f64>();
        assert!((sum - total).abs() < 1e-6, "{shape} {sum} {total}");
        for (_, surface) in groups {
            assert!(!surface
                .iter()
                .any(|face| face.iter().all(|p| (p[0] + 0.125).abs() < 1e-6)));
        }
    }
    Ok(())
}

#[test]
fn site_generation_groups_exterior_and_rejects_invalid_inputs() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local b=Instance.new("Part")
        b.Size=Vector3.one*6
        b.CFrame=CFrame.new(10,100,5)*CFrame.Angles(0.2,0.6,0.7)
        local s=g:GenerateFragmentSites(b,{SiteSpacing=2})
        assert(#s==27)
        for _,v in s do
            local u=b.CFrame:PointToObjectSpace(v)
            assert(math.max(math.abs(u.X),math.abs(u.Y),math.abs(u.Z))<3.001)
        end
        local t=g:GenerateFragmentSites(b,{Origin=b.Position,Radius=2,SiteSpacing=1.5})
        assert(type(t[1])=="table" and #t[1]>0 and #t>1)
        for _,v in t[1] do assert((v-b.Position).Magnitude>1.999) end
        for i=2,#t do assert((t[i]-b.Position).Magnitude<2.001) end
        assert(not pcall(g.GenerateFragmentSites,g,b,{Radius=1}))
        assert(not pcall(g.FragmentAsync,g,b,{Vector3.zero,Vector3.zero}))
        local groups=g:FragmentAsync(b,{{s[1],s[2]},s[27]},{SplitApart=false})
        assert(#groups==2 and groups[1].Index==1 and groups[2].Index==2)
        assert(groups[2].Instance.CollisionFidelity==Enum.CollisionFidelity.Hull)
    "#,
    )
    .exec()
}

#[test]
fn localized_sites_remain_distinct_after_vector_rounding() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local b=Instance.new("Part")
        b.Size=Vector3.one*8
        b.Position=Vector3.one*65540
        local center=b.Position
        local sites=g:GenerateFragmentSites(b,{Origin=center,Radius=.001,SiteSpacing=.001})
        local seen={}
        for i,entry in sites do
            local outer=type(entry)=="table"
            for _,point in (outer and entry or {entry}) do
                assert(not seen[point],"duplicate rounded position")
                seen[point]=true
                assert(((point-center).Magnitude>.001)==outer,"incorrect radius group")
            end
        end
        assert(seen[center] and #sites==2 and #sites[1]>0)
        local result=g:FragmentAsync(b,sites)
        local found={}
        for _,row in result do found[row.Index]=true end
        assert(found[1] and found[2])
        b.Position=Vector3.zero
        b.Size=p(7,6,6)
        local dense=g:GenerateFragmentSites(b,{Origin=b.Position,Radius=5.45,SiteSpacing=1})
        assert(type(dense[1])=="table" and #dense[1]>0)
        assert(#dense[1]+#dense-1<=256)
        for _,point in dense[1] do assert(point.Magnitude>5.45) end
        local whole=g:GenerateFragmentSites(b,{Origin=b.Position,Radius=6,SiteSpacing=1})
        assert(#whole==252 and typeof(whole[1])=="Vector3")
    "#,
    )
    .exec()
}

#[test]
fn fragment_local_coordinates_fidelity_and_collision() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        g=game:GetService("GeometryService")
        base=Instance.new("Part")
        base.Size=p(8,4,2)
        base.CFrame=CFrame.new(10,3,2)*CFrame.Angles(0,math.pi/2,0)
        base.Color=Color3.new(1,0,0)
        base.Anchored=true
        local sites={base.CFrame*p(-2,0,0),base.CFrame*p(2,0,0)}
        local result=g:FragmentAsync(base,sites,{RenderFidelity=Enum.RenderFidelity.Precise})
        assert(#result==2)
        for i,piece in result do
            assert(piece.Index==i)
            local part=piece.Instance
            assert(part:IsA("MeshPart") and part.Anchored and not part.Parent)
            assert(part.Color==base.Color)
            assert((part.Size-p(4,4,2)).Magnitude<0.001,tostring(part.Size))
            assert((part.Position-sites[i]).Magnitude<0.001,tostring(part.Position))
            assert(part.RenderFidelity==Enum.RenderFidelity.Precise)
            part.Parent=workspace
            local ray=workspace:Raycast(sites[i]+p(0,5,0),p(0,-10,0))
            assert(ray and ray.Instance==part,tostring(ray))
        end
        assert(base.Size==p(8,4,2) and not base.Parent)
    "#,
    )
    .exec()
}
#[test]
fn clipping_a_baked_model_keeps_separate_islands_and_empty_space() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local model=Instance.new("Model")
        local a=Instance.new("Part",model)
        a.Size=p(2,2,2)
        a.Position=p(-2,0,0)
        local b=a:Clone();b.Position=p(2,0,0);b.Parent=model
        local mesh=g:BakeToMeshAsync(model)
        local sites={p(0,-1,0),p(0,1,0)}
        local parts=g:FragmentAsync(mesh,sites)
        assert(#parts==4,tostring(#parts))
        for _,r in parts do
            local item=r.Instance
            assert((item.Size-p(2,1,2)).Magnitude<0.0001)
            assert(math.abs(item.Position.Y-sites[r.Index].Y*.5)<0.0001)
        end
        parts=g:FragmentAsync(mesh,sites,{SplitApart=false})
        assert(#parts==2)
        for _,r in parts do
            local item=r.Instance
            item.Anchored=true;item.Parent=workspace
            assert((item.Size-p(6,1,2)).Magnitude<0.0001)
            assert(not workspace:Raycast(p(0,3,0),p(0,-6,0)))
        end
    "#,
    )
    .exec()
}

#[test]
fn hollow_fragments_keep_closed_cavities_and_open_cut_rims() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local block=Instance.new("Part")
        block.Size=p(8,6,4)
        block.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
        local hole=Instance.new("Part")
        hole.Size=p(2,2,2)
        local shell=g:SubtractAsync(block,{hole})[1]
        local function check(sites, expected)
            local rows=g:FragmentAsync(shell,sites)
            assert(#rows==#expected,"pieces "..#rows)
            for _,row in rows do
                local piece=row.Instance
                assert(math.abs(piece.Mass-expected[row.Index])<.001,tostring(piece.Mass))
                piece.Anchored=true
                piece.Parent=workspace
            end
            assert(not workspace:Raycast(p(-.75,0,0),p(1.5,0,0)),"sealed cavity")
            for _,row in rows do row.Instance:Destroy() end
        end
        check({p(-2,0,0),p(2,0,0)},{92,92})
        check({p(-3,0,0),p(-1,0,0)},{48,136})
        check({Vector3.zero},{184})
        local other=hole:Clone()
        hole.Position=p(0,-1.5,0)
        other.Position=p(0,1.5,0)
        shell=g:SubtractAsync(block,{hole,other})[1]
        local halves=g:FragmentAsync(shell,{p(-2,0,0),p(2,0,0)})
        assert(#halves==2)
        for _,row in halves do
            assert(math.abs(row.Instance.Mass-88)<.001,tostring(row.Instance.Mass))
            row.Instance.Anchored=true
            row.Instance.Parent=workspace
        end
        for _,y in {-1.5,1.5} do
            assert(not workspace:Raycast(p(-.75,y,0),p(1.5,0,0)))
        end
        assert(workspace:Raycast(p(-.75,0,0),p(1.5,0,0)),"missing divider")
    "#,
    )
    .exec()
}

#[test]
fn capsule_part_bakes_and_negates_with_the_basic_capsule_surface() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(r#"
        local g = game:GetService("GeometryService")
        local part = Instance.new("Part")
        part.Shape = Enum.PartType.Capsule
        part.Size = p(2,6,2)
        local reference = g:CreateBasicMeshPart(Enum.BasicMeshPartShape.Capsule, {Size=part.Size})
        local baked = g:BakeToMeshAsync(part)
        local faces = #reference.MeshContent.Object:GetFaces()
        assert(#baked.MeshContent.Object:GetFaces() == faces, "capsule baked as another shape")
        assert(baked.Size == part.Size)
        local neg = g:NegateAsync({part})[1]
        assert(neg.TriangleCount == faces)
        local restored = g:SeparateAsync({neg})[1]
        assert(restored.Shape == Enum.PartType.Capsule)
        baked.Anchored = true
        baked.Parent = workspace
        assert(workspace:Raycast(p(0,0,-2),p(0,0,4)))
        assert(not workspace:Raycast(p(.9,2.9,-2),p(0,0,4)))
    "#).exec()
}

#[test]
fn bake_primitives_and_model_preserves_bounds_and_local_mesh_source() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local model=Instance.new("Model")
        local a=Instance.new("Part",model)
        a.Size=p(2,2,2)
        a.Position=p(-2,0,0)
        local b=a:Clone();b.Position=p(2,0,0);b.Parent=model
        local mesh=g:BakeToMeshAsync(model)
        assert(mesh.Size==p(6,2,2),tostring(mesh.Size))
        assert(mesh.Position==Vector3.zero)
        mesh.Anchored=true;mesh.Parent=workspace
        assert(not workspace:Raycast(p(0,5,0),p(0,-10,0)))
        local hit=workspace:Raycast(p(2,5,0),p(0,-10,0))
        assert(hit and hit.Instance==mesh)
        mesh.Size=p(12,4,4)
        local again=g:BakeToMeshAsync(mesh)
        assert(again.Size==mesh.Size and again.MeshContent.Object~=mesh.MeshContent.Object)
        for _,shape in Enum.BasicMeshPartShape:GetEnumItems() do
            local item=g:CreateBasicMeshPart(shape,{Size=p(2,4,2)})
            assert((item.Size-p(2,4,2)).Magnitude<0.001)
            assert(#item.MeshContent.Object:GetFaces()>10)
        end
    "#,
    )
    .exec()
}
