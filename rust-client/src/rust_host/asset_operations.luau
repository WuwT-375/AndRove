local _,set,_,_,_,read=...
local M={}
local function pause()
    if task and coroutine.isyieldable() then task.wait() end
end
local maps={"ColorMap","RoughnessMap","MetalnessMap","NormalMap"}
local function decal(service,class,content)
    local fields={}
    for _,key in maps do
        local v=content[key]
        if v~=nil then
            assert(typeof(v)=="Content" and (v.Uri or (v.Object and v.Object:IsA("EditableImage"))),"Expected EditableImage content for "..key)
            fields[key.."Content"]=v
        end
    end
    assert(next(fields),"At least one image map is required")
    pause()
    local resolved={}
    for name,v in fields do
        if v.Uri then
            local uri=v.Uri
            if not resolved[uri] then
                local image=assert(service:CreateEditableImageAsync(v),"Image memory exhausted")
                resolved[uri]=Content.fromObject(image)
            end
            v=resolved[uri]
            fields[name]=v
        end
        local _=v.Object.Size
    end
    local d=Instance.new(class)
    for name,value in fields do d[name]=value end
    return d
end
function M.CreateDecalAsync(service,content) return decal(service,"Decal",content) end
function M.CreateTextureAsync(service,content) return decal(service,"Texture",content) end
local function id(n)
    assert(type(n)=="number" and n%1==0 and n>0 and n<2^53,"Invalid asset id")
    return n
end
-- Retired approval calls accept an integer but confer no permissions.
function M.ApproveAssetId(_,n)
    assert(type(n)=="number" and n%1==0,"Expected an integer asset ID")
end
M.ApproveAssetVersionId=M.ApproveAssetId
function M.Insert(_,obj)
    assert(typeof(obj)=="Instance","Expected Instance")
    obj.Parent=workspace
end

local function userId(user)
    if typeof(user)=="User" then
        assert(user.DomainId==game.GameId,"User belongs to another experience")
        user=user.Id
    end
    return id(user)
end

