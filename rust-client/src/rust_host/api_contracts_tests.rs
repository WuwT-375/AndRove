//! Behavior checks for the less common client methods. Only locally created
//! assets and explicitly supplied data; no online calls or account changes.
use super::{scheduler_for, setup, tick, Result};
use crate::rust_host::world;
use serde_json::json;

#[test]
fn restricted_methods_are_callable_but_reject_client_requests() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        local function blocked(o,f,...)
            assert(type(f)=="function")
            local ok,problem=pcall(f,o,...)
            local reason=string.lower(tostring(problem))
            assert(not ok and (reason:find("server") or reason:find("client")),reason)
        end
        local p=game.Players.LocalPlayer
        local d=Instance.new("HumanoidDescription")
        local svc=game:GetService("DataStoreService")
        blocked(svc,svc.SetRateLimitForRequestType,Enum.DataStoreRequestType.GetAsync,1,1)
        svc=game:GetService("MemoryStoreService")
        blocked(svc,svc.GetDistributedCounter,"counter")
        svc=game:GetService("HttpService")
        blocked(svc,svc.GetSecret,"")
        blocked(svc,svc.CreateWebStreamClient,Enum.WebStreamClientType.SSE,{})
        svc=game:GetService("BadgeService")
        blocked(svc,svc.AwardBadgeAsync,1,1)
        blocked(svc,svc.AwardBadge,1,1)
        svc=game:GetService("ConfigService")
        assert(svc==game:FindService("ConfigService"))
        blocked(svc,svc.GetConfigAsync)
        blocked(svc,svc.GetConfigForPlayerAsync,p)
        blocked(svc,svc.SetTestingValue,"weather",true)
        blocked(svc,svc.ClearTestingValue,"weather")
        blocked(p,p.IsVerified)
        blocked(p,p.LoadCharacterWithAvatarRulesAsync,{})
        blocked(p,p.LoadCharacterWithHumanoidDescriptionAsync,d)
        svc=Instance.new("TextChannel")
        blocked(svc,svc.AddUserAsync,1)
        blocked(svc,svc.SetDirectChatRequester,p)
        svc=game:GetService("TextService")
        blocked(svc,svc.FilterAndTranslateStringAsync,"hello",1,{"fr"})
        blocked(svc,svc.FilterStringAsync,"hello",1)
        svc=game:GetService("TextChatService")
        blocked(svc,svc.GetChatGroupsAsync,{p})
        svc=game:GetService("VoiceChatService")
        blocked(svc,svc.GetChatGroupsAsync,{p})
        svc=game:GetService("PolicyService")
        blocked(svc,svc.CanViewBrandProjectAsync,p,"brand")
        svc=game:GetService("UserService")
        blocked(svc,svc.GetUserFromGlobalUserIdAsync,1)
        svc=game:GetService("MarketplaceService")
        blocked(svc,svc.PromptRobuxTransferAsync,p,1,1)
        blocked(assets,assets.PromptCreatePlatformContentAsync,p,Instance.new("Model"),Enum.AssetType.Model)
        blocked(assets,assets.PromptImportAnimationClipFromVideoAsync,p,function() error("unexpected") end)
        blocked(assets,assets.CreatePlaceAsync,"name",1)
        blocked(assets,assets.CreatePlaceInPlayerInventoryAsync,p,"name",1)
        blocked(assets,assets.SavePlaceAsync,{})
        svc=game:GetService("AdService")
        blocked(svc,svc.ShowRewardedVideoAdAsync,p,svc:CreateAdRewardFromDevProductId(1),1)
    "#).exec()?;
    assert!(w.borrow().effects.get("client_ui").is_none());
    Ok(())
}

#[test]
fn feature_tables_keep_authored_buffers_and_schema_across_clones() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        local function floats(...)
            local b=buffer.create(select('#',...)*4)
            for i,n in {...} do buffer.writef32(b,(i-1)*4,n) end
            return b
        end
        local schema={Name="Motion",Channels={{Name="Speed",Dimensions=1},{Name="Turn",Dimensions=1}},
            TagColumns={"Surface"}}
        local raw=floats(3,8,5,2)
        local columns={Surface={"Grass","Road"},Clip={10,20}}
        local t=svc:CreateTable(schema,raw,floats(1,2),floats(2,3),columns)
        assert(t:IsA("FeatureMatchingTable") and t.SchemaName=="Motion" and not t.Parent)
        schema.Channels[1].Name="edited"
        columns.Clip[1]=99
        buffer.writef32(raw,0,0)
        t:GetSchema().Channels[1].Name="changed"
        local clone=t:Clone()
        t:Destroy()
        assert(clone:GetSchema().Channels[1].Name=="Speed")
        local session=svc:Load(clone)
        assert(session:IsA("Object") and session:IsA("FeatureMatchingSession"))
        clone:Destroy()
        assert(session:GetSchemaName()=="Motion" and session:GetDimensionCount()==2 and session:GetRowCount()==2)
        assert(session:GetChannels()[2].Name=="Turn" and session:GetTagColumns()[1]=="Surface")
        local rows=session:GetFeatureRows({1,0})
        assert(buffer.readf32(rows[1],0)==5 and buffer.readf32(rows[2],0)==3)
        buffer.writef32(rows[2],0,99)
        assert(buffer.readf32(session:GetFeatureRow(0),0)==3)
        assert(session:GetMetadataRow(0).Clip==10 and session:GetMetadataRow(1).Surface=="Road")
        assert(not pcall(session.GetFeatureRow,session,2))
        assert(not pcall(session.GetFeatureRows,session,{[1]=1,[3]=0}))
        assert(not pcall(session.GetChannels,svc))
        local cyclic={}
        cyclic.Channels=cyclic
        assert(not pcall(svc.CreateTable,svc,cyclic,raw,floats(1,2),floats(2,3)))
        assert(not pcall(svc.Load,svc,Instance.new("Folder")))
        assert(not pcall(svc.CreateTable,svc,schema,buffer.create(7),floats(1,2),floats(2,3)))
        assert(not pcall(svc.CreateTable,svc,schema,raw,floats(1,2),floats(2,3),{Clip={1}}))
    "#).exec()
}

