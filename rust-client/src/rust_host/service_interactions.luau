-- Headless service interactions. Only the local host can present UI. Never
-- treat recording a request as consent, an ad view, or a successful purchase.
local fire,_,_,state,_,read,emit,_,_,_,_,requestRating,fetchProduct,fetchStatus=...
local M={}
local function requireClass(o,c)
    assert(typeof(o)=="Instance" and o:IsA(c),"Expected "..c)
    return o
end
local function me(p)
    requireClass(p,"Player")
    assert(p==game:GetService("Players").LocalPlayer,"Expected local player")
    return p.UserId
end
local function positive(n)
    assert(type(n)=="number" and n>0 and n%1==0 and n<2^53,"Expected a positive integer")
    return n
end
local function text(s)
    assert(type(s)=="string" and #s>0 and #s<=256,"Invalid name")
    return s
end
local function prompt(action,id)
    emit("ui",{action=action,id=id,status="dismissed"})
end
local function note(t,info)
    local s=state(t)
    local now=os.clock()
    local list=s.notifications or {}
    local count=0
    for k,expiration in list do
        if expiration<=now then list[k]=nil else count+=1 end
    end
    assert(count<64,"Too many active notifications")
    s.serial=(s.serial or 0)+1
    local id="notification-"..s.serial
    local duration=info.Duration or 5
    game:GetService("StarterGui"):SetCore("SendNotification",info)
    assert(emit("ui",{action="notification",id=id,title=info.Title,text=info.Text,duration=duration}),"Notification queue is full")
    list[id]=now+duration
    s.notifications=list
    return id
end
function M.SendNotification(o,info) return note(o,info) end
function M.DismissNotification(o,id)
    local list=state(o).notifications
    if not list or not list[id] then return false end
    local live=list[id]>os.clock()
    list[id]=nil
    if live then emit("ui",{action="dismiss",id=id}) end
    return live
end
function M.InspectPlayerFromUserId(o,user)
    if typeof(user)=="User" then
        assert(user.DomainId==game.GameId,"User belongs to another experience")
        user=user.Id
    end
    if not o:GetInspectMenuEnabled() then return end
    state(o).inspect=positive(user)
    emit("ui",{action="inspect",user=user})
end
function M.InspectPlayerFromHumanoidDescription(o,description,name)
    requireClass(description,"HumanoidDescription")
    if not o:GetInspectMenuEnabled() then return end
    state(o).inspect=description
    emit("ui",{action="inspectAvatar",name=text(name)})
end
function M.CloseInspectMenu(o)
    if state(o).inspect then
        state(o).inspect=nil
        emit("ui",{action="closeInspect"})
    end
end
function M.CanPromptOptInAsync() return read("canPromptOptIn")==true end
function M.PromptOptIn(o)
    prompt("optIn")
    fire(o,"OptInPromptClosed")
end
function M.PromptPhoneBook(o,p,tag)
    me(p)
    prompt("phoneBook")
    fire(o,"PhoneBookPromptClosed",p)
end
function M.PromptFeedbackSubmissionAsync() prompt("feedback") end
function M.PromptRateExperienceAsync()
    if not coroutine.isyieldable() then return Enum.ExperienceRatingResult.NotAllowed end
    local poll=requestRating()
    if not poll then return Enum.ExperienceRatingResult.NotAllowed end
    repeat
        task.wait()
        local result=poll()
        if result then return Enum.ExperienceRatingResult[result] end
    until false
end
function M.PromptLinkSharingAsync(o,p,opts)
    me(p)
    prompt("shareLink")
    fire(o,"ShareSheetClosed",p)
    return false,"Sharing is unavailable without user approval"
end
function M.PromptRsvpToEventAsync(o,id)
    local status=o:GetEventRsvpStatusAsync(id)
    prompt("rsvp",text(id))
    return status
end
function M.PromptExperienceDetailsAsync(_,p,id)
    me(p)
    prompt("experience",positive(id))
    return Enum.PromptExperienceDetailsResult.PromptClosed
end
function M.PromptJoinAsync(_,id)
    prompt("joinGroup",positive(id))
    local membership=read("myGroups",id)
    return if membership then Enum.GroupMembershipStatus.AlreadyMember else Enum.GroupMembershipStatus.None
end
function M.PromptAgeCheck(p)
    me(p)
    prompt("ageCheck")
end
for _,name in {"PromptAllowInventoryReadAccess","PromptCreateOutfit","PromptDeleteOutfit","PromptRenameOutfit","PromptSaveAvatar","PromptSetFavorite","PromptUpdateOutfit"} do
    M[name]=function(o,a,b)
        if name=="PromptSaveAvatar" or name=="PromptCreateOutfit" then requireClass(a,"HumanoidDescription")
        elseif name=="PromptUpdateOutfit" then positive(a); requireClass(b,"HumanoidDescription")
        elseif name~="PromptAllowInventoryReadAccess" then positive(a) end
        prompt(name)
        local denied=Enum.AvatarPromptResult.PermissionDenied
        if name=="PromptSaveAvatar" or name=="PromptCreateOutfit" then fire(o,name.."Completed",denied,nil)
        else fire(o,name.."Completed",denied) end
    end
end
function M.OpenShop(_,p) me(p); prompt("shop") end
function M.PromptCancelSubscription(_,p,sub) me(p); prompt("cancelSubscription",text(sub)) end
function M.PromptRobloxSubscriptionPurchase(o,p)
    me(p)
    prompt("subscription")
    fire(o,"PromptRobloxSubscriptionPurchaseFinished",p,false)
end
function M.PromptVIPServerPurchase(_,p) me(p);prompt("vipServer") end
function M.PromptBulkPurchase(o,p,items,opts)
    me(p)
    assert(#items>0 and #items<=20,"Bulk purchase must contain 1 to 20 items")
    for i=1,#items do
        local line=rawget(items,i)
        assert(type(line)=="table" and line.Id and line.Type,"Invalid line item")
    end
    prompt("bulkPurchase")
    fire(o,"PromptBulkPurchaseFinished",p,Enum.MarketplaceBulkPurchasePromptStatus.Aborted,{Items={},RobuxSpent=0})
end

function M.CanUsersTransferRobuxAsync(_,p,receiver)
    if typeof(receiver)=="User" then
        assert(receiver.DomainId==game.GameId,"User belongs to another experience")
        receiver=receiver.Id
    end
    local user=requireClass(p,"Player").UserId
    local status=read("transferEligibility",user,positive(receiver))
    return Enum.RobuxTransferEligibility[status or "Unknown"]
end
local function subscriptionRecord(row,user,id)
    assert(type(row)=="table","Subscription record unavailable")
    assert((row.UserId==nil or row.UserId==user) and (row.userId==nil or row.userId==user)
        and (row.SubscriptionId==nil or row.SubscriptionId==id)
        and (row.subscriptionId==nil or row.subscriptionId==id),"Unexpected subscription record")
    return row
end
-- The session's record, else what Roblox tells the real client
-- (apis.roblox.com/v1/subscriptions/{id}/product-info, camelCase fields).
local function fromWire(row)
    if type(row)~="table" then return row end
    local out={}
    for k,v in row do
        if type(k)=="string" then
            local pascal=k:sub(1,1):upper()..k:sub(2)
            if out[pascal]==nil then out[pascal]=v end
        end
    end
    return out
end
function M.GetSubscriptionProductInfoAsync(o,id)
    local record=read("subscriptionProduct",text(id))
    if record==nil and fetchProduct then record=fromWire(fetchProduct(o,id)) end
    local row=subscriptionRecord(record,nil,id)
    local out={}
    for _,key in {"Name","Description","DisplayPrice","DisplaySubscriptionPeriod","SubscriptionProviderName"} do
        if type(row[key])=="string" then out[key]=row[key] end
    end
    for _,key in {"IconImageAssetId","PriceTier","PriceInRobux"} do
        if type(row[key])=="number" and row[key]>=0 and row[key]<2^53 then out[key]=row[key] end
    end
    if type(row.IsForSale)=="boolean" then out.IsForSale=row.IsForSale end
    local period=row.SubscriptionPeriod
    if period~=nil then
        for _,item in Enum.SubscriptionPeriod:GetEnumItems() do
            if period==item.Name or period==item.Value or period==item then out.SubscriptionPeriod=item; break end
        end
        assert(out.SubscriptionPeriod,"Invalid subscription period")
    end
    assert(next(out),"No subscription product information available")
    return out
end
function M.GetRobloxSubscriptionDetailsAsync(_,p)
    local user=requireClass(p,"Player").UserId
    local topic=if p==game:GetService("Players").LocalPlayer then "localRobloxSubscription" else "robloxSubscription"
    local row=subscriptionRecord(read(topic,user),user,nil)
    assert(type(row.IsSubscribed)=="boolean","Subscription details unavailable")
    local out={IsSubscribed=row.IsSubscribed,IsOriginExperience=row.IsOriginExperience==true}
    if out.IsOriginExperience and row.StartTime~=nil then
        local start=row.StartTime
        if type(start)=="number" then start=DateTime.fromUnixTimestampMillis(math.floor(start*1000))
        elseif type(start)=="string" then start=DateTime.fromIsoDate(start) end
        assert(typeof(start)=="DateTime","Invalid subscription start time")
        out.StartTime=start
    end
    return out
end
function M.GetUserSubscriptionStatusAsync(o,p,id)
    local user=requireClass(p,"Player").UserId
    local record=read("subscription",user,text(id))
    if record==nil and fetchStatus and p==game:GetService("Players").LocalPlayer then
        record=fromWire(fetchStatus(o,id))
    end
    local data=subscriptionRecord(record,user,id)
    assert(type(data.IsSubscribed)=="boolean" and type(data.IsRenewing)=="boolean",
        "Subscription status unavailable")
    return {IsSubscribed=data.IsSubscribed,IsRenewing=data.IsRenewing}
end
function M.RankProductsAsync(_,identifiers)
    assert(#identifiers<=256,"Too many products")
    local list={}
    for i=1,#identifiers do
        local item=rawget(identifiers,i)
        assert(type(item)=="table","Expected a product identifier")
        local id=positive(tonumber(item.Id or item.ProductId))
        local score=read("productScore",id) or 0
        table.insert(list,{input=i,score=score,item=table.clone(item)})
    end
    table.sort(list,function(a,b)
        if a.score~=b.score then return a.score>b.score end
        return a.input<b.input
    end)
    for i,row in list do list[i]=row.item end
    return list
end
function M.RecommendTopProductsAsync(o,types)
    local all={}
    for _,ty in types do
        assert(typeof(ty)=="EnumItem" and ty.EnumType==Enum.InfoType,"Expected InfoType")
        for _,entry in read("topProducts",ty.Name) or {} do table.insert(all,entry) end
    end
    return M.RankProductsAsync(o,all)
end

function M.GetAdAvailabilityNowAsync(_,format)
    return {AdAvailabilityResult=Enum.AdAvailabilityResult.DeviceIneligible}
end
function M.GetCampaignEligibilityAsync(_,id,p)
    local user=me(p or game:GetService("Players").LocalPlayer)
    local data=read("campaign",text(id),user)
    return data or {IsEligible=false}
end
function M.RegisterAdOpportunityAsync(_,obj,id)
    requireClass(obj,"Instance")
    state(obj).opportunity=if id==nil then true else positive(id)
end
function M.UnregisterAdOpportunity(_,obj)
    requireClass(obj,"Instance")
    state(obj).opportunity=nil
end
function M.RegisterDisclosureButton(_,btn,id)
    requireClass(btn,"GuiButton")
    state(btn).disclosure=text(id)
end
function M.RegisterImpressionSource(_,obj,id)
    requireClass(obj,"Instance")
    state(obj).impression=text(id)
end

function M.GetDurationLoggerTimestamp() return math.floor(os.clock()*1000) end
local layouts={
    LogCustomEvent={"eventName","value","fields"},
    LogEconomyEvent={"flow","currency","amount","balance","transaction","sku","fields"},
    LogFunnelStepEvent={"funnel","session","step","stepName","fields"},
    LogOnboardingFunnelStepEvent={"step","stepName","fields"},
    LogProgressionStartEvent={"path","level","levelName","fields"},
    LogProgressionCompleteEvent={"path","level","levelName","fields"},
    LogProgressionFailEvent={"path","level","levelName","fields"},
    LogProgressionEvent={"path","status","level","levelName","fields"},
    LogJourneyEvent={"journey","node","session","fields"},
}
for name,keys in layouts do
    M[name]=function(_,p,...)
        local event={method=name,user=requireClass(p,"Player").UserId,time=M.GetDurationLoggerTimestamp()}
        local args=table.pack(...)
        for i,key in keys do
            local v=args[i]
            if key=="value" or key=="step" then v=v or 1 end
            if key=="fields" then
                local n=0
                local fields={}
                for k,x in next,v or {} do
                    n+=1
                    assert(n<=16 and type(k)=="string" and #k<=128 and type(x)=="string" and #x<=256,"Invalid custom field")
                    fields[k]=x
                end
                v=fields
            elseif typeof(v)=="EnumItem" then v=v.Name
            elseif type(v)=="number" then
                assert(math.abs(v)<math.huge,"Non-finite value")
                if key=="step" or key=="level" then positive(v) end
                if key=="amount" then assert(v>=0,"Negative amount") end
            elseif type(v)=="string" then assert(#v<=512,"Field too long") end
            event[key]=v
        end
        emit("analytics",event)
    end
end
M.PromptLinkSharing=M.PromptLinkSharingAsync
return M
