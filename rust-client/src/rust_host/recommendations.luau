-- Only consume rankings supplied for this session. Never infer a private
-- feed from a catalog, or expose the host's raw result dictionaries.
local _,_,_,_,_,read,emit,pageObject=...
local M={}
local configs={MaximizeTimespent=true,MaximizeReactions=true,MaximizePlays=true,
    MaximizeEngagement=true,PlayerSpecific=true,RecentlyAdded=true,MaximizeJoins=true,PlayerOwnedItems=true}
local function text(s)
    assert(type(s)=="string" and #s>0 and #s<=512,"Invalid recommendation identifier")
    return s
end
local function positive(n)
    assert(type(n)=="number" and n>0 and n<2^53 and n%1==0,"Invalid recommendation id")
    return n
end
local function pause()
    if task and coroutine.isyieldable() then task.wait() end
end
local function item(row,owner,config,author)
    local result={ItemId=text(row.ItemId),ReferenceId=text(row.ReferenceId),TracingId=text(row.TracingId)}
    if row.Creator then
        local c=row.Creator
        local kind=c.CreatorType
        if type(kind)=="string" then kind=Enum.CreatorType[kind] end
        assert(kind==Enum.CreatorType.User or kind==Enum.CreatorType.Group,"Invalid creator")
        result.Creator={CreatorId=positive(c.CreatorId),CreatorType=kind}
    end
    if config=="PlayerOwnedItems" or config=="PlayerSpecific" then
        assert(result.Creator and result.Creator.CreatorType==Enum.CreatorType.User
            and result.Creator.CreatorId==(author or owner),"Creator mismatch")
    end
    if row.Visibility~=nil then
        local visibility=row.Visibility
        if type(visibility)=="string" then visibility=Enum.RecommendationItemVisibility[visibility] end
        assert(visibility==Enum.RecommendationItemVisibility.Public or
            (config=="PlayerOwnedItems" and visibility==Enum.RecommendationItemVisibility.Private),
            "Unexpected item visibility")
        result.Visibility=visibility
    end
    if row.CustomTags then
        result.CustomTags={}
        for i,tag in ipairs(row.CustomTags) do result.CustomTags[i]=text(tag) end
    end
    if row.Attributes then
        result.Attributes={}
        for i,attr in ipairs(row.Attributes) do
            local out={}
            if attr.AssetId~=nil then out.AssetId=positive(attr.AssetId) end
            for _,k in {"Text","Description"} do
                if type(attr[k])=="string" then out[k]=attr[k] end
            end
            for _,k in {"SeekStartTime","SeekEndTime","TrimStartTime","TrimEndTime"} do
                if type(attr[k])=="number" then out[k]=attr[k] end
            end
            result.Attributes[i]=out
        end
    end
    return result
end
function M.GenerateItemListAsync(_,request)
    local config,location,limit=request.ConfigName,text(request.LocationId),request.PageSize or 10
    assert(configs[config] and string.lower(location)~="other","Invalid recommendation configuration")
    assert(positive(limit)<=100,"Invalid page size")
    local owner=positive(game:GetService("Players").LocalPlayer.UserId)
    local universe=positive(game.GameId)
    local contexts=request.CustomContexts or {}
    local author=if config=="PlayerSpecific" then positive(tonumber(contexts.UserId)) else nil
    if not author and contexts.UserId~=nil then assert(tonumber(contexts.UserId)==owner,"Invalid user scope") end
    local tags=request.BoostCustomTags or {}
    assert(type(tags)=="table" and #tags<=1,"Expected at most one boost tag")
    local tag=if #tags==1 then text(tags[1]) else nil
    -- Config names and decimal IDs contain no colons. The tag occupies
    -- the remaining suffix so embedded separators cannot alias a creator.
    local key=config
    if author or tag then
        key=config..":"..(author and string.format("%.0f",author) or "")..":"..(tag or "")
        assert(#key<=512,"Recommendation query too long")
    end
    local ownerKey=string.format("%.0f",owner)
    local function scope()
        assert(game.GameId==universe and game.Players.LocalPlayer.UserId==owner,"Recommendation session changed")
    end
    local function fetch(cursor)
        scope()
        local row=read(if cursor then "recommendationPages" else "recommendations",ownerKey,cursor or key)
        if row==nil and not cursor and key~=config then
            row=read("recommendations",ownerKey,config)
        end
        assert(type(row)=="table" and row.UserId==owner and row.UniverseId==universe
            and (row.ConfigName==config or (not cursor and row.ConfigName==nil))
            and row.BoostCustomTag==tag and row.TargetUserId==author
            and type(row.data)=="table","Recommendation data unavailable")
        local nextKey=row.nextPageCursor
        if nextKey=="" then nextKey=nil end
        if nextKey~=nil then assert(text(nextKey)~=cursor,"Repeated recommendation cursor") end
        local items={}
        for i,raw in ipairs(row.data) do items[i]=item(raw,owner,config,author) end
        return items,nextKey
    end
    pause()
    local rows,cursor=fetch(nil)
    local index,result,current=1
    local seen,count={},0
    local page={Name="RecommendationPages",ClassName="RecommendationPages"}
    -- Stage a complete logical page. Neither the current page nor the
    -- cursor history changes if a later host chunk is bad or unavailable.
    local function advance()
        local chunk,at,nextKey=rows,index,cursor
        local pending,list={},{}
        while #list<limit do
            if at<=#chunk then
                table.insert(list,chunk[at])
                at+=1
            elseif nextKey then
                assert(count+#pending<1024 and #pending<128,"Recommendation cursor limit reached")
                table.insert(pending,nextKey)
                chunk,nextKey=fetch(nextKey)
                assert(not nextKey or (not seen[nextKey] and not table.find(pending,nextKey)),
                    "Repeated recommendation cursor")
                at=1
            else break end
        end
        for _,token in pending do seen[token]=true end
        count+=#pending
        current,rows,index,cursor=list,chunk,at,nextKey
        page.IsFinished=index>#rows and not cursor
    end
    function page.IsA(self,name)
        assert(self==result)
        return name=="RecommendationPages" or name=="Pages" or name=="Instance" or name=="Object"
    end
    function page.GetCurrentPage(self)
        assert(self==result)
        scope()
        local list={}
        for i,row in ipairs(current) do
            list[i]=item(row,owner,config,author)
        end
        return list
    end
    function page.AdvanceToNextPageAsync(self)
        assert(self==result)
        scope()
        if page.IsFinished then return end
        local before=current
        pause()
        scope()
        if before==current then advance() end
    end
    advance()
    result=pageObject(page)
    return result
end
local function event(kind,action,id,trace,details)
    details=details or {}
    local row={kind=kind,ItemId=text(id),TracingId=text(trace),Type=action.Name,Weight=details.Weight or 1}
    assert(type(row.Weight)=="number" and math.abs(row.Weight)<math.huge,"Invalid weight")
    if kind=="RecommendationAction" then
        if details.DestinationPlaceId then row.DestinationPlaceId=positive(details.DestinationPlaceId) end
        if details.CommentText then row.CommentText=text(details.CommentText) end
        if details.ReactionType then row.ReactionType=text(details.ReactionType) end
    else
        if details.Duration~=nil then
            assert(type(details.Duration)=="number" and details.Duration>=0 and details.Duration<math.huge)
            row.Duration=details.Duration
        end
        if details.ItemPosition then row.ItemPosition=positive(details.ItemPosition) end
        if details.DepartureIntent then
            assert(details.DepartureIntent.EnumType==Enum.RecommendationDepartureIntent)
            row.DepartureIntent=details.DepartureIntent.Name
        end
    end
    emit("analytics",row)
end
function M.LogActionEvent(_,action,id,trace,details)
    event("RecommendationAction",action,id,trace,details)
end
function M.LogImpressionEvent(_,action,id,trace,details)
    event("RecommendationImpression",action,id,trace,details)
end
function M.LogPreferenceEvent(_,action,target,id,trace,itemId)
    -- Preferences outside a recommendation feed have no card identifiers.
    if trace~=nil and trace~="" then text(trace) end
    if itemId~=nil and itemId~="" then text(itemId) end
    emit("analytics",{kind="RecommendationPreference",Type=action.Name,TargetType=target.Name,
        TargetId=text(id),TracingId=trace,ItemId=itemId})
end
function M.RemoveItemAsync(_,id)
    text(id)
    pause()
    error("Recommendation removal requires a connected write provider")
end
return M
