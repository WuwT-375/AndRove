use super::world::{World, WorldRef};
use mlua::{Lua, Result};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

pub(super) fn setup() -> Result<(Lua, WorldRef)> {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(World::from_snapshot(&json!({
        "version":1,"sequence":1,"services":{"Workspace":"ws","AssetService":"asset","Players":"ps"},
        "local_player":"player","display":{"size":[800,600],"device_insets":[0,24,0,0],"core_insets":[0,24,0,0]},
        "nodes":[
            {"id":"ps","class_name":"Players","name":"Players","parent":"game","properties":{}},
            {"id":"player","class_name":"Player","name":"tester","parent":"ps","properties":{}},
            {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"player","properties":{}},
            {"id":"sg","class_name":"ScreenGui","name":"Main","parent":"pg","properties":{"Enabled":true}},
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"asset","class_name":"AssetService","name":"AssetService","parent":"game","properties":{}}
        ]
    }), None).unwrap()));
    super::install_bindings(&lua, &world)?;
    lua.load("assets = game:GetService('AssetService'); v = Vector2.new; p = Vector3.new")
        .exec()?;
    Ok((lua, world))
}

#[test]
fn graphics_memory_tracks_pixels_meshes_and_shared_indexes() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local s = game:GetService("Stats")
        function bytes(tag) return s:GetMemoryUsageMbForTag(tag)*1048576 end
        local texture,mesh = "GraphicsTexture","GraphicsMeshParts"
        assert(bytes(texture)==0 and bytes(mesh)==0)
        local im = assets:CreateEditableImage({Size=v(128,64)})
        local label = Instance.new("ImageLabel")
        label.ImageContent = Content.fromObject(im)
        local clone = label:Clone()
        assert(bytes(texture)==32768)
        local cp = assets:CreateEditableImageAsync(clone.ImageContent)
        assert(bytes(texture)==65536)
        im:Destroy()
        im:Destroy()
        assert(bytes(texture)==32768)
        local m = assets:CreateEditableMesh()
        local empty = bytes(mesh)
        assert(empty>0)
        for i=1,256 do m:AddVertex(p(i,0,0)) end
        local raw = bytes(mesh)
        assert(raw>empty and bytes(mesh)==raw)
        for i=1,4 do m:FindClosestVertex(p(i,0,0)) end
        local indexed = bytes(mesh)
        assert(indexed>raw)
        local other = assets:CreateEditableMeshAsync(Content.fromObject(m))
        assert(bytes(mesh)==indexed+raw, "shared spatial tree charged twice")
        m:Destroy()
        assert(bytes(mesh)==indexed)
        other:Destroy()
        assert(bytes(mesh)==0 and bytes(texture)==32768)
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load("assert(bytes('GraphicsTexture')==0)").exec()
}

#[test]
fn rgba_rectangles_preserve_stride_and_invalid_writes_are_atomic() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local im = assets:CreateEditableImage({Size=v(4,3)})
        assert(typeof(im) == 'Object' and im.ClassName == 'EditableImage' and im:IsA('Object'))
        assert(im:IsA('EditableImage') and not im:IsA('Instance'))
        assert(im.Size == v(4,3) and not pcall(function() im.Size = v(3,3) end))
        local bytes = buffer.fromstring('abcdefghijklmnop')
        im:WritePixelsBuffer(v(1,1),v(2,2),bytes)
        buffer.writeu8(bytes,0,0)
        local region = im:ReadPixelsBuffer(v(1,1),v(2,2))
        assert(buffer.tostring(region) == 'abcdefghijklmnop')
        buffer.writeu8(region,0,0)
        local function all() return buffer.tostring(im:ReadPixelsBuffer(v(0,0),im.Size)) end
        local z = string.rep
        local expected = z('\0',20)..'abcdefgh'..z('\0',8)..'ijklmnop'..z('\0',4)
        assert(all()==expected)
        assert(not pcall(im.WritePixelsBuffer,im,v(0,0),v(3,3),bytes))
        assert(not pcall(im.WritePixelsBuffer,im,v(3,1),v(2,2),bytes))
        assert(not pcall(im.ReadPixelsBuffer,im,v(-1,0),v(1,1)))
        assert(all()==expected)
        im:Destroy()
        assert(not pcall(im.ReadPixelsBuffer,im,v(0,0),v(1,1)))
    "#,
    )
    .exec()
}

#[test]
fn image_content_keeps_the_same_object_through_property_clones() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local im = assets:CreateEditableImage({Size=v(3,2)})
        local content = Content.fromObject(im)
        assert(content.Object == im and content.SourceType == Enum.ContentSourceType.Object)
        assert(content == Content.fromObject(im) and content.Uri == nil)
        local label = Instance.new("ImageLabel")
        label.Image = "rbxassetid://1"
        label.ImageContent = content
        assert(label.Image == "" and label.ImageContent.Object == im)
        copy = label:Clone()
        label.Image = "rbxassetid://5"
        assert(label.ImageContent.Uri == label.Image and label.ImageContent.Object == nil)
        assert(copy.ImageContent.Object == im)
        im:DrawRectangle(v(1,1),v(2,1),Color3.fromRGB(60,100,255))
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(
        r#"
        local im = copy.ImageContent.Object
        assert(im.Size == v(3,2))
        local b = im:ReadPixelsBuffer(v(2,1),v(1,1))
        assert(buffer.readu32(b,0)==0xffff643c)
    "#,
    )
    .exec()
}