-- The old sets service no longer exists. Only use archived public rows.
local pageTopics={
    baseSets="baseSetPages",baseCategories="baseCategoryPages",
    userSets="userSetPages",userCategories="userCategoryPages",
    assetCollections="assetCollectionPages",
}
local function archive(topic,key,fallback)
    pause()
    local chunk=read(topic,key)
    if chunk==nil and fallback then
        topic=fallback
        chunk=read(topic,key)
    end
    if chunk==nil then chunk={} end
    local pages=pageTopics[topic]
    local seen={}
    local chunks=0
    local rows,index,total,cursor=nil,0,0,nil
    -- Only retain the current chunk while projecting the public fields.
    return function()
        while not rows or index==#rows do
            if rows then
                if not cursor then return nil end
                chunk=if key then read(pages,key,cursor) else read(pages,cursor)
            end
            assert(type(chunk)=="table","Missing archived list")
            chunks+=1
            if key then
                local collection=topic=="assetCollections"
                local a=if collection then chunk.CategoryId else chunk.UserId
                local b=if collection then chunk.categoryId else chunk.userId
                assert((a==nil or a==key) and (b==nil or b==key),"Mismatched archive owner")
            end
            rows=if chunk.data==nil then chunk else chunk.data
            assert(type(rows)=="table" and total+#rows<=10000,"Invalid archived list")
            local n=0
            for k in rows do
                assert(type(k)=="number" and k>=1 and k%1==0 and k<=#rows,"Invalid archived row index")
                n+=1
            end
            assert(n==#rows,"Incomplete archived list")
            index=0
            cursor=chunk.nextPageCursor
            if cursor=="" then cursor=nil end
            if cursor~=nil then
                assert(type(cursor)=="string" and #cursor<=512 and not seen[cursor],"Invalid archive cursor")
                seen[cursor]=true
                assert(chunks<1024,"Too many archive chunks")
            end
        end
        index+=1
        total+=1
        return total,rows[index]
    end
end
local function sets(topic,key,fallback)
    local out={}
    for i,row in archive(topic,key,fallback) do
        assert(type(row)=="table","Invalid set record")
        local item={}
        for _,field in {"Name","Description","ImageAssetId","CreatorName","AssetSetId","CategoryId","SetType"} do
            local value=row[field] or row[string.lower(field:sub(1,1))..field:sub(2)]
            if type(value)=="string" then item[field]=value
            elseif type(value)=="number" and value%1==0 then item[field]=string.format("%.0f",value) end
        end
        local key=item.AssetSetId or item.CategoryId
        assert(key and (not item.CategoryId or item.CategoryId==key),"Invalid set identity")
        item.AssetSetId,item.CategoryId=key,key
        out[i]=item
    end
    return out
end
function M.GetBaseSets() return sets("baseSets") end
function M.GetBaseCategories() return sets("baseCategories",nil,"baseSets") end
function M.GetUserSets(_,user) return sets("userSets",userId(user)) end
function M.GetUserCategories(_,user) return sets("userCategories",userId(user),"userSets") end
function M.GetCollection(_,category)
    local out={}
    for _,source in archive("assetCollections",id(category)) do
        local ref=type(source)=="number"
        local n=if ref then id(source) else id(source.AssetId or source.assetId or source.Id or source.id)
        local row=if ref then read("productInfo","Asset",n) else source
        if type(row)~="table" then continue end
        local valid=true
        for _,field in {"AssetId","assetId","Id","id","TargetId","targetId"} do
            if row[field]~=nil and row[field]~=n then valid=false end
        end
        if not valid or (row.InfoType and row.InfoType~="Asset") then continue end
        local item={AssetId=n}
        local creator=row.CreatorName or row.creatorName or (type(row.Creator)=="table" and row.Creator.Name)
        local name=row.Name or row.name or row.AssetName
        if type(creator)=="string" then item.CreatorName=creator end
        if type(name)=="string" then item.Name=name end
        if type(row.AssetVersionId)=="number" then item.AssetVersionId=row.AssetVersionId end
        table.insert(out,item)
    end
    return out
end

local function assetUri(uri)
    assert(type(uri)=="string","Expected content URI")
    return id(tonumber(uri:match("^rbxassetid://(%d+)$") or uri:match("^https://www%.roblox%.com/asset/%?id=(%d+)$")))
end
function M.ReadAsync(document)
    local asset=assetUri(document.TextContent.Uri)
    pause()
    local text=read("textDocuments",string.format("%.0f",asset))
    assert(type(text)=="string","TextDocument content unavailable")
    return text
end
local function parsePin(uri)
    assert(type(uri)=="string","Expected content URI")
    local asset,pin=uri:match("^rbxassetid://(%d+)%?version=(%d+)$")
    if not asset then asset,pin=uri:match("^https://www%.roblox%.com/asset/%?id=(%d+)&version=(%d+)$") end
    if asset then return id(tonumber(asset)),id(tonumber(pin)) end
end
local function latestPin(asset)
    local uri=read("latestVersionUri",asset)
    if uri==nil then return nil,nil end
    local owner,number=parsePin(uri)
    assert(owner==asset,"Mismatched latest version URI")
    return uri,number
end
local function versionFields(asset,record)
    if type(record)~="table" then return record,nil end
    assert((record.AssetId==nil or record.AssetId==asset)
        and (record.assetId==nil or record.assetId==asset),"Mismatched version asset")
    local function field(a,b)
        if a==nil then a=b end
        if a==nil then return nil end
        assert(b==nil or b==a,"Conflicting asset version fields")
        return id(a)
    end
    return field(record.AssetVersionId,record.assetVersionId),field(record.VersionNumber,record.versionNumber)
end
local function version(asset)
    return versionFields(asset,read("assetVersions",asset))
end
local function historicalVersion(asset,number)
    local record=read("assetVersionHistory",asset,number)
    local versionId,stored=versionFields(asset,record)
    assert(versionId and (stored==nil or stored==number),"Asset version unavailable")
    return id(versionId)
end
function M.GetLatestAssetVersionAsync(_,asset)
    id(asset)
    pause()
    local versionId=version(asset)
    return id(assert(versionId,"No version available for this asset"))
end
function M.GetLatestVersionUriAsync(_,asset)
    assert(typeof(asset)=="Content","Expected content")
    local n=assetUri(asset.Uri)
    pause()
    local pinned=latestPin(n)
    if pinned==nil then
        local _,number=version(n)
        if number~=nil then pinned=string.format("rbxassetid://%.0f?version=%.0f",n,id(number)) end
    end
    assert(pinned,"No pinned version available for this asset")
    return Content.fromUri(pinned)
end
-- Assets admitted by the host are immutable templates. Never execute a
-- downloaded script or add anything directly to the live DataModel.
local function admitted(original)
    assert(typeof(original)=="Instance" and original.Archivable,"Asset unavailable")
    local function allowed(node)
        assert(not node:IsA("LuaSourceContainer"),"Scripted assets cannot be inserted")
    end
    allowed(original)
    for _,node in original:GetDescendants() do allowed(node) end
    return original
end
local function load(topic,n)
    id(n)
    pause()
    local original=read(topic,n)
    -- Only an absent direct entry may fall back. Version numbers in
    -- pinned URIs are not version IDs.
    if original==nil and topic=="modelAssets" then
        local versionId=version(n)
        if versionId~=nil then original=read("modelVersions",id(versionId)) end
    end
    admitted(original)
    local copy=assert(original:Clone(),"Asset could not be copied")
    local result=Instance.new("Model")
    copy.Parent=result
    return result
end
function M.LoadAsset(_,n) return load("modelAssets",n) end
M.loadAsset=M.LoadAsset
function M.LoadCharacterAppearance(player,asset)
    assert(typeof(asset)=="Instance","Expected an appearance instance")
    local target
    if asset:IsA("Tool") then
        target=player:FindFirstChildOfClass("StarterGear")
    elseif asset:IsA("Accoutrement") or asset:IsA("Shirt") or asset:IsA("ShirtGraphic")
        or asset:IsA("CharacterMesh") or asset:IsA("BodyColors") then
        target=player.Character
    elseif asset:IsA("Decal") or asset:IsA("FileMesh") or asset:IsA("BlockMesh")
        or asset:IsA("CylinderMesh") then
        local character=player.Character
        target=character and character:FindFirstChild("Head")
    end
    if target then asset.Parent=target end
end
function M.LoadAssetAsync(_,n) return load("modelAssets",n) end
function M.LoadAssetVersion(_,n) return load("modelVersions",n) end
local function assetSource(uri,topic,versions)
    local asset,pin=parsePin(uri)
    local n=asset or assetUri(uri)
    local source=read(topic,n)
    assert(source~=false,"Asset unavailable")
    if pin or source==nil then
        local versionId,number=version(n)
        if pin then
            -- Explicit pins identify the current direct template. Never
            -- relabel a version ID with a different known version number.
            local _,latest=latestPin(n)
            if pin~=(latest or number) then
                source=nil
                if pin~=number then versionId=historicalVersion(n,pin) end
            elseif source==nil and number~=nil and number~=pin then
                versionId=historicalVersion(n,pin)
            end
        end
        if source==nil and versionId~=nil then
            source=read(versions,id(versionId))
            if versions=="modelVersions" then admitted(source) end
        end
    end
    return source
end
function M.imageContent(uri)
    return assetSource(uri,"imageAssets","imageVersions")
end
local function meshSource(uri)
    local source=assetSource(uri,"meshParts","modelVersions")
    assert(typeof(source)=="Instance" and source:IsA("MeshPart"),"Mesh unavailable")
    return source
end
function M.meshContent(uri)
    return meshSource(uri).MeshContent
end
function M.CreateMeshPartAsync(_,uri,collision,render)
    pause()
    local source=meshSource(uri)
    local part=Instance.new("MeshPart")
    part:ApplyMesh(source)
    part.Size=source.Size
    set(part,"CollisionFidelity",collision)
    part.RenderFidelity=render
    return part
end
local function publish(obj,kind,options)
    assert(typeof(obj)=="Instance" or typeof(obj)=="Object","Expected Object")
    assert(options==nil or type(options)=="table","Expected options dictionary")
    if options then
        for _,k in {"Name","Description"} do
            assert(options[k]==nil or type(options[k])=="string","Expected string for "..k)
        end
    end
    -- This process is a gameplay client, not a publishing plugin.
    return Enum.CreateAssetResult.PermissionDenied,"Publishing is not permitted from this client"
end
function M.CreateAssetAsync(_,obj,kind,options) return publish(obj,kind,options) end
function M.CreateAssetVersionAsync(_,obj,kind,n,options)
    id(n)
    return publish(obj,kind,options)
end
return M
