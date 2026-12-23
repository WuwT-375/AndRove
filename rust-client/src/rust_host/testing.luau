local fire, set, _, internal, object = ...
local runSync = select(12, ...)
local M={}
local function result(class,t)
    t.ClassName=class
    t.IsA=function(_,name) return name==class or name=="Object" end
    return object(t)
end
local function bounded(text)
    if type(text)=="string" then return text:sub(1,4096) end
    -- A failing __tostring must not abort the rest of the suite.
    local ok,message=pcall(tostring,text)
    if not ok or type(message)~="string" then return "<unprintable "..type(text)..">" end
    return message:sub(1,4096)
end
local function registry(o)
    assert(typeof(o)=="Instance" and o:IsA("TestService") and o.Enabled,"TestService is not enabled")
    local s=internal(o)
    if not s.suites then
        s.suites,s.tests,s.ids,s.serial={},{},{},0
    end
    return s
end
local defaults={TestService={Timeout=10,SimulateSecondsLag=0,AutoRuns=true},Runner={Enabled=true,TimeoutSec=30}}
local function options(t,suite,state)
    t=t or {}
    assert(type(t)=="table","Expected options")
    local runner=state and state.controls and state.controls.Runner or defaults.Runner
    local timeout=t.TimeoutSec or (suite and suite.TimeoutSec) or runner.TimeoutSec
    assert(type(timeout)=="number" and timeout>=0 and timeout<=86400,"Invalid timeout")
    local tags=if suite then suite:GetTestTags() else {}
    local l=t.Tags or {}
    assert(type(l)=="table" and #l<=128,"Invalid tags")
    local count=0
    for k,v in next,l do
        assert(type(k)=="number" and k%1==0 and k>=1 and k<=#l and type(v)=="string" and #v>0 and #v<=128,"Invalid tags")
        if not table.find(tags,v) then table.insert(tags,v) end
        count+=1
    end
    assert(#l==count,"Invalid tags")
    table.sort(tags)
    return timeout,tags
end
local function validName(name)
    assert(type(name)=="string" and #name>0 and #name<=256 and not name:find("\0",1,true),"Invalid test name")
end
local function bump(o,key)
    set(o,key,(o[key] or 0)+1)
end
local STOP={}
local function register(o,suite,name,fn,opts)
    local s=registry(o)
    validName(name)
    assert(type(fn)=="function","Expected a test callback")
    local owner=if suite then suite.SuiteName else ""
    local key=owner.."\0"..name
    assert(not s.ids[key] and #s.tests<2048,"Duplicate test name or registry full")
    local timeout,tags=options(opts,suite,s)
    s.serial+=1
    local entry={fn=fn,tags=tags}
    local fields={TestName=name,SuiteName=owner,TestId=tostring(s.serial),TimeoutSec=timeout}
    function fields:GetTestTags() return table.clone(tags) end
    local function check(success,actual,expected,message,fatal,source,line)
        local r=assert(entry.running,"Test is not running")
        if success then r.passed+=1; return end
        r.failed+=1
        if #r.failures<64 then
            local details={Line=line or 0,Matcher="equal",Message=bounded(message or "Check failed"),StackTrace=debug.traceback()}
            details.message=details.Message
            function details:GetActual() return actual end
            function details:GetExpected() return expected end
            function details:GetSource() return source end
            function details:GetContext() return {} end
            table.insert(r.failures,result("TestFailure",details))
        end
        if fatal then error(STOP,0) end
    end
    function fields:Check(a,b,msg)
        if type(a)=="boolean" and type(b)=="string" and msg==nil then
            check(a,a,true,b,false)
        else check(a==b,a,b,msg,false) end
    end
    function fields:Require(a,b,msg) check(a==b,a,b,msg,true) end
    function fields:Assert(c,msg,src,line) check(c,c,true,msg,false,src,line) end
    fields.AssertLegacy=fields.Assert
    function fields:RequireLegacy(c,msg,src,line) check(c,c,true,msg,true,src,line) end
    function fields:Message(msg,src,line) o:Message(msg,src,line) end
    function fields:EndTest(msg) if msg then o:Message(msg) end; error(STOP,0) end
    entry.case=result("TestCase",fields)
    table.insert(s.tests,entry)
    s.ids[key]=entry
    fire(o,"TestRegistryChanged")
    return entry.case
end
function M.RegisterTest(o,name,fn,opts) return register(o,nil,name,fn,opts) end
function M.RegisterSuite(o,name,opts)
    local s=registry(o)
    validName(name)
    local existing=s.suites[name]
    local timeout,tags=options(opts,nil,s)
    if existing then
        if opts and next(opts) then
            if opts.TimeoutSec==nil then timeout=existing.TimeoutSec end
            local prior=existing:GetTestTags()
            assert(timeout==existing.TimeoutSec and #tags==#prior,"Conflicting suite options")
            for i,v in tags do assert(v==prior[i],"Conflicting suite options") end
        end
        return existing
    end
    local suite={SuiteName=name,TimeoutSec=timeout}
    function suite:GetTestTags() return table.clone(tags) end
    function suite:RegisterTest(test,fn,opts)
        assert(s.suites[name]==self,"Suite was reset")
        return register(o,self,test,fn,opts)
    end
    local obj=result("TestSuite",suite)
    s.suiteCount=(s.suiteCount or 0)+1
    assert(s.suiteCount<=1024,"Too many test suites")
    s.suites[name]=obj
    fire(o,"TestRegistryChanged")
    return obj
end
function M.ListTests(o)
    local out={}
    for i,t in registry(o).tests do out[i]=t.case end
    return out
end
function M.ResetTestRegistry(o)
    local s=registry(o)
    assert(not s.running,"Test run in progress")
    -- Saved TestCase and execution context handles can outlive registration.
    -- They need the case metadata, never the old callback or its captures.
    for _,entry in s.tests do entry.fn=nil end
    s.suites,s.tests,s.ids,s.suiteCount={},{},{},0
    fire(o,"TestRegistryChanged")
end
local function selected(filter)
    local f={}
    for k,v in next,filter or {} do
        if k=="IncludeTags" then
            local _,tags=options({Tags=v})
            assert(#tags>0,"Empty IncludeTags")
            f[k]=tags
        else
            if k=="SuiteName" then k="Suite" end
            assert((k=="TestId" or k=="Suite" or k=="TestName" or k=="NamePattern") and type(v)=="string" and (k=="NamePattern" or #v>0),"Bad test filter")
            f[k]=v
        end
    end
    return function(t)
        if f.TestName and f.TestName~=t.case.TestName then return false end
        if f.TestId and f.TestId~=t.case.TestId or f.Suite and f.Suite~=t.case.SuiteName or f.NamePattern and not t.case.TestName:find(f.NamePattern,1,true) then return false end
        if f.IncludeTags then
            for _,tag in f.IncludeTags do if table.find(t.tags,tag) then return true end end
            return false
        end
        return true
    end
end
local function runOne(e)
    local t=e.case
    local ctx={}
    local r={passed=0,failed=0,failures={},context=ctx}
    function ctx:Skip(reason)
        -- Compare the active context, not a captured run record. A saved
        -- context must not keep failed values alive or skip a later run.
        local active=e.running
        assert(active and active.context==ctx,"Not running")
        active.skip=bounded(reason or "")
        error(STOP,0)
    end
    local start=os.clock()
    e.running=r
    local control=result("TestExecutionContext",ctx)
    local complete,ok,err,timed,cancelled=false
    local function invoke()
        ok,err=pcall(e.fn,t,control)
        complete=true
    end
    local function expired()
        return t.TimeoutSec>0 and os.clock()-start>=t.TimeoutSec
    end
    if task and coroutine.isyieldable() and t.TimeoutSec>0 then
        local thread=task.spawn(invoke)
        while not complete and coroutine.status(thread)~="dead" and not expired() do task.wait() end
        if not complete then
            cancelled=coroutine.status(thread)=="dead"
            if not cancelled then timed=true; pcall(task.cancel,thread) end
        end
    elseif task and runSync and t.TimeoutSec>0 then
        timed,cancelled=runSync(invoke,t.TimeoutSec)
    else
        invoke()
    end
    timed=timed or expired()
    e.running=nil
    local status=Enum.TestCaseStatus
    local uncaught=if not ok and err~=STOP and not timed and not cancelled then bounded(err) else ""
    local failed=(not ok and err~=STOP) or r.failed>0
    local outcome=if cancelled then status.Cancelled elseif timed then status.TimedOut elseif failed then status.Fail elseif r.skip then status.Skipped else status.Pass
    local res={TestName=t.TestName,TestId=t.TestId,SuiteName=t.SuiteName,Duration=os.clock()-start,
        FailedChecks=r.failed,PassedChecks=r.passed,UncaughtError=uncaught,Status=outcome,SkipReason=r.skip or ""}
    -- Tags and failures are finalized here. Keep only these arrays, not
    -- the live case and execution state, reachable from a saved result.
    local tags,failures=e.tags,r.failures
    function res:GetTestTags() return table.clone(tags) end
    function res:GetFailures() return table.clone(failures) end
    return result("TestResult",res)
end
function M.RunTestsAsync(o,filter)
    local s=registry(o)
    assert(not s.running,"Test run in progress")
    local pick=selected(filter)
    local entries=table.clone(s.tests)
    local results={}
    local start=os.clock()
    s.running=true
    local r={Total=0,Passed=0,Failed=0,Skipped=0,TimedOut=0,Cancelled=0,Unsupported=0}
    local ok,why=pcall(function()
        for _,e in entries do
            if pick(e) then
                local res=runOne(e)
                table.insert(results,res)
                r.Total+=1
                if res.Status==Enum.TestCaseStatus.Pass then r.Passed+=1
                elseif res.Status==Enum.TestCaseStatus.Skipped then r.Skipped+=1
                elseif res.Status==Enum.TestCaseStatus.TimedOut then r.TimedOut+=1
                elseif res.Status==Enum.TestCaseStatus.Cancelled then r.Cancelled+=1
                elseif res.Status==Enum.TestCaseStatus.Unsupported then r.Unsupported+=1
                else r.Failed+=1 end
            end
        end
    end)
    s.running=false
    if not ok then
        for _,e in entries do e.running=nil end
        error(why,0)
    end
    local status=Enum.TestRunStatus
    r.Status=if r.Total==0 then status.NoTests elseif r.Failed+r.TimedOut+r.Cancelled>0 then status.Fail elseif r.Skipped+r.Unsupported==r.Total then status.Skipped else status.Pass
    r.Duration=os.clock()-start
    r.Summary=string.format("%d tests: %d passed, %d failed, %d timed out, %d skipped",r.Total,r.Passed,r.Failed,r.TimedOut,r.Skipped)
    if r.Cancelled>0 then r.Summary..=string.format(", %d cancelled",r.Cancelled) end
    if r.Unsupported>0 then r.Summary..=string.format(", %d unsupported",r.Unsupported) end
    function r:GetTests() return table.clone(results) end
    o:Message(r.Summary)
    return result("TestRunResult",r)
end

function M.Done(o)
    local s=internal(o)
    -- StopTestSession also calls Done. Teardown after Done or Fail
    -- must not extend the measured duration of a finished session.
    if not s.done then s.done=os.clock() end
end
function M.Checkpoint(o,text,source,line) o:Message(text,source,line) end
function M.Error(o,text,source,line) bump(o,"ErrorCount"); o:Message(text,source,line) end
function M.Fail(o,text,source,line) M.Error(o,text,source,line); M.Done(o); error(text,2) end
function M.Check(o,cond,text,source,line)
    bump(o,"TestCount")
    if not cond then M.Error(o,text,source,line) end
end
function M.Warn(o,cond,text,source,line)
    if not cond then bump(o,"WarnCount"); o:Message(text,source,line) end
end
function M.Require(o,cond,text,source,line)
    bump(o,"TestCount")
    if not cond then M.Fail(o,text,source,line) end
end
function M.ScopeTime(o)
    local s=internal(o)
    return {Elapsed=(s.done or os.clock())-(s.start or 0),Timestamp=os.clock()}
end
function M.StartTestSession(o)
    local s=internal(o)
    assert(not s.session,"Session already started")
    s.session,s.start,s.done=true,os.clock(),nil
    s.controls,s.snapshots,s.profiles={},{},{}
    for _,k in {"TestCount","ErrorCount","WarnCount"} do set(o,k,0) end
end
function M.StopTestSession(o)
    local s=internal(o)
    assert(s.session,"No active session")
    s.session=false
    M.Done(o)
end
local function controls(o,provider)
    local s=internal(o)
    s.controls=s.controls or {}
    assert(defaults[provider],"Unknown test controls provider")
    s.controls[provider]=s.controls[provider] or table.clone(defaults[provider])
    return s.controls[provider]
end
function M.GetTestControlSchema(o,p)
    local out={}
    for k,v in assert(defaults[p],"Unknown test controls provider") do out[k]={Type=type(v),Default=v} end
    return out
end
function M.GetTestControls(o,p)
    if p=="TestService" then
        local snapshot={}
        for k in defaults.TestService do snapshot[k]=o[k] end
        return snapshot
    end
    return table.clone(controls(o,p))
end
function M.SetTestControl(o,p,k,v)
    local t=assert(defaults[p],"Unknown test controls provider")
    assert(t[k]~=nil and type(t[k])==type(v),"Invalid test control or type")
    if type(v)=="number" then assert(v>=0 and v<=86400,"Out of range") end
    if p=="TestService" then o[k]=v else controls(o,p)[k]=v end
end
function M.ResetTestControl(o,p,k)
    return M.SetTestControl(o,p,k,defaults[p][k])
end
function M.FetchTestControlsAsync(o,p)
    if not defaults[p] then return false,"Unknown test controls provider" end
    return true,M.GetTestControls(o,p)
end
function M.getTestSessionProviderStats(o,p)
    local count=0
    for _ in assert(defaults[p],"Unknown test controls provider") do count+=1 end
    return {ControlCount=count,Active=internal(o).session==true,Elapsed=M.ScopeTime(o).Elapsed}
end
function M.isFeatureEnabled(o,k)
    local v=controls(o,"Runner")[k]
    return v==true and o.Enabled
end

local function profile(o)
    return {Timestamp=os.clock(),MemoryKB=gcinfo(),Tests=o.TestCount,Errors=o.ErrorCount,Warnings=o.WarnCount}
end
local function slot(s,key)
    assert(#key<=256,"Name too long")
    if not s[key] then
        local n=0
        for _ in s do n+=1 end
        assert(n<128,"Too many named artifacts")
        s[key]={}
    end
    return s[key]
end
function M.SignalProfilingStart(o,target)
    local s=internal(o)
    s.profiles=s.profiles or {}
    local p=slot(s.profiles,target or "")
    assert(not p.start,"Profiler already active")
    p.start=profile(o)
end
function M.SignalProfilingCapture(o,target)
    local s=internal(o)
    s.profiles=s.profiles or {}
    local p=slot(s.profiles,target or "")
    p.capture=profile(o)
end
function M.SignalProfilingStop(o,target)
    local s=internal(o)
    local p=assert(s.profiles and s.profiles[target or ""],"Profiler inactive")
    assert(p.start,"Profiler inactive")
    p.stop=profile(o)
    p.duration=p.stop.Timestamp-p.start.Timestamp
    p.memoryChange=p.stop.MemoryKB-p.start.MemoryKB
    p.start=nil
end
function M.TakeSnapshot(o,name,source)
    local s=internal(o)
    s.snapshots=s.snapshots or {}
    local data=slot(s.snapshots,name)
    data.stats=profile(o)
    data.source=if source then source:GetFullName() else ""
end
function M.RequestValidationAsync(o,module,name,options)
    local s=internal(o)
    local data=s.snapshots and s.snapshots[name]
    if not data then return false,"Snapshot not found" end
    if module~="Performance" and module~="TestService" then return false,"Unknown local validator" end
    if type(options)~="table" then return false,"Expected thresholds" end
    for k,limit in next,options do
        if type(limit)~="number" or type(data.stats[k])~="number" then return false,"Invalid threshold" end
        if data.stats[k]>limit then return false,k.." exceeds threshold" end
    end
    return true,table.clone(data.stats)
end
return M