#[test]
fn build_edit_and_query_local_triangle_mesh() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local m = assets:CreateEditableMesh()
        assert(m:IsA('EditableMesh') and not m.FixedSize and #m:GetVertices() == 0)
        local a,b,c = m:AddVertex(p(0,0,0)),m:AddVertex(p(2,0,0)),m:AddVertex(p(0,2,0))
        local f = m:AddTriangle(a,b,c)
        assert(m:GetFaceVertices(f)[3] == c and #m:GetVertexFaces(a) == 1)
        assert(m:GetCenter() == p(1,1,0) and m:GetSize() == p(2,2,0))
        assert(m:FindClosestVertex(p(3,0,0)) == b)
        m:SetPosition(b,p(4,0,0))
        assert(m:GetCenter()==p(2,1,0))
        local id,pt,bary = m:FindClosestPointOnSurface(p(1,1,3))
        assert(id==f and pt==p(1,1,0) and bary==p(.25,.25,.5))
        m:RemoveFace(f)
        m:RemoveUnused()
        assert(#m:GetVertices()==0 and #m:GetFaces()==0)
    "#,
    )
    .exec()
}

#[test]
fn image_budget_release_and_weak_content_storage() -> Result<()> {
    let (lua, world) = setup()?;
    lua.load(
        r#"
        assert(not pcall(assets.CreateEditableImage,assets,{Size=v(1025,1)}))
        assert(not pcall(assets.CreateEditableImage,assets,{Size=v(0,1)}))
        assert(not pcall(assets.CreateEditableImage,assets,{Size=v(math.huge,1)}))
        assert(not pcall(assets.CreateEditableImage,assets,{Size=v(0/0,1)}))
        assert(not pcall(assets.CreateEditableImage,assets,{Size={1,2}}))
        assert(assets:CreateEditableImage().Size==v(512,512))
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (0, 0, 0));
    lua.load(
        r#"
        local images = {}
        local config = {Size=v(1024,1024)}
        for i=1,8 do images[i] = assert(assets:CreateEditableImage(config)) end
        assert(assets:CreateEditableImage(config)==nil)
        images[4]:Destroy()
        images[4]:Destroy()
        images[9]=assert(assets:CreateEditableImage(config))
        local ref=Content.fromObject(images[2])
        label=Instance.new('ImageButton')
        label.ImageContent=ref
        label.HoverImageContent=ref
        label.PressedImageContent=ref
        copy=label:Clone()
        assert(copy.ImageContent.Object==images[2])
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (4 * 1024 * 1024, 1, 2));
    lua.load(
        r#"
        label:Destroy()
        copy.HoverImageContent = Content.none
        copy.Image = ""
        assert(copy.PressedImageContent.Object.Size == v(1024,1024))
        copy.PressedImage = ""
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (0, 0, 0));
    Ok(())
}

#[test]
fn editable_image_drawing_and_clip_cases() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local zero=v(0,0)
        local im=assets:CreateEditableImage({Size=v(5,5)})
        local red=Color3.new(1,0,0)
        local blue=Color3.new(0,0,1)
        local off=Enum.AntiAliasing.Disabled
        local mode=Enum.ImageCombineType
        local lock=Enum.ImageAlphaType
        local function pixel(x,y,target)
            return buffer.readu32((target or im):ReadPixelsBuffer(v(x,y),v(1,1)),0)
        end
        im:DrawCircle(v(-1,1),2,red,0,mode.Overwrite,off)
        assert(pixel(0,0)==0xff0000ff and pixel(1,1)==0xff0000ff and pixel(1,0)==0)
        im:DrawLine(v(2,-10000),v(2,10000),blue,0,mode.Overwrite,off)
        assert(pixel(2,0)==0xffff0000 and pixel(2,4)==0xffff0000 and pixel(3,1)==0)
        im:DrawLine(v(4,3),v(4,3),red)
        assert(pixel(4,3)==0xff0000ff)
        im:DrawRectangle(v(2,1),v(1,1),red,0.5,mode.Overwrite,lock.LockCanvasAlpha)
        assert(pixel(2,1)==0xff0000ff)
        im:DrawRectangle(v(2,1),v(1,1),blue,1,mode.Overwrite,lock.LockCanvasColor)
        assert(pixel(2,1)==0x000000ff)
        im:DrawRectangle(v(2,1),v(1,1),blue,0.5,mode.BlendSourceOver)
        assert(pixel(2,1)==0x80ff0000)
        im:DrawRectangle(v(2,1),v(1,1),red,0.5,mode.AlphaBlend)
        assert(pixel(2,1)==0xc07f0080)
        assert(not pcall(im.DrawCircle,im,zero,-1,red))
        assert(not pcall(im.DrawRectangle,im,v(-1,1),v(1,1),red))
        assert(not pcall(im.DrawLine,im,zero,zero,red,0,Enum.Material.Grass))
    "#,
    )
    .exec()
}

#[test]
fn editable_image_blits_copies_and_inverse_mapping() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local zero=v(0,0)
        local mode=Enum.ImageCombineType.Overwrite
        local function image(w,h) return assets:CreateEditableImage({Size=v(w,h)}) end
        local function pixels(im)
            local b=im:ReadPixelsBuffer(zero,im.Size)
            local result=''
            for i=0,buffer.len(b)-4,4 do result..=string.char(buffer.readu8(b,i)+48) end
            return result
        end
        local src=image(3,2)
        local bytes=buffer.create(24)
        for n=0,5 do buffer.writeu32(bytes,4*n,0xff000001+n) end
        src:WritePixelsBuffer(zero,src.Size,bytes)
        local cp=assets:CreateEditableImageAsync(Content.fromObject(src))
        assert(cp~=src and pixels(cp)=='123456')
        cp:DrawImage(v(1,0),cp,mode)
        assert(pixels(cp)=='112445' and pixels(src)=='123456')
        cp:DrawImage(v(-1,-1),src)
        assert(pixels(cp)=='562445')
        local target=image(2,3)
        local options={PivotPoint=zero,CombineType=mode,SamplingMode=Enum.ResamplerMode.Pixelated}
        target:DrawImageTransformed(v(2,0),v(1,1),90,src,options)
        assert(pixels(target)=='415263',pixels(target))
        target:DrawImageTransformed(v(0,0),v(1,1),0,src,{PivotPoint=v(1,0)})
        assert(pixels(target)=='235663')
        local shifted=image(6,2)
        shifted:DrawImageTransformed(v(3,1),v(-2,1),0,src,{SamplingMode=Enum.ResamplerMode.Pixelated})
        assert(pixels(shifted)=='332211665544')
        shifted:DrawImageTransformed(v(3,1),v(2,1),0,src)
        assert(pixels(shifted)=='112233445566')
        assert(not pcall(assets.CreateEditableImageAsync,assets,Content.none))
        assert(not pcall(assets.CreateEditableImageAsync,assets,Content.fromUri("rbxassetid://123")))
        src:Destroy()
        assert(not pcall(cp.DrawImage,cp,zero,src))
        assert(pixels(cp)=='562445')
    "#).exec()
}

