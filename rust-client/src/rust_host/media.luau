local fire,set,owned,state,object,read,emit,_,running,_,_,receivedWaveform=...
local M={}
local status=Enum.AssetFetchStatus
local function key(o)
    if o:IsA("VideoPlayer") then return o.VideoContent.Uri end
    return o.VoiceId.."\0"..o.Text.."\0"..o.Speed.."\0"..o.Pitch
end
local function video(uri,infoOnly)
    if not uri then return nil end
    local localMedia=state(game).videos
    if localMedia and localMedia[uri] then return localMedia[uri] end
    if #uri>512 then return nil end
    return read(if infoOnly then "video.info" else "video",uri)
end
local function videoInfo(uri)
    if type(uri)~="string" or uri=="" then return end
    local clip=video(uri,true)
    if type(clip)~="table" or type(clip.TimeLength)~="number"
        or not (clip.TimeLength>0 and clip.TimeLength<math.huge) then return end
    local w,h=clip.Width,clip.Height
    if type(w)~="number" or type(h)~="number" or w%1~=0 or h%1~=0
        or w<=0 or h<=0 or w>65535 or h>65535 then return end
    return clip.TimeLength,Vector2.new(w,h)
end
function M.videoAvailable(uri)
    return videoInfo(uri)~=nil
end
function M.syncFrame(o)
    local cache=state(o)
    local uri=o.Video
    local revision=read("video.revision",uri)
    local recording=state(game).videos
    local captured=recording and recording[uri]~=nil or false
    if cache.key~=uri or cache.revision~=revision or cache.captured~=captured then
        cache.captured=captured
        local length,size=videoInfo(uri)
        local replaced=cache.key~=nil and cache.key~=uri
        local loaded=length and (replaced or not cache.length)
        cache.key,cache.revision,cache.length=uri,revision,length
        if replaced or not length then
            running(o,false)
            cache.active=false
            if replaced then set(o,"TimePosition",0) end
        end
        set(o,"Resolution",size or Vector2.zero)
        set(o,"TimeLength",length or 0)
        set(o,"IsLoaded",length~=nil)
        if loaded then fire(o,"Loaded",uri) end
    end
    if not cache.length then return false end
    if o.Playing and not cache.active then
        running(o,true)
        cache.active=true
        if o.TimePosition>=cache.length then set(o,"TimePosition",0) end
        fire(o,"Played",uri)
    elseif not o.Playing and cache.active then
        running(o,false)
        cache.active=false
        fire(o,"Paused",uri)
    end
    return true
end
local function speech(o)
    if #o.Text==0 or #o.Text>512 or #o.VoiceId>512 then return nil end
    return read("speech",o.VoiceId,o.Text)
end
local function duration(clip)
    if clip.TimeLength then return clip.TimeLength end
    return 0
end
function M.LoadAsync(o)
    local cache=state(o)
    local k=key(o)
    local visual=o:IsA("VideoPlayer")
    local revision=if visual then read("video.revision",k) else read("speech.revision",o.VoiceId)
    if cache.clip and k==cache.key and cache.revision==revision then return status.Success end
    if cache.clip then M.Unload(o) end
    local clip,length
    if visual then
        -- Playback only needs the timeline. Leave pixels with the host
        -- until a sampler explicitly requests them.
        local size
        length,size=videoInfo(k)
        if not length then return status.Failure end
        clip=true
        set(o,"Resolution",size)
    else
        clip=speech(o)
        if not clip then return status.Failure end
        length=duration(clip)/math.clamp(o.Speed,0.5,2)
        if not (length>0 and length<math.huge) then return status.Failure end
    end
    cache.clip,cache.key,cache.revision=clip,k,revision
    set(o,"TimeLength",length)
    set(o,"IsLoaded",true)
    return status.Success
end
function M.Pause(o)
    running(o,false)
    set(o,"IsPlaying",false)
end
function M.Unload(o)
    M.Pause(o)
    local cache=state(o)
    cache.clip,cache.key,cache.revision=nil,nil,nil
    set(o,"IsLoaded",false)
    set(o,"TimeLength",0)
    set(o,"TimePosition",0)
    if o:IsA("VideoPlayer") then set(o,"Resolution",Vector2.zero) end