#[test]
fn feature_load_async_yields_for_objects_and_admitted_host_buffers() -> Result<()> {
    let (lua,w)=setup()?;
    let s=scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"]=json!({"featureTables":{
        "42":{"AssetId":42,"Schema":{"Name":"Velocity","Channels":[{"Name":"X","Dimensions":1}]},
            "RawFeatures":{"$buffer_hex":"0000803f00000040"},"Offset":{"$buffer_hex":"00000000"},
            "Scale":{"$buffer_hex":"0000803f"},"MetadataColumns":{"Label":["slow","fast"]}},
        "43":{"AssetId":42},
        "48":{"AssetId":48,"Schema":{"Name":"Packed","Channels":[
            {"Name":"Speed","Dimensions":1,"Encoding":"Float16"}]},
            "RawFeatures":{"$buffer_hex":"003c0040"},"Offset":{"$buffer_hex":"00000000"},
            "Scale":{"$buffer_hex":"00000040"},"MetadataColumns":{"Label":["slow","fast"]}},
        "46":{"AssetId":46,"Schema":{"Name":"Direction","Channels":[
            {"Name":"Facing","Dimensions":2,"Normalization":"UnitL2"},
            {"Name":"Height","Dimensions":1,"Normalization":"None"}]},
            "RawFeatures":{"$buffer_hex":"00002041000000000000803f000000000000803f0000803f"},
            "Offset":{"$buffer_hex":"000000000000000000000000"},
            "Scale":{"$buffer_hex":"000080400000804000008040"}},
        "44":{"AssetId":44,"Schema":{"Name":"Bad","Channels":[{"Name":"X","Dimensions":1}]},
            "RawFeatures":{"$buffer_hex":"00"},"Offset":{"$buffer_hex":"00000000"},
            "Scale":{"$buffer_hex":"0000803f"}}
    }});
    lua.load(r#"
        svc=game:GetService("FeatureMatchingService")
        local b=buffer.create(4)
        buffer.writef32(b,0,3)
        local t=svc:CreateTable({Name="Own",Channels={{Name="V",Dimensions=1}}},b,b,b)
        task.spawn(function() own=svc:LoadAsync(Content.fromObject(t)) end)
        task.spawn(function() host=svc:LoadAsync(Content.fromAssetId(42)) end)
        task.spawn(function() direction=svc:LoadAsync(Content.fromAssetId(46)) end)
        task.spawn(function() packed=svc:LoadAsync(Content.fromAssetId(48)) end)
        assert(not own and not host)
        t:Destroy()
    "#).exec()?;
    tick(&lua,&s);
    lua.load(r#"
        assert(own:GetSchemaName()=="Own" and buffer.readf32(own:GetFeatureRow(0),0)==3)
        assert(host:GetSchemaName()=="Velocity" and host:GetRowCount()==2)
        assert(host:GetMetadataRow(1).Label=="fast")
        assert(host:Search(host:GetFeatureRow(1)).Results[1].Row==1)
        assert(packed:GetRowCount()==2 and packed:GetMetadataRow(1).Label=="fast")
        assert(packed:GetChannels()[1].Encoding==Enum.FeatureChannelEncoding.Float16)
        local packedHit=packed:Search(host:GetFeatureRow(1)).Results[1]
        assert(packedHit.Row==1 and packedHit.Distance==0)
        assert(buffer.readf32(packed:StandardizeQuery(packed:GetFeatureRow(1)),0)==1)
        local q=buffer.create(12)
        buffer.writef32(q,0,1)
        buffer.writef32(q,8,3)
        assert(direction:GetChannels()[1].Normalization==Enum.FeatureNormalization.UnitL2)
        local match=direction:Search(q).Results[1]
        assert(match.Row==0 and match.Distance==2)
        assert(buffer.readf32(direction:StandardizeQuery(q),8)==3)
        for _,id in {43,44,45} do assert(not pcall(svc.LoadAsync,svc,Content.fromAssetId(id))) end
        assert(not pcall(svc.LoadAsync,svc,Content.fromObject(workspace)))
        assert(not pcall(svc.LoadAsync,svc,Content.fromUri("rbxassetid://42?invalid")))
        assert(not pcall(svc.LoadAsync,svc,{Uri="rbxassetid://42"}))
    "#).exec()
}

#[test]
fn feature_packed_rows_decode_mixed_widths_and_search_without_mutating_storage() -> Result<()> {
    let (lua,_w)=setup()?;
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        local enc=Enum.FeatureChannelEncoding
        local schema={Name="Mixed",Channels={
            {Name="A",Dimensions=1,Encoding=enc.Float16},
            {Name="B",Dimensions=1,Encoding=enc.Float32},
            {Name="C",Dimensions=2,Encoding=enc.Float16,Normalization=Enum.FeatureNormalization.UnitL2}
        }}
        local raw=buffer.create(20)
        local function row(i,a,b,c,d)
            buffer.writeu16(raw,i,a)
            buffer.writef32(raw,i+2,b)
            buffer.writeu16(raw,i+6,c)
            buffer.writeu16(raw,i+8,d)
        end
        row(0,0xc000,5.5,0x4200,0x4400)
        row(10,1,-3,0x7bff,0x8000)
        local offset,scale=buffer.create(16),buffer.create(16)
        for i=0,12,4 do buffer.writef32(scale,i,1) end
        local t=svc:CreateTable(schema,raw,offset,scale)
        buffer.fill(raw,0,0)
        local s=svc:Load(t:Clone())
        assert(s:GetRowCount()==2 and s:GetDimensionCount()==4)
        assert(s:GetChannels()[1].Encoding==enc.Float16)
        local rows=s:GetFeatureRows({1,0})
        assert(buffer.len(rows[1])==16 and buffer.readf32(rows[1],0)==2^-24)
        assert(buffer.readf32(rows[1],4)==-3 and buffer.readf32(rows[1],8)==65504)
        assert(1/buffer.readf32(rows[1],12)==-math.huge)
        assert(buffer.readf32(rows[2],0)==-2 and buffer.readf32(rows[2],4)==5.5)
        buffer.writef32(rows[2],8,30)
        buffer.writef32(rows[2],12,40)
        local batch=s:SearchBatch(rows)
        assert(batch[1].Results[1].Row==1 and batch[2].Results[1].Row==0)
        assert(batch[2].Results[1].Distance==0 and buffer.readf32(s:GetFeatureRow(0),8)==3)
        assert(not pcall(svc.CreateTable,svc,schema,buffer.create(19),offset,scale))
        buffer.writeu16(raw,0,0x7c00)
        local bad=svc:Load(svc:CreateTable(schema,raw,offset,scale))
        assert(not pcall(bad.Search,bad,rows[1]))
        assert(not pcall(bad.GetFeatureRow,bad,0))
        schema.Channels[1].Encoding=Enum.FeatureNormalization.None
        assert(not pcall(svc.CreateTable,svc,schema,raw,offset,scale))
    "#).exec()
}

#[test]
fn feature_channel_modes_apply_to_queries_rows_and_batch_costs() -> Result<()> {
    let (lua,_w)=setup()?;
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        local function floats(...)
            local b=buffer.create(select('#',...)*4)
            for i,n in {...} do buffer.writef32(b,(i-1)*4,n) end
            return b
        end
        local modes=Enum.FeatureNormalization
        local schema={Name="Tracking",Channels={
            {Name="Heading",Dimensions=2,Normalization=modes.UnitL2},
            {Name="Speed",Dimensions=1,Normalization=modes.StandardScore},
            {Name="Height",Dimensions=1,Normalization=modes.None},
        }}
        local raw=floats(30,40,6,5, 4,-3,8,5, 0,0,8,5)
        local offset,scale=floats(1,1,4,2),floats(2,2,2,4)
        local t=svc:CreateTable(schema,raw,offset,scale)
        local s=svc:Load(t:Clone())
        assert(s:GetChannels()[1].Normalization==modes.UnitL2)
        local q=floats(3,4,8,5)
        local b=s:StandardizeQuery(q)
        assert(math.abs(buffer.readf32(b,0)-.6)<1e-6 and math.abs(buffer.readf32(b,4)-.8)<1e-6)
        assert(buffer.readf32(b,8)==2 and buffer.readf32(b,12)==5)
        local p=svc:CreateSearchParams()
        p.MaxResults=3
        p.ReturnChannelCosts=true
        p:SetChannelWeights({Speed=.25})
        local batch=s:SearchBatch({q,floats(0,0,8,5),floats(4,-3,8,5)},p)
        local a=batch[1].Results
        assert(a[1].Row==0 and a[1].Distance==.5 and a[1].ChannelCosts.Speed==.25)
        assert(a[2].Row==2 and a[2].Distance==1 and math.abs(a[3].ChannelCosts.Heading-2)<1e-6)
        assert(batch[2].Results[1].Row==2 and batch[3].Results[1].Row==1)
        assert(buffer.readf32(s:GetFeatureRow(0),0)==30)
        schema.Channels[1].Normalization=Enum.FeatureSelectionMode.WeightedRandom
        assert(not pcall(svc.CreateTable,svc,schema,raw,offset,scale))
    "#).exec()
}

#[test]
fn feature_host_rejects_ambiguous_keys_and_invalid_transforms() -> Result<()> {
    let (lua,w)=setup()?;
    let mut tables=json!({});
    for (i,(key,scale)) in [
        ("0","0000803f"), ("01","0000803f"), ("9007199254740992","0000803f"),
        ("2","00000000"), ("3","0000807f"), ("4","00"),
    ].into_iter().enumerate() {
        let id=100+i;
        tables[id.to_string()]=json!({
            "AssetId":id,"Schema":{"Name":"X","Channels":[{"Name":"X","Dimensions":1}]},
            "RawFeatures":{"$buffer_hex":"00000000"},"Offset":{"$buffer_hex":"00000000"},
            "Scale":{"$buffer_hex":"0000803f"},
            "Normalizations":{(key):{"Offset":{"$buffer_hex":"00000000"},"Scale":{"$buffer_hex":scale}}}
        });
    }
    w.borrow_mut().snapshot["client_api"]=json!({"featureTables":tables});
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        for id=100,105 do
            local ok,err=pcall(svc.LoadAsync,svc,Content.fromAssetId(id))
            assert(not ok and string.find(tostring(err),"feature"),tostring(err))
        end
    "#).exec()
}

#[test]
fn feature_host_normalizations_are_scoped_to_each_search_plan() -> Result<()> {
    let (lua,w)=setup()?;
    let s=scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"]=json!({"featureTables":{
        "47":{"AssetId":47,"Schema":{"Name":"Motion","Channels":[{"Name":"XY","Dimensions":2}]},
            "RawFeatures":{"$buffer_hex":"0000004000000000000000000000803f"},
            "Offset":{"$buffer_hex":"0000000000000000"},"Scale":{"$buffer_hex":"0000803f0000803f"},
            "Normalizations":{"4294967297":{"Offset":{"$buffer_hex":"0000803f00000000"},
                "Scale":{"$buffer_hex":"000080400000803f"}}}}
    }});
    lua.load(r#"
        svc=game:GetService("FeatureMatchingService")
        task.spawn(function() host=svc:LoadAsync(Content.fromAssetId(47)) end)
    "#).exec()?;
    tick(&lua,&s);
    lua.load(r#"
        local q=buffer.create(8)
        local named,default=svc:CreateSearchParams(),svc:CreateSearchParams()
        named.NormalizationKey=4294967297
        named.ReturnChannelCosts=true
        local hit=host:Search(q,named).Results[1]
        assert(hit.Row==0 and hit.Distance==.5 and hit.ChannelCosts.XY==.25)
        local batch=host:SearchBatch({q,q},nil,{default,named})
        assert(batch[1].Results[1].Row==1 and batch[2].Results[1].Row==0)
        named.MaxDistance=.4
        assert(#host:SearchBatch({q},named)[1].Results==0)
        named.NormalizationKey=1
        assert(not pcall(host.Search,host,q,named))
        assert(host:Search(q).Results[1].Row==1)
        assert(buffer.readf32(host:StandardizeQuery(q),0)==0)
    "#).exec()
}

#[test]
fn local_feature_search_ranks_filters_and_batches_independent_queries() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        local function floats(...)
            local b=buffer.create(select('#',...)*4)
            for i,n in {...} do buffer.writef32(b,(i-1)*4,n) end
            return b
        end
        local t=svc:CreateTable({Name="Motion",Channels={{Name="X",Dimensions=1},{Name="Y",Dimensions=1}}},
            floats(0,2,4,0,0,1,0,1),floats(2,1),floats(2,1),
            {Surface={"Road","Road","Grass","Grass"},Clip={{1},{2},{3},{4}}})
        local s=svc:Load(t)
        local q=floats(0,0)
        local standardized=s:StandardizeQuery(q)
        assert(buffer.readf32(standardized,0)==-1 and buffer.readf32(q,0)==0)
        assert(s:Search(q).Results[1].Row==2)
        local p=svc:CreateSearchParams()
        p.MaxResults=2
        p.ReturnChannelCosts=true
        p:SetChannelWeights({X=.0625})
        p:SetReturnedFields({"Clip"})
        local hits=s:Search(q,p).Results
        assert(#hits==2 and hits[1].Row==1 and hits[2].Row==2)
        assert(hits[1].Distance==.5 and hits[1].ChannelCosts.X==.25)
        hits[1].Metadata.Clip[1]=100
        assert(s:GetMetadataRow(1).Clip[1]==2 and hits[1].Metadata.Surface==nil)
        p:SetFilters({Surface={"Road"}})
        p.MaxDistance=.25
        assert(#s:Search(q,p).Results==0)
        local batch=s:SearchBatch({q,floats(4,0)},p)
        assert(#batch[1].Results==0 and batch[2].Results[1].Row==1)
        local other=svc:CreateSearchParams()
        batch=s:SearchBatch({q,q},p,{other,p})
        assert(batch[1].Results[1].Row==2 and #batch[2].Results==0)
        assert(not pcall(s.Search,s,buffer.create(4)))
        assert(not pcall(s.Search,s,q,{}))
        assert(not pcall(s.SearchBatch,s,{q,q},p,{other}))
        local exact=svc:Load(svc:CreateTable({Name="X",Channels={{Name="X",Dimensions=1}}},
            floats(1,8,2,4,3),floats(0),floats(3.5)))
        other.MaxDistance=0
        assert(exact:Search(floats(1),other).Results[1].Distance==0)
        other.MaxDistance=math.huge
        other.MaxResults=3
        local nearest=exact:Search(floats(3),other).Results
        assert(nearest[1].Row==4 and nearest[2].Row==2 and nearest[3].Row==3)
        other.SelectionMode=Enum.FeatureSelectionMode.WeightedRandom
        other.SelectionSeed=42
        local a,b=exact:Search(floats(2),other),exact:Search(floats(2),other)
        assert(#a.Results==3)
        for i,v in a.Results do assert(v.Row==b.Results[i].Row) end
        p.MaxDistance=math.huge
        p.AnchorRow=3
        p.AnchorIgnoresTagFilters=true
        p.AnchorCostScale=0
        assert(s:Search(q,p).Results[1].Row==3)
        assert(not pcall(s.Search,s,floats(0/0,0)))
    "#).exec()
}

#[test]
fn feature_search_parameters_keep_independent_typed_snapshots() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local svc=game:GetService("FeatureMatchingService")
        local p,q=svc:CreateSearchParams(),svc:CreateSearchParams()
        assert(p~=q and p.ClassName=="FeatureSearchParams" and p:IsA("Object"))
        p.AnchorCostScale,p.AnchorIgnoresTagFilters,p.AnchorRow=.3,true,11
        p.MaxDistance,p.MaxResults,p.NormalizationKey=4.5,8,4294967297
        p.ReturnChannelCosts,p.SelectionMode=true,Enum.FeatureSelectionMode.WeightedRandom
        p.SelectionSeed,p.SelectionTemperature=4294967298,.5
        assert(p.MaxResults==8 and p.NormalizationKey==4294967297 and p.SelectionSeed==4294967298)
        assert(p.SelectionMode==Enum.FeatureSelectionMode.WeightedRandom and p.ReturnChannelCosts)
        assert(p.AnchorIgnoresTagFilters and p.AnchorRow==11 and math.abs(p.AnchorCostScale-.3)<.00001)
        assert(p.SelectionTemperature==.5 and p.MaxDistance==4.5)
        p.MaxDistance=math.huge
        assert(p.MaxDistance==math.huge)
        assert(not pcall(function() p.AnchorRow=2^32 end) and p.AnchorRow==11)
        assert(not pcall(function() p.SelectionTemperature=0/0 end))
        assert(not pcall(function() p.ClassName="Folder" end))
        local weights={Speed=.5,Facing=2}
        local filters={Surface={"Grass","Stone"}}
        p:SetChannelWeights(weights)
        p:SetFilters(filters)
        p:SetReturnedFields({"Clip","Time"})
        p:SetCostBiases({{Tag="Idle",Bias=.2}})
        weights.Speed=100
        filters.Surface[1]="Water"
        p:GetCostBiases()[1].Tag="Other"
        p:GetReturnedFields()[1]="Other"
        assert(p:GetChannelWeights().Speed==.5 and p:GetFilters().Surface[1]=="Grass")
        assert(p:GetCostBiases()[1].Tag=="Idle" and p:GetReturnedFields()[1]=="Clip")
        assert(next(q:GetFilters())==nil and #q:GetReturnedFields()==0)
        local cyclic={}
        cyclic.loop=cyclic
        assert(not pcall(p.SetFilters,p,cyclic))
        assert(not pcall(p.SetChannelWeights,p,{Speed="bad"}))
        assert(not pcall(p.SetReturnedFields,p,{[2]="hole"}))
        assert(not pcall(function() p.SelectionMode=Enum.CreatorType.User end))
        assert(not pcall(function() p.ReturnChannelCosts=1 end))
        assert(p:GetFilters().Surface[1]=="Grass" and p:GetChannelWeights().Speed==.5)
        p:SetFilters({})
        assert(next(p:GetFilters())==nil)
    "#).exec()
}

#[test]
fn recommendation_preferences_and_owned_visibility_survive_host_projection() -> Result<()> {
    let (lua, w) = setup()?;
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    world::set_engine_property(&w, &game, "GameId", json!(12), None)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({"recommendations":{"7":{
        "PlayerOwnedItems":{"UniverseId":12,"UserId":7,"data":[{
            "ItemId":"A","TracingId":"trace","ReferenceId":"own",
            "Creator":{"CreatorType":"User","CreatorId":7},"Visibility":"Private",
            "Attributes":[{"Text":"hello","PrivateField":"hidden"}],"CustomTags":["red"]
        }]},
        "RecentlyAdded":{"UniverseId":12,"UserId":7,"data":[{
            "ItemId":"B","TracingId":"t","ReferenceId":"other","Visibility":"Private"
        }]}
    }}});
    lua.load(r#"
        local svc=game:GetService("RecommendationService")
        local action=Enum.RecommendationPreferenceType.AddMute
        local target=Enum.RecommendationPreferenceTargetType.CustomTag
        svc:LogPreferenceEvent(action,target,"red","","")
        svc:LogPreferenceEvent(action,target,"red","trace","A")
        local request={ConfigName="PlayerOwnedItems",LocationId="Gallery"}
        local pages=svc:GenerateItemListAsync(request)
        local row=pages:GetCurrentPage()[1]
        assert(row.Visibility==Enum.RecommendationItemVisibility.Private)
        assert(row.Attributes[1].PrivateField==nil)
        row.Attributes[1].Text="edited"
        row.CustomTags[1]="edited"
        local again=pages:GetCurrentPage()[1]
        assert(again.Attributes[1].Text=="hello" and again.CustomTags[1]=="red")
        request.ConfigName="RecentlyAdded"
        assert(not pcall(svc.GenerateItemListAsync,svc,request))
    "#).exec()?;
    let world = w.borrow();
    let events = world.effects["client_analytics"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["TracingId"], "");
    assert_eq!(events[0]["ItemId"], "");
    assert_eq!(events[1]["TracingId"], "trace");
    assert_eq!(events[1]["ItemId"], "A");
    Ok(())
}

#[test]
fn recommendation_pages_follow_ranked_session_data_and_recheck_scope() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    world::set_engine_property(&w, &game, "GameId", json!(12), None)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "recommendations":{"7":{"MaximizeEngagement":{
            "UniverseId":12,"UserId":7,"data":[
                {"ItemId":"B","ReferenceId":"b","TracingId":"t","Internal":"drop",
                 "Creator":{"CreatorId":23,"CreatorType":"User"},"CustomTags":["race"],
                 "Attributes":[{"AssetId":42,"Text":"test","Hidden":true}]},
                {"ItemId":"A","ReferenceId":"a","TracingId":"u"}
            ],"nextPageCursor":"tail"
        }}},"recommendationPages":{"7":{"tail":{"UniverseId":12,"UserId":8,
            "ConfigName":"MaximizeEngagement","data":[]}}}
    });
    lua.load(r#"
        rec=game:GetService("RecommendationService")
        query={ConfigName="MaximizeEngagement",LocationId="Lobby",PageSize=1}
        task.spawn(function() pages=rec:GenerateItemListAsync(query) end)
        assert(pages==nil)
        query.PageSize=2
    "#).exec()?;
    tick(&lua,&s);
    lua.load(r#"
        assert(pages:IsA("RecommendationPages") and pages:IsA("Pages") and not pages.IsFinished)
        local rows=pages:GetCurrentPage()
        assert(#rows==1 and rows[1].ItemId=="B" and not rows[1].Internal)
        assert(rows[1].Creator.CreatorType==Enum.CreatorType.User and rows[1].Attributes[1].Hidden==nil)
        rows[1].Attributes[1].Text="changed"
        assert(pages:GetCurrentPage()[1].Attributes[1].Text=="test")
        pages:AdvanceToNextPageAsync()
        assert(pages:GetCurrentPage()[1].ItemId=="A")
        assert(not pcall(pages.AdvanceToNextPageAsync,pages))
        assert(pages:GetCurrentPage()[1].ItemId=="A" and not pages.IsFinished)
        rec:LogActionEvent(Enum.RecommendationActionType.Play,"B","t",{Weight=2,Internal="drop"})
        rec:LogImpressionEvent(Enum.RecommendationImpressionType.View,"B","t",{Duration=3})
        rec:LogPreferenceEvent(Enum.RecommendationPreferenceType.AddFollow,Enum.RecommendationPreferenceTargetType.User,"23")
        assert(not pcall(rec.RemoveItemAsync,rec,"B"))
        assert(not pcall(rec.GetRecommendationItemAsync,rec,"B"))
        query.LocationId="Other"
        assert(not pcall(rec.GenerateItemListAsync,rec,query))
    "#).exec()?;
    {
        let w = w.borrow();
        let events = w.effects["client_analytics"].as_array().unwrap();
        assert_eq!(events.len(),3);
        assert_eq!(events[0]["Type"],"Play");
        assert_eq!(events[0]["Weight"].as_f64(),Some(2.));
        assert!(events[0].get("Internal").is_none());
    }
    w.borrow_mut().snapshot["client_api"]["recommendationPages"]["7"]["tail"] = json!({
        "UniverseId":12,"UserId":7,"ConfigName":"MaximizeEngagement",
        "data":[{"ItemId":"C","ReferenceId":"c","TracingId":"v"}]
    });
    lua.load("pages:AdvanceToNextPageAsync(); assert(pages.IsFinished and pages:GetCurrentPage()[1].ItemId=='C')").exec()?;
    world::set_engine_property(&w, "player", "UserId", json!(8), None)?;
    lua.load("assert(not pcall(pages.GetCurrentPage,pages))").exec()
}

#[test]
fn private_catalog_pages_recheck_access_and_player_before_reading_cached_rows() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let rows: Vec<_> = (1..=51).map(|id| json!({"AssetId":id,"AssetTypeId":24,"Name":"Walk"})).collect();
    w.borrow_mut().snapshot["client_api"] = json!({
        "inventoryAccess":true,"inventory":rows,"outfits":[{"Id":4,"Name":"Fit"}],
        "animations":{"42":[{"Id":7,"Name":"Public"}]}
    });
    lua.load(r#"
        local a=game:GetService("AvatarEditorService")
        local clips=game:GetService("AnimationClipProvider")
        private={a:GetInventoryAsync({}),a:GetOutfitsAsync(),clips:GetAnimationsAsync(19)}
        public=clips:GetAnimationsAsync(42)
        function checkDenied()
            for i,page in private do
                assert(not pcall(page.GetCurrentPage,page),"stale read "..i)
                assert(not pcall(page.AdvanceToNextPageAsync,page),"stale advance "..i)
            end
            assert(public:GetCurrentPage()[1].Id==7)
        end
        assert(#private[1]:GetCurrentPage()==50 and not private[1].IsFinished)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["inventoryAccess"] = json!(false);
    lua.load("checkDenied()").exec()?;
    w.borrow_mut().snapshot["client_api"]["inventoryAccess"] = json!(true);
    world::set_engine_property(&w, "player", "UserId", json!(20), None)?;
    lua.load("checkDenied()").exec()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    lua.load(r#"
        for _,i in {1,3} do
            local page=private[i]
            assert(page:GetCurrentPage()[1].AssetId==1)
            page:AdvanceToNextPageAsync()
            assert(page.IsFinished and page:GetCurrentPage()[1].AssetId==51)
        end
    "#).exec()
}

#[test]
fn inventory_and_outfit_pages_resolve_only_authorized_local_references() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "inventory":{"data":[11,{"AssetId":12,"IsFavorite":true,"Name":"mine"},13,14,11,16]},
        "items":{"11":{"Name":"Cap","AssetType":"Hat","Internal":"hidden"},
                 "12":{"Name":"Walk","AssetTypeId":24},"13":{"Id":99,"AssetType":"Hat"},
                 "15":{"Name":"Not owned","AssetType":"Hat"}},
        "productInfo":{"Asset":{"14":{"AssetId":14,"Name":"Brim","AssetTypeId":8},
                                "16":{"AssetId":16,"TargetId":99,"AssetTypeId":8}}},
        "outfits":[5,{"Id":6,"Source":"Purchased"}],
        "outfitDetails":{"5":{"Name":"Fit","Source":"Created","Type":"Avatar","Private":1}},
        "outfitAvatar":{"6":{"outfitModel":{"id":6,"name":"Boots","type":"Shoes","assets":[]}}}
    });
    lua.load(r#"
        local a=game:GetService("AvatarEditorService")
        assert(not pcall(a.GetInventoryAsync,a,{}))
        assert(not pcall(a.GetOutfitsAsync,a))
        assert(not pcall(a.GetFavoriteAsync,a,12,Enum.AvatarItemType.Asset))
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["inventoryAccess"] = json!(true);
    lua.load(r#"
        local a=game:GetService("AvatarEditorService")
        local page=a:GetInventoryAsync({Enum.AvatarAssetType.Hat})
        local rows=page:GetCurrentPage()
        assert(#rows==3 and rows[1].Name=="Cap" and rows[2].Name=="Brim" and rows[3].Id==11)
        assert(rows[1].Internal==nil)
        rows[1].Name="edited"
        assert(rows[3].Name=="Cap" and page:GetCurrentPage()[1].Name=="Cap")
        assert(a:GetFavorite(12,Enum.AvatarItemType.Asset))
        assert(not a:GetFavorite(15,Enum.AvatarItemType.Asset))
        local animations=game:GetService("AnimationClipProvider"):GetAnimationsAsync(19):GetCurrentPage()
        assert(#animations==1 and animations[1].Name=="mine")
        local fits=a:GetOutfits(Enum.OutfitSource.Created):GetCurrentPage()
        assert(#fits==1 and fits[1].Name=="Fit" and fits[1].Private==nil)
        local boots=a:GetOutfitsAsync(Enum.OutfitSource.Purchased):GetCurrentPage()
        assert(#boots==1 and boots[1].Name=="Boots" and boots[1].Assets==nil)
    "#).exec()
}

#[test]
fn client_catalogs_respect_user_choices_and_missing_items() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "animations":{"5":[{"Id":9}]},"enemies":{"3":[{"Id":4}]},
        "bundles":{"1":{"Id":1}},"packages":{"2":[6,7]},
        "audioMetadata":{"4":{"Title":"tone"}},"favorites":{"Asset":{"4":true}},
        "items":{"4":{"Id":4}},"outfitDetails":{"8":{"Name":"fit"}},
        "inventoryAccess":true,"headShapes":[{"Name":"round"}],
        "recommendedAssets":{"Hat":{"0":[{"Id":8}]}},"recommendedBundles":{"1":[{"Id":3}]},
        "freeDecals":[{"Name":"Ocean"}]
    });
    lua.load(r#"
        for _,class in {"AnimationClipProvider","KeyframeSequenceProvider"} do
            local result=game:GetService(class):GetAnimationsAsync(5)
            assert(result:IsA("InventoryPages") and result:GetCurrentPage()[1].Id==9)
        end
        assert(game:GetService("GroupService"):GetEnemiesAsync(3):GetCurrentPage()[1].Id==4)
        assert(assets:GetBundleDetailsAsync(1).Id==1 and assets:GetAssetIdsForPackageAsync(2)[2]==7)
        assert(assets:GetAudioMetadataAsync({"rbxassetid://4"})[1].Title=="tone")
        local status=assets:CreateAssetVersionAsync(Instance.new("Model"),Enum.AssetType.Model,1)
        assert(status==Enum.CreateAssetResult.PermissionDenied)
        assert(game:GetService("InsertService"):GetFreeDecalsAsync("OCE",0)[1].Results[1].Name=="Ocean")
        local a=game:GetService("AvatarEditorService")
        local kind=Enum.AvatarItemType.Asset
        assert(a:GetFavoriteAsync(4,kind) and not a:GetFavoriteAsync(5,kind))
        assert(a:GetItemDetailsAsync(4,kind).Id==4 and not pcall(a.GetItemDetailsAsync,a,5,kind))
        assert(#a:GetBatchItemDetailsAsync({5,4,5},kind)==1)
        assert(#a:GetBatchItemDetailsAsync(table.create(100,4),kind)==100)
        assert(not pcall(a.GetBatchItemDetailsAsync,a,table.create(101,4),kind))
        assert(not pcall(a.GetBatchItemDetailsAsync,a,{},Enum.AssetType.Hat))
        assert(a:GetOutfitDetailsAsync(8).Name=="fit")
        assert(a:GetHeadShapesAsync()[1]=="round")
        assert(a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat)[1].Id==8)
        assert(a:GetRecommendedBundlesAsync(1)[1].Id==3)
    "#).exec()
}

#[test]
fn experience_rating_requires_host_outcome() -> Result<()> {
    use crate::rust_host::{rating_host as host, scheduler};
    use std::time::{Duration, Instant};
    let (lua, _w) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        social=game:GetService("SocialService")
        rating=Enum.ExperienceRatingResult
        assert(social:PromptRateExperienceAsync()==rating.NotAllowed)
        assert(not pcall(social.PromptRateExperienceAsync,workspace))
        function ask()
            result=nil
            task.spawn(function() result=social:PromptRateExperienceAsync() end)
        end
    "#).exec()?;
    host::configure(&lua, true);
    for (i, expected) in ["Completed","Dismissed","Failed","Failed"].into_iter().enumerate() {
        lua.load("ask()").exec()?;
        tick(&lua, &s);
        let request = host::take(&lua).expect("pending prompt");
        assert!(host::take(&lua).is_none());
        lua.load(r#"
            duplicate=nil
            task.spawn(function() duplicate=social:PromptRateExperienceAsync() end)
        "#).exec()?;
        tick(&lua, &s);
        lua.load("assert(duplicate==rating.NotAllowed)").exec()?;
        assert!(host::take(&lua).is_none());
        lua.load("assert(result==nil)").exec()?;
        match i {
            0 => assert!(request.complete(host::Outcome::Completed)),
            1 => assert!(request.complete(host::Outcome::Dismissed)),
            2 => drop(request),
            _ => {
                host::configure(&lua, false);
                assert!(!request.complete(host::Outcome::Completed));
            }
        }
        let report = scheduler::step(&lua, &s, Instant::now()+Duration::from_secs(1), Duration::from_millis(60));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        lua.load(format!("assert(result==rating.{expected}, tostring(result))")).exec()?;
    }
    Ok(())
}

#[test]
fn notifications_and_offline_consent_have_terminal_events() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "myGroups":{"9":true},"canPromptOptIn":true,"callInvites":{"7":true},
        "rsvp":{"abc":"Going"},"upcomingEvents":[
            {"Id":"abc","Title":"summer","StartTime":4102444800_i64,"EndTime":4102531200_i64},
            {"Id":"expired","Title":"old","StartTime":1,"EndTime":2}
        ]
    });
    lua.load(r#"
        local me=game.Players.LocalPlayer
        local notifications=game:GetService("ExperienceNotificationService")
        assert(notifications:CanPromptOptInAsync())
        notifications.OptInPromptClosed:Connect(function() closed=true end)
        notifications:PromptOptIn()
        local s=game:GetService("SocialService")
        s.PhoneBookPromptClosed:Connect(function(p) phone=p end)
        s.ShareSheetClosed:Connect(function(p) sheet=p end)
        assert(s:CanSendCallInviteAsync(me))
        assert(s:GetEventRsvpStatusAsync("abc")==Enum.RsvpStatus.Going)
        assert(s:PromptRsvpToEventAsync("abc")==Enum.RsvpStatus.Going)
        assert(s:GetExperienceEventAsync("abc").Title=="summer" and #s:GetUpcomingExperienceEventsAsync()==1)
        assert(#s:GetPartyAsync("missing")==0)
        s:ShowSelfView()
        s:HideSelfView()
        s:PromptFeedbackSubmissionAsync({})
        s:PromptPhoneBook(me,"test")
        local accepted,why=s:PromptLinkSharingAsync(me,{})
        assert(accepted==false and #why>0)
        local shared,reason=s:PromptLinkSharing(me,{})
        assert(shared==false and #reason>0)
        assert(game:GetService("TeleportService"):PromptExperienceDetailsAsync(me,7)==Enum.PromptExperienceDetailsResult.PromptClosed)
        local group=game:GetService("GroupService")
        assert(group:PromptJoinAsync(9)==Enum.GroupMembershipStatus.AlreadyMember)
        assert(group:PromptJoinAsync(10)==Enum.GroupMembershipStatus.None)
        me:PromptAgeCheck()
        local gui=game:GetService("GuiService")
        local d=Instance.new("HumanoidDescription")
        gui:InspectPlayerFromUserId(7)
        gui:CloseInspectMenu()
        gui:InspectPlayerFromHumanoidDescription(d,"Test")
        gui:CloseInspectMenu()
        local a=game:GetService("AvatarEditorService")
        local rig=Enum.HumanoidRigType.R15
        denials=0
        for _,event in {a.PromptCreateOutfitCompleted,a.PromptRenameOutfitCompleted,
            a.PromptDeleteOutfitCompleted,a.PromptSaveAvatarCompleted,a.PromptSetFavoriteCompleted,a.PromptUpdateOutfitCompleted} do
            event:Connect(function(result)
                assert(result==Enum.AvatarPromptResult.PermissionDenied)
                denials+=1
            end)
        end
        a:PromptCreateOutfit(d,rig,{},Enum.OutfitType.All)
        a:PromptDeleteOutfit(9)
        a:PromptRenameOutfit(9)
        a:PromptSaveAvatar(d,rig)
        a:PromptSetFavorite(9,Enum.AvatarItemType.Asset,true)
        a:PromptUpdateOutfit(9,d,rig)
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(denials==6 and closed and phone==game.Players.LocalPlayer and sheet==phone)")
        .exec()
}

#[test]
fn legacy_game_pass_uses_scoped_asset_records_and_typed_inventory() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "passOwnership":{"7":{"3":{"IsOwned":true}}},
        "assetOwnership":{"7":{
            "4":{"IsOwned":true,"AssetTypeId":34},
            "5":{"IsOwned":false},
            "6":{"IsOwned":true,"UserId":8},
            "7":{"IsOwned":true,"AssetTypeId":8}
        }},
        "inventoryAccess":true,
        "inventory":{"data":[3,{"AssetId":5,"AssetTypeId":34},{"AssetId":6,"AssetTypeId":34}],
            "nextPageCursor":"more"},
        "inventoryPages":{"more":{"UserId":7,"data":[{"assetId":8,"assetType":"GamePass"}]}}
    });
    lua.load(r#"
        me=game.Players.LocalPlayer
        legacy=game:GetService("GamePassService")
        local check=legacy.PlayerHasPass
        assert(check==legacy.PlayerHasPass)
        assert(not pcall(check,game,me,4))
        assert(not pcall(check,legacy,workspace,4))
        assert(not pcall(check,legacy,me,-1))
        for id=3,8 do assert(check(legacy,me,id)==(id==4 or id==8),id) end
        assert(game:GetService("MarketplaceService"):PlayerOwnsAsset(me,7))
        task.spawn(function() result=legacy:PlayerHasPass(me,8) end)
        assert(result==nil)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["inventoryAccess"] = json!(false);
    tick(&lua, &s);
    lua.load("assert(result==false and not legacy:PlayerHasPass(me,8))").exec()
}

#[test]
fn commerce_prompts_close_locally_and_recheck_host_decisions() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    world::set_engine_property(&w, &game, "GameId", json!(12), None)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "commerceEligibility":{"7":true},
        "commerceBrowserUrls":{"12":["https://shop.example/item"],"13":["https://shop.example/other"]},
        "commerceProducts":{"12":{
            "123":{"IsForSale":true,"Item":{"IsPurchasable":true}},
            "124":{"IsForSale":false,"Item":{}},
            "125":{"IsForSale":true,"Item":{"IsPurchasable":false}}
        }}
    });
    lua.load(r#"
        store=game:GetService("CommerceService")
        me=game.Players.LocalPlayer
        closed={}
        store.PromptCommerceProductPurchaseFinished:Connect(function(...)
            table.insert(closed,table.pack(...))
        end)
        local other=Instance.new("Player")
        assert(not pcall(store.PromptCommerceProductPurchase,store,other,"123"))
        assert(not pcall(store.PromptRealWorldCommerceBrowser,store,other,"https://shop.example/item"))
        assert(not pcall(store.PromptCommerceProductPurchase,store,me,"COM-0"))
        for _,url in {"https://shop.example/other","https://shop.example/item?private=x",
                      "https://shop.example.evil/item","http://shop.example/item"} do
            store:PromptRealWorldCommerceBrowser(me,url)
        end
        store:PromptRealWorldCommerceBrowser(me,"https://shop.example/item")
        store:PromptCommerceProductPurchase(me,"124")
        store:PromptCommerceProductPurchase(me,"125")
        assert(select('#',store:PromptCommerceProductPurchase(me,"COM-123"))==0)
        store:PromptCommerceProductPurchase(me,"123")
    "#).exec()?;
    tick(&lua, &s);
    w.borrow_mut().snapshot["client_api"]["commerceEligibility"]["7"] = json!(false);
    lua.load(r#"
        store:PromptCommerceProductPurchase(me,"123")
        store:PromptRealWorldCommerceBrowser(me,"https://shop.example/item")
    "#).exec()?;
    tick(&lua, &s);
    lua.load(r#"
        assert(#closed==2,#closed)
        for i,id in {"COM-123","123"} do
            assert(closed[i].n==2 and closed[i][1]==me and closed[i][2]==id)
        end
    "#).exec()?;
    let w = w.borrow();
    let rows = w.effects["client_ui"].as_array().unwrap();
    assert_eq!(rows.len(),3);
    assert!(rows.iter().all(|r| r["status"]=="dismissed" && !r.to_string().contains("shop.example")));
    assert!(!w.effects.contains_key("remote_server_events"));
    Ok(())
}

#[test]
fn commerce_status_is_separate_from_local_prompts() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "productScore":{"2":5},"topProducts":{"Asset":[{"Id":1},{"Id":2}]},
        "transferEligibility":{"7":{"8":"SenderNotEligible"}},"passOwnership":{"7":{"3":{"IsOwned":true}}},
        "subscriptionProduct":{"demo":{"Name":"Basic"}},"robloxSubscription":{"7":{"IsSubscribed":false}},
        "subscription":{"7":{"demo":{"IsRenewing":false,"IsSubscribed":false}}},
        "subscriptionPayments":{"7":{"demo":[]}}
    });
    lua.load(r#"
        local me=game.Players.LocalPlayer
        local store=game:GetService("MarketplaceService")
        store.PromptRobloxSubscriptionPurchaseFinished:Connect(function(p,ok) declined=p==me and not ok end)
        assert(store:CanUsersTransferRobuxAsync(me,8)==Enum.RobuxTransferEligibility.SenderNotEligible)
        assert(store:GetPassOwnershipAsync(me,3).IsOwned)
        assert(store:GetSubscriptionProductInfoAsync("demo").Name=="Basic")
        assert(store:GetRobloxSubscriptionDetailsAsync(me).IsSubscribed==false)
        assert(not store:GetUserSubscriptionStatusAsync(me,"demo").IsSubscribed)
        for _,name in {"GetUserSubscriptionDetailsAsync","GetUserSubscriptionPaymentHistoryAsync"} do
            local ok,err=pcall(store[name],store,me,"demo")
            assert(not ok and string.find(err,"server",1,true),tostring(err))
        end
        assert(store:RecommendTopProductsAsync({Enum.InfoType.Asset})[1].Id==2)
        store:OpenShop(me)
        store:PromptCancelSubscription(me,"demo")
        store:PromptRobloxSubscriptionPurchase(me)
        store:PromptVIPServerPurchase(me)
        assert(not store:GetUserSubscriptionStatusAsync(me,"demo").IsSubscribed)
        local ad=game:GetService("AdService")
        local button=Instance.new("TextButton")
        ad:RegisterAdOpportunityAsync(button,1)
        ad:RegisterDisclosureButton(button,"placement")
        ad:RegisterImpressionSource(button,"placement")
        ad:UnregisterAdOpportunity(button)
        button:Destroy()
        assert(not pcall(ad.RegisterDisclosureButton,ad,Instance.new("Part"),"invalid"))
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(declined)").exec()?;
    let w = w.borrow();
    assert_eq!(w.effects["client_ui"].as_array().unwrap().len(), 4);
    assert!(w.effects["client_ui"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["status"] == "dismissed"));
    Ok(())
}

#[test]
fn analytics_preserves_fields_and_is_bounded() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    lua.load(
        r#"
        local p=game.Players.LocalPlayer
        local a=game:GetService("AnalyticsService")
        local timestamp=a:GetDurationLoggerTimestamp()
        a:LogEconomyEvent(p,Enum.AnalyticsEconomyFlowType.Sink,"coin",2,4,"shop","hat")
        a:LogFunnelStepEvent(p,"walk")
        a:LogJourneyEvent(p,"game","start","session")
        a:LogOnboardingFunnelStepEvent(p,1,"enter")
        a:LogProgressionCompleteEvent(p,"p",1,"done")
        a:LogProgressionEvent(p,"p",Enum.AnalyticsProgressionType.Start,2)
        a:LogProgressionFailEvent(p,"p",2)
        assert(a:GetDurationLoggerTimestamp()>=timestamp)
        for i=1,100 do a:LogCustomEvent(p,"action",i) end
    "#,
    )
    .exec()?;
    let w = w.borrow();
    let records = &w.effects["client_analytics"];
    assert_eq!(records.as_array().unwrap().len(), 64);
    assert_eq!(records[0]["flow"], "Sink");
    assert_eq!(records[1]["step"].as_f64(), Some(1.0));
    assert_eq!(records[2]["session"], "session");
    assert_eq!(records[5]["status"], "Start");
    assert_eq!(records[6]["level"].as_f64(), Some(2.0));
    Ok(())
}

#[test]
fn status_queries_use_session_values_and_independent_memory_counters() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(7), None)?;
    {
        let mut w = w.borrow_mut();
        w.snapshot["friends"] = json!([9]);
        w.snapshot["groups"] = json!({"8":{"rank":2}});
        w.snapshot["client_api"] = json!({"teamTest":true,"profile":{"7":{"Description":"Hello"}},
            "friendsInUniverse":{"7":[{"VisitorId":9}]},"friendsWhoPlayed":{"7":[9]}});
    }
    lua.load(
        r#"
        local p=game.Players.LocalPlayer
        local profile,extra=game.Players:GetProfileConfigurationFromUserIdAsync(7)
        assert(profile.Description=="Hello" and extra==nil)
        assert(p:IsFriendsWithAsync(9) and not p:IsFriendsWithAsync(7))
        assert(p:IsInGroupAsync(8))
        assert(#p:GetFriendsInServerAsync()==0 and p:GetFriendsInUniverseAsync()[1].VisitorId==9)
        assert(p:GetFriendsWhoPlayedAsync()[1]==9)
        local part=Instance.new("Part")
        p:AddReplicationFocus(part)
        p:RemoveReplicationFocus(part)
        p:ClearCachedAvatarAppearance()
        assert(workspace:PGSIsEnabled())
        local log=game:GetService("LogService")
        assert(type(log:GetLogHistoryAsync(7))=="table" and not pcall(log.GetLogHistoryAsync,log,9))
        local d=Instance.new("Dialog")
        assert(#d:GetCurrentPlayers()==0)
        local value=Instance.new("ObjectValue",d)
        value.Name="CurrentPlayer"
        value.Value=p
        assert(d:GetCurrentPlayers()[1]==p)
        local ft=Instance.new("FeatureMatchingTable")
        local row=Instance.new("StringValue",ft)
        row.Name="Label"
        assert(ft:GetSchema().Fields.Label=="string")
        local stats=game:GetService("Stats")
        local names=stats:GetMemoryCategoryNames()
        local result=stats:GetMemoryUsageMbAllCategories()
        assert(#result==#names and result[1]>0 and result[2]>=0)
        assert(stats:GetMemoryUsageMbAllCategoriesFiltered(0,0)[1]>0)
        assert(stats:GetMemoryUsageMbFiltered(0,0)>0 and stats:GetMemoryUsageMbFiltered(5,0)==0)
        stats:SetHarmonyMemoryTarget(100)
        assert(stats:GetHarmonyQualityLevel()>0 and stats:GetHarmonyQualityLevel()<=10)
        stats:ResetHarmonyMemoryTarget()
        assert(stats:GetHarmonyQualityLevel()==0)
    "#,
    )
    .exec()
}

#[test]
fn test_service_session_clock_restarts_and_stays_stopped() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local t=game:GetService("TestService")
        t:StartTestSession()
        t:StopTestSession()
        local finished=t:ScopeTime().Elapsed
        assert(finished>=0)
        assert(t:getTestSessionProviderStats("Runner").Elapsed==finished)
        t:StartTestSession()
        local current=t:ScopeTime().Elapsed
        assert(current>=0,"previous stop time leaked into the new session")
        local stats=t:getTestSessionProviderStats("Runner")
        assert(stats.Active and stats.Elapsed>=current)
        t:Done()
        local done=t:ScopeTime().Elapsed
        t:Done()
        assert(t:ScopeTime().Elapsed==done)
        t:StopTestSession()
        assert(t:ScopeTime().Elapsed==done,"stopping an already finished session changed its duration")
        t:StartTestSession()
        assert(not pcall(t.Fail,t,"failed session"))
        local failed=t:ScopeTime().Elapsed
        t:StopTestSession()
        assert(t:ScopeTime().Elapsed==failed and t.ErrorCount==1)
    "#).exec()
}

#[test]
fn test_service_controls_reflect_live_properties_across_sessions() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local t=game:GetService("TestService")
        t:SetTestControl("TestService","Timeout",4)
        t.Timeout=7
        t.AutoRuns=false
        t.SimulateSecondsLag=0.25
        local controls=t:GetTestControls("TestService")
        assert(controls.Timeout==7 and not controls.AutoRuns and controls.SimulateSecondsLag==0.25)
        controls.Timeout=99
        assert(t.Timeout==7)
        t:StartTestSession()
        local ok,live=t:FetchTestControlsAsync("TestService")
        assert(ok and live.Timeout==t.Timeout and live.AutoRuns==false)
        assert(t:GetTestControlSchema("TestService").Timeout.Default==10)
        t:ResetTestControl("TestService","Timeout")
        assert(t.Timeout==10 and t:GetTestControls("TestService").Timeout==10)
        t:StopTestSession()
    "#).exec()
}

#[test]
fn profiles_control_resets_and_threshold_failures() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(
        r#"
        local t=game:GetService("TestService")
        t:StartTestSession()
        assert(not pcall(t.StartTestSession,t) and t:ScopeTime().Elapsed>=0)
        t:Checkpoint("enter")
        t:Error("count this")
        assert(t.ErrorCount==1)
        local schema=t:GetTestControlSchema("Runner")
        assert(schema.Enabled.Default==true)
        t:SetTestControl("Runner","Enabled",false)
        local ok,controls=t:FetchTestControlsAsync("Runner")
        assert(ok and controls.Enabled==false and not t:isFeatureEnabled("Enabled"))
        t:ResetTestControl("Runner","Enabled")
        assert(t:GetTestControls("Runner").Enabled)
        assert(not pcall(t.SetTestControl,t,"Runner","Enabled",12))
        t:SetTestControl("TestService","Timeout",4)
        assert(t.Timeout==4)
        t:ResetTestControl("TestService","Timeout")
        assert(t.Timeout==10 and t:getTestSessionProviderStats("TestService").Active)
        t:SignalProfilingStart("boot")
        t:SignalProfilingCapture("boot")
        t:SignalProfilingStop("boot")
        t:TakeSnapshot("finished")
        local valid,data=t:RequestValidationAsync("Performance","finished",{Errors=1})
        assert(valid and data.Errors==1)
        assert(not t:RequestValidationAsync("Performance","finished",{Errors=0}))
        t:Done()
        t:StopTestSession()
        assert(not t:getTestSessionProviderStats("Runner").Active)
    "#,
    )
    .exec()
}

#[test]
fn recorder_capture_and_media_pin_contracts() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = json!({"playable":{"1":true},"startPlaces":{"1":33}});
    lua.load(r#"
        local c=game:GetService("CaptureService")
        assert(c:GetDeviceInfo().DeviceType=="Headless")
        assert(c:InternalCheckPlayabilityAsync(1))
        local place,extra=c:InternalGetStartPlaceIdAsync(1)
        assert(place==33 and extra==nil)
        assert(c:CheckUploadCaptureStatusAsync("")==Enum.UploadCaptureResult.UploadFailed)
        c:CaptureScreenshot(function(uri)
            assert(#uri>0)
            c:PromptShareCapture(Content.fromUri(uri),"",function() error("unexpected") end,function() denied=true end)
        end)
        local r=Instance.new("RenderingTest")
        assert(not pcall(r.RenderdocTriggerCapture,r))
        local t=game:GetService("TestService")
        local ok,shot=t:CaptureScreenshotAsync("check")
        assert(ok and shot:IsA("ScreenshotCapture"))
        assert(t:StartVideoCaptureAsync("movie"))
        local audio=game:GetService("SoundService")
        local breeze=Instance.new("AudioWindSynthesizer")
        assert(#breeze:GetInputPins()==0 and breeze:GetOutputPins()[1]=="Output")
        assert(select('#',audio:GetInputDevice())==2)
        audio:SetInputDevice(breeze,"Output")
        assert(not pcall(audio.SetInputDevice,audio,breeze,"unknown"))
        local source,pin=audio:GetInputDevice()
        assert(source==breeze and pin=="Output")
        breeze:Destroy()
        source,pin=audio:GetInputDevice()
        assert(source=="" and pin=="")
        local player=Instance.new("VideoPlayer")
        local display=Instance.new("VideoDisplay")
        assert(#player:GetInputPins()==0 and #display:GetOutputPins()==0)
        assert(player:GetOutputPins()[1]=="Output" and display:GetInputPins()[1]=="Input")
        local recorded,why=t:StartAudioCaptureAsync("sound")
        assert(recorded,tostring(why))
        assert(not t:StartAudioCaptureAsync("again"))
    "#).exec()?;
    crate::rust_host::playback::step(&lua, &w, 0.25)?;
    tick(&lua, &s);
    tick(&lua, &s);
    lua.load(
        r#"
        assert(denied)
        local t=game:GetService("TestService")
        local ok,clip=t:StopVideoCaptureAsync()
        assert(ok and clip:IsA("VideoCapture") and clip.TimeLength==0.25)
        assert(not t:StopVideoCaptureAsync())
        local done,data=t:StopAudioCaptureAsync()
        assert(done and typeof(data)=="Content",tostring(data))
        assert(not t:StopAudioCaptureAsync())
    "#,
    )
    .exec()
}

#[test]
fn avatar_and_outfit_emotes_keep_alternates_sparse_slots_and_unequipped_names() -> Result<()> {
    let (lua,w)=setup()?;
    w.borrow_mut().snapshot["client_api"]=json!({
        "appearance":{
            "71":{"assets":[],"emotes":{"Wave":[101,102],"Idle":[103],"Hello":[104]},
                "equippedEmotes":[{"Name":"Hello","Slot":7},{"Name":"Wave","Slot":2}]},
            "72":{"assets":[],"Emotes":[{"Name":"Last","Slot":8,"AssetId":108},
                {"Name":"Invalid","Slot":3,"AssetId":0},{"Name":"Wave","Slot":3,"AssetId":105},
                {"Name":"Duplicate","Slot":3,"AssetId":106}]},
            "73":{"assets":[],"emotes":{"Wave":[101]},"equippedEmotes":["Missing"]},
            "74":{"assets":[],"emotes":{"Wave":[101],"Hi":[102]},
                "equippedEmotes":[{"Name":"Wave","Slot":1},{"Name":"Hi","Slot":1}]}
        },
        "outfitAvatar":{"81":{"Assets":[],"Emotes":{"Wave":[101,102],"Idle":[103],"Hello":[104]},
            "EquippedEmotes":[{"Name":"Hello","Slot":7},{"Name":"Wave","Slot":2}]}}
    });
    lua.load(r#"
        local p=game.Players
        local function check(d)
            local e,s=d:GetEmotes(),d:GetEquippedEmotes()
            assert(e.Wave and #e.Wave==2 and e.Wave[2]==102 and e.Idle[1]==103)
            assert(#s==2 and s[1].Name=="Wave" and s[1].Slot==2 and s[2].Name=="Hello" and s[2].Slot==7)
            e.Wave[1]=0
            assert(d:Clone():GetEmotes().Wave[1]==101)
        end
        check(p:GetHumanoidDescriptionFromUserIdAsync(71))
        check(p:GetHumanoidDescriptionFromOutfitIdAsync(81))
        local rows=p:GetCharacterAppearanceInfoAsync(71).emotes
        assert(#rows==2 and rows[1].slot==2 and rows[1].assetId==101 and rows[2].name=="Hello")
        local d=p:GetHumanoidDescriptionFromUserIdAsync(72)
        local batch=p:GetCharacterAppearanceInfoAsync(72).emotes
        assert(#batch==2 and batch[1].name=="Wave" and batch[2].slot==8)
        assert(not d:GetEmotes().Duplicate and not d:GetEmotes().Invalid)
        assert(d:GetEmotes().Wave[1]==105 and d:GetEquippedEmotes()[1].Slot==3)
        for _,id in {73,74} do assert(not pcall(p.GetHumanoidDescriptionFromUserIdAsync,p,id)) end
    "#).exec()
}

#[test]
fn outfit_description_and_details_share_validated_session_and_public_records() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Outfits(AtomicUsize);
    impl Fetch for Outfits {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            assert_eq!(req.url(),"https://avatar.roblox.com/v4/outfits/75/details");
            Ok(match self.0.fetch_add(1,Ordering::Relaxed) {
                0 => json!({"outfitModel":{"id":76,"assets":[]}}),
                1 => json!({"outfitId":76,"outfitModel":{"id":75,"assets":[]}}),
                2 => json!({"outfitModel":{"id":75,"name":"Incomplete"}}),
                _ => json!({"outfitModel":{"id":75,"assets":[{"assetId":67,"assetTypeId":11}]}}),
            })
        }
    }
    let (lua,w)=setup()?;
    let s=scheduler_for(&lua)?;
    let fetch=Arc::new(Outfits(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        task.spawn(function()
            local p=game.Players
            local a=game:GetService("AvatarEditorService")
            wrong=pcall(p.GetHumanoidDescriptionFromOutfitIdAsync,p,75)
            conflict=pcall(a.GetOutfitDetailsAsync,a,75)
            incomplete=pcall(p.GetHumanoidDescriptionFromOutfitIdAsync,p,75)
            shirt=p:GetHumanoidDescriptionFromOutfitIdAsync(75).Shirt
            cached=a:GetOutfitDetailsAsync(75).Assets[1].Id
        end)
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return cached~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(wrong==false and conflict==false and incomplete==false and shirt==67 and cached==67)").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),4);
    w.borrow_mut().snapshot["client_api"]=json!({"outfitDetails":{
        "71":{"Name":"One","Assets":[{"AssetId":42,"AssetTypeId":11}],"Scale":{"Height":0.94}},
        "72":{"outfitId":73,"assets":[]},
        "73":{"assets":[{"id":67,"assetType":{"id":11},"assetTypeId":12}]},
        "74":{"scale":{"height":1.1},"scales":{"height":0.9},"assets":[]}
    }});
    lua.load(r#"
        local p=game.Players
        local a=game:GetService("AvatarEditorService")
        local d=p:GetHumanoidDescriptionFromOutfitIdAsync(71)
        assert(d.Shirt==42 and math.abs(d.HeightScale-.94)<.001)
        assert(a:GetOutfitDetailsAsync(71).Assets[1].Id==42)
        for _,id in {72,73,74} do
            assert(not pcall(a.GetOutfitDetailsAsync,a,id))
            assert(not pcall(p.GetHumanoidDescriptionFromOutfitIdAsync,p,id))
        end
    "#).exec()
}

#[test]
fn avatar_sources_share_owner_checks_asset_aliases_and_retry_invalid_replies() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Avatars(AtomicUsize);
    impl Fetch for Avatars {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            assert_eq!(req.url(),"https://avatar.roblox.com/v2/avatar/users/75/avatar");
            Ok(match self.0.fetch_add(1,Ordering::Relaxed) {
                0 => json!({"userId":76,"assets":[]}),
                1 => json!({"userId":75,"assets":[{"id":99,"assetId":88}]}),
                _ => json!({"userId":75,"assets":[{"assetId":67,"assetTypeId":11}]}),
            })
        }
    }
    let (lua,w)=setup()?;
    let s=scheduler_for(&lua)?;
    let fetch=Arc::new(Avatars(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    w.borrow_mut().snapshot["client_api"]["appearance"]=json!({
        "71":{"UserId":71,"scale":{"height":0.94},"bodyColor3s":{"headColor3":{"$color3":[1,0,0]}},
              "assets":[{"assetId":42,"assetTypeId":11}]},
        "72":{"userId":72,"user_id":73,"assets":[]},
        "73":{"assets":[{"id":67,"assetType":{"id":11},"assetTypeId":12}]},
        "74":{"scale":{"height":1.1},"scales":{"height":0.9},"assets":[]}
    });
    lua.load(r#"
        local p=game.Players
        local info=p:GetCharacterAppearanceInfoAsync(71)
        assert(info.scales and math.abs(info.scales.height-.94)<.001)
        assert(info.bodyColor3s.headColor3==Color3.new(1,0,0))
        assert(info.assets[1].id==42 and info.assets[1].assetType.id==11)
        assert(p:GetHumanoidDescriptionFromUserIdAsync(71).Shirt==42)
        for _,id in {72,73,74} do
            assert(not pcall(p.GetCharacterAppearanceInfoAsync,p,id))
            assert(not pcall(p.GetHumanoidDescriptionFromUserIdAsync,p,id))
        end
        task.spawn(function()
            wrong=pcall(p.GetCharacterAppearanceInfoAsync,p,75)
            conflict=pcall(p.GetHumanoidDescriptionFromUserIdAsync,p,75)
            shirt=p:GetHumanoidDescriptionFromUserIdAsync(75).Shirt
            cached=p:GetCharacterAppearanceInfoAsync(75).assets[1].id
        end)
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return cached~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(wrong==false and conflict==false and shirt==67 and cached==67)").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),3);
    Ok(())
}

#[test]
fn pending_avatar_and_group_queries_use_current_session_records() -> Result<()> {
    check_pending_session(false)?;
    check_pending_session(true)
}

fn check_pending_session(fail: bool) -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Old(Arc<Mutex<()>>, bool);
    impl Fetch for Old {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let _gate = self.0.lock().unwrap();
            if self.1 { return Err("public request failed".into()); }
            Ok(json!({"data":[],"assets":[],"playerAvatarType":"R15","scales":{"height":1}}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(71), None)?;
    // The driver polls once before yielding. Keep even a fast mock from
    // finishing synchronously before the session update.
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua, Arc::new(Old(gate.clone(), fail)));
    lua.load(r#"
        replies={}
        local p=game.Players.LocalPlayer
        local g=game:GetService("GroupService")
        local jobs={
            member=function() return p:IsInGroupAsync(9) end,
            role=function() return p:GetRoleInGroup(9) end,
            rank=function() return p:GetRankInGroupAsync(9) end,
            roles=function() return g:GetRolesInGroupAsync(71,9) end,
            appearance=function() return game.Players:GetCharacterAppearanceInfoAsync(71) end,
            desc=function() return game.Players:GetHumanoidDescriptionFromUserIdAsync(71) end,
            outfit=function() return game.Players:GetHumanoidDescriptionFromOutfitId(73) end,
            details=function() return game:GetService("AvatarEditorService"):GetOutfitDetailsAsync(73) end,
            masked=function() return game.Players:GetCharacterAppearanceInfoAsync(72) end,
        }
        for key,job in jobs do
            task.spawn(function() replies[key]=table.pack(pcall(job)) end)
        end
    "#).exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("appearance".into(),json!({"71":{"assets":[],"playerAvatarType":"R6","scales":{"height":0.9}},"72":null})),
        ("outfitDetails".into(),json!({"73":{"id":73,"name":"New","assets":[],"scales":{"height":1.05}}})),
        ("groupRoles".into(),json!({"71":{"data":[{"group":{"id":9},
            "role":{"name":"Builder","rank":12,"id":900}}]}})),
    ]));
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("local n=0 for _ in replies do n+=1 end return n==9").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        for key,r in replies do assert(r[1]==(key~="masked"),key..": "..tostring(r[2])) end
        assert(replies.member[2] and replies.role[2]=="Builder" and replies.rank[2]==12,
            tostring(replies.member[2])..":"..tostring(replies.role[2])..":"..tostring(replies.rank[2]))
        local info=replies.roles[2]
        assert(info.IsMember and info.Roles[1].Id==900)
        assert(replies.appearance[2].playerAvatarType=="R6")
        assert(math.abs(replies.desc[2].HeightScale-.9)<.001)
        assert(math.abs(replies.outfit[2].HeightScale-1.05)<.001)
        assert(replies.details[2].Name=="New" and not replies.details[2].IsEditable)
    "#).exec()
}

#[test]
fn failed_identity_requests_require_complete_local_answers() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Failure(Arc<Mutex<()>>);
    impl Fetch for Failure {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let _gate = self.0.lock().unwrap();
            Err("public request failed".into())
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua, Arc::new(Failure(gate.clone())));
    lua.load(r#"
        replies={}
        local p=game.Players
        local u=game:GetService("UserService")
        for k,job in {
            name=function() return p:GetNameFromUserIdAsync(31) end,
            id=function() return p:GetUserIdFromNameAsync("Host") end,
            missing=function() return p:GetNameFromUserIdAsync(32) end,
            batch=function() return u:GetUserInfosByUserIdsAsync({31,33}) end,
            partial=function() return u:GetUserInfosByUserIdsAsync({31,32}) end,
        } do task.spawn(function() replies[k]=table.pack(pcall(job)) end) end
    "#).exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("userInfo".into(),json!({"31":{"Username":"Host"},"33":null})),
    ]));
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("local n=0 for _ in replies do n+=1 end return n==5").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(replies.name[2]=="Host" and replies.id[2]==31)
        assert(replies.batch[1] and #replies.batch[2]==1 and replies.batch[2][1].Id==31)
        for _,k in {"missing","partial"} do
            assert(not replies[k][1] and tostring(replies[k][2]):find("public request failed"))
        end
    "#).exec()
}

#[test]
fn individual_user_lookups_respect_masks_and_pending_host_updates() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Users(Mutex<Vec<String>>);
    impl Fetch for Users {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            match req {
                Request::Get(url) => {
                    let id = url.rsplit('/').next().unwrap().parse::<i64>().unwrap();
                    self.0.lock().unwrap().push(id.to_string());
                    Ok(json!({"id":id,"name":"Old"}))
                }
                Request::PostJson(_, body) => {
                    let query: serde_json::Value = serde_json::from_str(body).unwrap();
                    let name = query["usernames"][0].as_str().unwrap();
                    self.0.lock().unwrap().push(name.to_owned());
                    let id = match name {
                        "Removed" => 78, "Renamed" => 79, _ => 77,
                    };
                    Ok(json!({"data":[{"id":id,"requestedUsername":name}]}))
                }
                _ => Err("unexpected request".into()),
            }
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let mock = Arc::new(Users::default());
    let guard = mock.0.lock().unwrap();
    set_fetch(&lua, mock.clone());
    w.borrow_mut().snapshot["client_api"] = json!({
        "userInfo":{"11":null, "12":{"Id":99,"Username":"Wrong"}},
        "userIds":{"masked":null}
    });
    lua.load(r#"
        results={}
        local p=game.Players
        for _,key in {11,12,13,14,15,"Masked","Updated","Hidden","Public","Removed","Renamed"} do
            task.spawn(function()
                local f=if type(key)=="number" then p.GetNameFromUserIdAsync else p.GetUserIdFromNameAsync
                local ok,v=pcall(f,p,key)
                results[key]=ok and v or false
            end)
        end
    "#).exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("userInfo".into(),json!({"13":{"Username":"New"},"14":null,
            "78":null,"79":{"name":"Replacement"},"80":{"id":81,"name":"Malformed"}})),
        ("userIds".into(),json!({"updated":42,"hidden":null,"stale":79,"revoked":78,"malformed":80})),
    ]));
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("local n=0 for _ in results do n+=1 end return n==11").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let mut requests = mock.0.lock().unwrap().clone();
    requests.sort();
    assert_eq!(requests, ["13","14","15","Hidden","Public","Removed","Renamed","Updated"]);
    lua.load(r#"
        assert(results[11]==false and results[12]==false and results.Masked==false)
        assert(results[13]=="New" and results[14]==false and results[15]=="Old")
        assert(results.Updated==42 and results.Hidden==false and results.Public==77)
        assert(results.Removed==false and results.Renamed==false,tostring(results.Removed)..":"..tostring(results.Renamed))
        local p=game.Players
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Malformed"))
        assert(p:GetUserIdFromNameAsync("Replacement")==79)
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Stale"))
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Revoked"))
    "#).exec()
}

#[test]
fn cancelled_profile_queries_release_capacity_without_cancelling_shared_fetch() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
    #[derive(Default)]
    struct Delayed(Mutex<()>, AtomicUsize);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            self.1.fetch_add(1, Ordering::Relaxed);
            let _guard = self.0.lock().unwrap();
            Ok(json!({"id":92,"name":"Current"}))
        }
    }
    let (lua,_w) = setup()?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Delayed::default());
    let guard = fetch.0.lock().unwrap();
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        local function lookup()
            return game.Players:GetNameFromUserIdAsync(92)
        end
        task.spawn(function() first=lookup() end)
        for i=1,600 do
            local t=task.spawn(function()
                local ok,value=pcall(lookup)
                if not ok then problem=value end
                unexpected=true
            end)
            assert(not problem,problem)
            if i<=300 then task.cancel(t) else assert(coroutine.close(t)) end
        end
        task.spawn(function() last=lookup() end)
    "#).exec()?;
    for _ in 0..4 { tick(&lua,&s); }
    assert_eq!(crate::rust_host::web_lookup::pending_count(&lua), 2);
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return first~=nil and last~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(first=='Current' and last==first and not unexpected)").exec()?;
    assert_eq!(crate::rust_host::web_lookup::pending_count(&lua), 0);
    assert_eq!(fetch.1.load(Ordering::Relaxed),1);
    Ok(())
}

#[test]
fn session_thumbnail_batches_select_exact_targets_and_validate_variants() -> Result<()> {
    let (lua,w) = setup()?;
    w.borrow_mut().snapshot["client_api"]["userThumbnails"]=json!({
        "4/HeadShot/Size48x48":{"data":[
            {"targetId":12,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/other"},
            {"targetId":4,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/head"}]},
        "5/HeadShot/Size48x48":{"targetId":5,"state":"Pending","imageUrl":"https://tr.rbxcdn.com/stale"},
        "6/HeadShot/Size48x48":{"Content":"rbxassetid://123","IsReady":true},
        "7/HeadShot/Size48x48":{"Content":"rbxassetid://456","IsReady":true,"UserId":8},
        "8/HeadShot/Size48x48":{"data":[{"targetId":8,"state":"Pending"},{"targetId":8,"state":"Blocked"}]},
        "9/HeadShot/Size48x48":{"targetId":9,"state":"Completed","imageUrl":"https://example.org/wrong"},
        "10/HeadShot/Size48x48":{"targetId":10,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/direct"},
        "11/HeadShot/Size48x48":{"Content":"rbxassetid://789","IsReady":true,"ThumbnailType":"AvatarBust"}
    });
    lua.load(r#"
        local function head(id)
            return game.Players:GetUserThumbnailAsync(id,Enum.ThumbnailType.HeadShot,Enum.ThumbnailSize.Size48x48)
        end
        local image,ready=head(4)
        assert(ready and image=="https://tr.rbxcdn.com/head",image)
        image,ready=head(5)
        assert(not ready and image=="rbxthumb://type=AvatarHeadShot&id=5&w=48&h=48")
        image,ready=head(6)
        assert(ready and image=="rbxassetid://123")
        image,ready=head(10)
        assert(ready and image=="https://tr.rbxcdn.com/direct")
        for _,id in {7,8,9,11} do assert(not pcall(head,id),tostring(id)) end
    "#).exec()
}

#[test]
fn pending_thumbnail_uses_session_batch_before_public_request_finishes() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Delayed(Arc<Mutex<()>>);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let _guard = self.0.lock().unwrap();
            Ok(json!({"data":[{"targetId":4,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/old"}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua,Arc::new(Delayed(gate.clone())));
    lua.load(r#"
        task.spawn(function()
            image,ready=game.Players:GetUserThumbnailAsync(4,Enum.ThumbnailType.HeadShot,Enum.ThumbnailSize.Size48x48)
        end)
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(image==nil)").exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("userThumbnails".into(),json!({"4/HeadShot/Size48x48":{"data":[
            {"targetId":4,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/current"}
        ]}}))
    ]));
    for _ in 0..4 { tick(&lua,&s); }
    let result = lua.load("assert(ready and image=='https://tr.rbxcdn.com/current',tostring(image))").exec();
    drop(guard);
    result
}

#[test]
fn thumbnail_lookup_retries_pending_and_isolates_scoped_users_and_variants() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Images(AtomicUsize);
    impl Fetch for Images {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            let n = self.0.fetch_add(1, Ordering::Relaxed);
            match req.url() {
                "https://thumbnails.roblox.com/v1/users/avatar-headshot?userIds=4&size=48x48&format=Png&isCircular=false" => {
                    if n == 0 { return Ok(json!({"data":[{"targetId":4,"state":"Pending"}]})); }
                    Ok(json!({"data":[{"targetId":4,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/head"}]}))
                }
                "https://thumbnails.roblox.com/v1/users/avatar?userIds=4&size=420x420&format=Png&isCircular=false" =>
                    Ok(json!({"data":[{"targetId":5,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/wrong"}]})),
                _ => Err("unexpected thumbnail query".into()),
            }
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Images(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    w.borrow_mut().snapshot["client_api"]["userThumbnails"]=json!({"5/HeadShot/Size48x48":null});
    lua.load(r#"
        task.spawn(function()
            local p,t,s=game.Players,Enum.ThumbnailType,Enum.ThumbnailSize
            local function head(id) return p:GetUserThumbnailAsync(id,t.HeadShot,s.Size48x48) end
            local uri,ready=head(User.fromId(4))
            assert(uri=="" and not ready)
            assert(not select(2,head(5)))
            uri,ready=head(4)
            assert(not ready and uri=="rbxthumb://type=AvatarHeadShot&id=4&w=48&h=48")
            uri,ready=head(4)
            assert(ready and uri=="https://tr.rbxcdn.com/head")
            assert(select(2,head(4)))
            assert(not pcall(p.GetUserThumbnailAsync,p,4,t.AvatarThumbnail,s.Size420x420))
            done=true
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return done==true").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(done)").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),3);
    Ok(())
}

#[test]
fn replaced_badge_reader_cannot_supply_late_ownership() -> Result<()> {
    use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
    use std::sync::{Arc, Mutex};
    struct Awards(Mutex<()>, bool);
    impl BadgeAwardReader for Awards {
        fn read(&self, _: i64, _: &[i64]) -> std::result::Result<serde_json::Value, ()> {
            let _guard = self.0.lock().unwrap();
            Ok(if self.1 { json!({"data":[{"badgeId":7}]}) } else { json!({"data":[]}) })
        }
    }
    let (lua,w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let first = Arc::new(Awards(Mutex::new(()),true));
    let guard = first.0.lock().unwrap();
    set_award_reader(&lua,Some(first.clone()));
    lua.load(r#"
        b=game:GetService("BadgeService")
        task.spawn(function() old=pcall(b.UserHasBadgeAsync,b,19,7) end)
    "#).exec()?;
    tick(&lua,&s);
    assert_eq!(crate::rust_host::web_lookup::pending_count(&lua),1);
    set_award_reader(&lua,Some(Arc::new(Awards(Mutex::new(()),false))));
    lua.load("task.spawn(function() current=b:UserHasBadgeAsync(19,7) end)").exec()?;
    drop(guard);
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return old~=nil and current~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(old==false and current==false)").exec()
}

#[test]
fn bundle_inventory_pages_resolve_ownership_and_favorites_by_kind() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    w.borrow_mut().snapshot["offline_sandbox"] = json!(true);
    w.borrow_mut().snapshot["client_api"] = json!({
        "inventoryAccess":true,"inventory":{"UserId":19,"data":[4,{"AssetId":5,"IsFavorite":true}],
            "nextPageCursor":"tail"},
        "inventoryPages":{"tail":{"userId":19,"data":[
            {"Id":99,"bundleId":4,"isFavorite":true},
            {"id":6,"itemType":2,"isFavorite":true},
            {"Id":7,"ItemType":"Bundle","IsFavorite":true},
            {"BundleId":8,"UserId":20,"IsFavorite":true},
            {"BundleId":9,"assetId":9,"IsFavorite":true},
            {"BundleId":10,"ItemType":"Asset","IsFavorite":true},
            {"BundleId":11,"bundleId":12,"IsFavorite":true},
            {"BundleId":13,"isOwned":false,"IsFavorite":true},
            {"BundleId":14,"IsFavorite":true}
        ]}},
        "bundleOwnership":{"19":{"14":{"IsOwned":false}}},
        "favorites":{"Bundle":{"14":false}}
    });
    lua.load(r#"
        local m=game:GetService("MarketplaceService")
        local p=game.Players.LocalPlayer
        local a=game:GetService("AvatarEditorService")
        local bundle,asset=Enum.AvatarItemType.Bundle,Enum.AvatarItemType.Asset
        assert(m:PlayerOwnsBundle(p,4),"bundle page")
        assert(a:GetFavorite(4,bundle) and not a:GetFavorite(4,asset))
        assert(a:GetFavoriteAsync(5,asset))
        for _,id in {6,7} do
            assert(m:PlayerOwnsBundleAsync(p,id) and a:GetFavoriteAsync(id,bundle),id)
            assert(not m:PlayerOwnsAsset(p,id) and not a:GetFavorite(id,asset),id)
        end
        for _,id in {5,8,9,10,11,12,13,14,99} do
            assert(not m:PlayerOwnsBundle(p,id) and not a:GetFavorite(id,bundle),id)
        end
        assert(#a:GetInventoryAsync({}):GetCurrentPage()==2)
    "#).exec()
}

#[test]
fn item_ownership_separates_kinds_and_rejects_stale_players() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, pending_count, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Canned(Mutex<()>);
    impl Fetch for Canned {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            match req.url() {
                "https://inventory.roblox.com/v1/users/19/items/Asset/9/is-owned" => Ok(json!(true)),
                "https://inventory.roblox.com/v1/users/19/items/Bundle/9/is-owned" => Ok(json!(false)),
                "https://inventory.roblox.com/v1/users/19/items/Bundle/10/is-owned" => Ok(json!({"owned":true})),
                "https://inventory.roblox.com/v1/users/19/items/Asset/11/is-owned" => {
                    let _guard = self.0.lock().unwrap();
                    Ok(json!(true))
                }
                _ => Err("unexpected lookup".into()),
            }
        }
    }
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Canned(Mutex::new(())));
    let guard = fetch.0.lock().unwrap();
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        m=game:GetService("MarketplaceService")
        p=game.Players.LocalPlayer
        task.spawn(function()
            assert(m:PlayerOwnsAsset(p,9) and m:PlayerOwnsAssetAsync(p,9))
            assert(not m:PlayerOwnsBundleAsync(p,9))
            assert(not pcall(m.PlayerOwnsBundle,m,p,10))
            waiting=true
            success=pcall(m.PlayerOwnsAssetAsync,m,p,11)
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return waiting==true").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(pending_count(&lua),1);
    world::set_engine_property(&w, "player", "UserId", json!(20), None)?;
    for _ in 0..4 { tick(&lua,&s); }
    lua.load("assert(success==false)").exec()?;
    drop(guard);
    w.borrow_mut().snapshot["client_api"] = json!({
        "inventoryAccess":true,"inventory":{"data":[8],"nextPageCursor":"missing"}
    });
    lua.load("assert(m:PlayerOwnsAsset(p,8) and not m:PlayerOwnsAssetAsync(p,9))").exec()?;
    Ok(())
}

#[test]
fn game_pass_rechecks_absence_and_prefers_host_denials_over_cached_results() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Changing(AtomicUsize);
    impl Fetch for Changing {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            if req.url() != "https://inventory.roblox.com/v1/users/19/items/GamePass/9" {
                return Err("unexpected pass request".into());
            }
            Ok(if self.0.fetch_add(1, Ordering::Relaxed)==0 {
                json!({"data":[]})
            } else {
                json!({"data":[{"id":9,"type":"GamePass","private":"hidden"}]})
            })
        }
    }
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Changing(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        m=game:GetService("MarketplaceService")
        p=game.Players.LocalPlayer
        task.spawn(function()
            assert(not m:UserOwnsGamePassAsync(19,9))
            local record=m:GetPassOwnershipAsync(p,9)
            assert(record.IsOwned and record.private==nil)
            assert(m:UserOwnsGamePassAsync(19,9))
            done=true
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua, &s);
        if lua.load("return done==true").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(done)").exec()?;
    w.borrow_mut().snapshot["client_api"]["passOwnership"] = json!({"19":{"9":{"IsOwned":false}}});
    lua.load("assert(not m:GetPassOwnershipAsync(p,9).IsOwned and not m:UserOwnsGamePassAsync(19,9))").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),2);
    Ok(())
}

#[test]
fn marketplace_patch_resolves_pending_assets_before_web_reply() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, pending_count, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Delayed(Mutex<()>);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let _guard = self.0.lock().unwrap();
            Ok(json!({"AssetId":92,"Name":"Stale"}))
        }
    }
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Delayed(Mutex::new(())));
    let guard = fetch.0.lock().unwrap();
    set_fetch(&lua, fetch.clone());
    lua.load(r#"
        local m = game:GetService("MarketplaceService")
        task.spawn(function() first = m:GetProductInfo(92) end)
        task.spawn(function() second = m:GetProductInfoAsync(92) end)
    "#).exec()?;
    tick(&lua, &s);
    assert_eq!(pending_count(&lua), 2);
    w.borrow_mut().snapshot.patch_client_data(
        json!({"productInfo":{"Asset":{"92":{"Name":"Current","AssetId":92}}}})
            .as_object().unwrap().clone(),
    );
    for _ in 0..4 { tick(&lua, &s); }
    assert_eq!(pending_count(&lua), 0);
    lua.load("assert(first.Name=='Current' and second.Name=='Current' and first~=second)").exec()?;
    drop(guard);
    Ok(())
}

#[test]
fn badge_readers_share_pending_requests_and_respect_late_host_denials() -> Result<()> {
    use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
    use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
    #[derive(Default)]
    struct Awards(Mutex<()>, AtomicUsize);
    impl BadgeAwardReader for Awards {
        fn read(&self, _: i64, _: &[i64]) -> std::result::Result<serde_json::Value, ()> {
            self.1.fetch_add(1, Ordering::Relaxed);
            let _guard = self.0.lock().unwrap();
            Ok(json!({"data":[{"badgeId":7,"awardedDate":123}]}))
        }
    }
    let (lua,w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Awards::default());
    let guard = fetch.0.lock().unwrap();
    set_award_reader(&lua,Some(fetch.clone()));
    w.borrow_mut().snapshot["client_api"]["badges"]=json!({"19":{"8":456}});
    lua.load(r#"
        local b=game:GetService("BadgeService")
        task.spawn(function() owned=b:UserHasBadgeAsync(19,7) end)
        task.spawn(function() rows=b:GetUserBadgesAsync(19,{7}) end)
        task.spawn(function() complete,reason=pcall(b.GetUserBadgesAsync,b,19,{7,8}) end)
    "#).exec()?;
    tick(&lua,&s);
    assert_eq!(crate::rust_host::web_lookup::pending_count(&lua),3);
    w.borrow_mut().snapshot["client_api"]["badges"]=json!({"19":{"7":false}});
    drop(guard);
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return owned~=nil and rows~=nil and complete~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(owned==false and #rows==0 and complete==false and tostring(reason):find('retry'))").exec()?;
    assert_eq!(fetch.1.load(Ordering::Relaxed),1);
    Ok(())
}

#[test]
fn badge_awards_merge_local_and_host_dates_and_retry_missing_ids() -> Result<()> {
    use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Awards(AtomicUsize);
    impl BadgeAwardReader for Awards {
        fn read(&self, user: i64, ids: &[i64]) -> std::result::Result<serde_json::Value, ()> {
            let count = self.0.fetch_add(1, Ordering::Relaxed);
            if user != 19 { return Err(()); }
            Ok(match (count, ids) {
                (0, [2,4]) => json!({"data":[{"badgeId":2,"userId":18,"awardedDate":123}]}),
                (1, [2,4]) => json!({"data":[{"badgeId":4,"awardedDate":"2020-01-01T00:00:00.125Z"}]}),
                (2, [2]) => json!({"data":[]}),
                (3, [2]) => json!({"data":[{"badgeId":2,"awardedDate":123}]}),
                _ => return Err(()),
            })
        }
    }
    let (lua,w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    w.borrow_mut().snapshot["client_api"]["badges"]=json!({"19":{"1":12,"3":false}});
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Awards(AtomicUsize::new(0)));
    set_award_reader(&lua,Some(fetch.clone()));
    lua.load(r#"
        local b=game:GetService("BadgeService")
        task.spawn(function()
            rejected=not pcall(b.CheckUserBadgesAsync,b,19,{2,4})
            rows=b:GetUserBadgesAsync(19,{4,3,1,2,4})
            missing=b:UserHasBadgeAsync(19,2)
            earned=b:UserHasBadge(19,2)
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return earned~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(rejected and missing==false and earned)
        assert(#rows==2 and rows[1].BadgeId==4 and rows[2].BadgeId==1)
        assert(rows[1].AwardedDate.UnixTimestampMillis==1577836800125)
        assert(rows[2].AwardedDate.UnixTimestamp==12)
    "#).exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),4);
    Ok(())
}

#[test]
fn badge_details_retry_mismatches_share_reads_and_prefer_session_data() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Badges(AtomicUsize);
    impl Fetch for Badges {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            let call = self.0.fetch_add(1, Ordering::Relaxed);
            if req.url() != "https://badges.roblox.com/v1/badges/81" {
                return Err("unexpected badge lookup".into());
            }
            let id = if call==0 { 82 } else { 81 };
            Ok(json!({"id":id,"name":"First","description":"Finish","iconImageId":912,
                "enabled":false,"awardingUniverse":{"id":42,"name":"Hidden"},
                "statistics":{"awardedCount":500}}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Badges(AtomicUsize::new(0)));
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    world::set_engine_property(&w, &game, "GameId", json!(42), None)?;
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        b=game:GetService("BadgeService")
        task.spawn(function()
            mismatch=pcall(b.GetBadgeInfoAsync,b,81)
            info=b:GetBadgeInfoAsync(81)
            disabled=b:IsDisabled(81)
            legal=b:IsLegal(81)
            copy=b:GetBadgeInfoAsync(81)
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return copy~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(mismatch==false and info and info.Name=="First" and info.Description=="Finish")
        assert(info.IconImageId==912 and info.IsEnabled==false and info.statistics==nil)
        assert(disabled and legal and info.awardingUniverse==nil)
        info.Name="Modified"
        assert(copy.Name=="First")
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["badgeInfo"]=json!({
        "81":{"Name":"Local","IconImageId":1,"IsEnabled":true,"UniverseId":43},"82":null,
        "83":{"Id":84,"IsEnabled":true,"UniverseId":42},
        "84":{"IsEnabled":false,"enabled":true,"UniverseId":42,"awardingUniverse":{"id":43}},
        "85":{"IsEnabled":false}
    });
    lua.load(r#"
        assert(b:GetBadgeInfoAsync(81).Name=="Local")
        assert(not b:IsDisabled(81) and not b:IsLegal(81))
        for _,id in {0,82,83,84} do
            assert(not pcall(b.IsDisabled,b,id) and not pcall(b.IsLegal,b,id))
        end
        assert(b:IsDisabled(85) and not pcall(b.IsLegal,b,85))
        assert(not pcall(b.GetBadgeInfoAsync,b,82))
    "#).exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),2);
    Ok(())
}

#[test]
fn group_info_joins_public_roles_and_emblem_and_respects_host_overrides() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Details(AtomicUsize);
    impl Fetch for Details {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(match req.url() {
                "https://groups.roblox.com/v1/groups/8" => json!({
                    "id":8,"name":"Studio","description":"Hello","shout":"hidden",
                    "owner":{"userId":55,"username":"Sky","displayName":"Skyler"}
                }),
                "https://groups.roblox.com/v1/groups/8/roles" => json!({"groupId":8,"roles":[
                    {"name":"Hidden","rank":5,"isPublic":false},
                    {"name":"Owner","rank":255,"memberCount":1}
                ]}),
                "https://thumbnails.roblox.com/v1/groups/icons?groupIds=8&size=150x150&format=Png&isCircular=false" =>
                    json!({"data":[{"targetId":8,"state":"Completed","imageUrl":"https://tr.rbxcdn.com/icon"}]}),
                _ => return Err("unexpected group lookup".into()),
            })
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let fetch = Arc::new(Details(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        g=game:GetService("GroupService")
        task.spawn(function() info=g:GetGroupInfoAsync(8) end)
        task.spawn(function() copy=g:GetGroupInfoAsync(8) end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return info~=nil and copy~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(info and info.Id==8 and info.Name=="Studio" and info.Description=="Hello")
        assert(info.Owner.Name=="Sky" and info.Owner.Id==55 and info.shout==nil)
        assert(#info.Roles==1 and info.Roles[1].Rank==255 and info.Roles[1].memberCount==nil)
        assert(info.EmblemUrl=="https://tr.rbxcdn.com/icon")
        info.Roles[1].Name="Edited"
        assert(copy.Roles[1].Name=="Owner")
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["groupInfo"]=json!({"8":{"Name":"Local"},"9":null});
    lua.load("assert(g:GetGroupInfoAsync(8).Name=='Local' and not pcall(g.GetGroupInfoAsync,g,9))").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),3);
    Ok(())
}

#[test]
fn friend_pages_merge_partial_profiles_across_chunks_without_reordering() -> Result<()> {
    let (lua,w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "friendPages":{"4":{"data":[
            {"Id":7,"Username":"Seven"}, {"Id":8,"displayName":"Eight here"},
            {"Id":9,"name":"Nine"}, {"Id":11,"display_name":"Hidden"},
            {"Id":12,"Username":"Twelve"}, {"Id":13,"Username":"First"}
        ],"nextPageCursor":"next"}},
        "friendPageChunks":{"4":{"next":{"data":[
            {"user_id":7,"display_name":"Seven here","private":"omit"},
            {"id":8,"name":"Eight"}, {"Id":9,"userId":10,"DisplayName":"Wrong"},
            {"Id":13,"Username":"Second","DisplayName":"Wrong"}
        ]}}},
        "userInfo":{"9":{"Username":"Nine","DisplayName":"Nine here"},"11":null}
    });
    lua.load(r#"
        local page=game.Players:GetFriendsAsync(User.fromId(4)):GetCurrentPage()
        assert(#page==5, #page)
        assert(page[1].Id==7 and page[1].DisplayName=="Seven here" and page[1].private==nil)
        assert(page[2].Username=="Eight" and page[2].DisplayName=="Eight here")
        assert(page[3].Username=="Nine" and page[3].DisplayName=="Nine here")
        assert(page[4].Id==12 and page[4].DisplayName=="Twelve")
        assert(page[5].Username=="First" and page[5].DisplayName=="First")
    "#).exec()
}

#[test]
fn friend_pages_request_only_absent_public_profiles_and_recheck_host_masks() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Profiles(AtomicUsize);
    impl Fetch for Profiles {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let Request::PostJson(url, body) = req else { return Err("unexpected request".into()) };
            let payload: serde_json::Value = serde_json::from_str(body).unwrap();
            if url != "https://users.roblox.com/v1/users" || payload["userIds"] != json!([7, 11, 14]) {
                return Err("unexpected profile batch".into());
            }
            Ok(json!({"data":[{"id":7,"name":"Seven"},{"id":11,"name":"Eleven","displayName":"Sky"},
                {"id":14,"name":"Removed"},{"id":9,"name":"Hidden"}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"]=json!({
        "friendPages":{"4":[11,8,7,9,14,7,{"Id":8,"Username":"Eight"}]},
        "userInfo":{"9":null}
    });
    let fetch = Arc::new(Profiles(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        local p=game.Players
        assert(#p:GetFriendsAsync(User.fromId(4)):GetCurrentPage()==1)
        task.spawn(function() page=p:GetFriendsAsync(4):GetCurrentPage() end)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["userInfo"]["14"]=json!(null);
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return page~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(page and #page==3)
        assert(page[1].Id==11 and page[1].DisplayName=="Sky")
        assert(page[2].Username=="Eight" and page[3].Username=="Seven")
    "#).exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),1);
    Ok(())
}

#[test]
fn session_group_field_aliases_preserve_visibility_membership_and_order() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(4), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "groupRoles":{"4":{"UserId":4,"data":[
            {"Group":{"Id":2,"Name":"Studio"},"IsPrimary":true,"Roles":[
                {"Id":5,"Name":"Private","Rank":200,"IsPublic":false},
                {"Id":6,"Name":"Artist","Rank":11},{"Id":7}
            ],"Role":{"Id":5,"Name":"Private","Rank":200}},
            {"group":{"id":3},"IsMember":false,"role":{"name":"Not assigned","rank":20}},
            {"group":{"Id":4},"role":{"id":8,"Name":"Tester","Rank":3}}
        ]}},
        "groupInfo":{"2":{"Roles":[{"Id":7,"Name":"Builder","Rank":12}]}}
    });
    lua.load(r#"
        g,p=game:GetService("GroupService"),game.Players.LocalPlayer
        local groups=g:GetGroupsAsync(4)
        assert(#groups==2 and groups[1].Name=="Studio" and groups[1].IsPrimary)
        assert(groups[1].Role=="Artist" and groups[2].Role=="Tester")
        local r=g:GetRolesInGroupAsync(4,2)
        assert(r.IsMember and #r.Roles==2 and r.Roles[1].Id==6 and r.Roles[2].Name=="Builder")
        assert(p:GetRankInGroupAsync(2)==11 and p:GetRoleInGroup(4)=="Tester")
        assert(not p:IsInGroupAsync(3) and not g:GetRolesInGroupAsync(4,3).IsMember)
    "#).exec()?;
    for invalid in [
        json!({"group":{"id":2,"Id":3}}),
        json!({"group":{"id":2},"isMember":true,"IsMember":false}),
        json!({"group":{"id":2},"Roles":[{"id":5,"Id":6,"Name":"Conflict","Rank":8}]}),
    ] {
        w.borrow_mut().snapshot["client_api"]["groupRoles"]["4"]["data"][0] = invalid;
        lua.load("assert(not pcall(g.GetGroupsAsync,g,4))").exec()?;
    }
    Ok(())
}

#[test]
fn membership_role_references_resolve_only_public_assigned_roles() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(4), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "groupRoles":{"4":{"data":[
            {"group":{"id":2},"roles":[{"id":7},{"id":8},{"id":9},{"id":10,"name":"Current"},
                {"id":11,"isPublic":false},{"id":12},{"id":99}],
                "role":{"id":7,"name":"Hidden","rank":40}},
            {"group":{"id":3},"role":{"id":9}},
            {"group":{"id":4},"role":{"id":9}}
        ]}},
        "groupInfo":{
            "2":{"Id":2,"Roles":[
                {"Id":1,"Name":"Unassigned","Rank":255},
                {"Id":7,"Name":"Hidden","Rank":40,"IsPublic":false},
                {"Id":8,"Name":"Base","Rank":1,"IsBaseRole":true},
                {"Id":9,"Name":"Designer","Rank":10},
                {"Id":10,"Name":"Old","Rank":12},
                {"Id":11,"Name":"Masked","Rank":20},
                {"Id":12,"Name":"Duplicate","Rank":21},{"Id":12,"Name":"Conflict","Rank":22}
            ]},
            "3":{"id":3,"roles":[{"id":9,"name":"Builder","rank":5}]},
            "4":{"id":3,"roles":[{"id":9,"name":"Wrong","rank":5}]}
        }
    });
    lua.load(r#"
        local g,p=game:GetService("GroupService"),game.Players.LocalPlayer
        local r=g:GetRolesInGroupAsync(4,2)
        assert(r.IsMember and #r.Roles==2)
        assert(r.Roles[1].Name=="Designer" and r.Roles[1].Id==9)
        assert(r.Roles[2].Name=="Current" and r.Roles[2].Rank==12)
        local groups=g:GetGroupsAsync(4)
        for i,name in {"Designer","Builder","Member"} do
            assert(groups[i].Role==name and p:GetRoleInGroupAsync(i+1)==name)
            assert(p:GetRankInGroup(i+1)==groups[i].Rank and p:IsInGroupAsync(i+1))
        end
        assert(groups[1].Rank==10 and groups[2].Rank==5 and groups[3].Rank==0)
    "#).exec()
}

#[test]
fn sparse_group_memberships_use_only_matching_local_display_records() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "groupRoles":{"4":{"data":[{"group":{"id":2}},{"group":{"id":3,"name":"Inline","emblemUrl":""}}],
            "nextPageCursor":"more"}},
        "groupRolePages":{"4":{"more":{"data":[
            {"group":{"id":2},"role":{"name":"Artist","rank":5}},
            {"group":{"id":5}},{"group":{"id":6},"isMember":false}
        ]}}},
        "groupInfo":{
            "2":{"Id":2,"Name":"Studio","EmblemUrl":"logo","EmblemId":123,"isPrimary":true},
            "3":{"id":3,"name":"Older","emblemUrl":"old","emblemId":456},
            "5":{"id":6,"name":"Wrong"},
            "6":{"id":6,"name":"Not a member"}
        }
    });
    lua.load(r#"
        local service=game:GetService("GroupService")
        local rows=service:GetGroupsAsync(4)
        assert(#rows==3)
        assert(rows[1].Name=="Studio" and rows[1].EmblemUrl=="logo" and rows[1].EmblemId==123)
        assert(rows[1].Role=="Artist" and rows[1].Rank==5 and not rows[1].IsPrimary)
        assert(rows[2].Name=="Inline" and rows[2].EmblemUrl=="" and rows[2].EmblemId==456)
        assert(rows[3].Id==5 and rows[3].Name=="")
        rows[1].Name="changed"
        assert(service:GetGroupsAsync(4)[1].Name=="Studio")
    "#).exec()
}

#[test]
fn public_membership_follows_encoded_cursors_and_caches_only_complete_lists() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Pages(AtomicUsize);
    impl Fetch for Pages {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            let call = self.0.fetch_add(1, Ordering::Relaxed);
            match req.url() {
                "https://groups.roblox.com/v2/users/4/groups/roles" =>
                    Ok(json!({"userId":4,"data":[{"group":{"id":2}}],"nextPageCursor":"a+/=&b"})),
                "https://groups.roblox.com/v2/users/4/groups/roles?cursor=a%2B%2F%3D%26b" if call==1 =>
                    Ok(json!({"data":[],"nextPageCursor":"a+/=&b"})),
                "https://groups.roblox.com/v2/users/4/groups/roles?cursor=a%2B%2F%3D%26b" =>
                    Ok(json!({"userId":4,"data":[{"group":{"id":21},"isPrimaryGroup":true,
                        "role":{"id":9,"rank":42,"name":"Artist"}}]})),
                _ => Err("unexpected page".into()),
            }
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(4), None)?;
    let fetch = Arc::new(Pages(AtomicUsize::new(0)));
    set_fetch(&lua,fetch.clone());
    w.borrow_mut().snapshot["client_api"] = json!({"groupInfo":{"2":{"id":2,"name":"Session only"}}});
    lua.load(r#"
        task.spawn(function()
            local p=game.Players.LocalPlayer
            cycle=pcall(p.IsInGroupAsync,p,21)
            groups=game:GetService("GroupService"):GetGroupsAsync(4)
            member=p:IsInGroupAsync(21)
            role=p:GetRoleInGroupAsync(21)
            roles=game:GetService("GroupService"):GetRolesInGroupAsync(4,21)
        end)
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return roles~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(cycle==false and member and role=='Artist' and roles.Roles[1].Rank==42)").exec()?;
    lua.load("assert(#groups==2 and groups[1].Name=='' and groups[2].Id==21 and groups[2].IsPrimary and groups[2].Role=='Artist')").exec()?;
    assert_eq!(fetch.0.load(Ordering::Relaxed),4);
    Ok(())
}

#[test]
fn public_membership_checks_validate_owner_on_both_page_and_row() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    struct Mixed(serde_json::Value);
    impl Fetch for Mixed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            Ok(self.0.clone())
        }
    }
    for page in [
        json!({"userId":8,"data":[{"group":{"id":21}}]}),
        json!({"userId":4,"data":[{"userId":8,"group":{"id":21}}]}),
        json!({"data":[{"groupId":22,"group":{"id":21}}]}),
    ] {
        let (lua,w) = setup()?;
        let s = scheduler_for(&lua)?;
        world::set_engine_property(&w, "player", "UserId", json!(4), None)?;
        set_fetch(&lua,std::sync::Arc::new(Mixed(page)));
        lua.load(r#"
            local p=game.Players.LocalPlayer
            local g=game:GetService("GroupService")
            task.spawn(function() membership=pcall(p.IsInGroupAsync,p,21) end)
            task.spawn(function() roles=pcall(g.GetRolesInGroupAsync,g,4,21) end)
        "#).exec()?;
        for _ in 0..200 {
            tick(&lua,&s);
            if lua.load("return membership~=nil and roles~=nil").eval::<bool>()? { break; }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        lua.load("assert(membership==false and roles==false)").exec()?;
    }
    Ok(())
}

#[test]
fn group_override_finishes_one_waiter_and_preserves_the_shared_request() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
    #[derive(Default)]
    struct Delayed(Mutex<()>, AtomicUsize);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            self.1.fetch_add(1, Ordering::Relaxed);
            let _guard = self.0.lock().unwrap();
            Ok(json!({"data":[{"group":{"id":9},"role":{"name":"Builder","rank":12}}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(71), None)?;
    let fetch = Arc::new(Delayed::default());
    let guard = fetch.0.lock().unwrap();
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        local p=game.Players.LocalPlayer
        task.spawn(function() rank=p:GetRankInGroupAsync(8) end)
        task.spawn(function() role=p:GetRoleInGroupAsync(9) end)
    "#).exec()?;
    tick(&lua,&s);
    world::set_engine_property(&w, "player", "__Groups", json!({"8":{"rank":42}}), None)?;
    for _ in 0..4 { tick(&lua,&s); }
    lua.load(r#"
        assert(rank==42 and not role)
        task.spawn(function() member=game.Players.LocalPlayer:IsInGroupAsync(9) end)
    "#).exec()?;
    tick(&lua,&s);
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return member~=nil and role~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(member and role=='Builder' and rank==42)").exec()?;
    assert_eq!(fetch.1.load(Ordering::Relaxed),1);
    Ok(())
}

#[test]
fn avatar_clear_detaches_inflight_readers_without_recaching_old_reply() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex, mpsc, atomic::{AtomicUsize, Ordering}};
    struct Delayed {
        calls: AtomicUsize,
        started: mpsc::Sender<()>,
        gate: Mutex<mpsc::Receiver<()>>,
    }
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let first = self.calls.fetch_add(1, Ordering::Relaxed) == 0;
            if first {
                self.started.send(()).map_err(|_| "closed")?;
                self.gate.lock().unwrap().recv_timeout(std::time::Duration::from_secs(5))
                    .map_err(|_| "closed")?;
            }
            let rig = if first { "R6" } else { "R15" };
            Ok(json!({"assets":[],"playerAvatarType":rig}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(71), None)?;
    let (started, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let fetch = Arc::new(Delayed { calls: AtomicUsize::new(0), started, gate: Mutex::new(gate) });
    set_fetch(&lua,fetch.clone());
    lua.load(r#"
        function read(key)
            task.spawn(function()
                _G[key]=game.Players:GetCharacterAppearanceInfoAsync(71).playerAvatarType
            end)
        end
        read("oldA")
        read("oldB")
    "#).exec()?;
    tick(&lua,&s);
    ready.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    lua.load(r#"
        game.Players.LocalPlayer:ClearCachedAvatarAppearance()
        read("fresh")
    "#).exec()?;
    for _ in 0..100 {
        tick(&lua,&s);
        if lua.load("return _G.fresh~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(_G.fresh=='R15' and not _G.oldA and not _G.oldB)").exec()?;
    release.send(()).unwrap();
    for _ in 0..100 {
        tick(&lua,&s);
        if lua.load("return _G.oldA~=nil and _G.oldB~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(_G.oldA=="R6" and _G.oldB=="R6")
        assert(game.Players:GetCharacterAppearanceInfoAsync(71).playerAvatarType=="R15")
    "#).exec()?;
    assert_eq!(fetch.calls.load(Ordering::Relaxed),2);
    Ok(())
}

#[test]
fn host_patch_completes_only_satisfied_lookups_before_public_reply() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Delayed(Arc<Mutex<()>>);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            let _guard = self.0.lock().unwrap();
            Ok(json!({"data":[{"id":22,"name":"Public"}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua, Arc::new(Delayed(gate.clone())));
    lua.load(r#"
        task.spawn(function() name=game.Players:GetNameFromUserIdAsync(21) end)
        task.spawn(function() batch=game:GetService("UserService"):GetUserInfosByUserIdsAsync({21,22}) end)
        task.spawn(function() avatar=game.Players:GetCharacterAppearanceInfoAsync(21) end)
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(not name and not batch and not avatar)").exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("userInfo".into(),json!({"21":{"Username":"Current"}})),
        ("appearance".into(),json!({"21":{"assets":[],"playerAvatarType":"R6"}})),
    ]));
    for _ in 0..4 { tick(&lua,&s); }
    lua.load("assert(name=='Current' and avatar.playerAvatarType=='R6' and not batch)").exec()?;
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return batch~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(#batch==2 and batch[1].Username=='Current' and batch[2].Username=='Public')").exec()
}

#[test]
fn pending_profile_batch_tracks_roster_without_a_snapshot_patch() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Delayed(Arc<Mutex<()>>);
    impl Fetch for Delayed {
        fn fetch(&self, request: &Request) -> std::result::Result<serde_json::Value, String> {
            let _guard = self.0.lock().unwrap();
            if matches!(request, Request::Get(_)) {
                return Ok(json!({"id":12,"name":"AccountName"}));
            }
            Ok(json!({"data":[{"id":12,"name":"Stale"},{"id":13,"name":"Public"}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    world::set_engine_property(&w, "player", "UserId", json!(11), None)?;
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua, Arc::new(Delayed(gate.clone())));
    lua.load(r#"
        task.spawn(function()
            rows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({11,12,13})
        end)
        task.spawn(function()
            liveRows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({12})
        end)
        task.spawn(function() liveName=game.Players:GetNameFromUserIdAsync(12) end)
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(not liveRows and not liveName and not rows)").exec()?;
    world::set_engine_property(&w, "player", "UserId", json!(12), None)?;
    world::set_engine_property(&w, "player", "DisplayName", json!("Live"), None)?;
    for _ in 0..4 { tick(&lua,&s); }
    lua.load(r#"
        -- Live account names cannot be inferred from script-editable roster names.
        assert(not liveName)
        assert(#liveRows==1 and liveRows[1].DisplayName=="Live" and not rows)
    "#).exec()?;
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return rows~=nil and liveName~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(liveName=="AccountName",tostring(liveName))
        assert(#rows==2,tostring(#rows))
        assert(rows[1].Id==12 and rows[1].DisplayName=="Live",rows[1].DisplayName)
        assert(rows[2].Id==13 and rows[2].Username=="Public")
    "#).exec()
}

#[test]
fn pending_profile_batch_obeys_new_host_masks_and_omits_absent_rows() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex, mpsc};
    struct Delayed(Mutex<mpsc::Receiver<()>>);
    impl Fetch for Delayed {
        fn fetch(&self, _: &Request) -> std::result::Result<serde_json::Value, String> {
            self.0.lock().unwrap().recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            Ok(json!({"data":[{"id":11,"name":"Hidden"},{"id":12,"name":"Old"},
                {"id":13,"name":"Public","hasVerifiedBadge":true},{"id":14,"UserId":15,"name":"Mismatch"}]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let (release, wait) = mpsc::channel();
    set_fetch(&lua,Arc::new(Delayed(Mutex::new(wait))));
    lua.load(r#"
        task.spawn(function()
            pendingRows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({11,12,13,14})
        end)
    "#).exec()?;
    tick(&lua,&s);
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("userInfo".into(),json!({"11":null,"12":{"Username":"Updated"}}))
    ]));
    release.send(()).unwrap();
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return pendingRows~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(#pendingRows==2,tostring(#pendingRows))
        assert(pendingRows[1].Id==12 and pendingRows[1].Username=="Updated")
        assert(pendingRows[2].Id==13 and pendingRows[2].HasVerifiedBadge)
    "#).exec()
}

#[test]
fn session_profile_aliases_agree_across_batch_forward_and_reverse_queries() -> Result<()> {
    let (lua,w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({"userInfo":{
        "31":{"id":31,"name":"WebName","displayName":"Web","hasVerifiedBadge":true},
        "32":{"user_id":32,"name":"DeskName","display_name":"Desk","has_verified_badge":true},
        "33":{"Id":33,"Username":"Wrong","user_id":99},
        "34":{"Username":"Conflict","name":"Other"},
        "35":{"userId":35,"username":"Plain","displayName":""},
        "36":{"Username":"Mismatch","HasVerifiedBadge":false,"hasVerifiedBadge":true},
        "9007199254740993":{"Username":"Rounded"}
    }});
    lua.load(r#"
        local p=game.Players
        local rows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({32,31,33,34,35,36,31})
        assert(#rows==3,tostring(#rows))
        assert(rows[1].Id==32 and rows[1].DisplayName=="Desk" and rows[1].HasVerifiedBadge)
        assert(rows[2].Id==31 and rows[2].DisplayName=="Web" and rows[2].HasVerifiedBadge)
        assert(rows[3].DisplayName=="Plain" and not rows[3].HasVerifiedBadge)
        for _,row in rows do
            assert(p:GetNameFromUserIdAsync(row.Id)==row.Username)
            assert(p:GetUserIdFromNameAsync(string.lower(row.Username))==row.Id)
        end
        for _,id in {33,34,36} do assert(not pcall(p.GetNameFromUserIdAsync,p,id)) end
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Rounded"))
        assert(not pcall(p.GetNameFromUserIdAsync,p,"9007199254740993"))
    "#).exec()
}

#[test]
fn public_profile_queries_reject_mixed_identities_and_collapse_exact_duplicates() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    struct Users;
    impl Fetch for Users {
        fn fetch(&self, request: &Request) -> std::result::Result<serde_json::Value, String> {
            match request {
                Request::Get(_) => Ok(json!({"id":31,"name":"Wrong","user_id":99})),
                Request::PostJson(url, _) if url.contains("usernames/") =>
                    Ok(json!({"data":[{"requestedUsername":"Wrong","id":31,"UserId":99}]})),
                Request::PostJson(..) => Ok(json!({"data":[
                    {"id":31,"name":"Wrong","user_id":99},
                    {"id":32,"name":"First"},{"id":32,"name":"Second"},{"id":32,"name":"First"},
                    {"id":33,"name":"Good"},{"id":33,"name":"Good"},
                    {"id":34,"name":"Last","display_name":"Final"}
                ]})),
                _ => Err("unexpected request".into()),
            }
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    set_fetch(&lua,std::sync::Arc::new(Users));
    lua.load(r#"
        local p=game.Players
        task.spawn(function() forward=pcall(p.GetNameFromUserIdAsync,p,31) end)
        task.spawn(function() reverse=pcall(p.GetUserIdFromNameAsync,p,"Wrong") end)
        task.spawn(function() rows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({34,32,31,33}) end)
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("return rows~=nil and forward~=nil and reverse~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    drop(w);
    lua.load(r#"
        assert(forward==false and reverse==false)
        assert(#rows==2 and rows[1].Id==34 and rows[1].DisplayName=="Final")
        assert(rows[2].Id==33 and rows[2].Username=="Good")
    "#).exec()
}

#[test]
fn public_user_batches_merge_only_requested_unmasked_profiles() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Users(Mutex<Vec<Vec<i64>>>);
    impl Fetch for Users {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            let Request::PostJson(url, body) = req else { return Err("unexpected request".into()) };
            assert_eq!(url, "https://users.roblox.com/v1/users");
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            let ids: Vec<i64> = serde_json::from_value(body["userIds"].clone()).unwrap();
            let mut rows = vec![json!({"id":9,"name":"Masked"}),json!({"id":8,"name":"Overwrite"})];
            for id in ids.iter().rev() {
                rows.push(json!({"id":id,"name":format!("User{id}"),"displayName":"Sky",
                    "hasVerifiedBadge":true,"private":"ignored"}));
            }
            self.0.lock().unwrap().push(ids);
            Ok(json!({"data":rows}))
        }
    }
    let (lua,w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({"userInfo":{"8":{"Username":"Host"},"9":null}});
    let s = scheduler_for(&lua)?;
    let calls = Arc::new(Users(Mutex::default()));
    set_fetch(&lua,calls.clone());
    lua.load(r#"
        done=0
        for i=1,2 do task.spawn(function()
            local ids={if i==1 then 101 else 201,8,9,101,0}
            for j=102,201 do table.insert(ids,j) end
            local rows=game:GetService("UserService"):GetUserInfosByUserIdsAsync(ids)
            assert(#rows==102,tostring(#rows))
            assert(rows[1].Username=="User"..ids[1] and rows[1].HasVerifiedBadge and rows[1].private==nil)
            assert(rows[2].Username=="Host" and rows[102].Id==202-i and rows[102].DisplayName=="Sky")
            rows[1].Username="Changed"
            done+=1
        end) end
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.globals().get::<i64>("done")? == 2 { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(lua.globals().get::<i64>("done")?,2);
    assert_eq!(*calls.0.lock().unwrap(),vec![(101..=200).collect::<Vec<_>>(),vec![201]]);
    Ok(())
}

#[test]
fn pending_store_searches_and_group_pages_follow_session_changes() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Condvar, Mutex};
    struct Store(Arc<Mutex<usize>>, Arc<Condvar>);
    impl Fetch for Store {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            *self.0.lock().unwrap() += 1;
            self.1.notify_one();
            if req.url().contains("relationships") { return Err("unavailable".into()); }
            Ok(json!({"creatorStoreAssets":[]}))
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = json!({"publicStoreSearch":true});
    let requests = Arc::new(Mutex::new(0));
    let guard = requests.lock().unwrap();
    let started = Arc::new(Condvar::new());
    set_fetch(&lua, Arc::new(Store(requests.clone(), started.clone())));
    lua.load(r#"
        replies={}
        local ins=game:GetService("InsertService")
        local g=game:GetService("GroupService")
        for k,job in {
            models=function() return ins:GetFreeModelsAsync("oak",0)[1].Results end,
            decals=function() return ins:GetFreeDecalsAsync("oak",0)[1].Results end,
            audio=function() return assets:SearchAudioAsync(Instance.new("AudioSearchParams")):GetCurrentPage() end,
            allies=function() return g:GetAlliesAsync(5) end,
            enemies=function() return g:GetEnemiesAsync(5) end,
        } do task.spawn(function() replies[k]=table.pack(pcall(job)) end) end
    "#).exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("freeModels".into(),json!([{"Name":"Oak tree","Id":10},{"Name":"Pine","Id":9}])),
        ("freeDecals".into(),json!([{"Name":"Oak leaf","Id":11}])),
        ("audioCatalog".into(),json!([{"Title":"Rain","Id":12,"Duration":5}])),
        ("allies".into(),json!({"5":{"0":{"groupId":5,"relationshipType":"Allies","nextRowIndex":1,
            "relatedGroups":[{"id":6,"name":"First"}]},"1":{"groupId":5,"relationshipType":"Allies",
            "relatedGroups":[{"id":7,"name":"Next"}]}}})),
        ("enemies".into(),json!({"5":[{"Id":8,"Name":"Other"}]})),
    ]));
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("local n=0 for _ in replies do n+=1 end return n==5").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        for k,r in replies do assert(r[1],k..": "..tostring(r[2])) end
        assert(#replies.models[2]==1 and replies.models[2][1].Name=="Oak tree")
        assert(replies.decals[2][1].Name=="Oak leaf")
        assert(replies.audio[2][1].Title=="Rain")
        assert(replies.enemies[2]:GetCurrentPage()[1].Id==8)
        local p=replies.allies[2]
        assert(not p.IsFinished and p:GetCurrentPage()[1].Id==6)
        p:AdvanceToNextPageAsync()
        assert(p.IsFinished and p:GetCurrentPage()[1].Id==7)
    "#).exec()?;
    // Patched session data can satisfy every Lua waiter before the mock
    // workers acquire the released lock. Observe their starts separately.
    let (count, _) = started.wait_timeout_while(
        requests.lock().unwrap(), std::time::Duration::from_secs(2), |n| *n < 5,
    ).unwrap();
    let observed = *count;
    drop(count);
    assert_eq!(observed, 5);
    Ok(())
}

#[test]
fn catalog_queries_recheck_session_records_after_yielding() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Delayed(Arc<Mutex<()>>);
    impl Fetch for Delayed {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            let _guard = self.0.lock().unwrap();
            if req.url().contains("/items/") {
                return Ok(json!({"id":2,"itemType":"Asset","name":"Stale"}));
            }
            Err("public lookup failed".into())
        }
    }
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    let gate = Arc::new(Mutex::new(()));
    let guard = gate.lock().unwrap();
    set_fetch(&lua, Arc::new(Delayed(gate.clone())));
    lua.load(r#"
        replies={}
        local a=game:GetService("AvatarEditorService")
        local kind=Enum.AvatarItemType.Asset
        for k,job in {
            item=function() return a:GetItemDetailsAsync(2,kind) end,
            batch=function() return a:GetBatchItemDetailsAsync({2,99,2},kind) end,
            bundle=function() return assets:GetBundleDetailsAsync(3) end,
            bundles=function() return a:GetRecommendedBundlesAsync(3) end,
            hats=function() return a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2) end,
            audio=function() return assets:GetAudioMetadataAsync({7}) end,
            page=function() return a:GetBundlesByAssetIdAsync(2,10):GetCurrentPage() end,
        } do task.spawn(function() replies[k]=table.pack(pcall(job)) end) end
    "#).exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("items".into(),json!({"2":{"Id":2,"Name":"Fresh"}})),
        ("bundles".into(),json!({"3":{"Id":3,"Name":"Set"}})),
        ("recommendedAssets".into(),json!({"Hat":{"0":[{"id":8}]}})),
        ("recommendedBundles".into(),json!({"3":[{"id":9}]})),
        ("bundlesByAsset".into(),json!({"2":[3]})),
        ("audioMetadata".into(),json!({"7":{"Title":"Rain","Duration":6}})),
    ]));
    drop(guard);
    for _ in 0..400 {
        tick(&lua,&s);
        if lua.load("local n=0 for _ in replies do n+=1 end return n==7").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        for k,r in replies do assert(r[1],k..": "..tostring(r[2])) end
        assert(replies.item[2].Name=="Fresh")
        local batch=replies.batch[2]
        assert(#batch==2 and batch[1].Name=="Fresh" and batch[1]~=batch[2])
        assert(replies.bundle[2].Name=="Set" and replies.page[2][1].Name=="Set")
        assert(replies.bundles[2][1].Id==9 and replies.hats[2][1].Id==8)
        assert(replies.audio[2][1].Title=="Rain")
    "#).exec()
}

#[test]
fn catalog_cursors_reject_replays_across_advances_and_keep_retry_position() -> Result<()> {
    let (lua,w)=setup()?;
    lua.globals().set("catalog",super::super::library(&lua,&w,"Rove.Catalog",include_str!("catalog.luau"))?)?;
    lua.load(r#"
        local repaired=false
        local bundles=catalog.reader("GetBundlesByAssetIdAsync",function(_,_,_,cursor)
            if not cursor then return {{Id=1}},"a" end
            if cursor=="a" then return {{Id=2}},"b" end
            if not repaired then return {{Id=3}},"a" end
            return {{Id=4}},nil
        end)
        local page=bundles(nil,1,10)
        page:AdvanceToNextPageAsync()
        assert(not pcall(page.AdvanceToNextPageAsync,page),"bundle cursor loop")
        assert(not page.IsFinished and page:GetCurrentPage()[1].Id==2)
        repaired=true
        page:AdvanceToNextPageAsync()
        assert(page.IsFinished and page:GetCurrentPage()[1].Id==4)

        local retry=false
        local audio=catalog.reader("SearchAudioAsync",function(_,_,cursor)
            if not cursor then return {},"hidden" end
            if cursor=="hidden" then return {{Id=7}},"next" end
            if cursor=="next" then return {},"pending" end
            if not retry then return {{Id=8}},"hidden" end
            return {{Id=9}},nil
        end)
        local p=Instance.new("AudioSearchParams")
        p.MaxPageSize=1
        local songs=audio(assets,p)
        assert(songs:GetCurrentPage()[1].Id==7)
        assert(not pcall(songs.AdvanceToNextPageAsync,songs),"filtered audio cursor loop")
        assert(not songs.IsFinished and songs:GetCurrentPage()[1].Id==7)
        retry=true
        songs:AdvanceToNextPageAsync()
        assert(songs.IsFinished and songs:GetCurrentPage()[1].Id==9)

        local slow=true
        local concurrent=catalog.reader("GetBundlesByAssetIdAsync",function(_,_,_,cursor)
            if not cursor then return {{Id=10}},"start" end
            if cursor=="start" and slow then
                slow=false
                coroutine.yield()
                return {{Id=99}},"later"
            end
            if cursor=="start" then return {{Id=11}},"middle" end
            if cursor=="middle" then return {{Id=12}},"later" end
            return {{Id=13}},nil
        end)(nil,1,10)
        local worker=coroutine.create(function() concurrent:AdvanceToNextPageAsync() end)
        assert(coroutine.resume(worker) and coroutine.status(worker)=="suspended")
        concurrent:AdvanceToNextPageAsync()
        assert(coroutine.resume(worker) and coroutine.status(worker)=="dead")
        assert(concurrent:GetCurrentPage()[1].Id==11)
        concurrent:AdvanceToNextPageAsync()
        assert(concurrent:GetCurrentPage()[1].Id==12)
        concurrent:AdvanceToNextPageAsync()
        assert(concurrent.IsFinished and concurrent:GetCurrentPage()[1].Id==13)
    "#).exec()
}

#[test]
fn public_catalog_decodes_typed_fields_and_unblocks_all_waiters() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Canned(Mutex<Vec<String>>, std::sync::atomic::AtomicBool);
    impl Fetch for Canned {
        fn fetch(&self, request: &Request) -> std::result::Result<serde_json::Value, String> {
            let url = request.url();
            self.0.lock().unwrap().push(url.into());
            let item = json!({"itemType":"Asset","assetType":8,"id":42,"name":"Hat","owned":true,"isPurchasable":true});
            let bundle = json!({"id":4,"name":"Body","bundleType":"BodyParts","items":[{"type":"Asset","assetType":8,"id":42}]});
            Ok(match url {
                "https://avatar.roblox.com/v4/outfits/8/details" => json!({"outfitModel":{
                    "id":8,"assets":[{"assetType":{"name":"Shirt","id":11},"id":222}],
                    "scale":{"width":0.8},"bodyColors":{"headColor":"FF0000"}
                }}),
                "https://catalog.roblox.com/v1/bundles/4/details" => bundle,
                "https://catalog.roblox.com/v1/assets/42/bundles?limit=10&sortOrder=Asc" => {
                    json!({"data":[bundle],"nextPageCursor":"a+b=&/"})
                }
                "https://catalog.roblox.com/v1/assets/42/bundles?limit=10&sortOrder=Asc&cursor=a%2Bb%3D%26%2F" => {
                    json!({"data":[{"id":7,"creator":{"id":3,"name":"Maker"},"product":{"priceInRobux":30}}]})
                }
                "https://catalog.roblox.com/v1/bundles/4/recommendations?numItems=10" => {
                    json!({"data":[bundle]})
                }
                "https://catalog.roblox.com/v1/catalog/items/42/details?itemType=Asset" => item,
                "https://catalog.roblox.com/v1/catalog/items/43/details?itemType=Asset" =>
                    return Err("HTTP 404 (Not Found)".into()),
                "https://catalog.roblox.com/v1/catalog/items/44/details?itemType=Asset" =>
                    return Err("rate limited".into()),
                _ => {
                    // Release only after both tasks have started their request.
                    for _ in 0..200 {
                        if self.1.load(std::sync::atomic::Ordering::Acquire) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    return Err("missing bundle".into());
                }
            })
        }
    }
    let (lua, _w) = setup()?;
    let s = scheduler_for(&lua)?;
    let requests = Arc::new(Canned(Mutex::default(), Default::default()));
    set_fetch(&lua, requests.clone());
    lua.load(r#"
        failed=0
        for i=1,2 do
            task.spawn(function()
                local ok,msg=pcall(assets.GetBundleDetailsAsync,assets,99)
                assert(not ok and string.find(tostring(msg),"missing bundle"),tostring(msg))
                failed+=1
            end)
        end
        task.spawn(function()
            local a=game:GetService("AvatarEditorService")
            local info=a:GetOutfitDetailsAsync(8)
            assert(info.Assets[1].AssetType.Name=="Shirt" and info.BodyColors.HeadColor==Color3.new(1,0,0))
            local d=game.Players:GetHumanoidDescriptionFromOutfitIdAsync(8)
            assert(d.Shirt==222 and d.HeadColor==info.BodyColors.HeadColor and math.abs(d.WidthScale-.8)<.001)
            local b=assets:GetBundleDetailsAsync(4)
            assert(b.Name=="Body" and b.Items[1].AssetType=="Hat")
            b.Items[1].Id=3
            assert(assets:GetBundleDetailsAsync(4).Items[1].Id==42)
            local m=game:GetService("MarketplaceService")
            local bundle=m:GetProductInfoAsync(4,Enum.InfoType.Bundle)
            assert(bundle.BundleId==4 and bundle.Name=="Body" and bundle.Items==nil)
            assert(bundle.AssetId==nil and bundle.IsForSale==nil)
            assert(a:GetRecommendedBundlesAsync(4)[1].Items[1].Id==42)
            local page=a:GetBundlesByAssetIdAsync(42)
            assert(page:IsA("CatalogPages") and not page.IsFinished)
            local entry=page:GetCurrentPage()[1]
            assert(entry.Id==4 and entry.ItemType=="Bundle" and entry.BundledItems[1].AssetType=="Hat")
            page:AdvanceToNextPageAsync()
            entry=page:GetCurrentPage()[1]
            assert(page.IsFinished and entry.Id==7 and entry.CreatorName=="Maker" and entry.Price==30)
            page:AdvanceToNextPageAsync()
            assert(page:GetCurrentPage()[1].Id==7)
            local kind=Enum.AvatarItemType.Asset
            local detail=a:GetItemDetailsAsync(42,kind)
            assert(detail.Name=="Hat" and detail.AssetType=="Hat" and detail.Owned==nil and detail.IsPurchasable==nil)
            assert(not pcall(a.GetBatchItemDetailsAsync,a,{98,-1},kind))
            local rows=a:GetBatchItemDetailsAsync({42,43,42,43},kind)
            rows[1].Id=0
            assert(#rows==2 and rows[2].Id==42)
            local ok,msg=pcall(a.GetBatchItemDetailsAsync,a,{44,45},kind)
            assert(not ok and string.find(tostring(msg),"rate limited"))
            finished=true
        end)
    "#).exec()?;
    tick(&lua, &s);
    requests.1.store(true, std::sync::atomic::Ordering::Release);
    for _ in 0..400 {
        tick(&lua, &s);
        if lua
            .load("return finished and failed==2")
            .eval::<bool>()
            .unwrap_or(false)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(finished and failed==2)").exec()?;
    let log = requests.0.lock().unwrap();
    assert_eq!(
        log.len(),
        9,
        "shared lookups should coalesce or hit cache: {log:?}"
    );
    Ok(())
}

#[test]
fn marketplace_pages_use_display_names_without_overriding_explicit_masks() -> Result<()> {
    let (lua,w) = setup()?;
    world::set_engine_property(&w,"game","GameId",json!(301),None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "developerProducts":{"301":{"data":[
            {"productId":10,"displayName":"Coins","priceInRobux":0},
            {"ProductId":11,"Name":null,"DisplayName":"Masked"},
            {"ProductId":12,"DisplayName":"Old","displayName":"New"}
        ],"nextPageCursor":"tail"}},
        "developerProductPages":{"301":{"tail":{"data":[
            {"productId":13,"DisplayName":"Paint","PriceInRobux":7},
            {"productId":14,"DisplayName":"Foreign","UniverseId":302}
        ]}}}
    });
    lua.load(r#"
        local m=game:GetService("MarketplaceService")
        local rows=m:GetDeveloperProductsAsync():GetCurrentPage()
        assert(#rows==2 and rows[1].Name=="Coins" and rows[2].Name=="Paint")
        for _,row in rows do
            local info=m:GetProductInfoAsync(row.ProductId,Enum.InfoType.Product)
            assert(info.Name==row.Name and info.PriceInRobux==row.PriceInRobux)
        end
        for _,id in {11,12,14} do assert(not pcall(m.GetProductInfo,m,id,Enum.InfoType.Product)) end
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "developerProducts":{"301":[10,11,12,{"ProductId":13,"DisplayName":"Fresh"}]},
        "productInfo":{"Product":{
            "10":{"displayName":"Coins","priceInRobux":0},
            "11":{"DisplayName":"Wrong","productId":12},
            "12":{"DisplayName":"Foreign","universeId":302},
            "13":{"Name":"Old","priceInRobux":7}
        }}
    });
    lua.load(r#"
        local rows=game.MarketplaceService:GetDeveloperProductsAsync():GetCurrentPage()
        assert(#rows==2 and rows[1].Name=="Coins" and rows[1].PriceInRobux==0)
        assert(rows[2].Name=="Fresh" and rows[2].PriceInRobux==7)
    "#).exec()
}

#[test]
fn marketplace_host_fields_accept_consistent_aliases_only() -> Result<()> {
    let (lua,w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({"productInfo":{"GamePass":{
        "12":{"gamePassId":12,"displayName":"Access","productId":123,"assetId":99,
            "isForSale":false,"isLimited":true,"created":"yesterday","sales":0,
            "priceStatus":"OffSale","hasVerifiedBadge":true,"owned":true,
            "creator":{"name":"Studio","creatorType":"Group","creatorTargetId":7}},
        "13":{"gamePassId":13,"name":"Other","IsForSale":true,"isForSale":false,
            "Sales":9,"sales":3,"Created":"A","created":"B","priceInRobux":-1},
        "14":{"GamePassId":14,"gamePassId":15,"Name":"Wrong"}
    }}});
    lua.load(r#"
        local m=game:GetService("MarketplaceService")
        local kind=Enum.InfoType.GamePass
        local p=m:GetProductInfo(12,kind)
        assert(p.Name=="Access" and p.GamePassId==12 and p.AssetId==99 and p.ProductId==123)
        assert(p.IsForSale==false and p.IsLimited and p.Created=="yesterday" and p.Sales==0)
        assert(p.PriceStatus=="OffSale" and p.Creator.CreatorTargetId==7)
        assert(p.owned==nil and p.Owned==nil and p.hasVerifiedBadge==nil)
        local q=m:GetProductInfoAsync(13,kind)
        assert(q.IsForSale==nil and q.Sales==nil and q.Created==nil and q.PriceInRobux==nil)
        assert(not pcall(m.GetProductInfo,m,14,kind))
    "#).exec()
}

#[test]
fn marketplace_public_ids_are_scoped_by_kind_and_experience() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::Arc;
    struct Canned;
    impl Fetch for Canned {
        fn fetch(&self, req: &Request) -> std::result::Result<serde_json::Value, String> {
            Ok(match req.url() {
                "https://apis.roblox.com/game-passes/v1/game-passes/42/product-info" =>
                    json!({"targetId":42,"productId":100,"name":"Access","priceInRobux":5,"Owned":true}),
                "https://apis.roblox.com/game-passes/v1/game-passes/43/product-info" =>
                    json!({"TargetId":42,"ProductId":43,"Name":"Wrong pass"}),
                "https://apis.roblox.com/developer-products/v1/developer-products/42/details" =>
                    json!({"productId":42,"displayName":"Paint","universeId":301,"priceInRobux":3}),
                "https://apis.roblox.com/developer-products/v1/developer-products/43/details" =>
                    json!({"ProductId":43,"Name":"Wrong game","UniverseId":302}),
                "https://apis.roblox.com/developer-products/v1/developer-products/44/details" =>
                    json!({"ProductId":43,"TargetId":44,"Name":"Wrong product","UniverseId":301}),
                // Live shape of a place's details: TargetId and ProductId 0.
                "https://economy.roblox.com/v2/assets/55/details" =>
                    json!({"TargetId":0,"ProductType":null,"AssetId":55,"ProductId":0,
                        "Name":"My Place","AssetTypeId":9,"IsForSale":false}),
                // Live shape: a developer product's TargetId is its internal id.
                "https://apis.roblox.com/developer-products/v1/developer-products/1648407160/details" =>
                    json!({"TargetId":31354432,"ProductType":"Developer Product","AssetId":0,
                        "ProductId":1648407160,"Name":"Starter Pack!","UniverseId":301,"PriceInRobux":79}),
                _ => return Err("unexpected request".into()),
            })
        }
    }
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "game", "GameId", json!(301), None)?;
    let s = scheduler_for(&lua)?;
    set_fetch(&lua, Arc::new(Canned));
    lua.load(r#"
        task.spawn(function()
            local m=game:GetService("MarketplaceService")
            local t=Enum.InfoType
            local pass=m:GetProductInfo(42,t.GamePass)
            assert(pass.Name=="Access" and pass.GamePassId==42 and pass.ProductId==100)
            assert(pass.TargetId==42 and pass.Owned==nil and pass.PriceInRobux==5)
            local item=m:GetProductInfoAsync(42,t.Product)
            assert(item.Name=="Paint" and item.ProductId==42 and item.UniverseId==301)
            assert(not pcall(m.GetProductInfo,m,43,t.GamePass))
            local place=m:GetProductInfo(55)
            assert(place.Name=="My Place" and place.AssetId==55, place.Name)
            -- 0.751 answers another universe's product as the record says.
            local other=m:GetProductInfo(43,t.Product)
            assert(other.Name=="Wrong game" and other.ProductId==43 and other.UniverseId==302)
            assert(not pcall(m.GetProductInfo,m,44,t.Product))
            local pack=m:GetProductInfo(1648407160,t.Product)
            assert(pack.Name=="Starter Pack!" and pack.ProductId==1648407160, "dev product")
            assert(pack.TargetId==31354432 and pack.PriceInRobux==79 and pack.AssetId==0, tostring(pack.TargetId))
            done=true
        end)
    "#).exec()?;
    for _ in 0..150 {
        tick(&lua, &s);
        if lua.load("return done==true").eval::<bool>()? { return Ok(()); }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(done)").exec()
}

#[test]
fn screenshot_history_does_not_pile_up_between_lua_gc_cycles() -> Result<()> {
    let (lua, w) = setup()?;
    lua.gc_stop();
    lua.load(
        r#"
        local t=game:GetService("TestService")
        for i=1,24 do
            local ok,shot=t:CaptureScreenshotAsync()
            assert(ok,"screenshot "..i.." failed: "..tostring(shot))
            if i==1 then first=Content.fromObject(shot) end
            last=Content.fromObject(shot)
        end
        assert(not pcall(assets.CreateEditableImageAsync,assets,first))
        local image=assets:CreateEditableImageAsync(last)
        assert(image.Size==v(800,600))
        image:Destroy()
    "#,
    )
    .exec()?;
    let usage = w.borrow().assets.usage();
    assert!(
        usage.0 <= 12 * 1024 * 1024,
        "unexpected live image bytes {usage:?}"
    );
    lua.gc_restart();
    Ok(())
}

#[test]
fn procedural_models_coalesce_edits_and_preserve_contents_on_detach() -> Result<()> {
    let (lua, _w) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        proc=Instance.new("ProceduralModel")
        gen=Instance.new("ModuleScript",workspace)
        client.registerScriptSource(gen,[[
            local mod={Attributes={Factor=2},count=0}
            function mod.OnGenerate(params,target)
                mod.count+=1
                local part=Instance.new("Part",target)
                part.Size=params.Size*params.Attributes.Factor
                part.Name=tostring(mod.count)
                target:SetPrimaryPart(part)
            end
            return mod
        ]])
        proc.Generator=gen
        proc.Parent=workspace
        proc.Size=Vector3.new(2,3,4)
    "#,
    )
    .exec()?;
    for _ in 0..4 {
        tick(&lua, &s);
    }
    lua.load(r#"
        assert(proc:GetAttribute("Factor")==2,proc.GenerationError)
        assert(proc.PrimaryPart and proc.PrimaryPart.Name=="1" and proc.PrimaryPart.Size==proc.Size*2,proc.GenerationError)
        proc:SetAttribute("Factor",3)
        proc:SetAttribute("Factor",4)
        proc.Size=Vector3.new(3,3,3)
    "#).exec()?;
    for _ in 0..4 {
        tick(&lua, &s);
    }
    lua.load(
        r#"
        assert(proc.PrimaryPart.Name=="2" and proc.PrimaryPart.Size==proc.Size*4)
        keep=proc.PrimaryPart
        proc.Generator=nil
        proc:SetAttribute("Factor",5)
        assert(proc:ForceGeneration() and proc.PrimaryPart==keep)
    "#,
    )
    .exec()?;
    for _ in 0..3 {
        tick(&lua, &s);
    }
    lua.load("assert(proc.PrimaryPart==keep and keep:IsDescendantOf(proc));proc:Destroy()")
        .exec()
}

#[test]
fn sandbox_flag_distinguishes_offline_jobs_and_keeps_lookup_local() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["job_id"] = json!("local-fixture");
    lua.load("t=game:GetService('TestService');assert(not t.Enabled)")
        .exec()?;
    w.borrow_mut().snapshot["offline_sandbox"] = json!(true);
    w.borrow_mut().snapshot["client_api"] = json!({"items":{"2":{"Id":2}}});
    lua.load(
        r#"
        assert(t.Enabled)
        task.spawn(function()
            local a=game:GetService("AvatarEditorService")
            assert(a:GetItemDetailsAsync(2,Enum.AvatarItemType.Asset).Id==2)
            local ok,why=pcall(assets.GetBundleDetailsAsync,assets,123)
            assert(not ok and string.find(tostring(why),"offline sandbox"))
            checked=true
        end)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load("assert(checked)").exec()
}

#[test]
fn metadata_keeps_batch_positions_and_head_shapes_require_consent() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "headShapes":["round",{"Name":"square"}],
        "audioMetadata":{"9":{"Title":"Cue","DurationInSeconds":2,"AudioSubType":"Music"},
                         "13":{"Title":"Hit","AudioType":2},"18":{"AudioType":"Unknown"}}
    });
    lua.load(r#"
        local a=game:GetService("AvatarEditorService")
        assert(not pcall(a.GetHeadShapesAsync,a))
        local rows=assets:GetAudioMetadataAsync({"rbxassetid://9",1,"9",13,18})
        assert(#rows==5 and rows[1].AssetId=="9" and rows[1].Duration==2)
        assert(rows[1].AudioType==Enum.AudioSubType.Music and rows[4].AudioType==Enum.AudioSubType.SoundEffect)
        assert(rows[2].AssetId=="1" and rows[2].Title==nil and rows[5].AudioType==nil)
        rows[1].Title="edited"
        assert(rows[3].Title=="Cue")
        assert(#assets:GetAudioMetadataAsync(table.create(30,1))==30)
        assert(not pcall(assets.GetAudioMetadataAsync,assets,table.create(31,1)))
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["inventoryAccess"] = json!(true);
    lua.load(
        r#"
        local shapes=game:GetService("AvatarEditorService"):GetHeadShapesAsync()
        assert(#shapes==2 and shapes[1]=="round" and shapes[2]=="square")
    "#,
    )
    .exec()
}

#[test]
fn scoped_users_roundtrip_and_only_use_their_own_world() -> Result<()> {
    let (lua, w) = setup()?;
    world::set_engine_property(&w, "game", "GameId", json!(51), None)?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "profile":{"19":{"Name":"profile"}},"canChat":{"19":true},"badges":{"19":{"81":true}},
        "animations":{"19":[{"Id":22}]},"appearance":{"19":{"playerAvatarType":"R6","assets":[]}},
        "groupRoles":{"19":{"data":[{"group":{"id":9},"role":{"id":180,"name":"Artist","rank":8}}]}}
    });
    lua.load(r#"
        local p=game.Players.LocalPlayer
        local u=p.User
        assert(typeof(u)=="User" and u.Id==19 and u.DomainId==51 and u.DomainType==Enum.DomainType.Experience)
        assert(u==User.fromId(19) and u==User.fromString(u:ToString()))
        assert(not pcall(function() u.Id=20 end))
        assert(not pcall(User.fromId,0) and not pcall(User.fromId,2.5) and not pcall(User.fromId,2^53))
        assert(not pcall(User.fromString,"123") and not pcall(User.fromString,u:ToString().."x"))
        assert(game.Players:GetPlayerByUserId(u)==p and not p:IsFriendsWithAsync(u))
        assert(game:GetService("TextChatService"):CanUserChatAsync(u))
        assert(game:GetService("BadgeService"):CheckUserBadgesAsync(u,{81})[1]==81)
        assert(game.Players:GetProfileConfigurationFromUserIdAsync(u).Name=="profile")
        assert(game:GetService("KeyframeSequenceProvider"):GetAnimationsAsync(u):GetCurrentPage()[1].Id==22)
        assert(game.Players:GetCharacterAppearanceInfoAsync(u).playerAvatarType=="R6")
        assert(game.Players:CreateHumanoidModelFromUserIdAsync(u).Humanoid.RigType==Enum.HumanoidRigType.R6)
        assert(game:GetService("GroupService"):GetRolesInGroupAsync(u,9).Roles[1].Name=="Artist")
        local ok,reason=pcall(game.Players.GetCharacterAppearanceInfoAsync,game.Players,User.fromId(20))
        assert(not ok and tostring(reason):find("scoped User",1,true),tostring(reason))
        previousUser=u:ToString()
    "#).exec()?;
    world::set_engine_property(&w, "game", "GameId", json!(52), None)?;
    lua.load(
        r#"
        local u=User.fromString(previousUser)
        assert(u~=game.Players.LocalPlayer.User and u.DomainId==51)
        assert(not pcall(game.Players.GetPlayerByUserId,game.Players,u))
        assert(not pcall(game.Players.GetProfileConfigurationFromUserIdAsync,game.Players,u))
        assert(not pcall(game.Players.GetCharacterAppearanceInfoAsync,game.Players,u))
        assert(not pcall(game.Players.LocalPlayer.IsFriendsWithAsync,game.Players.LocalPlayer,u))
    "#,
    )
    .exec()
}

#[test]
fn creator_store_filters_prices_types_paginates_and_preserves_failed_audio() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Store(Mutex<Vec<String>>);
    impl Fetch for Store {
        fn fetch(&self, request: &Request) -> std::result::Result<serde_json::Value, String> {
            let url = request
                .url()
                .strip_prefix("https://apis.roblox.com/toolbox-service/v2/")
                .ok_or("bad host")?;
            self.0.lock().unwrap().push(url.to_owned());
            let song = |id| {
                json!({"asset":{"id":id,"assetTypeId":3,"audioType":"Music","title":"Piano","artist":"Duo","genre":"ambient","durationSeconds":6},
                "creator":{"userId":1,"name":"Author","verified":true}})
            };
            let model = |id, price, kind| {
                json!({"asset":{"id":id,"name":"Lime","assetTypeId":kind},
                "creatorStoreProduct":{"purchasePrice":{"quantity":{"significand":price}}},"creator":{"name":"Author"}})
            };
            Ok(match url {
                "assets/300"=>song(300),
                "assets/301"=>return Err("unavailable".into()),
                "assets/302"=>song(300),
                "assets:search?searchCategoryType=Audio&query=rain+%26+wind&maxPageSize=50"=>
                    json!({"creatorStoreAssets":[song(300),model(7,0,10)],"nextPageToken":"more+1"}),
                "assets:search?searchCategoryType=Audio&query=rain+%26+wind&maxPageSize=50&pageToken=more%2B1"=>
                    json!({"creatorStoreAssets":[song(305)]}),
                "assets:search?searchCategoryType=Model&query=tree&maxPageSize=50"=>
                    json!({"creatorStoreAssets":[model(5,1,10),model(6,0,13),model(7,0,10),
                        {"asset":{"id":44,"name":"Unknown price","assetTypeId":10}}]}),
                "assets:search?searchCategoryType=Decal&query=tree&maxPageSize=50"=>
                    json!({"creatorStoreAssets":[model(8,0,13)]}),
                _=>return Err("unexpected request".into()),
            })
        }
    }
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    let calls = Arc::new(Store(Mutex::new(Vec::new())));
    set_fetch(&lua, calls.clone());
    lua.load(
        r#"
        local ins=game:GetService("InsertService")
        assert(#ins:GetFreeModelsAsync("tree",0)[1].Results==0)
        assert(not pcall(assets.GetAudioMetadataAsync,assets,{300,"file://local"}))
    "#,
    )
    .exec()?;
    assert!(calls.0.lock().unwrap().is_empty());
    w.borrow_mut().snapshot["client_api"] = json!({"publicStoreSearch":true});
    lua.load(r#"
        task.spawn(function()
            local items=assets:GetAudioMetadataAsync({300,301,300,302})
            assert(#items==4 and items[1].Title=="Piano" and items[1].AudioType==Enum.AudioSubType.Music)
            assert(items[2].AssetId=="301" and not items[2].Title and not items[4].Title and items[3].Duration==6)
            local p=Instance.new("AudioSearchParams")
            p.SearchKeyword,p.Artist,p.Tag,p.MaxPageSize="rain & wind","duo","ambient",1
            local result=assets:SearchAudioAsync(p)
            p.SearchKeyword="changed"
            local entry=result:GetCurrentPage()[1]
            assert(not result.IsFinished and entry.Creator.Name=="Author" and entry.Id==300)
            result:AdvanceToNextPageAsync()
            assert(result.IsFinished and result:GetCurrentPage()[1].Id==305)
            local ins=game:GetService("InsertService")
            local models=ins:GetFreeModelsAsync("tree",0)[1]
            assert(#models.Results==1 and models.Results[1].AssetId==7)
            assert(ins:GetFreeDecalsAsync("tree",0)[1].Results[1].AssetId==8)
            storeDone=true
        end)
    "#).exec()?;
    for _ in 0..400 {
        tick(&lua, &s);
        if lua.globals().get::<bool>("storeDone")? {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load("assert(storeDone)").exec()?;
    assert_eq!(calls.0.lock().unwrap().len(), 7);
    Ok(())
}

#[test]
fn yielding_methods_keep_function_identity_and_validate_receivers() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(
        r#"
        local a,b=Instance.new("ProceduralModel"),Instance.new("ProceduralModel")
        local other=Instance.new("Folder")
        local waitFor=a.WaitForGenerationAsync
        assert(not pcall(waitFor,a))
        a.Parent,b.Parent=workspace,workspace
        assert(waitFor==b.WaitForGenerationAsync and waitFor(b) and waitFor(a))
        assert(not pcall(waitFor,other))
        assert(not pcall(a.ForceGeneration,{}))
        local run=game:GetService("TestService").RunTestsAsync
        assert(not pcall(run,other))
        assert(not pcall(run,game:GetService("TestService"),12))
        assert(not pcall(game.Players.CreateHumanoidModelFromUserIdAsync,other,1))
        assert(not pcall(Instance.new("Humanoid").ApplyAvatarRulesAsync,other,{}))
    "#,
    )
    .exec()
}

#[test]
fn speech_clip_wires_share_samples_across_analyzer_recorder_and_waveform() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = json!({"speech":{"v":{
        "tone":{"Rate":8,"Samples":[0.5,0.5,0.5,0.5,-0.5,-0.5,-0.5,-0.5]},
        "invalid":{"Rate":0,"Samples":[1,2]}
    }}});
    lua.load(
        r#"
        local audio=game:GetService("SoundService")
        speech=Instance.new("AudioTextToSpeech",audio)
        speech.Text,speech.VoiceId,speech.Volume,speech.Speed="tone","v",.5,2
        local other=speech:Clone()
        other.Parent=audio
        assert(other:LoadAsync()==Enum.AssetFetchStatus.Success)
        speech:Play()
        assert(speech.TimeLength==.5 and speech.IsLoaded and speech.IsPlaying)
        assert(speech:GetWaveformAsync(NumberRange.new(0,.5),8)[7]==-.5)
        other:Unload()
        local function wire(src,dst)
            local w=Instance.new("Wire",audio)
            w.SourceInstance,w.TargetInstance=src,dst
            assert(w.Connected)
        end
        local f=Instance.new("AudioFader",audio)
        f.Volume=.5
        rec=Instance.new("AudioRecorder",audio)
        meter=Instance.new("AudioAnalyzer",audio)
        wire(speech,f)
        wire(f,meter)
        wire(f,rec)
        rec:RecordAsync()
    "#,
    )
    .exec()?;
    crate::rust_host::playback::step(&lua, &w, 0.125)?;
    lua.load(
        r#"
        assert(math.abs(meter.PeakLevel-.125)<.0001 and math.abs(meter.RmsLevel-.125)<.0001)
        speech:Pause()
        assert(meter.PeakLevel==0)
    "#,
    )
    .exec()?;
    crate::rust_host::playback::step(&lua, &w, 0.125)?;
    lua.load(
        r#"
        rec:Stop()
        local replay=Instance.new("AudioPlayer",workspace)
        replay.AudioContent=rec:GetTemporaryContent()
        task.spawn(function() replaySamples=replay:GetWaveformAsync(NumberRange.new(0,.25),4) end)
        speech:Unload()
        speech.Text="invalid"
        assert(speech:LoadAsync()==Enum.AssetFetchStatus.Failure)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load("assert(replaySamples[1]==.125 and replaySamples[2]==.125 and replaySamples[3]==0 and replaySamples[4]==0)").exec()
}

#[test]
fn saved_capture_review_needs_consent_and_reports_only_host_results() -> Result<()> {
    use crate::rust_host::{capture_host as host, scheduler};
    use std::time::{Duration, Instant};
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    host::enable(&lua, &w);
    lua.load(r#"
        local gui=game.Players.LocalPlayer.PlayerGui.Main
        gui.IgnoreGuiInset=true
        local layer=Instance.new("Frame",gui)
        layer.Size=UDim2.fromScale(1,1)
        layer.BackgroundColor3=Color3.new(0,0,1)
        c=game:GetService("CaptureService")
        r=Enum.UploadCaptureResult
        c:TakeScreenshotCaptureAsync(function(_,v) shot=v end,{UICaptureMode=Enum.UICaptureMode.All})
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(c:StartUploadCaptureAsync(shot)==r.NeedPermission)")
        .exec()?;
    assert!(host::take(&lua)?.is_none());
    w.borrow_mut().snapshot["client_api"] = json!({"localGalleryAccess":true});
    lua.load(
        r#"
        assert(c:StartUploadCaptureAsync(shot)==r.CaptureNotInGallery)
        c:PromptSaveCapturesToGallery({shot},function()end)
        status,handle=c:StartUploadCaptureAsync(shot)
        assert(status==r.Success and #handle>0)
        assert(c:CheckUploadCaptureStatusAsync(handle.."x")==r.UploadFailed)
        local pending,id=c:CheckUploadCaptureStatusAsync(handle)
        assert(pending==r.UploadPending and id==0)
        assert(not pcall(c.UploadCaptureAsync,workspace,shot))
    "#,
    )
    .exec()?;
    let request = host::take(&lua)?.expect("queued screenshot");
    assert!(host::take(&lua)?.is_none());
    assert_eq!(request.capture.duration, None);
    assert_eq!(request.capture.frames.len(), 1);
    let frame = &request.capture.frames[0];
    assert_eq!((frame.width, frame.height), (800, 600));
    let pixel = 4 * (frame.width * 80 + 80);
    assert_eq!(&frame.rgba[pixel..pixel + 4], &[0, 0, 255, 255]);
    assert!(request.complete(host::Outcome::Published(456123)));
    lua.load(
        r#"
        for _=1,2 do
            local ok,id=c:CheckUploadCaptureStatusAsync(handle)
            assert(ok==r.Success and id==456123)
        end
        c:StartVideoCaptureAsync(function(_,v) movie=v end)
    "#,
    )
    .exec()?;
    crate::rust_host::playback::step(&lua, &w, 0.3)?;
    lua.load("c:StopVideoCapture()").exec()?;
    tick(&lua, &s);
    lua.load(
        r#"
        c:PromptSaveCapturesToGallery({movie},function()end)
        task.spawn(function()
            status2,asset2=c:UploadCaptureAsync(movie)
        end)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load("assert(status2==nil)").exec()?;
    let request = host::take(&lua)?.expect("waiting on video");
    assert_eq!(request.capture.duration, Some(0.3));
    assert_eq!(request.capture.frames.len(), 2);
    assert_eq!(request.capture.frames[1].time, 0.3);
    assert_eq!(request.capture.frames[1].width, 160);
    assert!(request.complete(host::Outcome::Moderated));
    let report = scheduler::step(
        &lua,
        &s,
        Instant::now() + Duration::from_secs(1),
        Duration::from_millis(60),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load("assert(status2==r.CaptureModerated and asset2==0)")
        .exec()
}

#[test]
fn saved_capture_review_backpressure_revocation_and_cancellation() -> Result<()> {
    use crate::rust_host::capture_host as host;
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = json!({"localGalleryAccess":true});
    host::enable(&lua, &w);
    lua.load(
        r#"
        c=game:GetService("CaptureService")
        r=Enum.UploadCaptureResult
        c:TakeScreenshotCaptureAsync(function(_,v) shot=v end)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load(
        r#"
        c:PromptSaveCapturesToGallery({shot},function()end)
        open={}
        for i=1,4 do
            local status,id=c:StartUploadCaptureAsync(shot)
            assert(status==r.Success and id~="")
            open[i]=id
        end
        local status,id=c:StartUploadCaptureAsync(shot)
        assert(status==r.UploadQuotaReached and id=="")
    "#,
    )
    .exec()?;
    drop(host::take(&lua)?.unwrap());
    host::take(&lua)?
        .unwrap()
        .complete(host::Outcome::Published(0));
    lua.load(
        r#"
        for i=1,2 do assert(c:CheckUploadCaptureStatusAsync(open[i])==r.UploadFailed) end
        assert(c:CheckUploadCaptureStatusAsync(open[3])==r.UploadPending)
    "#,
    )
    .exec()?;
    let abandoned = host::take(&lua)?.unwrap();
    w.borrow_mut().snapshot["client_api"]["localGalleryAccess"] = json!(false);
    assert!(host::take(&lua)?.is_none());
    assert!(!abandoned.complete(host::Outcome::Published(3)));
    w.borrow_mut().snapshot["client_api"]["localGalleryAccess"] = json!(true);
    lua.load("for i=3,4 do assert(c:CheckUploadCaptureStatusAsync(open[i])==r.NeedPermission) end")
        .exec()?;
    host::disable(&lua);
    lua.load("assert(c:StartUploadCaptureAsync(shot)==r.IneligibleCapture)")
        .exec()
}

#[test]
fn public_groups_advance_lazily_and_recommendations_expose_public_fields() -> Result<()> {
    use crate::rust_host::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Public(Mutex<Vec<String>>);
    impl Fetch for Public {
        fn fetch(&self, request: &Request) -> std::result::Result<serde_json::Value, String> {
            let Request::Get(url) = request else {
                return Err("GET only".into());
            };
            self.0.lock().unwrap().push(url.clone());
            Ok(match url.as_str(){
                "https://groups.roblox.com/v1/groups/5/relationships/allies?StartRowIndex=0&MaxRows=50"=>json!({
                    "groupId":5,"relationshipType":"Allies","nextRowIndex":1,
                    "relatedGroups":[{"id":7,"name":"A","description":"start","owner":{"userId":90,"username":"creator","displayName":"display"}}]
                }),
                "https://groups.roblox.com/v1/groups/5/relationships/allies?StartRowIndex=1&MaxRows=50"=>json!({
                    "groupId":5,"relationshipType":"Allies","nextRowIndex":null,"relatedGroups":[{"id":9,"name":"B","owner":null}]
                }),
                "https://groups.roblox.com/v1/groups/5/relationships/enemies?StartRowIndex=0&MaxRows=50"=>json!({
                    "groupId":5,"relationshipType":"Enemies","nextRowIndex":0,"relatedGroups":[{"id":11,"name":"bad"}]
                }),
                "https://catalog.roblox.com/v2/recommendations/assets?assetTypeId=8&assetId=42&numItems=10&details=true"=>json!({"data":[{
                    "id":81,"itemType":"Asset","name":"Hat","productId":101,"price":51,"creatorName":"maker",
                    "creatorType":"Group","creatorTargetId":7,"itemRestrictions":["LimitedUnique"],"owned":true
                }]}),
                _=>return Err(format!("wrong public route {url}"))
            })
        }
    }
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    let logs = Arc::new(Public(Mutex::default()));
    set_fetch(&lua, logs.clone());
    lua.load(r#"
        g=game:GetService("GroupService")
        a=game:GetService("AvatarEditorService")
        task.spawn(function()
            sides=g:GetAlliesAsync(5)
            local info=sides:GetCurrentPage()[1]
            assert(sides:IsA("StandardPages") and not sides.IsFinished)
            assert(info.Id==7 and info.Owner.Name=="creator" and info.Owner.Id==90 and #info.Roles==0)
            info.Owner.Id=-1
            assert(sides:GetCurrentPage()[1].Owner.Id==90)
            firstDone=true
        end)
    "#).exec()?;
    let pump = |name: &str| -> Result<()> {
        for _ in 0..400 {
            tick(&lua, &s);
            if lua.globals().get::<bool>(name)? {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2))
        }
        panic!("timed out waiting for {name}")
    };
    pump("firstDone")?;
    assert_eq!(logs.0.lock().unwrap().len(), 1);
    lua.load(
        r#"
        task.spawn(function()
            sides:AdvanceToNextPageAsync()
            local last=sides:GetCurrentPage()[1]
            assert(sides.IsFinished and last.Id==9 and not last.Owner)
            assert(not pcall(g.GetEnemiesAsync,g,5))
            local ty=Enum.AvatarAssetType.Hat
            assert(not pcall(a.GetRecommendedAssetsAsync,a,ty,-1))
            local x=a:GetRecommendedAssetsAsync(ty,42)[1]
            assert(x.Item.AssetId==81 and x.Item.Name=="Hat" and x.Creator.CreatorId==7)
            assert(x.Product.Id==101 and x.Product.PriceInRobux==51 and x.Product.IsLimitedUnique)
            assert(x.Product.IsForSale==nil and x.Item.Owned==nil)
            done=true
        end)
    "#,
    )
    .exec()?;
    pump("done")?;
    w.borrow_mut().snapshot["client_api"] = json!({"allies":{},"recommendedAssets":{}});
    lua.load(
        r#"
        assert(#g:GetAlliesAsync(5):GetCurrentPage()==0)
        assert(#a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,42)==0)
    "#,
    )
    .exec()?;
    assert_eq!(logs.0.lock().unwrap().len(), 4);
    Ok(())
}

#[test]
fn experience_events_are_scoped_sorted_and_skip_unavailable_rows() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "upcomingEvents":[
            {"Id":"next","Title":"next month","StartTime":"2100-02-01T09:30:00.456Z","EndTime":"2100-02-02T10:00:00Z","ThumbnailIds":[12,22]},
            {"Id":"old","Title":"past","StartTime":1,"EndTime":2},
            {"Id":"now","Title":"open","StartTime":1,"EndTime":4200000000_i64},
            {"Id":"bad","Title":"invalid date","StartTime":{"Year":2099,"Month":2,"Day":31},"EndTime":4200000000_i64},
            {"Id":"no","Status":"Cancelled","Title":"cancel","StartTime":4102444800_i64,"EndTime":4200000000_i64},
            {"Id":"other","UniverseId":7845,"Title":"outside","StartTime":4102444800_i64,"EndTime":4200000000_i64},
            {"Id":"plan","Title":"planned","DisplayTitle":"local","UserRsvpStatus":"Going","Status":0,
             "StartTime":{"Year":2100,"Month":1,"Day":1,"Hour":1},"EndTime":4200000000_i64}
        ],
        "experienceEvent":{"x":{"Id":"y","Title":"different","StartTime":1,"EndTime":2}}
    });
    lua.load(r#"
        local s=game:GetService("SocialService")
        local events=s:GetUpcomingExperienceEventsAsync()
        assert(#events==3,#events)
        assert(events[1].Id=="now" and events[1].HasStarted and not events[1].HasEnded)
        assert(events[2].Id=="plan" and events[2].DisplayTitle=="local" and events[2].StartTime.Year==2100)
        local nextEvent=events[3]
        assert(nextEvent.Id=="next" and nextEvent.StartTime.Millisecond==456 and nextEvent.ThumbnailIds[2]==22)
        assert(s:GetEventRsvpStatusAsync("plan")==Enum.RsvpStatus.Going)
        assert(s:GetEventRsvpStatusAsync("next")==Enum.RsvpStatus.None)
        assert(s:GetExperienceEventAsync("old").HasEnded and not s:GetExperienceEventAsync("bad"))
        assert(not s:GetExperienceEventAsync("other") and not s:GetExperienceEventAsync("x"))
        for _,id in {"other","old","now","no","bad"} do
            assert(not pcall(s.PromptRsvpToEventAsync,s,id))
        end
    "#).exec()?;
    assert!(!w.borrow().effects.contains_key("client_ui"));
    Ok(())
}

#[test]
fn wireframe_preview_retains_draw_style_and_follows_its_adornee() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local camera=Instance.new("Camera",workspace)
        camera.CFrame=CFrame.new()
        camera.FieldOfView=90
        workspace.CurrentCamera=camera
        local part=Instance.new("Part",workspace)
        part.CFrame=CFrame.new(0,0,-10)
        part.Transparency=1
        local w=Instance.new("WireframeHandleAdornment",workspace)
        w.Adornee=part
        w.Thickness=4
        w.Color3=Color3.new(1,0,0)
        w:AddLine(p(-2,0,0),p(2,0,0))
        w.Color3=Color3.new(0,1,0)
        w:AddPath({p(-2,1,0),p(2,1,0),p(2,2,0)},false)
        w.Color3=Color3.new(0,0,1)
        w:AddLines({p(0,-1,0),p(0,-2,0),p(-2,-1,0),p(-2,-2,0)})
        w:AddText(p(0,3,0),"A",12)
        w.Thickness=1
        w.Transparency=1
        w:AddLine(p(-2,2,0),p(1,2,0))
        local function shot()
            local ok,capture=game:GetService("TestService"):CaptureScreenshotAsync("adm")
            assert(ok)
            local image=assets:CreateEditableImageAsync(Content.fromObject(capture))
            return function(x,y)
                return buffer.tostring(image:ReadPixelsBuffer(v(x,y),v(1,1)))
            end
        end
        local red,green,blue=string.char(255,0,0,255),string.char(0,255,0,255),string.char(0,0,255,255)
        local pixels=shot()
        assert(pixels(400,301)==red and pixels(400,304)~=red,"thickness")
        assert(pixels(400,270)==green and pixels(400,345)==blue,"path and pairs")
        assert(pixels(399,209)==blue and pixels(400,240)~=blue,"text and transparency")
        part.CFrame=CFrame.new(4,0,-10)
        w.Scale=p(1,2,1)
        local after=shot()
        assert(after(400,300)~=red and after(520,300)==red and after(520,240)==green)
        w:Clear()
        assert(shot()(520,300)~=red)
    "#).exec()
}

#[test]
fn policy_service_asks_the_session_for_the_local_players_policy() -> Result<()> {
    use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    struct Session(AtomicUsize);
    impl BadgeAwardReader for Session {
        fn read(&self, _: i64, _: &[i64]) -> std::result::Result<serde_json::Value, ()> { Err(()) }
        fn player_policy(&self, user: i64) -> std::result::Result<serde_json::Value, ()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if user != 19 { return Err(()); }
            // The 0.751 client's player-policy-client reply, verbatim shape.
            Ok(json!({"isSubjectToChinaPolicies":false,"arePaidRandomItemsRestricted":false,
                "isPaidItemTradingAllowed":true,"areAdsAllowed":true,"allowedExternalLinkReferences":["Discord"],
                "isEligibleToPurchaseSubscription":true,"isEligibleToPurchaseCommerceProduct":false,
                "isContentSharingAllowed":true,"isPhotoToAvatarAllowed":false,"isEndlessContentLoadAllowed":true,
                "isEndlessContentAutoplayAllowed":true,"isThirdPartyAccountLinkingAllowed":true}))
        }
    }
    let (lua,w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let session = Arc::new(Session(AtomicUsize::new(0)));
    set_award_reader(&lua,Some(session.clone()));
    lua.load(r#"
        task.spawn(function()
            local policy=game:GetService("PolicyService")
            info=policy:GetPolicyInfoForPlayerAsync(game.Players.LocalPlayer)
            again=policy:GetPolicyInfoForPlayerAsync(game.Players.LocalPlayer)
        end)
    "#).exec()?;
    for _ in 0..200 {
        tick(&lua,&s);
        if lua.load("return again~=nil").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(info.AreAdsAllowed==true and info.IsPaidItemTradingAllowed==true)
        assert(info.IsEligibleToPurchaseCommerceProduct==false and info.IsSubjectToChinaPolicies==false)
        assert(info.AllowedExternalLinkReferences[1]=="Discord")
        assert(info.isThirdPartyAccountLinkingAllowed==nil and info.areAdsAllowed==nil)
        assert(again~=info and again.AreAdsAllowed==true)
    "#).exec()?;
    assert_eq!(session.0.load(Ordering::Relaxed),1, "the reply is cached for the session");
    Ok(())
}

#[test]
fn subscription_reads_fall_back_to_the_sessions_authenticated_endpoints() -> Result<()> {
    use crate::rust_host::client_data::{set_award_reader, BadgeAwardReader};
    use std::sync::{Arc, Mutex};
    struct Session(Mutex<Vec<String>>);
    impl BadgeAwardReader for Session {
        fn read(&self, _: i64, _: &[i64]) -> std::result::Result<serde_json::Value, ()> { Err(()) }
        fn session_get(&self, path: &str) -> std::result::Result<serde_json::Value, ()> {
            self.0.lock().unwrap().push(path.to_string());
            // apis.roblox.com replies as captured for Adopt Me's Pets Plus.
            match path {
                "/v1/subscriptions/EXP-4337914776394662151/product-info" => Ok(json!({"subscriptionProductInfo":{
                    "name":"Pets Plus","description":"More pets","iconImageAssetId":18744228962_i64,
                    "subscriptionPeriod":"Month","priceTier":null,"displayPrice":"299",
                    "subscriptionProviderName":"Adopt Me!","subscriptionProviderId":"383310974","isForSale":true,
                    "subscriptionTargetKey":"EXP-4337914776394662151","priceInRobux":299}})),
                "/v1/subscriptions/EXP-4337914776394662151/status?userId=19" =>
                    Ok(json!({"isSubscribed":false,"isRenewing":false})),
                _ => Err(()),
            }
        }
    }
    let (lua,w) = setup()?;
    world::set_engine_property(&w, "player", "UserId", json!(19), None)?;
    let s = scheduler_for(&lua)?;
    let session = Arc::new(Session(Mutex::new(Vec::new())));
    set_award_reader(&lua,Some(session.clone()));
    lua.load(r#"
        task.spawn(function()
            local m=game:GetService("MarketplaceService")
            local ok,e=pcall(function() info=m:GetSubscriptionProductInfoAsync("EXP-4337914776394662151") end) err1=e
            status=m:GetUserSubscriptionStatusAsync(game.Players.LocalPlayer,"EXP-4337914776394662151")
            missing=select(2,pcall(m.GetSubscriptionProductInfoAsync,m,"EXP-1"))
            done=true
        end)
    "#).exec()?;
    for _ in 0..300 {
        tick(&lua,&s);
        if lua.load("return done==true").eval::<bool>()? { break; }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    lua.load(r#"
        assert(done, "reads finished "..tostring(err1))
        assert(info.Name=="Pets Plus" and info.PriceInRobux==299 and info.IsForSale==true, info.Name)
        assert(info.SubscriptionPeriod==Enum.SubscriptionPeriod.Month and info.DisplayPrice=="299")
        assert(info.SubscriptionProviderId==nil and info.PriceTier==nil)
        assert(status.IsSubscribed==false and status.IsRenewing==false)
        assert(tostring(missing):find("unavailable"), tostring(missing))
    "#).exec()?;
    assert_eq!(session.0.lock().unwrap().len(), 3);
    Ok(())
}