#[test]
fn editable_mesh_split_vertices_adjacent_faces_and_smooth_normals() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local a,b,c,d,e=m:AddVertex(p(0,0,0)),m:AddVertex(p(1,0,0)),m:AddVertex(p(0,1,0)),m:AddVertex(p(0,0,1)),m:AddVertex(p(0,-1,0))
        local f=m:AddTriangle(a,b,c)
        local n=m:GetVertexFaceNormal(a,f)
        assert(m:GetNormal(n)==p(0,0,1))
        local other=m:AddFace(a,d,b)
        assert(m:GetVertexFaceNormal(a,other)==n)
        assert((m:GetNormal(n)-p(0,1,1).Unit).Magnitude<1e-6)
        assert(#m:GetAdjacentVertices(a)==3 and m:GetAdjacentFaces(f)[1]==other)
        local first=m:GetVertexFaceUV(a,f)
        assert(m:GetUV(first)==v(0,0))
        local extra=m:AddUV(v(1,0))
        m:SetVertexFaceUV(a,other,extra)
        assert(m:GetVertexFaceUV(a,f)==first and #m:GetVertexUVs(a)==2)
        assert(m:GetFacesWithUV(extra)[1]==other and m:GetVerticesWithUV(extra)[1]==a)
        local split=m:AddNormal()
        m:SetFaceNormals(other,{split,split,split})
        assert(m:GetNormal(n)==p(0,0,1) and m:GetNormal(split)==p(0,1,0))
        m:SetNormal(split,p(1,0,0))
        assert(m:GetNormal(split)==p(1,0,0))
        m:ResetNormal(split)
        assert(m:GetNormal(split)==p(0,1,0))
        m:SetPosition(d,p(0,0,-1))
        assert(m:GetNormal(split)==p(0,-1,0))
        local col=m:AddColor(Color3.new(1,0,0),0.25)
        m:SetFaceColors(f,{col,col,col})
        m:SetColor(col,Color3.new(0,0,1))
        assert(m:GetColor(col)==Color3.new(0,0,1) and m:GetColorAlpha(col)==0.25)
        m:SetColorAlpha(col,0.5)
        assert(#m:GetVerticesWithColor(col)==3 and m:GetColorAlpha(m:GetFaceColors(f)[2])==0.5)
        assert(not pcall(m.SetFaceColors,m,f,{col,n,col}) and m:GetFaceColors(f)[2]==col)
        assert(not pcall(m.AddFace,m,a,b,c,d,e) and not pcall(m.AddFace,m,a,a,b))
        assert(not pcall(m.SetFaceVertices,m,other,{a,b,n}) and m:GetFaceVertices(other)[2]==d)
        assert(not pcall(m.GetVertexFaceNormal,m,e,f))
        assert(table.find(m:RemoveUnused(),e) and not pcall(m.GetPosition,m,e))
        assert(m:FindVerticesWithinSphere(p(0,0,0),0)[1]==a)
        assert(#m:GetFacesWithNormal(split)==1)
        m:RemoveFace(other)
        assert(#m:GetAdjacentFaces(f)==0)
        assert(table.find(m:RemoveUnused(),split))
        m:Clear()
        assert(#m:GetFaces()==0 and #m:GetVertices()==0 and m:AddVertex(p(0,0,0))~=a)
    "#).exec()
}

#[test]
fn editable_mesh_quad_corner_hits_and_fixed_copies() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local a,b,c,d=m:AddVertex(p(0,0,0)),m:AddVertex(p(2,0,0)),m:AddVertex(p(2,2,0)),m:AddVertex(p(0,2,0))
        local f=m:AddFace(a,b,c,d)
        assert(#m:GetFaces()==1 and #m:GetAdjacentVertices(a)==2)
        local function query(x,y)
            local origin=p(x,y,3)
            local face,hit,w,i,j,k=m:RaycastLocal(origin,p(0,0,-4))
            assert(face==f and hit==p(x,y,0) and w.X+w.Y+w.Z==1)
            assert(m:GetPosition(i)*w.X+m:GetPosition(j)*w.Y+m:GetPosition(k)*w.Z==hit)
            assert(m:RaycastLocal(origin,p(0,0,-1))==nil)
            local cf,cp,cw,ci,cj,ck=m:FindClosestPointOnSurface(origin)
            assert(cf==face and cp==hit and cw==w and ci==i and cj==j and ck==k)
        end
        query(0.5,1)
        query(1,0.5)
        assert(m:RaycastLocal(p(2.1,2,3),p(0,0,-4))==nil)
        local _,edge=m:FindClosestPointOnSurface(p(4,1,1))
        assert(edge==p(2,1,0))
        local src=Content.fromObject(m)
        local fixed=assets:CreateEditableMeshAsync(src)
        assert(fixed.FixedSize and #fixed:GetFaces()==1)
        assert(not pcall(fixed.AddVertex,fixed,p(1,2,3)))
        assert(not pcall(fixed.Triangulate,fixed) and not pcall(fixed.Clear,fixed))
        fixed:SetPosition(a,p(-1,0,0))
        assert(fixed:GetPosition(a)~=m:GetPosition(a))
        local other=assets:CreateEditableMeshAsync(src,{FixedSize=false})
        assert(not other.FixedSize)
        local orig=m:GetFaceUVs(f)
        m:SetFaceVertices(f,{a,b,c})
        assert(#m:GetFaceUVs(f)==3 and m:GetFaceUVs(f)[3]==orig[3])
        m:SetFaceVertices(f,{a,b,c,d})
        assert(#m:GetFaceUVs(f)==4 and m:GetFaceUVs(f)[1]==orig[1])
        m:Triangulate()
        assert(#m:GetFaces()==2 and #m:GetAdjacentFaces(f)==1)
        for _,face in m:GetFaces() do
            assert(#m:GetFaceVertices(face)==3)
        end
        assert(#other:GetFaces()==1)
        other:Destroy()
        assert(not pcall(other.GetVertices,other) and not pcall(assets.CreateEditableImageAsync,assets,src))
        assert(not pcall(assets.CreateEditableMeshAsync,assets,Content.fromObject(assets:CreateEditableImage())))
    "#).exec()
}

#[test]
fn mesh_batch_apis_preserve_order_types_and_partial_write_semantics() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local m=assets:CreateEditableMesh()
        local k=Enum.MeshAttribute
        local points={p(0,0,0),p(1,0,0),p(1,1,0),p(0,1,0)}
        local a=m:BatchAdd(k.Vertex,points)
        local faces=m:BatchAdd(k.Face,{{a[1],a[2],a[3]},{a[1],a[3],a[4]}})
        local coords=m:BatchAdd(k.UV,{v(0,0),v(1,0),v(1,1),v(0,1)})
        local n=m:BatchAdd(k.Normal,{p(1,0,0),p(0,1,0)})
        local c=m:BatchAdd(k.Color,{Color3.new(1,0,0),Color3.new(0,1,0)},{1,.25})
        local pos,extra=m:BatchGetValues({a[2],a[1],a[2]})
        assert(extra==nil and pos[1]==points[2] and pos[2]==points[1] and pos[3]==points[2])
        local values,alphas=m:BatchGetValues({c[2],c[1]})
        assert(values[1]==Color3.new(0,1,0) and alphas[1]==.25 and alphas[2]==1)
        m:BatchSetValues(c,{.25,.5})
        assert(m:GetColorAlpha(c[2])==.5 and m:GetColor(c[1])==values[2])
        m:BatchSetValues(c,values)
        assert(m:GetColor(c[1])==values[1] and m:GetColorAlpha(c[1])==.25)
        m:BatchSetFaceAttributes(faces,{{n[1],n[1],n[1]},{n[2],n[2],n[2]}})
        assert(m:BatchGetFaceAttributes(k.Normal,faces)[2][1]==n[2])
        m:BatchSetValues(n,nil)
        assert(m:GetNormal(n[1])==p(0,0,1))
        m:BatchSetVertexFaceAttributes({a[1],a[1]},faces,{coords[1],coords[4]})
        local refs=m:BatchGetVertexFaceAttributes(k.UV,{a[1],a[1]},faces)
        assert(refs[1]==coords[1] and refs[2]==coords[4])
        assert(#m:BatchGetVertexAttributes(k.UV,a)[1]==2)
        assert(#m:BatchGetVertexAttributes(k.Face,a)[1]==2)
        assert(not pcall(m.BatchGetFaceAttributes,m,k.Face,faces))
        assert(not pcall(m.BatchGetVertexAttributes,m,k.Vertex,a))
        assert(not pcall(m.BatchSetValues,m,c,{1,Color3.new()}))
        assert(m:GetColorAlpha(c[1])==.25)
        assert(not pcall(m.BatchSetValues,m,a,{p(4,5,6)}))
        assert(not pcall(m.BatchGetValues,m,{n[1],c[1]}))
        assert(not pcall(m.BatchRemove,m,{faces[1],a[1]}) and #m:GetFaces()==2)
        local unused=m:AddVertex(p(2,3,4))
        m:RemoveUnused()
        assert(not pcall(m.BatchSetValues,m,{a[1],unused,a[2]},{p(9,0,0),p(3,4,5),p(3,4,5)}))
        assert(m:GetPosition(a[1])==p(9,0,0) and m:GetPosition(a[2])==points[2])
        m:BatchRemove({faces[1],faces[1]})
        assert(#m:GetFaces()==1 and m:GetFaces()[1]==faces[2])
        assert(#m:BatchGetValues({})==0)
    "#,
    )
    .exec()
}

#[test]
fn closed_mesh_mass_and_inertia_follow_nonuniform_scaling_and_apply_mesh() -> Result<()> {
    let (lua, _) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local a,b,c,d=m:AddVertex(Vector3.zero),m:AddVertex(p(2,0,0)),m:AddVertex(p(0,3,0)),m:AddVertex(p(0,0,4))
        m:AddTriangle(a,c,b);m:AddTriangle(a,b,d);m:AddTriangle(a,d,c);local face=m:AddTriangle(b,c,d)
        local function near(a,b) assert((a-b).Magnitude<.001,tostring(a).." vs "..tostring(b)) end
        local function check(part)
            part.Parent=workspace
            part.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            part.CFrame=CFrame.identity
            part.Size=p(2,3,4)
            assert(math.abs(part.Mass-4)<.001,tostring(part.Mass))
            near(part.CenterOfMass,p(-.5,-.75,-1))
            near(part:AngularAccelerationToTorque(Vector3.xAxis),p(3.75,.3,.4))
            part.Size=p(4,3,2)
            near(part.CenterOfMass,p(-1,-.75,-.5))
            near(part:AngularAccelerationToTorque(Vector3.xAxis),p(1.95,.6,.4))
            part:ApplyAngularImpulse(p(1.95,.6,.4))
            near(part.AssemblyAngularVelocity,Vector3.xAxis)
        end
        local part=assets:CreateMeshPartAsync(Content.fromObject(m))
        check(part)
        local copy=Instance.new("MeshPart")
        copy:ApplyMesh(part)
        check(copy)
        check(assets:CreateMeshPartAsync(Content.fromObject(m),{CollisionFidelity=Enum.CollisionFidelity.Box}))
        m:RemoveFace(face)
        copy:ApplyMesh(assets:CreateMeshPartAsync(Content.fromObject(m)))
        assert(math.abs(copy.Mass-24)<.001,tostring(copy.Mass))
        near(copy.CenterOfMass,Vector3.zero)
        near(copy:AngularAccelerationToTorque(Vector3.xAxis),p(26,0,0))
    "#).exec()
}

#[test]
fn generated_meshpart_keeps_content_and_bakes_collision_until_reapplied() -> Result<()> {
    let (lua, world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local src=Content.fromObject(m)
        assert(not pcall(assets.CreateMeshPartAsync,assets,src))
        local a,b,c=m:AddVertex(p(-2,-2,0)),m:AddVertex(p(2,-2,0)),m:AddVertex(p(-2,2,0))
        local face=m:AddTriangle(a,b,c)
        local part=assets:CreateMeshPartAsync(src,{
            RenderFidelity=Enum.RenderFidelity.Precise,
            FluidFidelity=Enum.FluidFidelity.UseCollisionGeometry
        })
        assert(part.Parent==nil and part:IsA('MeshPart') and part.MeshContent.Object==m)
        assert(part.MeshId=='' and part.MeshSize==p(4,4,.001),tostring(part.MeshSize))
        assert(part.RenderFidelity==Enum.RenderFidelity.Precise and part.CollisionFidelity==Enum.CollisionFidelity.Default)
        assert(part.FluidFidelity==Enum.FluidFidelity.UseCollisionGeometry)
        part.Anchored=true
        part.CFrame=CFrame.new(20,10,0)
        part.Parent=workspace
        local function hit(x,y)
            local r=workspace:Raycast(p(20+x,10+y,10),p(0,0,-20))
            return r and r.Instance
        end
        assert(hit(-1,-1)==part and not hit(1,1),'triangle vs box')
        local d=m:AddVertex(p(2,2,0))
        m:SetFaceVertices(face,{d,b,c})
        assert(hit(-1,-1)==part and not hit(1,1),'edits do not rebake collision')
        local new=assets:CreateMeshPartAsync(src)
        part:ApplyMesh(new)
        assert(not hit(-1,-1) and hit(1,1)==part,'rebuilt collider')
        local box=assets:CreateMeshPartAsync(src,{CollisionFidelity=Enum.CollisionFidelity.Box})
        part:ApplyMesh(box)
        assert(hit(-1,-1)==part and hit(1,1)==part,'box option')
        retained=Instance.new('MeshPart')
        retained:ApplyMesh(part)
        assert(retained.MeshContent.Object==m)
        new:Destroy()
        box:Destroy()
        part:Destroy()
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage().2, 1);
    lua.load("assert(#retained.MeshContent.Object:GetFaces()==1); retained:Destroy()")
        .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (0, 0, 0));
    Ok(())
}

#[test]
fn merging_positions_keeps_split_corner_attributes_and_remaps_adjacency() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local a,b,c,d=m:AddVertex(p(0,0,0)),m:AddVertex(p(2,0,0)),m:AddVertex(p(0,2,0)),m:AddVertex(p(2,2,0))
        local a2=m:AddVertex(p(-0,0,0))
        local b2=m:AddVertex(p(2.01,0,0))
        local f=m:AddFace(a,b,c)
        local f2=m:AddFace(a2,d,b2)
        local f3=m:AddFace(b,b2,c)
        local uv=m:GetVertexFaceUV(a2,f2)
        m:SetUV(uv,v(1,1))
        assert(not pcall(m.MergeVertices,m,-1))
        local first=m:MergeVertices(0)
        assert(first[a2]==a and first[b2]==nil and #m:GetVertices()==5)
        assert(m:GetVertexFaceUV(a,f2)==uv and #m:GetVertexUVs(a)==2)
        assert(m:GetUV(m:GetVertexFaceUV(a,f))==v(0,0))
        local second=m:MergeVertices(.02)
        assert(second[b2]==b and #m:GetVertices()==4 and #m:GetFaces()==2)
        assert(#m:GetVertexFaces(b)==2 and m:GetAdjacentFaces(f)[1]==f2)
        assert(m:GetSize()==p(2,2,0) and not pcall(m.GetFaceVertices,m,f3))
        assert(next(m:MergeVertices(.02))==nil)
    "#).exec()
}

#[test]
fn mesh_skinning_virtual_bone_poses_and_hierarchy_validation() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local vtx=m:AddVertex(p(1,2,3))
        local root=m:AddBone({Name='Root',CFrame=CFrame.identity,Virtual=false})
        local cf=CFrame.new(0,-1,0)
        local jaw=m:AddBone({Name='Jaw',ParentId=root,CFrame=cf,Virtual=true})
        local lip=m:AddBone({Name='Lip',ParentId=jaw,Virtual=true})
        assert(m:GetBoneByName('Jaw')==jaw and m:GetBoneName(lip)=='Lip')
        assert(m:GetBoneParent(root)==0 and m:GetBoneParent(lip)==jaw)
        assert(m:GetBoneIsVirtual(jaw) and not m:GetBoneIsVirtual(root) and m:GetBoneCFrame(jaw)==cf)
        assert(not pcall(m.SetBoneParent,m,root,lip) and m:GetBoneParent(root)==0)
        assert(not pcall(m.SetBoneParent,m,jaw,jaw) and not pcall(m.SetBoneName,m,jaw,'Lip'))
        assert(not pcall(m.AddBone,m,{Name='Root'}) and #m:GetBones()==3)
        m:SetBoneParent(lip,0)
        m:SetBoneCFrame(lip,CFrame.new(0,1,0))
        m:SetBoneName(lip,'LowerLip')
        assert(m:GetBoneByName('LowerLip')==lip and m:GetBoneCFrame(lip).Y==1 and m:GetBoneParent(lip)==0)
        m:SetVertexBones(vtx,{jaw,lip})
        m:SetVertexBoneWeights(vtx,{.75,.25})
        assert(not pcall(m.SetVertexBoneWeights,m,vtx,{1}))
        assert(not pcall(m.SetVertexBoneWeights,m,vtx,{0,2}))
        assert(m:GetVertexBoneWeights(vtx)[2]==.25 and m:GetVertexBones(vtx)[1]==jaw)
        local action=Enum.FacsActionUnit.JawDrop
        local second=Enum.FacsActionUnit.LeftLipCornerPuller
        m:SetFacsPose(action,{jaw,lip},{cf,CFrame.identity})
        assert(not pcall(m.SetFacsPose,m,action,{root},{cf}))
        m:SetFacsBonePose(action,lip,cf)
        local bones,frames=m:GetFacsPose(action)
        assert(bones[2]==lip and frames[2]==cf and frames[1]==cf)
        m:SetFacsCorrectivePose({action,second},{lip},{CFrame.new(1,2,3)})
        local ids,cfs=m:GetFacsCorrectivePose({second,action})
        assert(ids[1]==lip and cfs[1]==CFrame.new(1,2,3))
        assert(m:GetFacsPoses()[1]==action and #m:GetFacsCorrectivePoses()==1)
        assert(not pcall(m.SetFacsCorrectivePose,m,{action,action},{jaw},{cf}))
        assert(not pcall(m.SetFacsCorrectivePose,m,{action},{jaw},{cf}))
        local copy=assets:CreateEditableMeshAsync(Content.fromObject(m))
        assert(#copy:GetBones()==3 and not pcall(copy.RemoveBone,copy,jaw))
        m:RemoveBone(jaw)
        assert(m:GetVertexBones(vtx)[1]==lip and #m:GetVertexBones(vtx)==1)
        assert(m:GetVertexBoneWeights(vtx)[1]==.25 and #m:GetFacsPose(action)==1)
        assert(#copy:GetFacsPose(action)==2 and #copy:GetVertexBones(vtx)==2)
        m:SetBoneIsVirtual(lip,false)
        assert(#m:GetFacsPoses()==0 and #m:GetFacsCorrectivePoses()==0)
        m:Clear()
        assert(#m:GetBones()==0)
    "#).exec()
}

#[test]
fn texture_projection_round_trip_and_nearest_surface() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local function quad(z,flip)
            local a,b,c,d=m:AddVertex(p(-1,-1,z)),m:AddVertex(p(1,-1,z)),m:AddVertex(p(1,1,z)),m:AddVertex(p(-1,1,z))
            local f=m:AddFace(a,b,c,d)
            local lo,hi=0,1
            if flip then lo,hi=1,0 end
            m:SetFaceUVs(f,{m:AddUV(v(lo,1)),m:AddUV(v(hi,1)),m:AddUV(v(hi,0)),m:AddUV(v(lo,0))})
            return f
        end
        local f=quad(0,false)
        local size=v(2,2)
        local function blank() return assets:CreateEditableImage({Size=size}) end
        local im,source,out=blank(),blank(),blank()
        local buf=buffer.create(16)
        for i,c in {0xff0000ff,0xff00ff00,0xffff0000,0xffffffff} do buffer.writeu32(buf,4*i-4,c) end
        source:WritePixelsBuffer(v(0,0),size,buf)
        local function pixels(img) return buffer.tostring(img:ReadPixelsBuffer(v(0,0),size)) end
        local cfg={Position=p(0,0,0),Size=p(2,2,2),Up=p(0,1,0),Direction=p(0,0,1)}
        local brush={Decal=source,FadeAngle=90,BlendIntensity=1,ColorBlendType=Enum.ImageCombineType.Overwrite}
        im:DrawImageProjected(m,cfg,brush)
        assert(pixels(im)==pixels(source))
        out:SampleImageProjected(m,im,cfg,brush)
        assert(pixels(out)==pixels(source))
        quad(.5,true)
        out:SampleImageProjected(m,im,cfg,brush)
        local flipped=out:ReadPixelsBuffer(v(0,0),size)
        assert(buffer.readu32(flipped,0)==0xff00ff00 and buffer.readu32(flipped,12)==0xffff0000)
        cfg.Direction=p(0,0,-1)
        local empty=blank()
        empty:SampleImageProjected(m,im,cfg,brush)
        assert(pixels(empty)==string.rep(string.char(0),16))
        cfg.Direction=p(0,0,1)
        cfg.Position=p(0,0,8)
        empty:DrawImageProjected(m,cfg,brush)
        assert(pixels(empty)==string.rep(string.char(0),16))
        cfg.Up=p(0,0,1)
        assert(not pcall(im.DrawImageProjected,im,m,cfg,brush))
        assert(pixels(im)==pixels(source))
    "#).exec()
}

#[test]
fn editable_actor_creation_survives_vm_retirement_and_crosses_back_into_a_peer() -> Result<()> {
    let (root_lua, root) = setup()?;
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let actor_lua = Lua::new();
    super::install_bindings(&actor_lua, &actor)?;
    actor_lua.load(r#"
        local assets=game:GetService('AssetService')
        local image=assets:CreateEditableImage({Size=Vector2.new(5,4)})
        local label=Instance.new("ImageLabel")
        label.ImageContent=Content.fromObject(image)
        label.Parent=workspace
        local mesh=assets:CreateEditableMesh()
        mesh:AddTriangle(mesh:AddVertex(Vector3.zero),mesh:AddVertex(Vector3.xAxis),mesh:AddVertex(Vector3.yAxis))
        local part=assets:CreateMeshPartAsync(Content.fromObject(mesh))
        part.Parent=workspace
    "#).exec()?;
    let journal = actor.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .clone();
    let report =
        super::actor_shadow::merge_actor_journal(&root_lua, &root, &actor, "worker", &journal)?;
    assert_eq!(report.applied, journal.len(), "{report:?}");
    drop(actor_lua);
    drop(actor);
    root_lua
        .load(
            r#"
        assert(workspace.ImageLabel.ImageContent.Object.Size==v(5,4))
        assert(#workspace.MeshPart.MeshContent.Object:GetFaces()==1)
        local im=workspace.ImageLabel.ImageContent.Object
        im:DrawRectangle(v(0,0),v(5,4),Color3.new(1,0,0))
    "#,
        )
        .exec()?;
    let peer = Rc::new(RefCell::new(root.borrow().fork_for_actor("peer")));
    let peer_lua = Lua::new();
    super::install_bindings(&peer_lua, &peer)?;
    peer_lua
        .load(
            r#"
        local im=workspace.ImageLabel.ImageContent.Object
        assert(buffer.readu32(im:ReadPixelsBuffer(Vector2.zero,Vector2.one),0)==0xff0000ff)
    "#,
        )
        .exec()?;
    root_lua
        .load("workspace.ImageLabel:Destroy();workspace.MeshPart:Destroy()")
        .exec()?;
    peer.borrow_mut().sync_actor_fork(&root.borrow());
    assert_eq!(peer.borrow().assets.usage().2, 0);
    Ok(())
}

#[test]
fn video_preview_samples_host_pixels_at_playback_time() -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use std::io::Read;
    let (lua, world) = setup()?;
    world.borrow_mut().snapshot["client_api"] = json!({"video":{
        "rbxassetid://33":{"Width":1,"Height":1,"TimeLength":1,"Frames":[
            {"Time":0,"Pixels":{"$buffer_hex":"FF0000FF"}},
            {"Time":0.5,"Pixels":{"$buffer_hex":"00FF00FF"}}
        ]}
    }});
    lua.load(r#"
        local root=game:GetService("Players").tester.PlayerGui.Main
        movie=Instance.new("VideoFrame",root)
        movie.Size=UDim2.fromOffset(40,40)
        movie.Video="rbxassetid://33"
        movie.Transparency=.25
        second=movie:Clone()
        second.Parent=root
    "#).exec()?;
    let sample = |frame: &serde_json::Value, i: usize| {
        let item = &frame["gui"][i];
        let key = item["localImage"].as_str().unwrap();
        let bytes = STANDARD.decode(frame["localImages"][key].as_str().unwrap()).unwrap();
        let mut raw = vec![];
        flate2::read::ZlibDecoder::new(&bytes[41..]).read_to_end(&mut raw).unwrap();
        raw[1..5].to_vec()
    };
    let first = super::gui::render_view(&world, false)?;
    assert_eq!(first["localImages"].as_object().unwrap().len(), 1);
    assert_eq!(first["gui"][0]["imageTransparency"], 0.25);
    assert_eq!(sample(&first, 0), [255,0,0,255]);
    lua.load("movie:Play()").exec()?;
    super::playback::step(&lua, &world, 0.5)?;
    let next = super::gui::render(&world)?;
    assert_eq!(next["localImages"].as_object().unwrap().len(), 2);
    let mut colors = [sample(&next,0),sample(&next,1)];
    colors.sort();
    assert_eq!(colors, [vec![0,255,0,255],vec![255,0,0,255]]);
    lua.load("movie:Destroy();second:Destroy()").exec()?;
    assert!(super::gui::render(&world)?.get("localImages").is_none());
    assert!(world.borrow().assets.video_preview_is_empty());
    Ok(())
}

#[test]
fn preview_deduplicates_assets_and_updates_changed_channels_only() -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use std::io::Read;
    let (lua, world) = setup()?;
    lua.load(
        r#"
        im=assets:CreateEditableImage({Size=v(4,2)})
        im:DrawRectangle(v(0,0),im.Size,Color3.new(1,0,0))
        local pg=game:GetService("Players").tester.PlayerGui
        local b=Instance.new("ImageButton",pg.Main)
        b.ImageContent=Content.fromObject(im)
        b.PressedImageContent=b.ImageContent
        b.HoverImageContent=b.ImageContent
        b.Size=UDim2.fromOffset(40,40)
        b.ImageTransparency=.25
        local cp=b:Clone()
        cp.Position=UDim2.fromOffset(100,100)
        cp.Parent=pg.Main
        assert(b.IsLoaded and cp.IsLoaded,"local load")
        mesh=assets:CreateEditableMesh()
        a=mesh:AddVertex(p(-1,-1,0))
        mesh:AddTriangle(a,mesh:AddVertex(p(1,-1,0)),mesh:AddVertex(p(0,1,0)))
        local part=assets:CreateMeshPartAsync(Content.fromObject(mesh))
        part.TextureContent=b.ImageContent
        part.Anchored=true
        part.Parent=workspace
        part:Clone().Parent=workspace
    "#,
    )
    .exec()?;
    let frame = super::gui::render(&world)?;
    assert_eq!(frame["localImages"].as_object().unwrap().len(), 1);
    assert_eq!(frame["localMeshes"].as_object().unwrap().len(), 1);
    assert_eq!(frame["gui"].as_array().unwrap().len(), 2);
    let image_key = frame["gui"][0]["localImage"].as_str().unwrap();
    for gui in frame["gui"].as_array().unwrap() {
        assert_eq!(gui["localImage"], image_key);
        assert_eq!(gui["localPressed"], image_key);
        assert_eq!(gui["localHover"], image_key);
        assert_eq!(gui["imageTransparency"].as_f64(), Some(0.25));
    }
    let bytes = STANDARD
        .decode(frame["localImages"][image_key].as_str().unwrap())
        .unwrap();
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(bytes[19], 4);
    assert_eq!(bytes[23], 2);
    let mut raw = vec![];
    flate2::read::ZlibDecoder::new(&bytes[41..])
        .read_to_end(&mut raw)
        .unwrap();
    assert_eq!(&raw[1..5], &[255, 0, 0, 255]);
    let mesh_key = frame["parts"][0]["mesh"]["localMesh"].as_str().unwrap();
    assert_eq!(frame["parts"][1]["mesh"]["localMesh"], mesh_key);
    assert_eq!(frame["parts"][0]["mesh"]["localTexture"], image_key);
    let bytes = STANDARD
        .decode(frame["localMeshes"][mesh_key].as_str().unwrap())
        .unwrap();
    assert_eq!(bytes.len(), 108);
    assert_eq!(f32::from_le_bytes(bytes[..4].try_into().unwrap()), -1.);
    let projection = crate::render_projection::project_frame(frame.clone()).unwrap();
    assert!(projection.assets().is_empty());
    let gui = super::gui::render_view(&world, false)?;
    assert!(gui.get("localMeshes").is_none());
    assert_eq!(gui["localImages"], frame["localImages"]);
    lua.load("im:DrawRectangle(v(1,1),v(1,1),Color3.new(0,1,0))")
        .exec()?;
    let edited = super::gui::render(&world)?;
    assert_ne!(edited["localImages"], frame["localImages"]);
    assert_eq!(edited["localMeshes"], frame["localMeshes"]);
    lua.load("mesh:SetPosition(a,p(-2,0,0))").exec()?;
    let moved = super::gui::render(&world)?;
    assert_ne!(moved["localMeshes"], edited["localMeshes"]);
    for item in moved["parts"].as_array().unwrap() {
        let mesh = &item["mesh"];
        assert_eq!(mesh["localCenter"], json!([0.0, 0.0, 0.0]));
        assert_eq!(mesh["size"]["$vector3"][0].as_f64(), Some(2.0));
    }
    lua.load("im:Destroy(); mesh:Destroy()").exec()?;
    let cleared = super::gui::render(&world)?;
    assert!(cleared.get("localImages").is_none() && cleared.get("localMeshes").is_none());
    Ok(())
}

#[test]
fn public_object_methods_and_factories_are_callable_from_luau() -> Result<()> {
    let (lua, _world) = setup()?;
    let mut count = 0;
    for (class, expected) in [
        ("EditableImage", 10),
        ("EditableMesh", 95),
        ("AssetService", 6),
    ] {
        let row = include_str!("reflection.tsv")
            .lines()
            .find(|row| row.split('\t').next() == Some(class))
            .unwrap();
        let methods: Vec<_> = row
            .split('\t')
            .filter_map(|col| col.strip_prefix("m|"))
            .filter(|name| match class {
                // Present in the schema, not exposed to game scripts.
                "EditableImage" => *name != "DrawTriangle",
                "AssetService" => matches!(
                    *name,
                    "CreateEditableImage"
                        | "CreateEditableMesh"
                        | "CreateEditableImageAsync"
                        | "CreateEditableMeshAsync"
                        | "CreateMeshPartAsync"
                        | "CreateSurfaceAppearanceAsync"
                ),
                _ => true,
            })
            .collect();
        assert_eq!(methods.len(), expected, "{class}");
        count += methods.len();
        lua.globals().set("class", class)?;
        lua.globals()
            .set("methods", lua.create_sequence_from(methods)?)?;
        lua.load(
            r#"
            local object = assets
            if class == "EditableImage" then object = assets:CreateEditableImage({Size=v(1,1)}) end
            if class == "EditableMesh" then object = assets:CreateEditableMesh() end
            for _,name in methods do
                assert(type(object[name]) == "function", class .. "." .. name)
            end
            if object ~= assets then object:Destroy() end
        "#,
        )
        .exec()?;
    }
    assert_eq!(count, 111);
    Ok(())
}

#[test]
fn replacing_a_local_image_during_an_address_signal_keeps_the_newer_write() -> Result<()> {
    let (lua, world) = setup()?;
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &scheduler)?;
    lua.load(
        r#"
        button = Instance.new('ImageButton')
        button.ImageContent = Content.fromObject(assets:CreateEditableImage({Size=v(2,2)}))
        called = 0
        button:GetPropertyChangedSignal("Image"):Connect(function()
            called += 1
            if called > 1 then return end
            seen = button.ImageContent.Uri
            button.ImageContent = Content.fromObject(assets:CreateEditableImage({Size=v(4,4)}))
        end)
        button.Image = "rbxassetid://123"
    "#,
    )
    .exec()?;
    super::scheduler::step(
        &lua,
        &scheduler,
        std::time::Instant::now(),
        std::time::Duration::from_millis(50),
    );
    assert!(super::scheduler::drain_errors(&scheduler).is_empty());
    lua.load(r#"
        assert(called >= 1, "no signal")
        assert(seen == "rbxassetid://123", "read stale image inside signal")
        assert(button.IsLoaded and button.ImageContent.Object.Size == v(4,4), "replacement discarded")
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (64, 1, 1));
    Ok(())
}

#[test]
fn dense_mesh_at_limits_releases_all_rows_and_updates_reverse_lookups() -> Result<()> {
    let (lua, world) = setup()?;
    lua.load(
        r#"
        m=assets:CreateEditableMesh()
        local k=Enum.MeshAttribute
        local rows=table.create(60000,p(0,1,0))
        rows[1]=p(0,0,0)
        for i=2,40000,2 do rows[i]=p(i,0,0) end
        points=m:BatchAdd(k.Vertex,rows)
        assert(#points==60000)
        assert(not pcall(m.AddVertex,m,p(1,2,3)))
        local faces=table.create(20000)
        for i=1,20000 do faces[i]={points[1],points[i*2],points[i*2+1]} end
        fan=m:BatchAdd(k.Face,faces)
        assert(#fan==20000 and #m:GetVertexFaces(points[1])==20000)
        assert(not pcall(m.AddTriangle,m,points[2],points[3],points[4]))
        colors=m:GetColors()
        assert(#colors==40001)
    "#,
    )
    .exec()?;
    let start = std::time::Instant::now();
    lua.load(
        r#"
        for i=2,513 do
            local refs=m:GetFacesWithColor(colors[i])
            assert(#refs==1 and refs[1]==fan[math.floor(i/2)])
        end
        local c=m:AddColor(Color3.new(1,0,0),1)
        m:SetVertexFaceColor(points[1],fan[1],c)
        assert(#m:GetFacesWithColor(colors[1])==19999)
        assert(m:GetVerticesWithColor(c)[1]==points[1])
        m:SetFaceColors(fan[1],{c,c,c})
        assert(#m:GetFacesWithColor(c)==1 and #m:GetVerticesWithColor(c)==3)
    "#,
    )
    .exec()?;
    let lookups = start.elapsed();
    let start = std::time::Instant::now();
    lua.load(
        r#"
        m:BatchRemove(fan)
        assert(#m:GetFaces()==0 and #m:GetVertexFaces(points[1])==0)
        assert(#m:GetFacesWithColor(colors[1])==0)
    "#,
    )
    .exec()?;
    eprintln!(
        "mesh fixture: lookups={lookups:?}, removal={:?}",
        start.elapsed()
    );
    lua.load(
        r#"
        m:RemoveUnused()
        assert(#m:GetVertices()==0 and #m:GetColors()==0 and #m:GetNormals()==0 and #m:GetUVs()==0)
        m:Destroy()
    "#,
    )
    .exec()?;
    assert_eq!(world.borrow().assets.usage().0, 0);
    Ok(())
}

#[test]
fn composed_clone_owns_sources_and_rendered_pixels_until_map_write() -> Result<()> {
    let (lua, world) = setup()?;
    world.borrow_mut().snapshot["client_api"] = json!({"pluginTest":true});
    lua.load(r#"
        local block=Instance.new("Part",workspace)
        block.Anchored=true
        local d=Instance.new("Decal")
        local im=assets:CreateEditableImage({Size=v(2,1)})
        im:WritePixelsBuffer(v(0,0),v(2,1),buffer.fromstring(string.rep(string.char(1,2,3,255),2)))
        assets:ComposeDecalAsync(d,{{ColorMap=Content.fromObject(im)}})
        copy=d:Clone()
        copy.Parent=block
        d:Destroy()
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.texture_bytes(), 16);
    let frame = super::gui::render(&world)?;
    let key = frame["parts"][0]["decals"][0]["localTexture"].as_str().unwrap();
    assert!(frame["localImages"][key].is_string());
    lua.load(r#"
        assert(assets:GetComposedDecalLayers(copy)[1].ColorMap.Object.Size==v(2,1))
        copy.NormalMapContent=Content.none
        assert(#assets:GetComposedDecalLayers(copy)==0)
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.texture_bytes(), 0);
    Ok(())
}

#[test]
fn local_surface_maps_and_decals_reuse_images_and_survive_cloning() -> Result<()> {
    let (lua, world) = setup()?;
    lua.load(r#"
        local tex=assets:CreateEditableImage({Size=v(8,8)})
        local data=Content.fromObject(tex)
        local src=Content.fromUri("rbxassetid://42")
        local maps={ColorMap=data,NormalMap=src,RoughnessMap=data,MetalnessMap=data,EmissiveMask=data}
        local surf=assets:CreateSurfaceAppearanceAsync(maps)
        assert(surf:IsA("SurfaceAppearance") and surf.Parent==nil)
        assert(surf.NormalMapContent.Uri==src.Uri and surf.ColorMapContent.Object==tex)
        assert(surf.MetalnessMapContent.Object==tex and surf.RoughnessMapContent==data)
        assert(surf.EmissiveMaskContent==data)
        assert(not pcall(function() surf.ColorMapContent=Content.none end),"map replaced")
        surf.EmissiveStrength=2
        surf.ResampleMode=Enum.ResamplerMode.Pixelated
        surf.EmissiveTint=Color3.new(1,.5,0)
        assert(not pcall(assets.CreateSurfaceAppearanceAsync,assets,{ColorMap=tex}))
        assert(not pcall(assets.CreateSurfaceAppearanceAsync,assets,{ColorMap=Content.fromObject(assets:CreateEditableMesh())}))
        local holder=Instance.new("MeshPart",workspace)
        holder.Anchored=true
        surf:Clone().Parent=holder
        surf:Destroy()
        local block=Instance.new("Part",workspace)
        block.Anchored=true
        local d=Instance.new("Decal",block)
        d.ColorMapContent=data
        d.ResampleMode=Enum.ResamplerMode.Pixelated
        local t=Instance.new("Texture",block)
        t.TextureContent=data
        assert(t.Texture=="" and d.ColorMapContent.Object==tex)
        surface=holder.SurfaceAppearance
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(world.borrow().assets.usage(), (256, 1, 3));
    let frame = super::gui::render(&world)?;
    let images = frame["localImages"].as_object().expect("one image table");
    assert_eq!(images.len(), 1);
    let key = images.keys().next().unwrap().as_str();
    let parts = frame["parts"].as_array().unwrap();
    let material = &parts.iter().find(|p| p["class"] == "MeshPart").unwrap()["appearance"];
    assert_eq!(material["normalMap"], "rbxassetid://42");
    for channel in ["color", "roughness", "metalness", "emissive"] {
        assert_eq!(material["localMaps"][channel], key);
    }
    assert_eq!(material["emissiveStrength"].as_f64(), Some(2.0));
    assert_eq!(material["pixelated"], true);
    let decals = parts.iter().find(|p| p["class"] == "Part").unwrap()["decals"]
        .as_array()
        .unwrap();
    assert_eq!(decals.len(), 2);
    for d in decals {
        assert_eq!(d["localTexture"], key);
        assert_eq!(d.get("pixelated").is_some(), d["class"] == "Decal");
    }
    lua.load("surface.ResampleMode=Enum.ResamplerMode.Default")
        .exec()?;
    let smooth = super::gui::render(&world)?;
    let smooth_part = smooth["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["class"] == "MeshPart")
        .unwrap();
    assert!(smooth_part["appearance"].get("pixelated").is_none());
    assert_eq!(smooth["localImages"], frame["localImages"]);
    lua.load("surface.ColorMapContent.Object:DrawRectangle(v(0,0),v(1,1),Color3.new(1,0,0))")
        .exec()?;
    let edited = super::gui::render(&world)?;
    assert_ne!(edited["localImages"][key], frame["localImages"][key]);
    Ok(())
}

#[test]
fn bulk_quad_edits_keep_surviving_references_and_invalidate_only_the_changed_mesh() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local m=assets:CreateEditableMesh()
        local a=m:AddVertex(p(0,0,0))
        local b=m:AddVertex(p(1,0,0))
        local c=m:AddVertex(p(1,1,0))
        local d=m:AddVertex(p(0,1,0))
        local uv=m:AddUV(v(.25,.75))
        local remove={}
        for i=1,24 do
            local f=m:AddFace(a,b,c,d)
            m:SetFaceUVs(f,{uv,uv,uv,uv})
            if i%2==0 then table.insert(remove,f) end
        end
        assert(#m:GetFacesWithUV(uv)==24 and #m:GetVerticesWithUV(uv)==4)
        local original=assets:CreateEditableMeshAsync(Content.fromObject(m))
        m:BatchRemove(remove)
        assert(#m:GetVertexFaces(a)==12 and #m:GetFacesWithUV(uv)==12)
        m:Triangulate()
        assert(#m:GetFacesWithUV(uv)==24 and #m:GetVerticesWithUV(uv)==4)
        for _,f in m:GetFacesWithUV(uv) do
            assert(not table.find(remove,f) and #m:GetFaceVertices(f)==3)
            for _,v in m:GetFaceVertices(f) do assert(table.find(m:GetVertexFaces(v),f)) end
        end
        m:Clear()
        assert(#original:GetFacesWithUV(uv)==24 and #original:GetFaceVertices(original:GetFaces()[1])==4)
    "#).exec()
}

#[test]
fn loaded_signal_tracks_transitions_and_object_signals_disconnect_on_destroy() -> Result<()> {
    let (lua, _world) = setup()?;
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &scheduler)?;
    lua.load(
        r#"
        icon=Instance.new('ImageLabel')
        image=assets:CreateEditableImage({Size=v(2,2)})
        other=assets:CreateEditableImage({Size=v(2,2)})
        sizes=image:GetPropertyChangedSignal('Size'):Connect(function() error('immutable size') end)
        loaded=0
        icon:GetPropertyChangedSignal('IsLoaded'):Connect(function() loaded+=1 end)
        assert(not icon.IsLoaded and sizes.Connected)
        icon.ImageContent=Content.fromObject(image)
        assert(icon.IsLoaded)
        icon.ImageContent=Content.fromObject(other)
        assert(icon.IsLoaded)
        icon.Image="rbxassetid://80"
        assert(not icon.IsLoaded)
        icon.ImageContent=Content.fromObject(image)
        image:Destroy()
        image:Destroy()
        assert(not icon.IsLoaded)
    "#,
    )
    .exec()?;
    super::scheduler::step(
        &lua,
        &scheduler,
        std::time::Instant::now(),
        std::time::Duration::from_millis(50),
    );
    assert!(super::scheduler::drain_errors(&scheduler).is_empty());
    lua.load(
        r#"
        assert(not sizes.Connected, "destroyed object still connected")
        assert(loaded==4, "expected four changes: "..loaded)
    "#,
    )
    .exec()
}

#[test]
fn grid_queries_keep_stable_hits_after_geometry_edits() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local m=assets:CreateEditableMesh()
        local points,cells={},{}
        for y=0,64 do
            for x=0,64 do table.insert(points,p(x,y,0)) end
        end
        local ids=m:BatchAdd(Enum.MeshAttribute.Vertex,points)
        for y=0,63 do
            for x=0,63 do
                local i=y*65+x+1
                table.insert(cells,{ids[i],ids[i+1],ids[i+66],ids[i+65]})
            end
        end
        grid,vids,faces=m,ids,m:BatchAdd(Enum.MeshAttribute.Face,cells)
    "#,
    )
    .exec()?;
    let start = std::time::Instant::now();
    lua.load(r#"
        local m,ids=grid,vids
        for i=1,96 do
            local x,y=(i*37)%64,(i*21)%64
            local expected=faces[y*64+x+1]
            local point=p(x+.25,y+.75,0)
            local at=point+p(0,0,2)
            local f,hit=m:RaycastLocal(at,p(0,0,-2))
            assert(f==expected and hit==point,"ray")
            local nf,near=m:FindClosestPointOnSurface(at)
            assert(nf==expected and near==point,"nearest triangle")
            assert(m:FindClosestVertex(point)==ids[(y+1)*65+x+1],"nearest vertex")
            local within=m:FindVerticesWithinSphere(p(x+.5,y+.5,0),.72)
            assert(#within==4 and within[1]==ids[y*65+x+1] and within[4]==ids[(y+1)*65+x+2],"ordered sphere")
        end
    "#).exec()?;
    eprintln!("grid fixture: 384 queries in {:?}", start.elapsed());
    lua.load(
        r#"
        local m=grid
        for i=1,10 do
            assert(m:RaycastLocal(p(32,32,1),p(0,0,-2))==faces[31*64+32],"equal boundary")
            assert(m:FindClosestVertex(p(32.5,32.5,0))==vids[32*65+33],"tie")
            assert(m:RaycastLocal(p(10,10,1),p(0,0,0))==nil)
        end
        local cp=assets:CreateEditableMeshAsync(Content.fromObject(m))
        m:RemoveFace(faces[1])
        assert(m:RaycastLocal(p(.25,.75,1),p(0,0,-2))==nil)
        assert(cp:RaycastLocal(p(.25,.75,1),p(0,0,-2))==faces[1])
        local origin=p(-2,-2,3)
        m:SetPosition(vids[2],origin)
        for i=1,10 do
            assert(m:FindClosestVertex(origin)==vids[2])
            assert(m:FindVerticesWithinSphere(origin,0)[1]==vids[2])
            local f,hit=m:FindClosestPointOnSurface(origin)
            assert(f==faces[2] and hit==origin)
        end
        assert(cp:FindClosestVertex(origin)~=vids[2])
        local isolated=m:AddVertex(p(-5,-5,5))
        assert(m:FindClosestVertex(p(-5,-5,5))==isolated)
        m:RemoveUnused()
        assert(m:FindClosestVertex(p(-5,-5,5))~=isolated)
    "#,
    )
    .exec()
}

#[test]
fn indexed_preview_fits_twenty_thousand_triangles_and_respects_seams() -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let (lua, world) = setup()?;
    lua.load(r#"
        local points,cells={},{}
        local mesh=assets:CreateEditableMesh()
        for y=0,100 do
            for x=0,100 do table.insert(points,p(x,y,0)) end
        end
        local ids=mesh:BatchAdd(Enum.MeshAttribute.Vertex,points)
        for y=0,99 do
            for x=0,99 do
                local i=y*101+x+1
                table.insert(cells,{ids[i],ids[i+1],ids[i+102],ids[i+101]})
            end
        end
        local faces=mesh:BatchAdd(Enum.MeshAttribute.Face,cells)
        mesh:SetVertexFaceUV(ids[2],faces[1],mesh:AddUV(v(.2,.85)))
        mesh:SetVertexFaceNormal(ids[102],faces[1],mesh:AddNormal(p(0,0,-1)))
        mesh:SetVertexFaceColor(ids[103],faces[1],mesh:AddColor(Color3.new(0,1,0),.5))
        local part=assets:CreateMeshPartAsync(Content.fromObject(mesh),{CollisionFidelity=Enum.CollisionFidelity.Box})
        part.Anchored=true
        part.Parent=workspace
        part:Clone().Parent=workspace
        assert(#mesh:GetVertices()==10201 and #mesh:GetFaces()==10000)
    "#).exec()?;
    let frame = super::gui::render(&world)?;
    let packets = frame["localMeshes"].as_object().expect("mesh data");
    assert_eq!(packets.len(), 1);
    let packet = packets.values().next().unwrap().as_str().unwrap();
    let data = STANDARD
        .decode(packet.strip_prefix("i1:").unwrap())
        .unwrap();
    let word = |i| u16::from_le_bytes([data[i], data[i + 1]]);
    assert_eq!(word(0), 10201 + 3);
    assert_eq!(word(2), 60000);
    assert_eq!(data.len(), 44 + 10204 * 18 + 60000 * 2);
    assert!(packet.len() < 405_100);
    assert_eq!(
        frame["parts"][0]["mesh"]["localMesh"],
        frame["parts"][1]["mesh"]["localMesh"]
    );
    assert!(frame.get("omittedEditableAssets").is_none());
    assert!(crate::render_projection::project_frame(frame)
        .unwrap()
        .assets()
        .is_empty());
    Ok(())
}
