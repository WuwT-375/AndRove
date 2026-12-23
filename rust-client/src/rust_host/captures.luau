-- Bounded in-memory captures of this DataModel only. Never reads the host's
-- display, files, gallery, microphone or other applications.
local fire,_,owned,state,object,read,emit,makePages,running,_,snapshot,review,indexVideo=...
local M={}
local function storage()
    local state=state(game)
    state.captures=state.captures or {next=0,list={},byUri={},gallery={}}
    state.videos=state.videos or {}
    return state.captures,state.videos
end
local function nextUri()
    local s=storage()
    s.next+=1
    return "rbxtemp://capture/"..s.next
end
-- The history has a byte limit as well as an item limit. Keep room in
-- the shared editable budget to read back the most recent capture.
local MAX_BYTES=12*1024*1024
local function freeClip(clip)
    for _,frame in clip.Frames do frame.Captured:Release() end
end
local function discard(s,videos)
    local first=table.remove(s.list,1)
    videos[first.uri],s.byUri[first.uri],s.gallery[first.uri]=nil,nil,nil
    if first.image then first.image:Release() else
        indexVideo(first.uri,nil)
        freeClip(first.video)
    end
    s.bytes-=first.bytes
end
local function retain(s,videos,item)
    s.bytes=s.bytes or 0
    while #s.list>0 and (#s.list>=8 or s.bytes+item.bytes>MAX_BYTES) do discard(s,videos) end
    s.bytes+=item.bytes
    table.insert(s.list,item)
    s.byUri[item.uri]=item
    if item.video then
        indexVideo(item.uri,item.video.Frames)
        videos[item.uri]=item.video
    end
end
local function save(kind,uri,image,clip,legacy,bytes)
    local s,videos=storage()
    local data={ClassName=kind.Name.."Capture",CaptureType=kind,LocalId=uri,FilePathString=uri,
        CaptureTime=DateTime.now(),SourcePlaceId=game.PlaceId,SourceUniverseId=game.GameId}
    if clip then data.TimeLength=clip.TimeLength; data.FilePath=uri end
    local result
    function data.IsA(self,class)
        return self==result and (class==data.ClassName or class=="Capture" or class=="Object")
    end
    result=object(data)
    retain(s,videos,{uri=uri,image=image,video=clip,object=result,legacy=legacy,bytes=bytes})
    return result
end
local function notify(f,...)
    if task and task.defer then task.defer(f,...) else f(...) end
end
local function still(service,cb,opts,legacy)
    assert(type(cb)=="function","Expected a capture callback")
    local mode=opts and opts.UICaptureMode
    assert(not mode or mode==Enum.UICaptureMode.All or mode==Enum.UICaptureMode.None,"Invalid UICaptureMode")
    local kind=Enum.CaptureType.Screenshot
    local uri=nextUri()
    fire(service,"CaptureBegan",kind)
    local ok,pixels,w,h=pcall(snapshot,mode==Enum.UICaptureMode.All,1024,uri)
    fire(service,"CaptureEnded",kind)
    if not ok then
        if legacy then notify(cb,"") else notify(cb,Enum.ScreenshotCaptureResult.NoSpaceOnDevice,nil) end
        return
    end
    local capture=save(kind,uri,pixels,nil,legacy,w*h*4)
    if legacy then notify(cb,uri) else notify(cb,Enum.ScreenshotCaptureResult.Success,capture) end
end
function M.CaptureScreenshot(service,cb) still(service,cb,nil,true) end
function M.TakeScreenshotCaptureAsync(service,cb,options) still(service,cb,options,false) end
local function begin(service,cb)
    local result=Enum.VideoCaptureStartedResult
    local s=state(service)
    if s.recording then return result.CapturingAlready end
    local ok,first,width,height=pcall(snapshot,false,160)
    if not ok then return result.NoSpaceOnDevice end
    running(service,true)
    s.recording={cb=cb,clip={Width=width,Height=height,Frames={{Time=0,Captured=first}},TimeLength=0}}
    if service:IsA("CaptureService") then
        fire(service,"CaptureBegan",Enum.CaptureType.Video)
        fire(service,"VideoCaptureInProgress",true,"Script")
    end
    return result.Success
