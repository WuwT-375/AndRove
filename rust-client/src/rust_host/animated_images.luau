-- The host supplies frame metadata. Runtime edits never modify that source.
local fire,_,_,state,_,read,_,_,_,_,_,signal=...
local M={}
local function asset(content)
    assert(typeof(content)=="Content" and content.Uri,"Expected animated image content")
    local uri=content.Uri
    local digits=uri:match("^rbxassetid://(%d+)$") or uri:match("^https://www%.roblox%.com/asset/%?id=(%d+)$")
    local n=tonumber(digits)
    assert(n and n>0 and n<2^53,"Invalid animated image asset")
    return string.format("%.0f",n)
end
local function label(s)
    assert(type(s)=="string" and #s>0 and #s<=256,"Invalid clip or frame name")
    return s
end
local function sequence(rows)
    assert(type(rows)=="table","Expected frame array")
    local n=rawlen(rows)
    assert(n>0 and n<=4096,"Invalid frame count")
    for i in next,rows do
        assert(type(i)=="number" and i%1==0 and i>=1 and i<=n,"Invalid frame array")
    end
    local copy,ends={},{}
    local time=0
    for i=1,n do
        local row=rawget(rows,i)
        assert(type(row)=="table","Expected frame definition")
        local name,d=label(rawget(row,"FrameName")),rawget(row,"Duration")
        assert(type(d)=="number" and d>0 and time+d>time and time+d<math.huge,"Invalid frame duration")
        time+=d
        ends[i]=time
        copy[i]={FrameName=name,Duration=d}
    end
    return {rows=copy,ends=ends}
end
local function names(image)
    local result={}
    for name in image.clips do table.insert(result,name) end
    table.sort(result)
    return result
end
local function put(image,name,clip)
    for _,row in clip.rows do assert(image.frames[row.FrameName],"Unknown image frame") end
    local old=image.clips[name]
    local count=image.count+#clip.rows-(if old then #old.rows else 0)
    assert(count<=16384,"Animated image clip budget exceeded")
    image.count=count
    image.clips[name]=clip
    image.first=image.first or name
end
local function resolve(provider,id,data)
    local cache=state(provider)
    local revision=read("animatedImages.revision")
    if cache.imageRevision~=revision then
        local retained={count=0}
        for key,image in cache.images or {} do
            if key~="count" and image.revision==read("animatedImages.revision",key) then
                retained[key]=image
                retained.count+=1
            end
        end
        cache.images=retained
        cache.imageRevision=revision
    end
    cache=cache.images
    if cache[id] then return cache[id] end
    data=data or read("animatedImages",id)
    assert(type(data)=="table" and type(data.Frames)=="table","Animated image unavailable")
    assert((cache.count or 0)<128 and #data.Frames<=4096,"Animated image budget exceeded")
    local image={frames={},clips={},count=0,revision=read("animatedImages.revision",id)}
    for _,name in ipairs(data.Frames) do image.frames[label(name)]=true end
    for name,rows in data.Clips or {} do put(image,label(name),sequence(rows)) end
    image.first=data.DefaultClip or names(image)[1]
    assert(not image.first or image.clips[image.first],"Invalid default clip")
    image.images={}
    for name,uri in data.FrameImages or {} do
        assert(image.frames[name] and type(uri)=="string" and uri:match("^rbxassetid://%d+$"),"Invalid frame image")
        image.images[name]=uri
    end
    cache[id]=image
    cache.count=(cache.count or 0)+1
    fire(provider,"animated_image:"..id,names(image))
    return image
end
local function load(provider,id)
    if task and coroutine.isyieldable() then task.wait() end
    return resolve(provider,id)
end
-- Internal only: keep one live clip map so overrides reach active players.
function M.playerClips(provider,id,data)
    return resolve(provider,id,data)
end
function M.GetAnimatedImageClipsChangedSignal(provider,content)
    return signal(provider,"animated_image:"..asset(content))
end
function M.AddAnimatedImageClipAsync(provider,content,name,rows)
    local id,key,clip=asset(content),label(name),sequence(rows)
    local image=load(provider,id)
    put(image,key,clip)
    fire(provider,"animated_image:"..id,names(image))
end
function M.GetAnimatedImageClipsAsync(provider,content)
    return names(load(provider,asset(content)))
end
local function lookup(provider,content,name)
    local key=label(name)
    return assert(load(provider,asset(content)).clips[key],"Unknown animated image clip")
end
function M.GetAnimatedImageClipFramesAsync(provider,content,name)
    local result={}
    for i,row in lookup(provider,content,name).rows do result[i]=table.clone(row) end
    return result
end
function M.GetAnimatedImageFrameIndexAtTimeAsync(provider,content,name,t)
    assert(type(t)=="number" and t>=0 and t<math.huge,"Invalid animation time")
    local ends=lookup(provider,content,name).ends
    local lo,hi=1,#ends
    while lo<hi do
        local mid=math.floor((lo+hi)/2)
        if t<ends[mid] then hi=mid else lo=mid+1 end
    end
    return lo
end
return M
