-- Supplied catalog responses take priority over public queries. Do not infer
-- private inventory or ownership from public item records.
local _,_,_,_,_,read,_,pageObject=...
local M={}
local function positive(n)
    assert(type(n)=="number" and n>0 and n<2^53 and n%1==0,"Expected a positive id")
    return n
end
local function copy(value)
    if type(value)~="table" then return value end
    local out={}
    for k,v in value do out[k]=copy(v) end
    return out
end
local function pages(name,items,limit,fetch,cursor,checkAccess,history)
    limit=limit or 50
    assert(limit%1==0 and limit>=1 and (limit<=100 or (name=="CatalogPages" and limit==120)),"Invalid page size")
    local page={Name=name,ClassName=name,IsFinished=#items<=limit and not cursor}
    local index,result=1
    -- Only opaque string cursors need history. Inventory continuations
    -- own their own history and may retain a large list behind a table.
    if type(cursor)=="string" then
        history=history or {}
        history[cursor]=true
    end
    function page.IsA(self,class)
        assert(self==result,"Invalid receiver")
        return class==name or class=="Pages" or class=="Instance" or class=="Object"
    end
    function page.GetCurrentPage(self,...)
        assert(self==result and select("#",...)==0,"Invalid page arguments")
        if checkAccess then checkAccess() end
        local out={}
        for i=index,math.min(index+limit-1,#items) do table.insert(out,copy(items[i])) end
        return out
    end
    function page.AdvanceToNextPageAsync(self,...)
        assert(self==result and select("#",...)==0,"Invalid page arguments")
        if checkAccess then checkAccess() end
        if page.IsFinished then return end
        if index+limit<=#items then
            index+=limit
        else
            -- Fetch lazily and replace only after success. A failed fetch can
            -- be retried; concurrent advances cannot skip over a page.
            local here=cursor
            local nextItems,nextCursor,pending=fetch(here,history)
            if cursor~=here then return end
            assert(not nextCursor or nextCursor~=here,"Catalog cursor did not advance")
            if history then
                assert(not nextCursor or not history[nextCursor],"Repeated catalog cursor")
                -- Commit filtered intermediate tokens only for the winning
                -- advance. A failed fetch must be able to retrace its path.
                if nextCursor then
                    if pending then
                        for token in pending do history[token]=true end
                    end
                    history[nextCursor]=true
                else
                    history=nil
                end
            end
            items,index,cursor=nextItems,1,nextCursor
        end
        page.IsFinished=index+limit>#items and not cursor
    end
    result=pageObject(page)
    return result
end
local function inventory()
    assert(read("inventoryAccess")==true,"Inventory read access has not been granted")
end

local function matches(value,kind)
    return value==kind or value==kind.Name or value==kind.Value
end
local function ownerMatches(row,user)
    if row.UserId==nil and row.userId==nil then return true end
    if not user then
        local player=game:GetService("Players").LocalPlayer
        user=player and player.UserId
    end
    return user and user>0 and (row.UserId==nil or row.UserId==user)
        and (row.userId==nil or row.userId==user)
end
-- Membership always comes from the authorized list. Resolve only local
-- metadata, never an ownership flag or a whole public detail record.
local function listed(outfit,cursor,user,initial)
    local list
    if user then
        list=if cursor then read("animationPages",user,cursor) else initial
        if cursor then
            assert(type(list)=="table" and type(list.data)=="table","Animation continuation unavailable")
        elseif type(list)~="table" then return {},nil end
    elseif cursor then
        inventory()
        list=read(if outfit then "outfitPages" else "inventoryPages",cursor)
        assert(type(list)=="table" and type(list.data)=="table","Inventory continuation unavailable")
    else
        list=read(if outfit then "outfits" else "inventory")
        if type(list)~="table" then return {},nil end
    end
    assert(ownerMatches(list,user),"Unexpected list owner")
    local after=list.nextPageCursor
    if after=="" then after=nil end
    assert(after==nil or (type(after)=="string" and #after<=512 and type(list.data)=="table"),
        "Invalid inventory cursor")
    return if type(list.data)=="table" then list.data else list,after
end
local function continuation(outfit,key,seen,pending,user)
    -- Bound synchronous work even if a provider invents fresh cursors.
    assert((pending[1] or 0)<1024,"Too many inventory chunks in one read")
    pending[1]=(pending[1] or 0)+1
    assert(not seen[key] and not pending[key],"Inventory cursor did not advance")
    pending[key]=true
    return listed(outfit,key,user)
end
local function reference(value)
    if type(value)=="number" and value>0 and value<2^53 and value%1==0 then return value end
end
local function inventoryId(row,kind)
    if (row.ItemType~=nil and not matches(row.ItemType,kind))
        or (row.itemType~=nil and not matches(row.itemType,kind))
        or (row.IsOwned~=nil and row.IsOwned~=true)
        or (row.isOwned~=nil and row.isOwned~=true) then return nil end
    -- Generic IDs default to assets. A typed ID takes priority over the entry ID.
    local a,b=row.AssetId,row.assetId
    if kind==Enum.AvatarItemType.Bundle then
        if a~=nil or b~=nil then return nil end
        a,b=row.BundleId,row.bundleId
        if a==nil and b==nil and row.ItemType==nil and row.itemType==nil then return nil end
    elseif row.BundleId~=nil or row.bundleId~=nil then return nil end
    if a==nil and b==nil then a,b=row.Id,row.id end
    if a~=nil and b~=nil and a~=b then return nil end
    return if a~=nil then a else b
end
local function favorite(row)
    return if row.IsFavorite~=nil then row.IsFavorite else row.isFavorite
end
local function summary(topic,id,outfit)
    local row=if topic=="productInfo" then read(topic,"Asset",id) else read(topic,id)
    if type(row)~="table" then return end
    if outfit and type(row.outfitModel)=="table" then row=row.outfitModel end
    if topic=="productInfo" then
        if row.TargetId~=nil and row.TargetId~=id then return end
    elseif (row.Id~=nil and row.Id~=id) or (row.id~=nil and row.id~=id) then return end
    if not outfit and ((row.AssetId~=nil and row.AssetId~=id)
        or (row.assetId~=nil and row.assetId~=id)) then return end
    if outfit and ((row.OutfitId~=nil and row.OutfitId~=id)
        or (row.outfitId~=nil and row.outfitId~=id)) then return end
    local name=row.Name or row.name
    local out={Id=id,Name=if type(name)=="string" then name else nil}
    if outfit then
        out.Source=row.OutfitSource or row.outfitSource or row.Source or row.source
        out.Type=row.OutfitType or row.outfitType or row.Type or row.type
    else
        out.AssetType=row.AssetType or row.assetType
        out.AssetTypeId=row.AssetTypeId or row.assetTypeId
    end
    for key,value in out do
        if type(value)~="string" and type(value)~="number" and typeof(value)~="EnumItem" then
            out[key]=nil
        end
    end
    return out
end
local function readUserId(player)
    return player.UserId
end
local function pageOwnerId(player)
    -- Partial snapshots can expose LocalPlayer before its ID arrives.
    if not player then return nil end
    local ok,id=pcall(readUserId,player)
    return if ok then id else nil
end
local function entryPages(outfit,accept,user,initial)
    -- Explicit user animation lists have their own source. Only inventory,
    -- outfits and inventory-derived animations depend on local permission.
    local checkAccess
    if not user then
        local players=game:GetService("Players")
        local owner=players.LocalPlayer
        local id=pageOwnerId(owner)
        checkAccess=function()
            inventory()
            assert(players.LocalPlayer==owner and pageOwnerId(owner)==id,
                "Inventory player changed")
        end
    end
    local seen={}
    local function resolve(value,cache)
        local row=if type(value)=="table" then value else {}
        if not ownerMatches(row,user) then return end
        local id=reference(if type(value)=="number" then value
            elseif outfit then row.OutfitId or row.outfitId or row.Id or row.id
            else inventoryId(row,Enum.AvatarItemType.Asset))
        -- The authorized list is sufficient evidence of membership even
        -- when no name or type can be resolved for a numeric reference.
        -- An inline outfit can have a name and source without an ID.
        if not outfit and not id then return end
        if id then row.Id=row.Id or id end
        row.Name=row.Name or row.name
        if outfit then
            row.Source=row.OutfitSource or row.outfitSource or row.Source or row.source
            row.Type=row.OutfitType or row.outfitType or row.Type or row.type
        else
            row.AssetId=row.AssetId or row.assetId
            row.AssetType=row.AssetType or row.assetType
            row.AssetTypeId=row.AssetTypeId or row.assetTypeId
            row.IsFavorite=favorite(row)
        end
        local complete=if outfit then (row.Source or row.OutfitSource) and (row.Type or row.OutfitType)
            else row.AssetType or row.AssetTypeId
        if id and (not complete or not row.Name) then
            local details=cache[id]
            if details==nil then
                details=if outfit then summary("outfitDetails",id,true) or summary("outfitAvatar",id,true)
                    else summary("items",id,false) or summary("productInfo",id,false)
                cache[id]=details or false
            end
            if details then
                for key,v in details do
                    -- A catalog type name must not override an explicit type ID.
                    if not outfit and complete and (key=="AssetType" or key=="AssetTypeId") then continue end
                    if row[key]==nil then row[key]=v end
                end
            end
        end
        if next(row) and (not accept or accept(row)) then return row end
    end
    -- Look ahead by one matching record so a filtered tail doesn't
    -- create an empty final page. Keep the cursor intact on failure.
    local function fetch(cursor)
        local list,after,first
        if cursor then
            list,after,first=cursor.list,cursor.after,cursor.index
        else
            list,after=listed(outfit,nil,user,initial)
            initial=nil
            first=1
        end
        local rows=if cursor then {cursor.row} else {}
        local cache,pending={},{}
        while true do
            for i=first,#list do
                if i>first and (i-first)%256==0 then table.clear(cache) end
                local row=resolve(list[i],cache)
                if row then
                    if #rows==50 then
                        for done=first,i do list[done]=false end
                        for key in pending do if type(key)=="string" then seen[key]=true end end
                        return rows,{index=i+1,row=row,list=list,after=after}
                    end
                    table.insert(rows,row)
                end
            end
            if not after then return rows,nil end
            list,after=continuation(outfit,after,seen,pending,user)
            first=1
            table.clear(cache)
        end
    end
    local rows,cursor=fetch(nil)
    return pages(if outfit then "OutfitPages" else "InventoryPages",rows,50,fetch,cursor,checkAccess)
end

function M.GetAnimationsAsync(_,user)
    if typeof(user)=="User" then
        assert(user.DomainId==game.GameId,"User belongs to another experience")
    end
    local id=if typeof(user)=="User" then user.Id else user
    local rows=read("animations",positive(id))
    if rows~=nil then return entryPages(false,nil,id,rows) end
    if read("inventoryAccess")==true then
        local p=game:GetService("Players").LocalPlayer
        if p and p.UserId==id then
            local types={Animation=true,[24]=true}
            for _,item in Enum.AvatarAssetType:GetEnumItems() do
                if item.Name:match("Animation$") then types[item.Name],types[item.Value]=true,true end
            end
            return entryPages(false,function(row)
                local kind=row.AssetType or row.AssetTypeId
                return types[kind] or (typeof(kind)=="EnumItem" and types[kind.Name])
            end)
        end
    end
    return pages("InventoryPages",{})
end

local packageKinds={"ItemType","itemType","Type","type"}
local function appendPackage(ids,record,id)
    assert(type(record)=="table","Package not available in this session")
    assert((record.PackageId==nil or record.PackageId==id)
        and (record.packageId==nil or record.packageId==id),"Mismatched package id")
    local items=record.AssetIds or record.assetIds or record.Items or record.items or record.data or record
    assert(type(items)=="table","Invalid package contents")
    local base=#ids
    assert(base+#items<=1000000,"Package too large")
    for index,item in items do
        assert(type(index)=="number" and index%1==0 and index>=1 and index<=#items,"Invalid package list")
        if type(item)=="table" then
            for _,field in packageKinds do
                assert(item[field]==nil or item[field]=="Asset","Expected package asset")
            end
            assert(item.BundleId==nil and item.bundleId==nil,"Expected package asset")
            local a,b=item.AssetId,item.assetId
            if a==nil and b==nil then a,b=item.Id,item.id end
            assert(a==nil or b==nil or a==b,"Conflicting asset IDs")
            item=if a~=nil then a else b
        end
        ids[base+index]=positive(item)
    end
    for i=1,#items do assert(ids[base+i],"Incomplete package list") end
    return record.nextPageCursor
end

function M.GetAssetIdsForPackageAsync(_,id)
    local record=read("packages",positive(id))
    local ids,seen={},{}
    for chunk=1,1024 do
        local cursor=appendPackage(ids,record,id)
        if cursor==nil or cursor=="" then return ids end
        assert(type(cursor)=="string" and #cursor<=512 and not seen[cursor],"Invalid package cursor")
        assert(chunk<1024,"Too many package chunks")
        seen[cursor]=true
        record=read("packagePages",id,cursor)
    end
end

function M.bundleReader(getPage)
    return function(o,id,limit)
        limit=limit or 10
        local function fetch(cursor)
            return getPage(o,id,limit,cursor)
        end
        local rows,cursor=fetch(nil)
        return pages("CatalogPages",rows,tonumber(limit),fetch,cursor)
    end
end
function M.GetFavoriteAsync(_,id,kind)
    inventory()
    assert(kind==Enum.AvatarItemType.Asset or kind==Enum.AvatarItemType.Bundle,"Invalid AvatarItemType")
    local value=read("favorites",kind.Name,positive(id))
    if value~=nil then return value==true end
    local list,after=listed(false)
    local seen={}
    while true do
        for _,item in ipairs(list) do
            if type(item)=="table" and ownerMatches(item) and inventoryId(item,kind)==id then
                return favorite(item)==true
            end
        end
        if not after then break end
        list,after=continuation(false,after,seen,seen)
    end
    return false
end
function M.GetHeadShapesAsync()
    inventory()
    local shapes={}
    for _,row in read("headShapes") or {} do
        local name=if type(row)=="table" then row.Name else row
        if type(name)=="string" then table.insert(shapes,name) end
    end
    return shapes
end
function M.GetInventoryAsync(_,types)
    inventory()
    local select={}
    for _,t in ipairs(types) do
        assert(typeof(t)=="EnumItem" and t.EnumType==Enum.AvatarAssetType,"Invalid AvatarAssetType")
        select[t.Name],select[t.Value]=true,true
    end
    return entryPages(false,function(row)
        local kind=row.AssetType or row.AssetTypeId
        return not next(select) or select[kind] or (typeof(kind)=="EnumItem" and select[kind.Name])
    end)
end
function M.GetOutfitsAsync(_,source,kind)
    inventory()
    return entryPages(true,function(row)
        return (not source or source==Enum.OutfitSource.All or matches(row.OutfitSource or row.Source,source))
            and (not kind or kind==Enum.OutfitType.All or matches(row.OutfitType or row.Type,kind))
    end)
end

M.GetFavorite=M.GetFavoriteAsync
M.GetInventory=M.GetInventoryAsync
M.GetOutfits=M.GetOutfitsAsync

function M.GetCharacterAppearanceAsync(players,id)
    if typeof(id)~="User" then positive(id) end
    local info=players:GetCharacterAppearanceInfoAsync(id)
    assert(type(info.assets)=="table","Appearance assets unavailable")
    local insert=game:GetService("InsertService")
    local model=Instance.new("Model")
    local wrapper
    local ok,reason=pcall(function()
        for _,asset in ipairs(info.assets) do
            local kind=asset.assetType
            if kind=="Gear" or kind==19 or asset.assetTypeId==19
                or (type(kind)=="table" and (kind.id==19 or kind.name=="Gear")) then
                continue
            end
            -- LoadAsset clones an admitted, script-free template into a
            -- temporary Model. Transfer the clone, never the host original.
            wrapper=insert:LoadAsset(positive(asset.id))
            for _,child in wrapper:GetChildren() do
                if not child:IsA("BackpackItem") then child.Parent=model end
            end
            wrapper:Destroy()
            wrapper=nil
        end
        for _,child in model:GetDescendants() do
            if child:IsA("BackpackItem") then child:Destroy() end
        end
    end)
    if not ok then
        if wrapper then wrapper:Destroy() end
        model:Destroy()
        error(reason,2)
    end
    return model
end

function M.CreateHumanoidModelFromUserIdAsync(players,id)
    assert(typeof(players)=="Instance" and players:IsA("Players"),"Expected Players")
    if typeof(id)~="User" then positive(id) end
    local appearance=players:GetCharacterAppearanceInfoAsync(id)
    local d=players:GetHumanoidDescriptionFromUserIdAsync(id)
    local rig=if appearance.playerAvatarType=="R6" then Enum.HumanoidRigType.R6 else Enum.HumanoidRigType.R15
    local ok,model=pcall(players.CreateHumanoidModelFromDescriptionAsync,players,d,rig)
    d:Destroy()
    if not ok then error(model,2) end
    return model
end

local function contains(text,needle)
    return needle=="" or (text and string.find(string.lower(text),string.lower(needle),1,true)~=nil)
end
local function typeSet(list)
    if #list==0 then return nil end
    local set={}
    for _,kind in list do set[kind.Name],set[kind.Value]=true,true end
    return set
end
local function hasLabel(list,label)
    if type(list)~="table" then return false end
    for _,v in list do if v==label then return true end end
    return false
end
function M.search(params,rows)
    local p=params
    if p==nil or type(p)=="table" then
        p=CatalogSearchParams.new()
        if params then
            for k,v in next,params do p[k]=v end
        end
    end
    assert(typeof(p)=="CatalogSearchParams","Expected CatalogSearchParams")
    local assets,bundles=typeSet(p.AssetTypes),typeSet(p.BundleTypes)
    local category,sales=p.CategoryFilter,p.SalesTypeFilter
    local creator,creatorId,creatorName=p.CreatorType,p.CreatorId,string.lower(p.CreatorName)
    local low,high,keyword,off=p.MinPrice,p.MaxPrice,p.SearchKeyword,p.IncludeOffSale
    local function accepts(row)
        if type(row)~="table" or type(row.Id)~="number" or row.Id<=0 or row.Id%1~=0
            or type(row.Name)~="string" or not contains(row.Name,keyword) then return false end
        if assets or bundles then
            local bundle=row.ItemType=="Bundle" or row.ItemType==2 or row.BundleType~=nil or row.BundleTypeId~=nil
            if bundle then
                if not bundles or not bundles[row.BundleType or row.BundleTypeId] then return false end
            elseif not assets or not assets[row.AssetType or row.AssetTypeId] then return false end
        end
        local price=tonumber(row.Price or row.LowestPrice) or 0
        if price<low or price>high then return false end
        if not off and (row.IsOffSale or row.IsForSale==false
            or row.PriceStatus=="Off Sale" or row.PriceStatus=="OffSale"
            or hasLabel(row.ItemStatus,"OffSale") or hasLabel(row.ItemStatus,"Off Sale")) then return false end
        if creatorId~=0 and creatorId~=(row.CreatorTargetId or row.CreatorId) then return false end
        if creatorName~="" and (type(row.CreatorName)~="string" or string.lower(row.CreatorName)~=creatorName) then return false end
        if creator.Name~="All" and not matches(row.CreatorType,creator) then return false end
        local collectible=row.CollectibleItemId~=nil or hasLabel(row.ItemRestrictions,"Collectible")
        local premium=hasLabel(row.ItemRestrictions,"Premium") or row.IsPremium==true
        if category.Name~="None" and not matches(row.CategoryFilter or row.Category,category)
            and not hasLabel(row.Categories,category.Name)
            and not (category.Name=="Collectibles" and collectible or category.Name=="Premium" and premium) then return false end
        return sales.Name=="All" or matches(row.SalesTypeFilter or row.SalesType,sales)
            or sales.Name=="Collectibles" and collectible or sales.Name=="Premium" and premium
    end
    local order,period=p.SortType.Name,p.SortAggregation.Name
    local function score(row)
        if order=="PriceLowToHigh" or order=="PriceHighToLow" then return tonumber(row.Price or row.LowestPrice) or 0 end
        if order=="RecentlyCreated" then
            local stamp=row.Created or row.CreateTime
            if type(stamp)=="string" or type(stamp)=="number" then return stamp end
            return row.Id
        end
        local stats=type(row.Aggregates)=="table" and row.Aggregates[period] or row
        if type(stats)~="table" then return 0 end
        if order=="MostFavorited" then return tonumber(stats.FavoriteCount or stats.Favorites) or 0 end
        return tonumber(stats.PurchaseCount or stats.Sales) or 0
    end
    local out,rank,scores={},{},{}
    for i,row in rows do
        if accepts(row) then
            if order~="Relevance" then rank[row],scores[row]=i,score(row) end
            row.Aggregates=nil
            table.insert(out,row)
        end
    end
    if order~="Relevance" then
        table.sort(out,function(a,b)
            local x,y=scores[a],scores[b]
            if x==y then return rank[a]<rank[b] end
            if type(x)~=type(y) then return type(x)=="string" end
            if order=="PriceLowToHigh" then return x<y end
            return x>y
        end)
    end
    return pages("CatalogPages",out,p.Limit)
end
local function free(fetch,o,term,page)
    assert(type(term)=="string" and #term<=256,"Invalid search text")
    assert(type(page)=="number" and page>=0 and page%1==0,"Invalid page")
    local start,found,out=page*20+1,0,{}
    local cursor,used=nil,{}
    for attempt=1,8 do
        local rows,after,localOnly=fetch(o,term,cursor,start-1)
        if localOnly then
            out=rows
            break
        end
        for _,row in rows do
            found+=1
            if found>=start then table.insert(out,row) end
            if #out==21 then break end
        end
        if #out==21 or not after then break end
        assert(not used[after] and attempt<8,"Search page budget exceeded")
        used[after]=true
        cursor=after
    end
    return {{CurrentStartIndex=start,TotalCount=21,Results=out}}
end
local function duration(row) return row.DurationInSeconds or row.Duration or 0 end
local function metadata(fetch,o,ids)
    assert(typeof(o)=="Instance" and o:IsA("AssetService"),"Expected AssetService")
    assert(type(ids)=="table" and #ids<=30,"Expected up to 30 audio IDs")
    local batch={}
    -- Validate all IDs before sending a request. Never use a caller's URI
    -- as a network destination.
    for i=1,#ids do
        local value=rawget(ids,i)
        local id=if type(value)=="string" then tonumber(value:match("^rbxassetid://(%d+)$") or value) else value
        batch[i]=positive(id)
    end
    local rows,seen={},{}
    for _,id in batch do
        if seen[id]==nil then
            local ok,record=pcall(fetch,o,id)
            seen[id]=if ok and type(record)=="table" then record else false
        end
        local record=seen[id]
        local row={AssetId=string.format("%.0f",id)}
        if record then
            row.Title,row.Artist,row.Duration=record.Title,record.Artist,record.Duration or record.DurationInSeconds
            local kind=record.AudioType or record.AudioSubType
            if kind then
                for _,v in Enum.AudioSubType:GetEnumItems() do
                    if matches(kind,v) then row.AudioType=v;break end
                end
            end
        end
        table.insert(rows,row)
    end
    return rows
end
local function equal(value,needle)
    return needle=="" or (type(value)=="string" and string.lower(value)==string.lower(needle))
end
local function tagged(tags,needle)
    if needle=="" then return true end
    if type(tags)=="string" then return equal(tags,needle) end
    for _,v in tags or {} do if equal(v,needle) then return true end end
    return false
end
local function audioSearch(fetch,o,params)
    assert(typeof(params)=="Instance" and params:IsA("AudioSearchParams"),"Expected AudioSearchParams")
    -- Freeze search parameters for the lifetime of the pages result.
    local p={}
    for _,k in {"SearchKeyword","Title","Artist","Tag","Album","AudioSubType","MinDuration","MaxDuration","SortType","MaxPageSize"} do
        p[k]=params[k]
    end
    assert(p.MinDuration>=0 and p.MaxDuration>=p.MinDuration,"Invalid duration range")
    assert(p.MaxPageSize>=0,"Invalid page size")
    local limit=if p.MaxPageSize==0 then 50 else math.min(100,p.MaxPageSize)
    local query=p.SearchKeyword
    if query=="" then
        for _,k in {"Title","Artist","Album","Tag"} do if p[k]~="" then query=p[k];break end end
    end
    local function collect(cursor,history)
        local rows,used={},{}
        for attempt=1,4 do
            local batch,after,localOnly=fetch(o,query,cursor)
            for _,row in batch do
                local seconds=duration(row)
                local artist,name=row.Artist or "",row.Title or row.Name or ""
                local tags=if type(row.Tags)=="table" then table.concat(row.Tags," ") else row.Tags or ""
                local kind=row.AudioSubType or row.AudioType
                if seconds>=p.MinDuration and seconds<=p.MaxDuration and (not kind or matches(kind,p.AudioSubType))
                    and equal(name,p.Title) and equal(artist,p.Artist)
                    and equal(row.Album,p.Album) and tagged(row.Tags,p.Tag)
                    and (not localOnly or contains(name.." "..artist.." "..tags,p.SearchKeyword)) then
                    for k,v in row do if v=="" then row[k]=nil end end
                    table.insert(rows,row)
                end
            end
            assert(not after or (after~=cursor and not used[after] and not (history and history[after])),
                "Search cursor did not advance")
            cursor=after
            if #rows>=limit or not after then break end
            used[after]=true
        end
        local order=p.SortType.Name
        if order=="ShortestToLongest" then table.sort(rows,function(a,b) return duration(a)<duration(b) end)
        elseif order=="LongestToShortest" then table.sort(rows,function(a,b) return duration(a)>duration(b) end)
        elseif order~="Relevance" then
            local key=({RecentlyCreated="CreateTime",MostUsed="Uses",Trending="TrendScore"})[order]
            if key then table.sort(rows,function(a,b)
                if key=="CreateTime" then return (a.CreateTime or tostring(a.Created or ""))>(b.CreateTime or tostring(b.Created or "")) end
                return (a[key] or 0)>(b[key] or 0)
            end) end
        end
        return rows,cursor,used
    end
    local rows,cursor,used=collect(nil)
    return pages("AudioPages",rows,limit,collect,cursor,nil,if cursor then used else nil)
end
-- The batch POST is not reliably available to anonymous clients. Validate
-- and snapshot the full input first. Process public items in order with at
-- most one outstanding request per batch. Stop immediately on rate limits.
local function batch(fetch,o,ids,kind)
    local ready,items=fetch(o,ids,kind)
    if ready then return items end
    local seen,out={},{}
    for _,id in items do
        local row=seen[id]
        if row==nil then
            local ok,item=pcall(fetch,o,id,kind,true)
            if not ok and not string.find(tostring(item),"HTTP 404 (Not Found)",1,true) then
                error(item,2)
            end
            row=ok and item or false
            seen[id]=row
        end
        if row then table.insert(out,copy(row)) end
    end
    return out
end
function M.reader(name,fetch)
    if name=="GetAlliesAsync" or name=="GetEnemiesAsync" then
        return function(o,id)
            local pageSource
            local function get(start)
                local items,cursor,source=fetch(o,id,start,pageSource)
                pageSource=source
                return items,cursor
            end
            local groups,cursor=get(0)
            return pages("StandardPages",groups,50,get,cursor)
        end
    end
    if name=="GetBatchItemDetailsAsync" then
        return function(o,ids,kind) return batch(fetch,o,ids,kind) end
    end
    if name=="GetBundlesByAssetIdAsync" then return M.bundleReader(fetch) end
    local method=if name=="SearchAudioAsync" then audioSearch elseif name=="GetAudioMetadataAsync" then metadata else free
    return function(o,...) return method(fetch,o,...) end
end
M.GetAssetIdsForPackage=M.GetAssetIdsForPackageAsync
M.GetAnimations=M.GetAnimationsAsync
M.CreateHumanoidModelFromUserId=M.CreateHumanoidModelFromUserIdAsync
return M
