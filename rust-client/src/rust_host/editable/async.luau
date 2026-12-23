local name,run=...

-- Only copy fields consumed by the native operation. Keep Content and
-- Instance references alive, not arbitrary keys or caller metatables.
local function maps(t)
    assert(type(t)=="table","Content dictionary expected")
    return {
        ColorMap=rawget(t,"ColorMap"), NormalMap=rawget(t,"NormalMap"),
        MetalnessMap=rawget(t,"MetalnessMap"), RoughnessMap=rawget(t,"RoughnessMap"),
        EmissiveMask=rawget(t,"EmissiveMask"),
    }
end

return function(self,a,b)
    if name=="ComposeDecalAsync" then
        assert(type(b)=="table","Missing layers")
        local n=rawlen(b)
        assert(n>=1 and n<=8,"Expected 1 to 8 layers")
        local layers=table.create(n)
        for i=1,n do
            local layer=rawget(b,i)
            layers[i]=maps(layer)
            layers[i].UVScale=rawget(layer,"UVScale")
            layers[i].UVOffset=rawget(layer,"UVOffset")
            layers[i].EmissiveMap=rawget(layer,"EmissiveMap")
        end
        b=layers
    elseif name=="CreateSurfaceAppearanceAsync" then
        a=maps(a)
    elseif b~=nil and name~="CreateTextureInTargetSpaceAsync" then
        assert(type(b)=="table","Dictionary expected")
        if name=="CreateTextureInCageSpaceAsync" then
            for key in next,b do
                assert(key=="MinUVBounds" or key=="MaxUVBounds","Unknown texture transfer option")
            end
            b={MinUVBounds=rawget(b,"MinUVBounds"),MaxUVBounds=rawget(b,"MaxUVBounds")}
        elseif name=="CreateMeshPartAsync" then
            b={CollisionFidelity=rawget(b,"CollisionFidelity"),RenderFidelity=rawget(b,"RenderFidelity"),
                FluidFidelity=rawget(b,"FluidFidelity")}
        else
            b={FixedSize=rawget(b,"FixedSize")}
        end
    end
    if task and coroutine.isyieldable() then task.wait() end
    return run(self,a,b)
end