end
local durations={UIClick=0.05,UIHover=0.03,UINotification=0.2,GameplayExplosion=0.55,GameplayCollision=0.12}
local function freezeWaveform(keys)
    assert(#keys<=256,"Too many haptic keys")
    local copy={}
    local time=-1
    for i,k in ipairs(keys) do
        assert(typeof(k)=="FloatCurveKey" and k.Time>=0 and k.Time>time and k.Time<=60000
            and k.Value>=0 and k.Value<=1,"Invalid haptic waveform")
        time=k.Time
        copy[i]=table.freeze({Time=k.Time,Value=k.Value,Interpolation=k.Interpolation.Name,
            LeftTangent=k.LeftTangent,RightTangent=k.RightTangent})
    end
    return table.freeze(copy)
end
function M.SetWaveformKeys(h,keys)
    state(h).waveform=freezeWaveform(keys)
end
local function waveformFor(h)
    local authored=state(h).waveform
    if authored then return authored end
    local keys=receivedWaveform(h)
    return if keys then freezeWaveform(keys) else nil
end
function M.GetWaveformKeys(h)
    local waveform=waveformFor(h)
    if not waveform then return {} end
    local keys=table.create(#waveform)
    for i,k in ipairs(waveform) do
        local key=FloatCurveKey.new(k.Time,k.Value,Enum.KeyInterpolationMode[k.Interpolation])
        if k.LeftTangent~=nil then key.LeftTangent=k.LeftTangent end
        if k.RightTangent~=nil then key.RightTangent=k.RightTangent end
        keys[i]=key
    end
    return keys
end
function M.Stop(h)
    running(h,false)
    state(h).haptic=nil
    emit("ui",{kind="HapticStop",effect=h})
end
function M.Play(o)
    if o:IsA("HapticEffect") then
        local s=state(o)
        local custom=o.Type==Enum.HapticEffectType.Custom
        local waveform=if custom then waveformFor(o) else nil
        local length=if custom then (waveform and #waveform>0 and waveform[#waveform].Time/1000 or 0) else durations[o.Type.Name]
        if not length or length<=0 then return end
        running(o,true)
        s.haptic={position=0,length=length}
        local row={kind="HapticPlay",effect=o,preset=o.Type.Name,looped=o.Looped}
        if waveform and #waveform<=48 then row.keys=waveform end
        emit("ui",row)
        return
    end
    local result=M.LoadAsync(o)
    if result~=status.Success then
        if o:IsA("VideoPlayer") then fire(o,"PlayFailed",result) end
        return
    end
    running(o,true)
    if o.TimePosition>=o.TimeLength then set(o,"TimePosition",0) end
    set(o,"IsPlaying",true)
end

function M.tick(o,dt)
    local cache=state(o)
    if o:IsA("VideoFrame") then
        if not M.syncFrame(o) or not cache.active then return end
        local t=math.max(0,o.TimePosition)+dt
        if t<cache.length then
            set(o,"TimePosition",t)
        elseif o.Looped then
            set(o,"TimePosition",t%cache.length)
            fire(o,"DidLoop",cache.key)
        else
            cache.active=false
            running(o,false)
            set(o,"TimePosition",cache.length)
            set(o,"Playing",false)
            fire(o,"Ended",cache.key)
        end
        return
    end
    local h=cache.haptic
    if h then
        h.position+=dt
        if h.position>=h.length then
            if o.Looped then h.position%=h.length
            else
                cache.haptic=nil
                running(o,false)
                fire(o,"Ended")
            end
        end
        return
    end
    if not cache.clip then running(o,false);return end
    if cache.key~=key(o) then M.Unload(o);return end
    if not o.IsPlaying then running(o,false);return end
    local t=math.max(0,o.TimePosition)+dt*math.clamp(o.PlaybackSpeed,0,100)
    local visual=o:IsA("VideoPlayer")
    if t<o.TimeLength then set(o,"TimePosition",t)
    elseif o.Looping and o.TimeLength>0 then
        set(o,"TimePosition",t%o.TimeLength)
        fire(o,if visual then "DidLoop" else "Looped")
    else
        set(o,"TimePosition",o.TimeLength)
        M.Pause(o)
        fire(o,if visual then "DidEnd" else "Ended")
    end
end
function M.GetWaveformAsync(o,range,count)
    assert(typeof(range)=="NumberRange" and count>0 and count<=262144 and count%1==0,"Invalid sample range")
    if M.LoadAsync(o)~=status.Success then return {} end
    local clip=state(o).clip
    local a,b=math.max(0,range.Min),math.min(o.TimeLength,range.Max)
    if b<=a then return {} end
    return clip:waveform(a/o.TimeLength,b/o.TimeLength,count)
end
local function frameContent(clip,frame)
    if frame.Captured then return frame.Captured:Content() end
    if frame.Image then return frame.Image end
    local assets=game:GetService("AssetService")
    local size=Vector2.new(clip.Width,clip.Height)
    local image=assets:CreateEditableImage({Size=size})
    if not image then return nil end
    local ok,result=pcall(function()
        image:WritePixelsBuffer(Vector2.zero,size,frame.Pixels)
        local code,content=assets:CreateDataModelContentAsync(Content.fromObject(image))
        if code==Enum.CreateContentResult.Success then return content end
    end)
    image:Destroy()
    if ok then return result end
    return nil
end
function M.CreateVideoSamplerAsync(_,content,options)
    assert(typeof(content)=="Content","Expected video content")
    local uri=content.Uri
    local recordings=state(game).videos
    local clip=(recordings and recordings[uri]) or read("video.sampler",uri) or assert(video(uri),"Video unavailable")
    local length=duration(clip)
    local frames=clip.Times or clip.Frames
    assert(frames and #frames>0 and length>0,"No video frames available")
    local function sample(t)
        if not (t>=0 and t<=length) then return nil end
        local a,b=1,#frames
        while a<b do
            local mid=math.floor((a+b+1)/2)
            local at=if clip.Times then frames[mid] else frames[mid].Time
            if at<=t then a=mid else b=mid-1 end
        end
        return a
    end
    local data={ClassName="VideoSampler",VideoContent=content,TimeLength=length}
    local sampler
    function data.IsA(self,name) return self==sampler and (name=="VideoSampler" or name=="Object") end
    function data.GetSamplesAtTimesAsync(self,times)
        assert(self==sampler and type(times)=="table" and #times<=512,"Invalid timestamps")
        local results,cache={},{}
        for i,t in ipairs(times) do
            assert(type(t)=="number","Expected numeric timestamps")
            local index=sample(t)
            if index then
                local image=cache[index]
                if image==nil then
                    image=if clip.FrameAt then clip.FrameAt(index) else frameContent(clip,frames[index])
                    cache[index]=image or false
                end
                if image then
                    results[i]={Time=if clip.Times then frames[index] else frames[index].Time,Image=image}
                end
            end
        end
        return results
    end
    sampler=object(data)
    return sampler
end
local function availableInput(device,pin)
    if typeof(device)=="Instance" then
        return owned(device) and not device:IsA("AudioDeviceInput")
            and table.find(device:GetOutputPins(),pin)~=nil
    end
    return type(device)=="string" and (device=="" or read("inputDevices",device,pin)==true)
end
function M.SetInputDevice(service,device,pin)
    local cache=state(service)
    assert(type(pin)=="string" and availableInput(device,pin),"Audio input device unavailable")
    cache.inputDevice={device,pin}
end
function M.GetInputDevice(service)
    local cache=state(service)
    local selected=cache.inputDevice
    if selected then
        -- A destroyed local source fails the live-instance check. A host
        -- device can also disappear between selection and readback.
        local ok,available=pcall(availableInput,selected[1],selected[2])
        if ok and available then return selected[1],selected[2] end
        cache.inputDevice=nil
    end
    return "",""
end
return M