end
local function finish(service,result)
    local s=state(service)
    local take=s.recording
    if not take then return nil end
    s.recording=nil
    running(service,false)
    local capture
    if result==Enum.VideoCaptureResult.Success or result==Enum.VideoCaptureResult.TimeLimitReached then
        take.clip.TimeLength=math.max(1/60,take.clip.TimeLength)
        local clip=take.clip
        capture=save(Enum.CaptureType.Video,nextUri(),nil,clip,false,clip.Width*clip.Height*4*#clip.Frames)
    else
        freeClip(take.clip)
    end
    if service:IsA("CaptureService") then
        fire(service,"CaptureEnded",Enum.CaptureType.Video)
        fire(service,"VideoCaptureInProgress",false,"Script")
    end
    if take.cb then notify(take.cb,result,capture) end
    return capture
end
function M.tick(service,dt)
    local rec=state(service).recording
    if not rec then running(service,false);return end
    local clip=rec.clip
    clip.TimeLength=math.min(30,clip.TimeLength+dt)
    if clip.TimeLength>=30 then finish(service,Enum.VideoCaptureResult.TimeLimitReached);return end
    local last=clip.Frames[#clip.Frames]
    if clip.TimeLength-last.Time>=0.25 then
        local ok,frame,w,h=pcall(snapshot,false,160)
        if not ok then finish(service,Enum.VideoCaptureResult.OtherError);return end
        if w~=clip.Width or h~=clip.Height then frame:Release();finish(service,Enum.VideoCaptureResult.ScreenSizeChanged);return end
        table.insert(clip.Frames,{Time=clip.TimeLength,Captured=frame})
    end
end
function M.StartVideoCaptureAsync(service,callback,params)
    if service:IsA("TestService") then
        local result=begin(service)
        return result==Enum.VideoCaptureStartedResult.Success,result.Name
    end
    assert(type(callback)=="function","Expected a video callback")
    return begin(service,callback)
end
function M.StopVideoCapture(service) finish(service,Enum.VideoCaptureResult.Success) end
function M.StopVideoCaptureAsync(service)
    local capture=finish(service,Enum.VideoCaptureResult.Success)
    return capture~=nil,capture or "Not recording"
end

local function permitted() return read("localGalleryAccess")==true end
function M.PromptCaptureGalleryPermissionAsync(_,permission)
    assert(permission==Enum.CaptureGalleryPermission.ReadAndUpload,"Invalid permission")
    return permitted()
end
local function find(c)
    local uri=if type(c)=="string" then c elseif typeof(c)=="Content" then c.Uri elseif typeof(c)=="Object" then c.FilePathString else nil
    local item=storage().byUri[uri]
    if item and (typeof(c)~="Object" or item.object==c) then return item end
end
function M.PromptSaveCapturesToGallery(service,captures,cb)
    assert(type(cb)=="function" and #captures<=128,"Invalid save prompt")
    local s=storage()
    local results={}
    for _,c in ipairs(captures) do
        local item=find(c)
        local accepted=item~=nil and permitted()
        results[c]=accepted
        if accepted then
            if not item.legacy then s.gallery[item.uri]=true end
            fire(service,"UserCaptureSaved",item.uri)
        end
    end
    notify(cb,results)
end
function M.PromptShareCapture(_,capture,launch,accept,deny)
    assert(type(accept)=="function" and type(deny)=="function","Expected share callbacks")
    assert(typeof(capture)=="Content","Expected Content")
    notify(deny)
end
function M.ReadCapturesFromGalleryAsync(_,filter,all)
    local status=Enum.ReadCapturesFromGalleryResult
    if not permitted() then return status.NeedPermission,nil end
    local s=storage()
    local list={}
    for i=#s.list,1,-1 do
        local item=s.list[i]
        if s.gallery[item.uri] and (not filter or #filter==0 or table.find(filter,item.object.CaptureType)) then
            table.insert(list,item.object)
        end
    end
    local page={Name="CapturesPages",ClassName="CapturesPages",IsFinished=true}
    local pages
    function page.IsA(self,c) return self==pages and (c=="CapturesPages" or c=="Pages" or c=="Instance") end
    function page.GetCurrentPage(self) assert(self==pages);return table.clone(list) end
    function page.AdvanceToNextPageAsync(self) assert(self==pages and page.IsFinished) end
    pages=makePages(page)
    return status.Success,pages
end
local function upload(c,wait)
    local result=Enum.UploadCaptureResult
    if not permitted() then return result.NeedPermission end
    local row=find(c)
    if not row or not storage().gallery[row.uri] then return result.CaptureNotInGallery end
    if wait and (not task or not coroutine.isyieldable()) then
        return result.UploadFailed
    end
    local status,handle=review(row.image or row.video)
    return result[status],handle
end
function M.StartUploadCaptureAsync(_,c)
    local result,handle=upload(c,false)
    return result,handle or ""
end
function M.CheckUploadCaptureStatusAsync(_,handle)
    local status,_,id=review(handle)
    return Enum.UploadCaptureResult[status],id
end
function M.UploadCaptureAsync(service,c)
    local result,handle=upload(c,true)
    if not handle then return result,0 end
    repeat
        task.wait(0.1)
        local status,id=M.CheckUploadCaptureStatusAsync(service,handle)
        if status~=Enum.UploadCaptureResult.UploadPending then return status,id end
    until false
end
function M.GetDeviceInfo() return read("captureDevice") or {DeviceType="Headless",VideoSupported=true} end
function M.InternalCheckPlayabilityAsync(_,universe)
    return read("playable",universe)==true or (universe>0 and universe==game.GameId)
end
function M.InternalGetStartPlaceIdAsync(_,universe)
    local id=read("startPlaces",universe)
    assert(id,"Unknown start place")
    return id
end
function M.CaptureScreenshotAsync(service,name,options)
    local uri=nextUri()
    local ok,pixels,w,h=pcall(snapshot,true,1024,uri)
    if not ok then return false,pixels end
    local capture=save(Enum.CaptureType.Screenshot,uri,pixels,nil,false,w*h*4)
    return true,capture
end
function M.StartAudioCaptureAsync(service,name,options)
    local s=state(service)
    if s.audio then return false,"Already capturing" end
    local recorder=Instance.new("AudioRecorder")
    local destination=game:GetService("SoundService")
    recorder.Parent=destination
    local ok,problem=pcall(function()
        for _,source in destination:GetDescendants() do
            if owned(source) and source:IsA("AudioPlayer") then
                local wire=Instance.new("Wire",recorder)
                wire.SourceInstance,wire.TargetInstance=source,recorder
            end
        end
        recorder:RecordAsync()
    end)
    if not ok then recorder:Destroy();return false,tostring(problem) end
    s.audio=recorder
    return true,name or ""
end
function M.StopAudioCaptureAsync(service)
    local s=state(service)
    local recorder=s.audio
    if not recorder then return false,"Not recording" end
    s.audio=nil
    recorder:Stop()
    local data=recorder:GetTemporaryContent()
    recorder:Destroy()
    return data~=Content.none,data
end
function M.RenderdocTriggerCapture(o)
    assert(read("renderDiagnostics")==true,"RenderDoc is unavailable")
    assert(emit("ui",{kind="RenderdocTriggerCapture",target=o}),"Capture queue full")
end
return M
