-- An offline host can supply recorded generation responses, including the
-- sampling settings and history they belong to. Prompts never leave the VM.
local _,_,_,_,_,read=...
local M={}
local function stringOption(req,name)
    local s=rawget(req,name)
    assert(s==nil or type(s)=="string",name.." must be a string")
    return s or ""
end
function M.GenerateTextAsync(self,request)
    assert(type(request)=="table","Expected request dictionary")
    local prompt=stringOption(request,"UserPrompt")
    local history=stringOption(request,"ContextToken")
    local schema=stringOption(request,"JsonSchema")
    local limit=rawget(request,"MaxTokens")
    if limit~=nil then
        assert(type(limit)=="number" and limit>0 and limit<math.huge,"Invalid MaxTokens")
        limit=math.round(limit)
        assert(limit>=1,"MaxTokens must be at least 1")
    end
    if schema~="" then
        local parsed=game:GetService("HttpService"):JSONDecode(schema)
        assert(type(parsed)=="table" or type(parsed)=="boolean","Expected JSON Schema")
    end
    local candidates=read("textGenerations")
    for _,row in candidates or {} do
        if (row.UserPrompt or "")==prompt and (row.ContextToken or "")==history
            and (row.SystemPrompt or "")==self.SystemPrompt and (row.JsonSchema or "")==schema
            and row.MaxTokens==limit and (row.Seed==nil or row.Seed==self.Seed)
            and (row.Temperature==nil or row.Temperature==self.Temperature)
            and (row.TopP==nil or row.TopP==self.TopP) then
            local r=row.Result
            assert(type(r)=="table" and type(r.GeneratedText)=="string"
                and type(r.ContextToken)=="string" and type(r.Model)=="string","Invalid generation result")
            if schema~="" then game:GetService("HttpService"):JSONDecode(r.GeneratedText) end
            return {GeneratedText=r.GeneratedText,ContextToken=r.ContextToken,Model=r.Model}
        end
    end
    error("Text generation unavailable for this request",2)
end
return M
