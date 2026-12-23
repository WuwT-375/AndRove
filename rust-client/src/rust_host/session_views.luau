local _,_,_,state,_,read,_,_,_,_,_,serverFriends=...
local M={}
local function uid(id)
    if typeof(id)=="User" then
        assert(id.DomainId==game.GameId,"User belongs to another experience")
        id=id.Id
    end
    assert(type(id)=="number" and id%1==0 and math.abs(id)<2^53,"Expected a user id")
    return id
end
local function member(user)
    return game:GetService("Players"):GetPlayerByUserId(uid(user))
end
local function player(p)
    assert(typeof(p)=="Instance" and p:IsA("Player"),"Expected a Player")
    return p.UserId
end
local function localPlayer(p)
    assert(p==game:GetService("Players").LocalPlayer,"Expected the local player")
    return player(p)
end
local function inServer(p,seen,limit)
    return serverFriends(p,game:GetService("Players"),seen,limit)
end
function M.GetFriendsInServerAsync(p)
    return inServer(p)
end
local function online(p,limit,here)
    assert(limit>=0 and limit<=200,"maxFriends must be between 0 and 200")
    local list,seen={},{}
    local function add(row)
        if #list>=limit or seen[row.VisitorId] then return end
        seen[row.VisitorId]=true
        table.insert(list,row)
    end
    if limit==0 then return list end
    local extra=read(if here then "friendsInUniverse" else "friendsOnline",p.UserId,limit)
    for _,row in extra do add(row) end
    if #list>=limit then return list end
    for _,v in inServer(p,seen,limit-#list) do
        local ok,display=pcall(function() return v.DisplayName end)
        add({VisitorId=v.UserId,UserName=v.Name,DisplayName=if ok then display else v.Name,IsOnline=true,PlaceId=game.PlaceId,LocationType=4})
        if #list>=limit then break end
    end
    return list
end
function M.GetFriendsInUniverseAsync(p) return online(p,200,true) end
function M.GetFriendsOnlineAsync(p,max) return online(p,max or 200,false) end
M.GetFriendsOnline=M.GetFriendsOnlineAsync
function M.GetFriendsWhoPlayedAsync(p)
    local history=read("friendsWhoPlayed",p.UserId)
    if history then return history end
    local players={}
    for _,v in M.GetFriendsInUniverseAsync(p) do table.insert(players,v.VisitorId) end
    return players
end
function M.GetJoinData(p)
    local topic=if p==game:GetService("Players").LocalPlayer then "localJoinData" else "joinData"
    return read(topic,p.UserId) or {}
end
function M.AddReplicationFocus(p,part)
    -- The client does not change the server's focus set.
    assert(typeof(part)=="Instance" and part:IsA("BasePart"),"Expected BasePart")
end
M.RemoveReplicationFocus=M.AddReplicationFocus
function M.GetCountryRegionForPlayerAsync(_,p)
    local code=read("region",player(p))
    assert(type(code)=="string" and code:match("^%a%a$"),"Country or region unavailable for this player")
    return string.upper(code)
end
function M.GetProfileConfigurationFromUserIdAsync(_,user)
    local profile=read("profile",uid(user))
    assert(profile,"Profile configuration unavailable")
    return profile
end
function M.GetLogHistoryAsync(o,user)
    local p=member(user)
    assert(p and p==game:GetService("Players").LocalPlayer and read("teamTest")==true,"Log history requires a local Team Test session")
    return o:GetLogHistory()
end
function M.GetDeviceCameraCFrame(_,p)
    p=p or game:GetService("Players").LocalPlayer
    local cf=p and read("deviceCamera",player(p))
    return if typeof(cf)=="CFrame" then cf else CFrame.identity
end
function M.GetCurrentPlayers(o)
    local list={}
    for _,i in o:GetChildren() do
        if i:IsA("ObjectValue") and i.Name=="CurrentPlayer" and i.Value and i.Value:IsA("Player") then table.insert(list,i.Value) end
    end
    return list
end

function M.CanUserChatAsync(_,id)
    assert(member(id),"Player not in this server")
    return read("canChat",uid(id))==true
end
function M.CanUsersChatAsync(o,a,b)
    local aok,bok=M.CanUserChatAsync(o,a),M.CanUserChatAsync(o,b)
    return aok and bok and read("chatPair",uid(a),uid(b))==true
end
function M.CanUsersDirectChatAsync(o,from,ids)
    assert(#ids<=200,"Too many recipients")
    local ok=M.CanUserChatAsync(o,from)
    local result={}
    for _,id in ids do
        if ok and member(id) and M.CanUsersChatAsync(o,from,id) and read("directChat",uid(from),uid(id))==true then
            table.insert(result,id)
        end
    end
    return result
end
function M.GetPlayersByPartyId(_,id)
    assert(type(id)=="string" and #id<=512,"Invalid party ID")
    local list={}
    if id~="" then
        for _,p in game:GetService("Players"):GetPlayers() do
            if p.PartyId==id then table.insert(list,p) end
        end
    end
    return list
end
function M.GetPartyAsync(o,id)
    assert(type(id)=="string" and #id<=512,"Invalid party ID")
    if id=="" then return {} end
    local roster=read("party",id)
    if roster then return roster end
    roster={}
    local connected=M.GetPlayersByPartyId(o,id)
    if #connected==0 then return roster end
    local _,place=pcall(function() return game.PlaceId end)
    local hasJob,job=pcall(function() return game.JobId end)
    local hasPrivate,private=pcall(function() return game.PrivateServerId end)
    for _,p in connected do
        local row={UserId=p.UserId}
        if type(place)=="number" and place>0 then row.PlaceId=place end
        if hasJob and type(job)=="string" then row.JobId=job end
        if hasPrivate and type(private)=="string" then row.PrivateServerId=private end
        table.insert(roster,row)
    end
    return roster
end
-- Hosts may supply Unix seconds, ISO strings, or already decomposed UTC
-- values. Expose just the public event fields; compare absolute milliseconds.
local function instant(value)
    if type(value)=="number" then return DateTime.fromUnixTimestampMillis(math.floor(value*1000)) end
    if type(value)=="string" then return DateTime.fromIsoDate(value) end
    if typeof(value)=="DateTime" then return value end
    if type(value)=="table" then
        local time=DateTime.fromUniversalTime(value.Year,value.Month,value.Day,value.Hour or 0,
            value.Minute or 0,value.Second or 0,value.Millisecond or 0)
        local parts=time:ToUniversalTime()
        for _,key in {"Year","Month","Day"} do
            if parts[key]~=value[key] then return end
        end
        for _,key in {"Hour","Minute","Second","Millisecond"} do
            if parts[key]~=(value[key] or 0) then return end
        end
        return time
    end
end
local function asEnum(kind,x)
    if x==nil then return nil end
    for _,item in kind:GetEnumItems() do
        if x==item or x==item.Name or x==item.Value then return item end
    end
end
local function eventId(row)
    if type(row)=="string" then
        if #row>0 and #row<=512 then return row end
        return
    end
    if type(row)~="table" then return end
    local id=row.Id or row.EventId
    if type(id)~="string" or #id==0 or #id>512 then return end
    if row.Id~=nil and row.Id~=id or row.EventId~=nil and row.EventId~=id then return end
    if row.UniverseId~=nil and tonumber(row.UniverseId)~=game.GameId then return end
    if row.GameId~=nil and tonumber(row.GameId)~=game.GameId then return end
    return id
end
local function event(row,now,id)
    if type(row)~="table" or eventId(row)~=id then return end
    local start,finish=instant(row.StartTime),instant(row.EndTime)
    if not start or not finish or finish.UnixTimestampMillis<=start.UnixTimestampMillis then return end
    local title=row.Title or row.Name
    if type(title)~="string" then return end
    local status=asEnum(Enum.ExperienceEventStatus,row.Status or "Active") or Enum.ExperienceEventStatus.Unknown
    local result={
        Id=id,Status=status,StartTime=start:ToUniversalTime(),EndTime=finish:ToUniversalTime(),
        HasStarted=start.UnixTimestampMillis<=now,HasEnded=finish.UnixTimestampMillis<=now,
        UserRsvpStatus=asEnum(Enum.RsvpStatus,read("rsvp",id) or row.UserRsvpStatus),
        ThumbnailIds={},
    }
    for _,field in {"Title","Subtitle","Description"} do
        local raw=if field=="Title" then title else row[field] or ""
        local display=row["Display"..field] or raw
        if type(raw)~="string" or type(display)~="string" then return end
        result[field],result["Display"..field]=raw,display
    end
    for i,v in ipairs(row.ThumbnailIds or {}) do
        if type(v)~="number" or v%1~=0 or v<=0 then return end
        result.ThumbnailIds[i]=v
    end
    return result,start.UnixTimestampMillis
end
local function upcoming()
    local rows=read("upcomingEvents")
    return if type(rows)=="table" then rows else {}
end
local function reference(row)
    if type(row)=="string" then return true end
    for key in row do
        if key~="Id" and key~="EventId" and key~="UniverseId" and key~="GameId" then return false end
    end
    return true
end
function M.GetUpcomingExperienceEventsAsync()
    local out,times,seen,resolved={},{},{},{}
    local now=DateTime.now().UnixTimestampMillis
    for _,row in upcoming() do
        local id=eventId(row)
        if not id or seen[id] then continue end
        if reference(row) then
            if resolved[id] then continue end
            resolved[id]=true
            row=read("experienceEvent",id)
        end
        local ok,entry,at=pcall(event,row,now,id)
        if ok and entry and entry.Status==Enum.ExperienceEventStatus.Active and not entry.HasEnded then
            times[entry],seen[id]=at,true
            table.insert(out,entry)
        end
    end
    table.sort(out,function(a,b)
        if times[a]==times[b] then return a.Id<b.Id end
        return times[a]<times[b]
    end)
    return out
end
function M.GetExperienceEventAsync(_,id)
    if id=="" or #id>512 then return nil end
    local row=read("experienceEvent",id)
    local now=DateTime.now().UnixTimestampMillis
    if row~=nil then
        local ok,entry=pcall(event,row,now,id)
        if ok then return entry end
    else
        for _,v in upcoming() do
            if type(v)=="table" and eventId(v)==id and not reference(v) then
                local ok,entry=pcall(event,v,now,id)
                if ok and entry then return entry end
            end
        end
    end
    return nil
end
function M.GetEventRsvpStatusAsync(o,id)
    local entry=M.GetExperienceEventAsync(o,id)
    assert(entry and entry.Status==Enum.ExperienceEventStatus.Active,"Cannot RSVP to this event")
    assert(not entry.HasStarted,"The event has already started")
    return entry.UserRsvpStatus or Enum.RsvpStatus.None
end
function M.CanSendCallInviteAsync(_,p) return read("callInvites",localPlayer(p))==true end
function M.ShowSelfView(o,position)
    local s=state(o)
    s.visible=true
    if position and position~=Enum.SelfViewPosition.LastPosition then s.position=position end
end
function M.HideSelfView(o) state(o).visible=false end
function M.GetTextSizeOffsetAsync(_,size,font)
    assert(typeof(font)=="Font" and size>0,"Expected a positive font size and Font")
    local factor=({1,1.15,1.3,1.5})[game:GetService("GuiService").PreferredTextSize.Value] or 1
    return math.round(size*factor)-size
end

-- Only categories actually measured by this process are included.
function M.GetMemoryCategoryNames() return {"LuaHeap","ProcessOther"} end
function M.GetMemoryUsageMbAllCategories() return read("runtime.memory") end
function M.GetMemoryUsageMbAllCategoriesFiltered(o,dm,vm)
    if dm>0 or vm>0 then return {0,0} end
    return M.GetMemoryUsageMbAllCategories(o)
end
function M.GetMemoryUsageMbFiltered(o,dm,vm)
    local values=M.GetMemoryUsageMbAllCategoriesFiltered(o,dm,vm)
    return values[1]+values[2]
end
function M.SetHarmonyMemoryTarget(o,mb)
    assert(mb>0,"Expected a positive budget")
    state(o).target=mb
end
function M.ResetHarmonyMemoryTarget(o) state(o).target=nil end
function M.GetHarmonyQualityLevel(o)
    local target=state(o).target
    if not target then return 0 end
    return math.clamp(math.floor(target*10/math.max(1,M.GetMemoryUsageMbFiltered(o,0,0))),1,10)
end
return M
