//! Integration tests through the same Runtime used by the embedded worker.
//! Everything here is an explicitly supplied, synthetic offline record.
#![cfg(feature = "rust-host")]
use headless_luau::{
    runtime_owner::{successful, Runtime},
    rust_host::capture_host::Outcome,
};
use serde_json::{json, Value};

fn snapshot() -> Value {
    json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws","Players":"players"},"local_player":"player",
        "display":{"size":[320,240],"device_insets":[0,0,0,0],"core_insets":[0,0,0,0]},
        "nodes":[
            {"id":"game","name":"game","class_name":"DataModel","properties":{"GameId":12}},
            {"id":"ws","name":"Workspace","class_name":"Workspace","parent":"game"},
            {"id":"players","name":"Players","class_name":"Players","parent":"game"},
            {"id":"player","name":"Tester","class_name":"Player","parent":"players","properties":{"UserId":4}}
        ],
        "client_api":{
            "items":{"2":{"Id":2,"Name":"Jacket"}},
            "inventoryAccess":true,"headShapes":["round"],
            "speech":{"v":{"Test":{"Rate":4,"Samples":[0,1,0,-1]}}},
            "canChat":{"4":true},"localGalleryAccess":true,
            "upcomingEvents":[{"Id":"demo","Title":"Workshop","StartTime":4102444800_i64,"EndTime":4102531200_i64}]
        }
    })
}
fn call(vm: &mut Runtime, command: Value) -> Value {
    let reply = vm.call(command).unwrap();
    successful(&reply).unwrap_or_else(|e| panic!("{e}: {reply}"));
    assert!(
        reply["task_errors"].as_array().is_none_or(Vec::is_empty),
        "{reply}"
    );
    reply["values"].clone()
}
fn run(vm: &mut Runtime, source: &str) -> Value {
    call(vm, json!({"op":"execute","source":source,"timeout_ms":500}))
}

// execute can return while the script is still waiting on a later frame.
fn run_to_completion(vm: &mut Runtime, source: &str) {
    run(vm, &format!("_G.finishedChecks=false\n{source}\n_G.finishedChecks=true"));
    for _ in 0..32 {
        if run(vm, "return _G.finishedChecks") == json!([true]) {
            return;
        }
        call(vm, json!({"op":"poll","timeout_ms":100}));
    }
    panic!("script did not reach the end of its assertions");
}

struct Records(u32);

#[test]
fn place_creator_tracks_valid_public_asset_records_without_overriding_join_data() {
    let mut data = snapshot();
    data["nodes"][0]["properties"]["PlaceId"] = json!(71);
    let mut vm = Runtime::new(data.clone(),32).unwrap();
    run(&mut vm, r#"
        ids,types=0,0
        game:GetPropertyChangedSignal("CreatorId"):Connect(function() ids+=1 end)
        game:GetPropertyChangedSignal("CreatorType"):Connect(function() types+=1 end)
    "#);
    let read = "task.wait(); return game.CreatorId,game.CreatorType==Enum.CreatorType.Group,ids,types";
    let group = json!({"productInfo":{"Asset":{"71":{"AssetTypeId":9,"AssetId":71,"UniverseId":12,
        "Creator":{"CreatorTargetId":9000000001_u64,"CreatorType":"Group","Id":42}}}}});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(group.clone())))).unwrap();
    assert_eq!(run(&mut vm,read),json!([9000000001.0,true,1.0,1.0]));
    vm.patch_client_data(group.clone()).unwrap();
    assert_eq!(run(&mut vm,read),json!([9000000001.0,true,1.0,1.0]));
    for (key,value) in [("UniverseId",13),("AssetId",72),("AssetTypeId",8),("PlaceId",72)] {
        let mut invalid=group.clone();
        invalid["productInfo"]["Asset"]["71"][key]=json!(value);
        vm.patch_client_data(invalid).unwrap();
        assert_eq!(run(&mut vm,read),json!([0.0,false,2.0,2.0]));
    }
    vm.patch_client_data(json!({"productInfo":null})).unwrap();
    assert_eq!(run(&mut vm,read),json!([9000000001.0,true,3.0,3.0]));
    data["session_place"]=json!({"PlaceId":71,"CreatorId":7,"CreatorType":0});
    let mut issued=Runtime::new(data,32).unwrap();
    issued.patch_client_data(group).unwrap();
    assert_eq!(run(&mut issued,"return game.CreatorId,game.CreatorType==Enum.CreatorType.User"),json!([7.0,true]));
}

struct LocalCatalog(Value);
impl headless_luau::rust_host::client_data::Provider for LocalCatalog {
    fn lookup(&self, q: headless_luau::rust_host::client_data::Query<'_>) -> Option<Value> {
        let mut result = self.0.get(q.topic)?;
        for key in [q.key, q.subkey].into_iter().flatten() {
            result = result.get(key)?;
        }
        Some(result.clone())
    }
}

#[test]
fn onboarding_round_trips_through_account_scoped_preferences() {
    use headless_luau::rust_host::client_data::{Provider, Query};
    use std::{cell::RefCell, rc::Rc};
    #[derive(Clone, Default)]
    struct Settings(Rc<RefCell<Vec<(i64,bool)>>>);
    impl Provider for Settings {
        fn lookup(&self, _: Query<'_>) -> Option<Value> { None }
        fn thumbstick_completed(&self, user: i64) -> bool {
            self.0.borrow().iter().rev().find(|r| r.0==user).is_some_and(|r| r.1)
        }
        fn set_thumbstick_completed(&self, user: i64, done: bool) {
            self.0.borrow_mut().push((user,done));
        }
    }
    let settings = Settings::default();
    let open = |user| {
        let mut initial = snapshot();
        initial["nodes"][3]["properties"]["UserId"] = json!(user);
        let mut vm = Runtime::new(initial,32).unwrap();
        vm.set_client_data_provider(Some(Box::new(settings.clone()))).unwrap();
        vm
    };
    let read = r#"return UserSettings().GameSettings:GetOnboardingCompleted("DynamicThumbstick")"#;
    let mut first = open(4);
    assert_eq!(run(&mut first,read),json!([false]));
    run(&mut first,r#"
        local gs=UserSettings().GameSettings
        gs:SetOnboardingCompleted("DynamicThumbstick")
        gs:SetOnboardingCompleted("DynamicThumbstick")
    "#);
    drop(first);
    assert_eq!(*settings.0.borrow(), vec![(4,true)]);
    assert_eq!(run(&mut open(4),read),json!([true]));
    assert_eq!(run(&mut open(5),read),json!([false]));
}

#[test]
fn keyed_subscription_providers_notify_previously_read_plans() {
    use headless_luau::rust_host::client_data::{Provider, Query};
    struct Keyed(bool);
    impl Provider for Keyed {
        fn lookup(&self, query: Query<'_>) -> Option<Value> {
            match (query.topic, query.key, query.subkey) {
                ("subscription",Some("4"),Some("monthly")) =>
                    Some(json!({"IsSubscribed":true,"IsRenewing":self.0})),
                _ => None,
            }
        }
    }
    let mut vm = Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(Keyed(true)))).unwrap();
    run_to_completion(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local m=game:GetService("MarketplaceService")
        assert(m:GetUserSubscriptionStatusAsync(p,"monthly").IsRenewing)
        changes=0
        game.Players.UserSubscriptionStatusChanged:Connect(function(player,id)
            assert(player==p and id=="monthly")
            changes+=1
        end)
    "#);
    vm.set_client_data_provider(Some(Box::new(Keyed(false)))).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(changes==1,changes)");
}

#[test]
fn subscription_owner_masks_cover_reads_and_provider_events() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let provider=|active| Box::new(LocalCatalog(json!({"subscription":{"4":{
        "basic":{"IsSubscribed":active,"IsRenewing":false}
    }}})));
    vm.set_client_data_provider(Some(provider(true))).unwrap();
    run_to_completion(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local m=game:GetService("MarketplaceService")
        function status() return m:GetUserSubscriptionStatusAsync(p,"basic") end
        assert(status().IsSubscribed)
        updates=0
        game.Players.UserSubscriptionStatusChanged:Connect(function(player,plan)
            assert(player==p and plan=="basic")
            updates+=1
        end)
    "#);
    vm.patch_client_data(json!({"subscription":{"4":null}})).unwrap();
    vm.set_client_data_provider(Some(provider(false))).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(not pcall(status)); assert(updates==0)");
    vm.patch_client_data(json!({"subscription":{"4":{"basic":{
        "userId":4,"subscriptionId":"basic","isSubscribed":true,"isRenewing":true
    }}}})).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(status().IsRenewing and updates==0)");
    vm.patch_client_data(json!({"subscription":null})).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(not status().IsSubscribed and updates==1)");
    for bad in [
        json!({"IsSubscribed":true,"isSubscribed":false,"IsRenewing":true}),
        json!({"UserId":null,"IsSubscribed":true,"IsRenewing":true}),
        json!({"SubscriptionId":"other","IsSubscribed":true,"IsRenewing":true}),
    ] {
        vm.patch_client_data(json!({"subscription":{"4":{"basic":bad}}})).unwrap();
        run_to_completion(&mut vm,"task.wait(); assert(not pcall(status) and updates==1)");
    }
}

#[test]
fn provider_replacement_notifies_only_visible_subscription_changes() {
    let mut initial = snapshot();
    initial["client_api"]["subscription"]=json!({"4":{"masked":null}});
    let mut vm = Runtime::new(initial,32).unwrap();
    let provider = |active: bool| Box::new(LocalCatalog(json!({"subscription":{"4":{
        "basic":{"IsSubscribed":active,"IsRenewing":active},
        "masked":{"IsSubscribed":active,"IsRenewing":active},
        "second":{"IsSubscribed":active,"IsRenewing":false}
    }}})));
    vm.set_client_data_provider(Some(provider(false))).unwrap();
    run(&mut vm,r#"
        local m=game:GetService("MarketplaceService")
        local p=game.Players.LocalPlayer
        assert(not m:GetUserSubscriptionStatusAsync(p,"basic").IsSubscribed)
        updates={}
        game.Players.UserSubscriptionStatusChanged:Connect(function(player,plan)
            assert(player==p and plan~="masked")
            local status=m:GetUserSubscriptionStatusAsync(player,plan)
            assert(status.IsSubscribed)
            updates[plan]=(updates[plan] or 0)+1
        end)
    "#);
    vm.set_client_data_provider(Some(provider(true))).unwrap();
    vm.set_client_data_provider(Some(provider(true))).unwrap();
    run_to_completion(&mut vm,"task.wait(); task.wait(); assert(updates.basic==1 and updates.second==1)");
    vm.set_client_data_provider(None).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(updates.basic==1 and updates.second==1)");
}

#[test]
fn subscription_events_follow_confirmed_roster_status_changes() {
    let mut initial = snapshot();
    initial["client_api"]["subscription"] = json!({"4":{
        "basic":{"IsSubscribed":false,"IsRenewing":false},
        "other":{"IsSubscribed":true,"IsRenewing":true}
    }});
    let mut vm = Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        changes={}
        game.Players.UserSubscriptionStatusChanged:Connect(function(p,id)
            assert(p==game.Players.LocalPlayer and id=="basic")
            table.insert(changes,id)
        end)
    "#);
    let active = json!({"subscription":{"4":{
        "basic":{"UserId":4,"SubscriptionId":"basic","IsSubscribed":true,"IsRenewing":true},
        "other":{"UserId":8,"IsSubscribed":false,"IsRenewing":false}
    }}});
    vm.patch_client_data(active.clone()).unwrap();
    vm.patch_client_data(active.clone()).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(#changes==1,#changes)
        local m=game:GetService("MarketplaceService")
        assert(m:GetUserSubscriptionStatusAsync(game.Players.LocalPlayer,"basic").IsSubscribed)
    "#);
    vm.patch_client_data(json!({"subscription":{"4":{"basic":{
        "IsSubscribed":true,"IsRenewing":false
    }}}})).unwrap();
    vm.patch_client_data(json!({"subscription":null})).unwrap();
    vm.patch_client_data(active).unwrap();
    run_to_completion(&mut vm,"task.wait(); assert(#changes==2,#changes)");
    // Removing a snapshot entry can reveal a provider status, but a
    // per-plan null is a mask and must not reveal that provider entry.
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "subscription":{"4":{"basic":{"IsSubscribed":false,"IsRenewing":false}}}
    }))))).unwrap();
    vm.patch_client_data(json!({"subscription":null})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(#changes==3,#changes)
        assert(not game.MarketplaceService:GetUserSubscriptionStatusAsync(game.Players.LocalPlayer,"basic").IsSubscribed)
    "#);
    vm.patch_client_data(json!({"subscription":{"4":{"basic":null}}})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(#changes==3,#changes)
        local m=game.MarketplaceService
        assert(not pcall(m.GetUserSubscriptionStatusAsync,m,game.Players.LocalPlayer,"basic"))
    "#);
}

#[test]
fn local_social_events_track_roster_deltas_without_fabricating_removals() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","name":"Other","class_name":"Player","parent":"players","properties":{"UserId":8}
    }));
    let mut vm = Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        changes={}
        local gui=game:GetService("StarterGui")
        for _,k in {"Blocked","Unblocked","Muted","Unmuted","Friended","Unfriended"} do
            local key="Player"..k.."Event"
            local b=gui:GetCore(key)
            assert(b:IsA("BindableEvent") and b==gui:GetCore(key))
            b.Event:Connect(function(p)
                assert(p==game.Players.Other)
                changes[k]=(changes[k] or 0)+1
            end)
        end
    "#);
    let empty=json!({"friendPages":{"4":[]},"blockedUserIds":{"4":[]},"mutedUserIds":{"4":[]}});
    let populated=json!({"friendPages":{"4":[8,8,99]},"blockedUserIds":{"4":{"data":[],"nextPageCursor":"tail"}},
        "blockedUserPages":{"4":{"tail":{"data":[8,8,4,99]}}},"mutedUserIds":{"4":[8]}});
    vm.patch_client_data(empty.clone()).unwrap();
    vm.patch_client_data(populated.clone()).unwrap();
    vm.patch_client_data(populated.clone()).unwrap();
    vm.patch_client_data(json!({"friendPages":{"4":null},"blockedUserIds":{"4":null},"mutedUserIds":{"4":null}})).unwrap();
    vm.patch_client_data(populated.clone()).unwrap();
    run(&mut vm,r#"task.wait();assert(changes.Blocked==1 and changes.Muted==1 and changes.Friended==1)"#);
    vm.patch_client_data(empty).unwrap();
    vm.patch_client_data(json!({"friendPages":null,"blockedUserIds":null,"mutedUserIds":null})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(populated)))).unwrap();
    vm.set_client_data_provider(None).unwrap();
    run(&mut vm,r#"
        task.wait()
        for _,k in {"Blocked","Unblocked","Muted","Unmuted","Friended","Unfriended"} do
            assert(changes[k]==1,k.." "..tostring(changes[k]))
        end
    "#);
}

#[test]
fn local_social_records_are_scoped_paged_and_replaceable() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","name":"Other","class_name":"Player","parent":"players","properties":{"UserId":8}
    }));
    let mut vm = Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "gameInvites":{"4":{"userId":4,"canInvite":true,"recipients":{"8":true,"9":false}},"8":true},
        "blockedUserIds":{"4":{"userId":4,"data":[9,4,-1,9,{"id":10,"name":"private"}],"nextPageCursor":"next"},"8":[44]},
        "blockedUserPages":{"4":{"next":{"data":[{"id":11,"Id":12},12,10]}}}
    }))))).unwrap();
    run(&mut vm,r#"
        social=game:GetService("SocialService")
        player=game.Players.LocalPlayer
        gui=game:GetService("StarterGui")
        assert(social:CanSendGameInviteAsync(player))
        assert(social:CanSendGameInviteAsync(player,8))
        assert(not social:CanSendGameInviteAsync(player,9))
        assert(not social:CanSendGameInviteAsync(player,99))
        assert(not social:CanSendGameInviteAsync(game.Players.Other))
        local blocked=gui:GetCore("GetBlockedUserIds")
        assert(table.concat(blocked,",")=="9,10,12")
        blocked[1]=88
        assert(gui:GetCore("GetBlockedUserIds")[1]==9)
    "#);
    vm.patch_client_data(json!({"gameInvites":{"4":{"userId":8,"canInvite":true,"recipients":{"8":true}}},
        "blockedUserIds":{"4":[]}})).unwrap();
    run(&mut vm,r#"
        assert(not social:CanSendGameInviteAsync(player))
        assert(not social:CanSendGameInviteAsync(player,8))
        assert(#gui:GetCore("GetBlockedUserIds")==0)
    "#);
    vm.patch_client_data(json!({"blockedUserIds":{"4":{"userId":8,"data":[44]}}})).unwrap();
    run(&mut vm,r#"assert(not pcall(gui.GetCore,gui,"GetBlockedUserIds"))"#);
}

#[test]
fn pass_ownership_tracks_session_changes_and_validates_both_ids() {
    let mut initial = snapshot();
    initial["client_api"]["passOwnership"] = json!({"4":{
        "7":{"IsOwned":true,"UserId":4,"GamePassId":7,"Source":"snapshot"},
        "8":{"IsOwned":true,"UserId":5},
        "9":{"IsOwned":true,"PassId":10},
        "10":{"IsOwned":"true"},
        "11":null
    }});
    let mut vm = Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"passOwnership":{"4":{
        "7":{"IsOwned":false},"11":{"IsOwned":true},"12":{"IsOwned":true}
    }}}))))).unwrap();
    run(&mut vm, r#"
        local s=game:GetService("MarketplaceService")
        local p=game.Players.LocalPlayer
        local record=s:GetPassOwnershipAsync(p,7)
        s:SetAttribute("GamePass_4_11",true)
        s:SetAttribute("GamePass_4_12",true)
        assert(record.IsOwned and record.Source=="snapshot")
        record.IsOwned=false
        assert(s:UserOwnsGamePassAsync(4,7))
        assert(not s:UserOwnsGamePassAsync(5,7))
        assert(s:UserOwnsGamePassAsync(4,12) and s:GetPassOwnershipAsync(p,12).IsOwned)
        for id=8,11 do
            assert(s:UserOwnsGamePassAsync(4,id)==false)
            assert(s:GetPassOwnershipAsync(p,id).IsOwned==false)
        end
        assert(not pcall(s.GetPassOwnershipAsync,s,p,0))
    "#);
    vm.patch_client_data(json!({"passOwnership":{"4":{"12":{"IsOwned":false}}}})).unwrap();
    run(&mut vm, r#"
        local s=game:GetService("MarketplaceService")
        assert(not s:UserOwnsGamePassAsync(4,12))
        assert(not s:GetPassOwnershipAsync(game.Players.LocalPlayer,12).IsOwned)
    "#);
}

#[test]
fn marketplace_checks_typed_ownership_and_consent_scoped_inventory() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","class_name":"Player","parent":"players","name":"Other","properties":{"UserId":5}
    }));
    initial["client_api"]["inventory"] = json!({"data":[1,{"assetId":2},{"AssetId":3,"Id":30},
        {"Id":7,"ItemType":"Bundle"},{"Id":8,"id":9},{"AssetId":9,"assetId":8}],
        "nextPageCursor":"tail"});
    initial["client_api"]["assetOwnership"] = json!({"4":{"1":{"IsOwned":false},"2":null}});
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "inventoryPages":{"tail":{"data":[4,{"Id":5,"UserId":6}],"nextPageCursor":"tail"}},
        "assetOwnership":{"4":{"1":{"IsOwned":true},"2":{"IsOwned":true}},"5":{"6":{"IsOwned":true}}},
        "bundleOwnership":{"4":{"7":{"BundleId":7,"IsOwned":true},"8":{"BundleId":9,"IsOwned":true}}},
        "items":{"10":{"Owned":true}},"bundles":{"10":{"Owned":true}}
    }))))).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local p,q=game.Players.LocalPlayer,game.Players.Other
        for _,check in {m.PlayerOwnsAsset,m.PlayerOwnsAssetAsync} do
            assert(not check(m,p,1) and not check(m,p,2))
            assert(check(m,p,3) and not check(m,p,30))
            assert(check(m,p,4) and not check(m,q,4))
            assert(not check(m,p,5) and check(m,q,6))
            assert(not check(m,p,7) and not check(m,p,10))
            assert(not check(m,p,8) and not check(m,p,9))
        end
        for _,check in {m.PlayerOwnsBundle,m.PlayerOwnsBundleAsync} do
            assert(check(m,p,7) and not check(m,q,7))
            assert(not check(m,p,8) and not check(m,p,10) and not check(m,p,4))
        end
    "#);
    vm.patch_client_data(json!({"inventory":{"UserId":5,"data":[4]}})).unwrap();
    run(&mut vm, r#"
        assert(not game.MarketplaceService:PlayerOwnsAsset(game.Players.LocalPlayer,4))
    "#);
    vm.patch_client_data(json!({"inventoryAccess":false,"inventory":[4],
        "bundleOwnership":{"4":{"7":null}}})).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local p=game.Players.LocalPlayer
        assert(not m:PlayerOwnsAssetAsync(p,4) and not m:PlayerOwnsBundle(p,7))
    "#);
}

#[test]
fn platform_subscription_fallback_needs_a_matching_local_source() {
    for (owner, received, expected) in [
        (5, None, None), (4, Some(false), Some(false)), (4, None, Some(true)),
    ] {
        let mut initial = snapshot();
        initial["session_player"] = json!({"user":owner,"properties":{"HasRobloxSubscription":true}});
        if let Some(value) = received {
            initial["nodes"][3]["properties"]["HasRobloxSubscription"] = json!(value);
        }
        let mut vm = Runtime::new(initial, 32).unwrap();
        let query = r#"
            local m=game:GetService("MarketplaceService")
            local p=game.Players.LocalPlayer
            local ok,row=pcall(m.GetRobloxSubscriptionDetailsAsync,m,p)
            if not ok then return "missing" end
            assert(row.StartTime==nil and not row.IsOriginExperience)
            return row.IsSubscribed
        "#;
        let want = expected.map_or_else(|| json!(["missing"]), |v| json!([v]));
        assert_eq!(run(&mut vm, query), want);
        vm.patch_client_data(json!({"robloxSubscription":{"4":null}})).unwrap();
        assert_eq!(run(&mut vm, query), json!(["missing"]));
    }
}

#[test]
fn platform_and_product_subscriptions_validate_before_projecting_host_data() {
    let data=json!({
        "subscriptionProduct":{"basic":{"subscriptionId":"basic","name":"Basic","priceInRobux":0,
            "subscriptionPeriod":"Month","displayPrice":"Free","isForSale":false,"internal":true}},
        "robloxSubscription":{"4":{"userId":4,"isSubscribed":true,"isOriginExperience":true,
            "startTime":"2025-01-01T00:00:00Z","internal":true}}
    });
    let mut initial=snapshot();
    initial["nodes"][3]["properties"]["HasRobloxSubscription"]=json!(false);
    let mut vm=Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
    let success=r#"
        local m=game:GetService("MarketplaceService")
        local info=m:GetSubscriptionProductInfoAsync("basic")
        assert(info.Name=="Basic" and info.IsForSale==false and info.PriceInRobux==0)
        assert(info.DisplayPrice=="Free" and info.SubscriptionPeriod==Enum.SubscriptionPeriod.Month)
        local status=m:GetRobloxSubscriptionDetailsAsync(game.Players.LocalPlayer)
        assert(status.IsSubscribed and status.IsOriginExperience and status.StartTime.UnixTimestamp==1735689600)
        assert(not status.internal and not info.internal)
    "#;
    run_to_completion(&mut vm,success);
    vm.patch_client_data(data).unwrap();
    run_to_completion(&mut vm,success);
    for (product,platform) in [
        (json!(false),json!([])),
        (json!({"basic":{"Name":"Old","name":"New"}}),json!({"4":{"IsSubscribed":true,"isSubscribed":false}})),
        (json!({"basic":{"SubscriptionId":null,"Name":"Old"}}),json!({"4":{"userId":null,"IsSubscribed":true}})),
        (json!({"basic":null}),json!({"4":{"IsSubscribed":true,"isOriginExperience":"true","startTime":100}})),
    ] {
        vm.patch_client_data(json!({"subscriptionProduct":product,"robloxSubscription":platform})).unwrap();
        run_to_completion(&mut vm,r#"
            local m=game:GetService("MarketplaceService")
            assert(not pcall(m.GetSubscriptionProductInfoAsync,m,"basic"))
            assert(not pcall(m.GetRobloxSubscriptionDetailsAsync,m,game.Players.LocalPlayer))
        "#);
    }
    vm.patch_client_data(json!({"subscriptionProduct":null,"robloxSubscription":null})).unwrap();
    run_to_completion(&mut vm,success);
}

#[test]
fn subscription_reads_filter_private_fields_and_follow_host_updates() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "subscriptionProduct":{"basic":{"Name":"Basic","SubscriptionPeriod":"Month","PriceInRobux":0,"Hidden":true}},
        "subscription":{"4":{"basic":{"IsSubscribed":true,"IsRenewing":false,"Hidden":true},
            "other":{"SubscriptionId":"wrong","IsSubscribed":true,"IsRenewing":true}}},
        "robloxSubscription":{"4":{"IsSubscribed":true,"IsOriginExperience":false,"StartTime":100,"Hidden":true}}
    }))))).unwrap();
    run(&mut vm,r#"
        local s,p=game:GetService("MarketplaceService"),game.Players.LocalPlayer
        local info=s:GetSubscriptionProductInfoAsync("basic")
        assert(info.SubscriptionPeriod==Enum.SubscriptionPeriod.Month and info.PriceInRobux==0 and not info.Hidden)
        local a=s:GetRobloxSubscriptionDetailsAsync(p)
        assert(a.IsSubscribed and not a.IsOriginExperience and a.StartTime==nil and not a.Hidden)
        local b=s:GetUserSubscriptionStatusAsync(p,"basic")
        assert(b.IsSubscribed and b.IsRenewing==false and not b.Hidden)
        assert(not pcall(s.GetUserSubscriptionStatusAsync,s,p,"other"))
    "#);
    vm.patch_client_data(json!({
        "robloxSubscription":{"4":{"IsSubscribed":true,"IsOriginExperience":true,"StartTime":"2025-01-01T00:00:00Z"}},
        "subscription":{"4":{"basic":{"IsSubscribed":false,"IsRenewing":false}}}
    })).unwrap();
    run(&mut vm,r#"
        local s,p=game.MarketplaceService,game.Players.LocalPlayer
        local a=s:GetRobloxSubscriptionDetailsAsync(p)
        assert(a.IsOriginExperience and a.StartTime.UnixTimestamp==1735689600)
        assert(s:GetUserSubscriptionStatusAsync(p,"basic").IsSubscribed==false)
    "#);
    vm.patch_client_data(json!({
        "robloxSubscription":{"4":{"UserId":5,"IsSubscribed":true}},
        "subscription":{"4":{"basic":{"IsSubscribed":"false","IsRenewing":false}}}
    })).unwrap();
    run(&mut vm,r#"
        local s,p=game.MarketplaceService,game.Players.LocalPlayer
        assert(not pcall(s.GetRobloxSubscriptionDetailsAsync,s,p))
        assert(not pcall(s.GetUserSubscriptionStatusAsync,s,p,"basic"))
    "#);
}

#[test]
fn workspace_clock_uses_session_samples_without_stepping_or_resetting_uptime() {
    let mut initial = snapshot();
    initial["client_api"]["serverTime"] = json!(1700000000.25);
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        firstStamp=workspace:GetServerTimeNow()
        assert(firstStamp>=1700000000.25 and firstStamp<1700000005)
        assert(workspace.DistributedGameTime<5)
    "#);
    for patch in [json!({"serverTime":1600000000}), json!({"serverTime":1900000000}),
                  json!({"region":{"4":"CA"}}), json!({"serverTime":null})] {
        vm.patch_client_data(patch).unwrap();
        run(&mut vm, r#"
            local t=workspace:GetServerTimeNow()
            assert(t>=firstStamp and t-firstStamp<5)
            firstStamp=t
        "#);
    }
}

#[test]
fn join_records_filter_nested_fields_and_honor_explicit_removals() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"joinData":{"4":{
        "SourceGameId":19,"SourcePlaceId":12,"LaunchData":"example","Members":[4,5],
        "Extra":123,"TeleportData":"hidden","GameJoinContext":{
            "JoinSource":"CreatedItemAttribution","ItemType":2,"OutfitId":"55","Extra":true}
    }}}))))).unwrap();
    run(&mut vm,r#"
        local row=game.Players.LocalPlayer:GetJoinData()
        assert(row.LaunchData=="example" and row.SourceGameId==19 and row.SourcePlaceId==12)
        assert(not row.Extra and not row.TeleportData)
        local c=row.GameJoinContext
        assert(c.ItemType==Enum.AvatarItemType.Bundle and c.OutfitId=="55" and not c.Extra)
    "#);
    for row in [json!(null),json!({"UserId":7,"LaunchData":"wrong"}),
                json!({"Members":[4,-1],"GameJoinContext":{"JoinSource":-1}})] {
        vm.patch_client_data(json!({"joinData":{"4":row}})).unwrap();
        run(&mut vm,"assert(next(game.Players.LocalPlayer:GetJoinData())==nil)");
    }
}

fn policy_record() -> Value {
    json!({
        "UserId":4,"AreAdsAllowed":true,"ArePaidRandomItemsRestricted":true,
        "IsPaidItemTradingAllowed":false,"IsSubjectToChinaPolicies":true,
        "IsContentSharingAllowed":true,"IsPhotoToAvatarAllowed":false,
        "IsEligibleToPurchaseCommerceProduct":false,"IsEligibleToPurchaseSubscription":true,
        "IsEndlessContentLoadAllowed":true,"IsEndlessContentAutoplayAllowed":false,
        "AllowedExternalLinkReferences":["hidden"],"Internal":"hidden"
    })
}

#[test]
fn policy_uses_only_typed_host_fields_for_the_live_local_player() {
    let mut other = policy_record();
    other["UserId"] = json!(5);
    let data = json!({"playerPolicy":{"4":policy_record(),"5":other}});
    for provider in [false,true] {
        let mut initial=snapshot();
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "id":"other","class_name":"Player","parent":"players","name":"Other","properties":{"UserId":5}
        }));
        if !provider { initial["client_api"]=data.clone(); }
        let mut vm=Runtime::new(initial,32).unwrap();
        if provider {vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();}
        run(&mut vm,r#"
            local s=game:GetService("PolicyService")
            local p=game:GetService("Players")
            local ok,err=pcall(s.GetPolicyInfoForPlayerAsync,s,p.Other)
            assert(not ok and string.find(err,"non-local player",1,true))
            local t=s:GetPolicyInfoForPlayerAsync(p.LocalPlayer)
            assert(t.AreAdsAllowed and t.ArePaidRandomItemsRestricted and t.IsSubjectToChinaPolicies)
            assert(t.IsPaidItemTradingAllowed==false and t.IsContentSharingAllowed)
            assert(t.IsPhotoToAvatarAllowed==false and t.IsEligibleToPurchaseCommerceProduct==false)
            assert(t.IsEligibleToPurchaseSubscription and t.IsEndlessContentLoadAllowed)
            assert(t.IsEndlessContentAutoplayAllowed==false)
            assert(not t.UserId and not t.Internal and #t.AllowedExternalLinkReferences==0)
            t.IsContentSharingAllowed=false
            assert(s:GetPolicyInfoForPlayerAsync(p.LocalPlayer).IsContentSharingAllowed)
        "#);
    }
}

#[test]
fn masked_topics_suppress_stale_provider_records_until_removed() {
    let provider = json!({
        "playerPolicy":{"4":policy_record()},
        "commerceEligibility":{"4":true},
        "groupInfo":{"9":{"id":9,"name":"Provider"}},
        "groupRoles":{"4":{"data":[{"group":{"id":9}}]}}
    });
    for mask in [json!(null),json!([]),json!(false)] {
        let mut initial=snapshot();
        for topic in provider.as_object().unwrap().keys() {
            initial["client_api"][topic] = mask.clone();
        }
        let mut vm=Runtime::new(initial,32).unwrap();
        vm.set_client_data_provider(Some(Box::new(LocalCatalog(provider.clone())))).unwrap();
        run_to_completion(&mut vm, r#"
            local p=game.Players.LocalPlayer
            local policy=game:GetService("PolicyService")
            local groups=game:GetService("GroupService")
            assert(not pcall(policy.GetPolicyInfoForPlayerAsync,policy,p))
            assert(not game:GetService("CommerceService"):UserEligibleForRealWorldCommerceAsync())
            assert(not pcall(groups.GetGroupInfoAsync,groups,9))
            assert(not pcall(groups.GetGroupsAsync,groups,4))
        "#);
        vm.patch_client_data(json!({
            "playerPolicy":null,"commerceEligibility":null,"groupInfo":null,"groupRoles":null
        })).unwrap();
        run_to_completion(&mut vm,r#"
            local p=game.Players.LocalPlayer
            assert(game:GetService("PolicyService"):GetPolicyInfoForPlayerAsync(p).AreAdsAllowed)
            assert(game:GetService("CommerceService"):UserEligibleForRealWorldCommerceAsync())
            assert(game:GetService("GroupService"):GetGroupsAsync(4)[1].Name=="Provider")
        "#);
    }
}

#[test]
fn policy_rejects_missing_malformed_or_foreign_records() {
    let mut malformed = policy_record();
    malformed["AreAdsAllowed"] = json!("yes");
    let mut foreign = policy_record();
    foreign["UserId"] = json!(5);
    let mut incomplete = policy_record();
    incomplete.as_object_mut().unwrap().remove("ArePaidRandomItemsRestricted");
    for row in [json!(null),malformed,foreign,incomplete] {
        let mut initial=snapshot();
        initial["client_api"]["playerPolicy"]["4"]=row;
        let mut vm=Runtime::new(initial,32).unwrap();
        run(&mut vm,r#"
            local s=game:GetService("PolicyService")
            assert(not pcall(s.GetPolicyInfoForPlayerAsync,s,game:GetService("Players").LocalPlayer))
        "#);
    }
}

#[test]
fn commerce_uses_local_product_and_eligibility_records_only() {
    let data = json!({
        "commerceEligibility":{"4":true,"5":false},
        "commerceProducts":{"12":{
            "123":{"CommerceProductId":"COM-123","UniverseId":12,"IsForSale":true,
                "Item":{"Name":"Notebook","Description":"Blue","IconImageAssetId":7,
                    "DisplayPrice":"USD 8","IsPurchasable":false,"Private":"omit"},
                "Benefits":[{"AssetId":9,"Name":"Hat","Private":"omit"}],"Private":"omit"},
            "124":{"CommerceProductId":"COM-125","IsForSale":true,"Item":{"Name":"Wrong product"}},
            "126":{"UniverseId":15,"IsForSale":false,"Item":{"Name":"Wrong game"}}
        }}
    });
    for provider in [false,true] {
        let mut initial=snapshot();
        if provider {
            initial["client_api"]["commerceProducts"] = json!({"15":{"123":{
                "IsForSale":true,"Item":{"Name":"Another game's notebook"}
            }}});
        } else {
            initial["client_api"] = data.clone();
        }
        let mut vm=Runtime::new(initial,32).unwrap();
        if provider { vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap(); }
        run(&mut vm,r#"
            local s=game:GetService("CommerceService")
            assert(s:UserEligibleForRealWorldCommerceAsync()==true)
            local info=s:GetCommerceProductInfoAsync("COM-123")
            assert(info.IsForSale and info.Item.IsPurchasable==false)
            assert(info.Item.Name=="Notebook" and info.Item.Description=="Blue")
            assert(info.Item.IconImageAssetId==7 and info.Item.DisplayPrice=="USD 8")
            assert(info.Benefits[1].AssetId==9 and info.Benefits[1].Name=="Hat")
            assert(not info.Private and not info.Item.Private and not info.Benefits[1].Private)
            info.Item.Name="mutated"
            assert(s:GetCommerceProductInfoAsync("123").Item.Name=="Notebook")
            for _,id in {"124","126","COM-0","-123","COM-123x","999"} do
                assert(not pcall(s.GetCommerceProductInfoAsync,s,id),id)
            end
        "#);
    }
}

#[test]
fn commerce_display_supports_wire_fields_and_respects_experience_masks() {
    let data = json!({"commerceProducts":{"12":{
        "123":{"universeId":12,"commerceProductId":"COM-123","isForSale":true,
            "item":{"name":"Book","displayPrice":"€9","isPurchasable":false,"iconImageAssetId":4},
            "benefits":[{"assetId":88,"name":"Item"},{"bundleId":7,"description":"Set"}]},
        "124":{"isForSale":true,"IsForSale":false,"item":{}},
        "125":{"isForSale":false,"item":{"IsPurchasable":false,"isPurchasable":true}},
        "126":{"isForSale":false,"item":{},"benefits":[{"assetId":5,"AssetId":6}]}
    }}});
    for provider in [false,true] {
        let mut initial=snapshot();
        if !provider { initial["client_api"]=data.clone(); }
        let mut vm=Runtime::new(initial,32).unwrap();
        if provider { vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap(); }
        run(&mut vm,r#"
            local s=game:GetService("CommerceService")
            local info=s:GetCommerceProductInfoAsync("COM-123")
            assert(info.IsForSale and info.Item.Name=="Book" and info.Item.DisplayPrice=="€9")
            assert(info.Item.IconImageAssetId==4 and info.Item.IsPurchasable==false)
            assert(info.Benefits[1].AssetId==88 and info.Benefits[2].BundleId==7)
            assert(info.Benefits[2].Description=="Set" and info.item==nil)
            for _,id in {"124","125","126"} do assert(not pcall(s.GetCommerceProductInfoAsync,s,id)) end
        "#);
    }
    for masked in [json!(null),json!({"12":null}),json!({"12":[]})] {
        let mut initial=snapshot();
        initial["client_api"]["commerceProducts"]=masked;
        let mut vm=Runtime::new(initial,32).unwrap();
        vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
            "commerceProducts":{"12":{"123":{"IsForSale":true,"Item":{"Name":"Stale"}}}}
        }))))).unwrap();
        run(&mut vm,r#"
            local s=game:GetService("CommerceService")
            assert(not pcall(s.GetCommerceProductInfoAsync,s,"123"))
        "#);
    }
}

#[test]
fn commerce_does_not_infer_eligibility_or_override_explicit_snapshot_records() {
    let mut initial = snapshot();
    initial["client_api"]["commerceEligibility"] = json!({"5":true});
    initial["client_api"]["commerceProducts"] = json!({"12":{"123":null}});
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "commerceProducts":{"12":{"123":{"IsForSale":true,"Item":{"Name":"Old listing"}}}},
        "commerceEligibility":{"5":true}
    }))))).unwrap();
    run(&mut vm, r#"
        local s=game:GetService("CommerceService")
        assert(s:UserEligibleForRealWorldCommerceAsync()==false)
        assert(not pcall(s.GetCommerceProductInfoAsync,s,"123"))
    "#);
}

#[test]
fn malformed_arriving_screens_do_not_replace_the_teleport_payload() {
    for child in [
        json!({"class":"Frame","name":"Cycle","parent":1,"props":{}}),
        json!({"class":"ModuleScript","name":"NotVisual","parent":0,"props":{}}),
        json!({"class":"TextLabel","name":"Large","parent":0,"props":{"Text":"x".repeat(131072)}}),
    ] {
        let mut initial=snapshot();
        initial["client_api"]["teleportArrival"]=json!({"data":7,"screen":[
            {"class":"ScreenGui","name":"Loading","props":{}},child
        ]});
        let mut vm=Runtime::new(initial,32).unwrap();
        run(&mut vm,r#"
            local ts=game:GetService("TeleportService")
            assert(ts:GetArrivingTeleportGui()==nil and ts:GetArrivingTeleportGui()==nil)
            assert(ts:GetLocalPlayerTeleportData()==7)
        "#);
    }
}

#[test]
fn teleport_screen_is_a_request_time_copy_with_fresh_local_instances() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let reply=vm.call(json!({"op":"execute","timeout_ms":500,"source":r#"
        local ts=game:GetService("TeleportService")
        local gui=Instance.new("ScreenGui")
        gui.Name="Landing"
        local frame=Instance.new("Frame",gui)
        frame.Size=UDim2.fromScale(.75,.5)
        local label=Instance.new("TextLabel",frame)
        label.Text="Loading"
        label.TextColor3=Color3.new(1,0,0)
        Instance.new("UICorner",frame)
        Instance.new("ObjectValue",frame)
        local hidden=Instance.new("Frame",gui)
        hidden.Archivable=false
        ts:SetTeleportGui(gui)
        ts:Teleport(100)
        label.Text="Changed"
        local override=Instance.new("ScreenGui")
        override.Name="Override"
        ts:Teleport(101,nil,nil,override)
        gui:Destroy()
        ts:Teleport(102)
    "#})).unwrap();
    successful(&reply).unwrap();
    let ids=|i:usize| reply["teleport_requests"][i]["request_id"].as_u64().unwrap();
    let mut initial=snapshot();
    initial["client_api"]["teleportArrival"]=vm.take_teleport_arrival(ids(0),12,4).unwrap().unwrap();
    let mut next=Runtime::new(initial,32).unwrap();
    run(&mut next,r#"
        local ts=game:GetService("TeleportService")
        local gui=ts:GetArrivingTeleportGui()
        assert(gui and gui.Name=="Landing" and gui.Parent==nil)
        assert(#gui:GetChildren()==1 and #gui.Frame:GetChildren()==2)
        assert(gui.Frame:FindFirstChildOfClass("UICorner"))
        assert(gui.Frame.Size==UDim2.fromScale(.75,.5))
        assert(gui.Frame.TextLabel.Text=="Loading")
        assert(gui.Frame.TextLabel.TextColor3==Color3.new(1,0,0))
        assert(ts:GetArrivingTeleportGui()==gui and ts:GetTeleportGui()==nil)
        gui:Destroy()
        assert(ts:GetArrivingTeleportGui()==nil)
    "#);
    let second=vm.take_teleport_arrival(ids(1),12,4).unwrap().unwrap();
    assert_eq!(second["screen"][0]["name"],"Override");
    assert!(vm.take_teleport_arrival(ids(2),12,4).unwrap().unwrap().get("screen").is_none());
}

#[test]
fn teleport_handoff_carries_request_time_settings_only_within_the_experience() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let reply = vm.call(json!({"op":"execute","timeout_ms":500,"source":r#"
        local ts=game:GetService("TeleportService")
        ts:SetTeleportSetting("audio",{volume=.5})
        ts:SetTeleportSetting("paused",false)
        ts:Teleport(100,nil,{stage=3})
        ts:SetTeleportSetting("audio",{volume=.25})
        ts:SetTeleportSetting("paused",nil)
        ts:Teleport(101,nil,false)
        ts:Teleport(102,nil,{stage=5})
        assert(ts:GetLocalPlayerTeleportData()==nil)
    "#})).unwrap();
    successful(&reply).unwrap();
    let ids = |i: usize| reply["teleport_requests"][i]["request_id"].as_u64().unwrap();
    assert!(vm.take_teleport_arrival(ids(0),12,7).unwrap().is_none());
    let first=vm.take_teleport_arrival(ids(0),12,4).unwrap().unwrap();
    assert!(vm.take_teleport_arrival(ids(0),12,4).unwrap().is_none());
    assert!(!vm.report_teleport_failure(ids(0),"Failure","late").unwrap());
    let second=vm.take_teleport_arrival(ids(1),12,4).unwrap().unwrap();
    let third=vm.take_teleport_arrival(ids(2),13,4).unwrap().unwrap();
    assert_eq!(second,json!({"data":false,"settings":{"audio":{"volume":0.25}}}));
    assert_eq!(third,json!({"data":{"stage":5}}));
    let mut next=snapshot();
    next["client_api"]["teleportArrival"]=first;
    let mut destination=Runtime::new(next,32).unwrap();
    run(&mut destination,r#"
        local ts=game:GetService("TeleportService")
        assert(ts:GetLocalPlayerTeleportData().stage==3)
        assert(ts:GetTeleportSetting("audio").volume==.5)
        assert(ts:GetTeleportSetting("paused")==false)
        ts:SetTeleportSetting("audio",nil)
    "#);
    run(&mut vm,r#"
        assert(game:GetService("TeleportService"):GetTeleportSetting("audio").volume==.25)
    "#);
}

#[test]
fn teleport_feedback_expires_old_requests_and_stays_in_its_world() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let reply = vm.call(json!({"op":"execute","timeout_ms":500,"source":r#"
        local ts=game:GetService("TeleportService")
        ts.TeleportInitFailed:Connect(function(player,result,message,place,opts)
            assert(opts.ServerInstanceId=="demo" and opts:GetTeleportData()==false)
            handled=place
        end)
        ts:TeleportToPlaceInstance(100,"demo",nil,nil,false)
    "#})).unwrap();
    successful(&reply).unwrap();
    let id=reply["teleport_requests"][0]["request_id"].as_u64().unwrap();
    let mut other=Runtime::new(snapshot(),32).unwrap();
    assert!(!other.report_teleport_failure(id,"Failure","wrong world").unwrap());
    assert!(vm.report_teleport_failure(id,"Failure","offline").unwrap());
    call(&mut vm,json!({"op":"poll","timeout_ms":100}));
    run(&mut vm,"assert(handled==100)");
    let reply=vm.call(json!({"op":"execute","timeout_ms":500,"source":r#"
        local ts=game:GetService("TeleportService")
        for i=1,64 do ts:Teleport(i) end
    "#})).unwrap();
    successful(&reply).unwrap();
    let oldest=reply["teleport_requests"][0]["request_id"].as_u64().unwrap();
    run(&mut vm,"game:GetService('TeleportService'):Teleport(65)");
    assert!(!vm.report_teleport_failure(oldest,"Failure","expired").unwrap());
}

#[test]
fn teleport_failure_matches_original_request_and_is_delivered_once() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let reply = vm.call(json!({"op":"execute","timeout_ms":500,"source":r#"
        local ts=game:GetService("TeleportService")
        local p=game.Players.LocalPlayer
        failed={}
        states={}
        p.OnTeleport:Connect(function(state,place,spawn)
            if state==Enum.TeleportState.Failed then table.insert(states,{place,spawn}) end
        end)
        ts.TeleportInitFailed:Connect(function(player,result,message,place,opts)
            assert(player==p and opts:IsA("TeleportOptions") and opts.Parent==nil)
            table.insert(failed,{result.Name,message,place,opts:GetTeleportData().stage})
        end)
        local data={stage=3}
        ts:TeleportToSpawnByName(100,"Lobby",p,data)
        data.stage=5
        ts:Teleport(200,p,data)
    "#})).unwrap();
    successful(&reply).unwrap();
    let requests = reply["teleport_requests"].as_array().unwrap();
    let first = requests[0]["request_id"].as_u64().unwrap();
    let second = requests[1]["request_id"].as_u64().unwrap();
    assert_ne!(first,second);
    assert!(vm.report_teleport_failure(first,"Success","").is_err());
    assert!(vm.report_teleport_failure(second,"GameFull","full").unwrap());
    assert!(!vm.report_teleport_failure(second,"Failure","duplicate").unwrap());
    assert!(vm.report_teleport_failure(first,"GameEnded","closed").unwrap());
    call(&mut vm,json!({"op":"poll","timeout_ms":100}));
    run(&mut vm,r#"
        assert(#failed==2 and #states==2)
        assert(table.concat(failed[1],":")=="GameFull:full:200:5")
        assert(table.concat(failed[2],":")=="GameEnded:closed:100:3")
        assert(states[1][1]==200 and states[2][2]=="Lobby")
    "#);
}

#[test]
fn arrival_provider_seeds_only_the_current_world_once() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"arrival","name":"Landing","class_name":"ScreenGui"
    }));
    let mut vm = Runtime::new(initial, 32).unwrap();
    let data = json!({"teleportArrival":{
        "guiId":"arrival","data":{"level":3},"settings":{"volume":0.25}
    }});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local ts=game:GetService("TeleportService")
        assert(ts:GetArrivingTeleportGui().Name=="Landing")
        assert(ts:GetLocalPlayerTeleportData().level==3)
        assert(ts:GetTeleportSetting("volume")==.25)
        ts:SetTeleportSetting("volume",.5)
        arrivals=0
        ts.LocalPlayerArrivedFromTeleport:Connect(function(gui,data)
            assert(gui==ts:GetArrivingTeleportGui() and data.level==3)
            data.level=99
            arrivals+=1
        end)
    "#);
    for _ in 0..3 {
        call(&mut vm,json!({"op":"poll","timeout_ms":100}));
    }
    vm.set_client_data_provider(None).unwrap();
    run(&mut vm, r#"
        local ts=game:GetService("TeleportService")
        assert(arrivals==1,tostring(arrivals))
        assert(ts:GetLocalPlayerTeleportData().level==3)
        assert(ts:GetTeleportSetting("volume")==.5)
    "#);
    let mut other = Runtime::new(snapshot(), 32).unwrap();
    run(&mut other, r#"
        local ts=game:GetService("TeleportService")
        assert(ts:GetArrivingTeleportGui()==nil)
        assert(ts:GetLocalPlayerTeleportData()==nil and ts:GetTeleportSetting("volume")==nil)
    "#);
}

#[test]
fn player_presence_follows_local_loading_until_server_supplies_a_value() {
    let mut initial = snapshot();
    initial["initial_replication_complete"] = json!(false);
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","name":"Other","class_name":"Player","parent":"players","properties":{"Presence":1}
    }));
    let mut vm = Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        p=game.Players.LocalPlayer
        assert(p.Presence==Enum.PlayerPresence.Loading, "local loading")
        assert(game.Players.Other.Presence==Enum.PlayerPresence.Connected, "remote "..tostring(game.Players.Other.Presence))
        local original = getthreadidentity()
        setthreadidentity(2)
        local writable = pcall(function() p.Presence=Enum.PlayerPresence.Connected end)
        setthreadidentity(original)
        assert(not writable, "presence writable by a game script")
        changes={}
        p:GetPropertyChangedSignal("Presence"):Connect(function()
            table.insert(changes,p.Presence.Name)
        end)
    "#);
    for (sequence, player, actions) in [
        (1,json!("player"),json!([])), (2,Value::Null,json!([])), (3,json!("player"),json!([])),
        (4,json!("player"),json!([{"kind":"set","sequence":4,"id":"player","property":"Presence","value":0}])),
        (5,Value::Null,json!([])), (6,json!("player"),json!([]))
    ] {
        call(&mut vm,json!({"op":"update","timeout_ms":500,"delta":{
            "version":1,"delta":true,"sequence":sequence,"actions":actions,
            "local_player":player,"initial_replication_complete":true
        }}));
        call(&mut vm,json!({"op":"poll","timeout_ms":100}));
    }
    assert_eq!(run(&mut vm,"return table.concat(changes,','),p.Presence.Name"),
        json!(["Connected,Loading,Connected,Loading","Loading"]));
}

#[test]
fn arrival_waits_for_local_player_after_world_replication() {
    let mut initial = snapshot();
    initial["local_player"] = Value::Null;
    initial["client_api"]["teleportArrival"] = json!({"data":{"level":7}});
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        arrivals = 0
        local players = game:GetService("Players")
        assert(players.LocalPlayer == nil)
        game:GetService("TeleportService").LocalPlayerArrivedFromTeleport:Connect(function(_, data)
            arrivals += 1
            arrivedWithPlayer = players.LocalPlayer == players.Tester and data.level == 7
        end)
    "#);
    call(&mut vm, json!({"op":"poll","timeout_ms":100}));
    assert_eq!(run(&mut vm,"return arrivals"), json!([0.0]));
    for (sequence, player) in [(1,json!("player")), (2,Value::Null), (3,json!("player"))] {
        call(&mut vm, json!({"op":"update","timeout_ms":500,"delta":{
            "version":1,"delta":true,"sequence":sequence,"actions":[],"local_player":player
        }}));
        call(&mut vm, json!({"op":"poll","timeout_ms":100}));
        assert_eq!(run(&mut vm,"return arrivals, arrivedWithPlayer"), json!([1.0,true]));
    }
}

#[test]
fn arrival_waits_for_load_and_never_replays_or_fires_on_normal_join() {
    for teleported in [false, true] {
        let mut initial = snapshot();
        initial["initial_replication_complete"] = json!(false);
        if teleported {
            initial["client_api"]["teleportArrival"] = json!({"data":false});
        }
        let mut vm = Runtime::new(initial, 32).unwrap();
        run(&mut vm, r#"
            arrivals=0
            local ts=game:GetService("TeleportService")
            ts.LocalPlayerArrivedFromTeleport:Connect(function(gui,data)
                assert(gui==nil and data==false)
                arrivals+=1
            end)
        "#);
        run(&mut vm, "assert(arrivals==0)");
        call(&mut vm, json!({"op":"update","timeout_ms":500,"delta":{
            "version":1,"delta":true,"sequence":1,"actions":[],
            "initial_replication_complete":true
        }}));
        call(&mut vm, json!({"op":"poll","timeout_ms":100}));
        run(&mut vm, r#"
            game:GetService("TeleportService").LocalPlayerArrivedFromTeleport:Connect(function()
                error("late listener received old arrival")
            end)
        "#);
        call(&mut vm, json!({"op":"poll","timeout_ms":100}));
        assert_eq!(run(&mut vm,"return arrivals"),if teleported {json!([1.0])} else {json!([0.0])});
    }
}

#[test]
fn table_translator_follows_live_ancestors_without_reading_siblings() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    run(&mut vm,r#"
        local function make(parent,text)
            local t=Instance.new("LocalizationTable",parent)
            t:SetEntries({{Key="city",Source="City",Values={es=text}}})
            return t
        end
        local root=make(nil,"Raíz")
        local mid=make(root,"Ciudad")
        local leaf=Instance.new("LocalizationTable",mid)
        leaf:SetEntries({{Key="home",Source="From {place:translate}",Values={es="De {place:translate}"}}})
        local sibling=Instance.new("LocalizationTable",mid)
        sibling:SetEntries({{Key="hidden",Source="Hidden",Values={es="Oculto"}}})
        local tr=leaf:GetTranslator("es")
        local function check(text)
            assert(tr:Translate(workspace,"City")==text)
            assert(tr:FormatByKey("city")==text)
            assert(tr:FormatByKey("home",{place="City"})=="De "..text)
            assert(not pcall(tr.FormatByKey,tr,"hidden"))
        end
        check("Ciudad")
        mid:RemoveKey("city")
        check("Raíz")
        local other=make(nil,"Otra")
        leaf.Parent=other
        check("Otra")
        leaf.Parent=nil
        assert(tr:Translate(workspace,"City")=="City")
        assert(not pcall(tr.FormatByKey,tr,"city"))
    "#);
}

#[test]
fn translator_context_prefers_matching_leaf_then_nearest_ancestors() {
    let data=json!({
        "localizationEntries":{"12":[
            {"Source":"Cloud","Context":"workspace.WindowScreen.SurfaceGui.TextLabel","Values":{"es":"Mosquitero"}},
            {"Source":"Cloud","Context":"playerGui.ScreenGui.TextButton","Values":{"es":"Pantalla"}},
            {"Source":"Cloud","Context":"Other.Panel.Title","Values":{"es":"Panel"}},
            {"Source":"Cloud","Context":"Other.ScreenGui.Title","Values":{"es":"Title"}},
            {"Source":"Cloud","Values":{"es":"Default"}}
        ]},
        "translations":{"es":{"source:Host":{
            "workspace.WindowScreen.SurfaceGui.TextLabel":"Mosquitero",
            "playerGui.ScreenGui.TextButton":"Pantalla",
            "Other.Panel.Title":"Panel",
            "Other.ScreenGui.Title":"Title",
            "":"Default"
        }}}
    });
    for provider in [false,true] {
        let mut initial=snapshot();
        if !provider {initial["client_api"]=data.clone();}
        let mut vm=Runtime::new(initial,32).unwrap();
        if provider {vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();}
        run(&mut vm,r#"
            local t=Instance.new("LocalizationTable")
            t:SetEntries({
                {Source="Screen",Context="workspace.WindowScreen.SurfaceGui.TextLabel",Values={es="Mosquitero"}},
                {Source="Screen",Context="playerGui.ScreenGui.TextButton",Values={es="Pantalla"}},
                {Source="Screen",Context="Other.Panel.Title",Values={es="Panel"}},
                {Source="Screen",Context="Other.ScreenGui.Title",Values={es="Title"}},
                {Source="Screen",Values={es="Default"}}
            })
            local own=t:GetTranslator("es")
            local service=game:GetService("LocalizationService"):GetTranslatorForLocaleAsync("es")
            local root=Instance.new("Folder",workspace)
            root.Name="playerGui"
            local panel=Instance.new("Folder",root)
            panel.Name="ScreenGui"
            local target=Instance.new("Folder",panel)
            local function check(name,expected)
                target.Name=name
                assert(own:Translate(target,"Screen")==expected,"own "..name)
                assert(service:Translate(target,"Cloud")==expected,"cloud "..name)
                assert(service:Translate(target,"Host")==expected,"host "..name)
            end
            check("TextLabel","Mosquitero")
            check("TextButton","Pantalla")
            check("OtherTextLabel","Default")
            check("Title","Title")
            panel.Name="Panel"
            check("Title","Panel")
        "#);
    }
}

#[test]
fn translator_formats_typed_parameters_and_rejects_missing_values() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    run(&mut vm,r#"
        local t=Instance.new("LocalizationTable")
        t:SetEntries({
            {Key="cost",Source="${1:num} cash and {2:int} jewels",Values={es="${1:num} dinero y {2:int} joyas"}},
            {Key="race",Source="{seconds:fixed} seconds",Values={es="{seconds:fixed} segundos"}},
            {Key="hex",Source="{1:hex} {1:HEX} {2:hex}"},
            {Key="date",Source="{1:datetime} {1:iso8601}"},
            {Key="short",Source="{1:shortdate} {1:shorttime} / {1:shortdatetime}"},
            {Key="home",Source="From {place:translate}",Values={es="De {place:translate}"}},
            {Source="Brazil",Values={es="Brasil"}},
            {Key="plain",Source="{name} scored {n}"}
        })
        local en,es=t:GetTranslator("en-us"),t:GetTranslator("es")
        assert(es:FormatByKey("cost",{2500.5,99.8})=="$2.500,50 dinero y 100 joyas")
        assert(en:FormatByKey("cost",{-2500.5,99.8})=="$-2,500.50 cash and 100 jewels")
        assert(es:FormatByKey("race",{seconds=75.202844})=="75,20 segundos")
        assert(en:FormatByKey("hex",{1023,-1})=="3ff 3FF ffffffffffffffff")
        assert(en:FormatByKey("date",{0})=="1970-01-01 00:00:00 1970-01-01T00:00:00Z")
        local date=DateTime.fromUnixTimestamp(0)
        local dt=date:FormatLocalTime("l LT","en-us")
        assert(en:FormatByKey("short",{0})==dt.." / "..dt)
        assert(es:FormatByKey("home",{place="Brazil"})=="De Brasil")
        assert(es:FormatByKey("home",{place="Mars"})=="De Mars")
        assert(en:FormatByKey("plain",{name="{n}",n=7})=="{n} scored 7")
        assert(not pcall(en.FormatByKey,en,"plain",{name="Bob"}))
        assert(not pcall(en.FormatByKey,en,"cost",{["1"]=3,["2"]=5}))
        assert(not pcall(en.FormatByKey,en,"race",{seconds="bad"}))
        assert(not pcall(en.FormatByKey,en,"hex"))
    "#);
}

#[test]
fn corescript_localizations_follow_host_order_and_live_instance_identity() {
    let mut initial = snapshot();
    for id in ["first", "second", "unlisted"] {
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "id":id,"class_name":"LocalizationTable","name":id,"parent":"ws"
        }));
    }
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        assert(#game:GetService("LocalizationService"):GetCorescriptLocalizations()==0)
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "clientSettings":{"CorescriptLocalizations":["second","ws","missing","first","second",42]}
    }))))).unwrap();
    run(&mut vm, r#"
        local l=game:GetService("LocalizationService")
        local list=l:GetCorescriptLocalizations()
        assert(#list==2 and list[1]==workspace.second and list[2]==workspace.first)
        list[1]:SetEntries({{Key="exit",Source="Exit",Values={fr="Sortir"}}})
        table.clear(list)
        assert(l:GetCorescriptLocalizations()[1]:GetTranslator("fr"):FormatByKey("exit")=="Sortir")
        workspace.second:Destroy()
        local remaining=l:GetCorescriptLocalizations()
        assert(#remaining==1 and remaining[1]==workspace.first)
    "#);
    vm.patch_client_data(json!({"clientSettings":{"CorescriptLocalizations":["unlisted"]}})).unwrap();
    run(&mut vm, r#"
        local list=game:GetService("LocalizationService"):GetCorescriptLocalizations()
        assert(#list==1 and list[1]==workspace.unlisted)
    "#);
    vm.patch_client_data(json!({"clientSettings":{"CorescriptLocalizations":[]}})).unwrap();
    run(&mut vm, r#"
        assert(#game:GetService("LocalizationService"):GetCorescriptLocalizations()==0)
    "#);
}

#[test]
fn localization_table_search_orders_gui_service_and_loaded_host_entries() {
    let data=json!({"localizationEntries":{"12":[
        {"Key":"hello","Source":"Welcome","Values":{"FR-FR":"Bienvenue {name}"},"Private":"omit"}
    ]}});
    for provider in [false,true] {
        let mut initial=snapshot();
        if !provider { initial["client_api"]=data.clone(); }
        let mut vm=Runtime::new(initial,32).unwrap();
        if provider {vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();}
        run(&mut vm,r#"
            local l=game:GetService("LocalizationService")
            local function make(parent,text)
                local t=Instance.new("LocalizationTable",parent)
                t:SetEntries({{Key="play",Source="Play",Values={["fr-fr"]=text}}})
                return t
            end
            local root=make(l,"Root")
            local child=make(root,"Child")
            local outer=make(nil,"Outer")
            local inner=make(outer,"Inner")
            local frame=Instance.new("Frame")
            local label=Instance.new("TextLabel",frame)
            label.AutoLocalize=false
            frame.RootLocalizationTable=inner
            local function check(o,expected)
                local rows=l:GetTableEntries(o)
                assert(#rows==#expected,tostring(#rows))
                for i,text in expected do
                    assert(rows[i][1].Values["fr-fr"]==text and not rows[i][1].Private)
                    rows[i][1].Values["fr-fr"]="mutated"
                end
            end
            check(label,{"Inner","Outer","Child","Root","Bienvenue {name}"})
            check(nil,{"Child","Root","Bienvenue {name}"})
            label.RootLocalizationTable=outer
            check(label,{"Outer","Child","Root","Bienvenue {name}"})
            assert(not pcall(l.GetTableEntries,l,42))
            local tr=l:GetTranslatorForLocaleAsync("fr-fr")
            assert(tr:FormatByKey("play")=="Child" and tr:Translate(workspace,"Play")=="Child")
            assert(tr:FormatByKey("hello",{name="Sam"})=="Bienvenue Sam")
            assert(tr:Translate(workspace,"Welcome")=="Bienvenue {name}")
            assert(not pcall(function() child:GetTranslator("fr-fr"):FormatByKey("hello") end))
            child:Destroy()
            check(nil,{"Root","Bienvenue {name}"})
            assert(tr:FormatByKey("play")=="Root")
        "#);
    }
}

#[test]
fn locale_provider_selects_players_contexts_and_live_translation_updates() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({
        "clientSettings":{"RobloxLocaleId":"es-MX","SystemLocaleId":"de-DE"},
        "playerLocales":{"4":"fr-FR"},
        "translations":{"fr-fr":{
            "source:Play":{"":"Jouer","Workspace.Music":"Lire","Workspace.Music.Video":"Démarrer"},
            "key:welcome":"Bonjour {name}"
        },"es-mx":{"source:Play":"Jugar"}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local l=game:GetService("LocalizationService")
        local p=game:GetService("Players").LocalPlayer
        assert(l.RobloxLocaleId=="es-mx" and l.SystemLocaleId=="de-de")
        assert(p.LocaleId=="fr-fr")
        tr=l:GetTranslatorForPlayerAsync(p)
        assert(tr.LocaleId=="fr-fr" and l:GetTranslatorForPlayer(p).LocaleId=="fr-fr")
        assert(tr:FormatByKey("welcome",{name="Ada"})=="Bonjour Ada")
        assert(tr:Translate(workspace,"Play")=="Jouer")
        local folder=Instance.new("Folder",workspace)
        folder.Name="Music"
        local video=Instance.new("Folder",folder)
        video.Name="Video"
        assert(tr:Translate(folder,"Play")=="Lire")
        assert(tr:Translate(video,"Play")=="Démarrer")
        folder.Name="Musical"
        assert(tr:Translate(video,"Play")=="Démarrer")
        video.Name="Preview"
        assert(tr:Translate(video,"Play")=="Jouer")
        assert(l:GetTranslatorForLocaleAsync("ES-MX"):Translate(workspace,"Play")=="Jugar")
        local t=Instance.new("LocalizationTable")
        local own=t:GetTranslator("fr-fr")
        assert(own:Translate(workspace,"Play")=="Play")
        assert(not pcall(own.FormatByKey,own,"welcome"))
        t:SetEntries({
            {Source="Play",Context="",Values={["fr-fr"]="Generic"}},
            {Source="Play",Context="Workspace.Musical",Values={["fr-fr"]="Specific"}}
        })
        assert(own:Translate(video,"Play")=="Specific")
        assert(own:Translate(workspace,"Play")=="Generic")
    "#);
    vm.patch_client_data(json!({"translations":{"fr-fr":{"source:Play":"Rejouer"}},
        "playerLocales":{"4":"es-mx"}})).unwrap();
    run(&mut vm,r#"
        assert(tr:Translate(workspace,"Play")=="Rejouer")
        assert(not pcall(tr.FormatByKey,tr,"welcome"))
        local l=game:GetService("LocalizationService")
        assert(l:GetTranslatorForPlayer(game.Players.LocalPlayer).LocaleId=="es-mx")
    "#);
}

#[test]
fn experience_chunks_share_universe_checks_with_product_lookup() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let first: Vec<_>=(1..=50).map(|id| json!({"PlaceId":id,"Name":"Lobby"})).collect();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "gamePlaces":{"12":{"data":first,"nextPageCursor":"tail"}},
        "gamePlacePages":{"12":{"tail":{"universeId":12,"data":[1,51,{"PlaceId":52,"Name":"Wrong","universeId":99}]}}},
        "productInfo":{"Asset":{"51":{"AssetTypeId":9,"Name":"Park"}}},
        "developerProducts":{"12":{"data":[{"ProductId":10,"Name":"Start"}],"nextPageCursor":"tail"}},
        "developerProductPages":{"12":{"tail":{"UniverseId":12,"data":[
            {"ProductId":10,"Name":"Duplicate"},{"ProductId":11,"Name":"Wrong","universeId":99},
            {"ProductId":11,"Name":"Paint","PriceInRobux":3,"Owned":true}
        ]}}}
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AssetService")
        local p=a:GetGamePlacesAsync()
        assert(#p:GetCurrentPage()==50 and not p.IsFinished)
        p:AdvanceToNextPageAsync()
        assert(p.IsFinished and #p:GetCurrentPage()==1 and p:GetCurrentPage()[1].Name=="Park")
        local m=game:GetService("MarketplaceService")
        local rows=m:GetDeveloperProductsAsync():GetCurrentPage()
        assert(#rows==2 and rows[1].Name=="Start" and rows[2].Name=="Paint")
        local paint=m:GetProductInfoAsync(11,Enum.InfoType.Product)
        assert(paint.Name=="Paint" and paint.PriceInRobux==3 and paint.Owned==nil)
    "#);
    vm.patch_client_data(json!({
        "developerProductPages":{"12":{"tail":{"UniverseId":99,"data":[]}}},
        "gamePlacePages":{"12":{"tail":{"data":[],"nextPageCursor":"tail"}}}
    })).unwrap();
    run(&mut vm,r#"
        local m=game.MarketplaceService
        assert(m:GetProductInfo(10,Enum.InfoType.Product).Name=="Start")
        assert(not pcall(m.GetDeveloperProductsAsync,m))
        assert(not pcall(m.GetProductInfo,m,11,Enum.InfoType.Product))
        assert(not pcall(game.AssetService.GetGamePlacesAsync,game.AssetService))
    "#);
}

#[test]
fn marketplace_direct_lookup_reads_wire_experience_rows() {
    let mut source = snapshot();
    source["client_api"] = json!({
        "developerProducts":{"12":[
            {"productId":31,"name":"Coins","description":"Pack","priceInRobux":0,
             "iconImageAssetId":7,"developerProductId":93,"secret":true},
            {"productId":32,"Name":"Coins","name":"Different"},
            {"productId":33,"name":"Foreign","universeId":13},
            {"productId":34,"name":"Gift","priceInRobux":7,"PriceInRobux":9}
        ]},
        "gamePlaces":{"12":[
            {"placeId":51,"name":"Lobby","description":"Welcome"},
            {"placeId":52,"PlaceId":53,"name":"Conflict"},
            {"placeId":54,"assetTypeId":8,"name":"Not a place"}
        ]}
    });
    let mut vm = Runtime::new(source, 32).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local kind=Enum.InfoType.Product
        local p=m:GetProductInfo(31,kind)
        assert(p.Name=="Coins" and p.Description=="Pack" and p.PriceInRobux==0)
        assert(p.ProductId==31 and p.DeveloperProductId==93 and p.IconImageAssetId==7 and p.secret==nil)
        assert(not pcall(m.GetProductInfo,m,32,kind) and not pcall(m.GetProductInfo,m,33,kind))
        assert(m:GetProductInfoAsync(34,kind).PriceInRobux==nil)
        local place=m:GetProductInfoAsync(51)
        assert(place.Name=="Lobby" and place.Description=="Welcome" and place.AssetId==51)
        assert(place.AssetTypeId==9 and place.UniverseId==12)
        for id=52,54 do assert(not pcall(m.GetProductInfo,m,id)) end
    "#);
}

#[test]
fn experience_pages_fill_only_absent_fields_from_matching_metadata() {
    let mut source = snapshot();
    source["client_api"] = json!({
        "developerProducts":{"12":[
            {"ProductId":31,"Name":"Current","PriceInRobux":0,"IconImageAssetId":null},
            {"ProductId":32,"Description":"Inline","PriceInRobux":7},
            {"ProductId":33,"Name":"Local"},
            {"ProductId":34,"Name":"Other","productId":35},
            {"ProductId":35,"Name":"Visible"}
        ]},
        "gamePlaces":{"12":[{"placeId":51,"name":"Lobby"},52,{"PlaceId":53,"placeId":54,"Name":"Wrong"}]},
        "productInfo":{
            "Product":{
                "31":{"Name":"Old","PriceInRobux":15,"IconImageAssetId":3,"Description":"Details","Extra":true},
                "32":{"Name":"Coins","PriceInRobux":8,"Description":"Old"},
                "33":{"Name":"Foreign","UniverseId":99,"PriceInRobux":2},
                "35":{"Name":"Wrong","targetId":36,"PriceInRobux":5}
            },
            "Asset":{"52":{"assetTypeId":9,"name":"Park","universeId":12}}
        }
    });
    let mut vm = Runtime::new(source,32).unwrap();
    run(&mut vm,r#"
        local rows=game:GetService("MarketplaceService"):GetDeveloperProductsAsync():GetCurrentPage()
        assert(rows[1].Description=="Details" and rows[1].Name=="Current")
        assert(rows[1].PriceInRobux==0 and rows[1].IconImageAssetId==nil and rows[1].Extra==nil)
        assert(rows[2].Name=="Coins" and rows[2].PriceInRobux==7 and rows[2].Description=="Inline")
        assert(rows[3].Name=="Local" and rows[3].PriceInRobux==nil)
        assert(#rows==4 and rows[4].Name=="Visible" and rows[4].PriceInRobux==nil)
        local places=game:GetService("AssetService"):GetGamePlacesAsync():GetCurrentPage()
        assert(#places==2 and places[1].Name=="Lobby" and places[2].Name=="Park")
        local m=game:GetService("MarketplaceService")
        local park=m:GetProductInfoAsync(52)
        assert(park.Name=="Park" and park.AssetTypeId==9 and park.UniverseId==12)
        assert(not pcall(m.GetProductInfo,m,35,Enum.InfoType.Product))
    "#);
}

#[test]
fn experience_pages_resolve_typed_ids_and_reject_foreign_records() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "gamePlaces":{"12":[21,22,23,24,25,{"PlaceId":26,"Name":"Lobby"},21]},
        "developerProducts":{"12":[21,{"ProductId":22},23,24,25,21,{"ProductId":26,"Name":"Paint"}]},
        "productInfo":{
            "Asset":{
                "21":{"AssetTypeId":9,"Name":"Park","UniverseId":12,"Extra":true},
                "22":{"AssetTypeId":8,"Name":"Hat"},
                "23":{"AssetTypeId":9,"Name":"Other","UniverseId":99},
                "24":{"AssetTypeId":9,"Name":"Wrong","AssetId":21},
                "25":{"AssetTypeId":9,"Name":"Mismatched","PlaceId":22}
            },
            "Product":{
                "21":{"Name":"Coins","TargetId":21,"PriceInRobux":4,"Owned":true},
                "22":{"ProductId":22,"Name":"Fuel","Description":"Refuel"},
                "23":{"Name":"Other","UniverseId":99},
                "24":{"Name":"Pass","InfoType":"GamePass"},
                "25":{"Name":"Wrong","ProductId":22}
            }
        }
    }))))).unwrap();
    run(&mut vm,r#"
        local places=game:GetService("AssetService"):GetGamePlacesAsync():GetCurrentPage()
        assert(#places==2,tostring(#places))
        assert(places[1].PlaceId==21 and places[1].Name=="Park" and places[1].Extra==nil)
        assert(places[2].Name=="Lobby")
        local products=game:GetService("MarketplaceService"):GetDeveloperProductsAsync():GetCurrentPage()
        assert(#products==3,tostring(#products))
        assert(products[1].ProductId==21 and products[1].PriceInRobux==4 and products[1].Owned==nil)
        assert(products[2].Name=="Fuel" and products[2].Description=="Refuel")
        assert(products[3].Name=="Paint")
    "#);
    vm.patch_client_data(json!({"productInfo":{"Product":{"21":null,"22":{"Name":"New"}}}})).unwrap();
    run(&mut vm,r#"
        local products=game.MarketplaceService:GetDeveloperProductsAsync():GetCurrentPage()
        assert(#products==2 and products[1].Name=="New" and products[2].Name=="Paint")
        local places=game.AssetService:GetGamePlacesAsync():GetCurrentPage()
        assert(#places==1 and places[1].Name=="Lobby")
    "#);
}

#[test]
fn marketplace_metadata_separates_targets_and_scopes_developer_products() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({
        "productInfo":{
            "Asset":{"42":{"Name":"Cap","AssetId":42,"ProductId":123,"PriceInRobux":20,
                "Creator":{"CreatorType":"Group","Id":7,"Name":"Studio","Extra":"hidden"},
                "IsForSale":true,"Owned":true,"Extra":1},"43":{"AssetId":42,"Name":"Wrong"}},
            "Bundle":{"42":{"Name":"Outfit","TargetId":42}},
            "Subscription":{"42":{"Name":"Club","TargetId":42}},
            "GamePass":{"42":{"Name":"Pass","AssetId":901,"ProductId":321},
                "43":{"Name":"Wrong","InfoType":"Bundle"}}
        },
        "developerProducts":{"12":[{"ProductId":42,"Name":"Paint","PriceInRobux":3},
            {"ProductId":43,"Name":"Other","UniverseId":99}]}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local t=Enum.InfoType
        local a=m:GetProductInfo(42)
        assert(a.Name=="Cap" and a.AssetId==42 and a.ProductId==123 and a.PriceInRobux==20)
        assert(a.IsForSale and a.Owned==nil and a.Extra==nil and a.Creator.Extra==nil)
        a.Creator.Name="changed"
        assert(m:GetProductInfoAsync(42,t.Asset).Creator.Name=="Studio")
        local pass=m:GetProductInfo(42,t.GamePass)
        assert(pass.Name=="Pass" and pass.AssetId==901 and pass.TargetId==42)
        assert(m:GetProductInfoAsync(42,t.Bundle).Name=="Outfit")
        assert(m:GetProductInfo(42,t.Subscription).Name=="Club")
        assert(m:GetProductInfoAsync(42,t.Product).Name=="Paint")
        assert(not pcall(m.GetProductInfo,m,43,t.Asset))
        assert(not pcall(m.GetProductInfo,m,43,t.GamePass))
        assert(not pcall(m.GetProductInfoAsync,m,43,t.Product))
    "#);
    vm.patch_client_data(json!({"productInfo":{"Asset":{"42":{"Name":"Updated"}}}})).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        assert(m:GetProductInfoAsync(42).Name=="Updated")
        assert(not pcall(m.GetProductInfo,m,42,Enum.InfoType.Bundle))
    "#);
}

#[test]
fn marketplace_reads_nested_catalog_and_scoped_place_pages() {
    let mut initial = snapshot();
    initial["client_api"].as_object_mut().unwrap().remove("items");
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "items":{"7":{"Id":7,"Name":"Hat","Product":{"Id":21,"PriceInRobux":0},
            "Creator":{"Id":9,"Type":"Group","Name":"Studio","HasVerifiedBadge":false,"secret":123}}},
        "gamePlaces":{"12":{"data":[{"PlaceId":18,"Name":"Wrong","UniverseId":99}],"nextPageCursor":"more"}},
        "gamePlacePages":{"12":{"more":{"data":[
            {"PlaceId":18,"Name":"Hub","Description":"Entry","Owned":true,"secret":123},
            {"PlaceId":19,"Name":"Wrong ID","AssetId":20},
            {"PlaceId":20,"Name":"Wrong type","AssetTypeId":8},
            {"PlaceId":21,"Name":"Other","universeId":13}
        ]}}}
    }))))).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local hat=m:GetProductInfo(7)
        assert(hat.ProductId==21 and hat.PriceInRobux==0)
        assert(hat.Creator.CreatorTargetId==9 and hat.Creator.CreatorType=="Group")
        assert(hat.Creator.Name=="Studio" and hat.Creator.HasVerifiedBadge==false and hat.Creator.secret==nil)
        local p=m:GetProductInfoAsync(18)
        assert(p.Name=="Hub" and p.Description=="Entry" and p.AssetTypeId==9)
        assert(p.AssetId==18 and p.TargetId==18 and p.UniverseId==12)
        assert(p.Owned==nil and p.secret==nil and p.Creator==nil)
        for id=19,21 do assert(not pcall(m.GetProductInfo,m,id)) end
    "#);
}

#[test]
fn marketplace_reads_public_catalog_fields_without_guessing_sale_status() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.patch_client_data(json!({"items":null})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "items":{
            "7":{"id":7,"name":"Blue Hat","assetType":8,"price":25,"productId":123,
                "creatorTargetId":9,"creatorName":"Artist","creatorType":"Group",
                "creatorHasVerifiedBadge":true,"owned":true,"debug":"hidden"},
            "8":{"Id":9,"Name":"Wrong ID"},
            "9":{"Id":9,"ItemType":"Bundle","Name":"Wrong type"},
            "10":{"Id":10,"Name":"Catalog name"},
            "11":{"Id":11,"Name":"Red","AssetType":"Hat","Price":0},
            "12":{"Id":12,"Name":"Conflicting asset","assetId":13}
        },
        "bundles":{"7":{"id":7,"name":"Blue Set","product":{"id":555,"priceInRobux":50},
            "creator":{"id":27,"name":"Designer","type":"User","private":1}}},
        "productInfo":{"Asset":{"10":{"Name":"Preferred"}}}
    }))))).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        local a=m:GetProductInfoAsync(7)
        assert(a.Name=="Blue Hat" and a.AssetTypeId==8 and a.PriceInRobux==25)
        assert(a.TargetId==7 and a.ProductId==123 and a.AssetId==7)
        assert(a.Creator.CreatorTargetId==9 and a.Creator.HasVerifiedBadge and a.Creator.Name=="Artist")
        assert(a.Owned==nil and a.Debug==nil and a.IsForSale==nil)
        local b=m:GetProductInfo(7,Enum.InfoType.Bundle)
        assert(b.Name=="Blue Set" and b.ProductId==555 and b.PriceInRobux==50 and b.AssetId==nil)
        assert(b.Creator.Name=="Designer" and b.Creator.CreatorTargetId==27 and b.Creator.private==nil)
        assert(not pcall(m.GetProductInfo,m,8) and not pcall(m.GetProductInfo,m,9))
        assert(m:GetProductInfo(10).Name=="Preferred")
        assert(m:GetProductInfo(11).AssetTypeId==8 and m:GetProductInfo(11).PriceInRobux==0)
        assert(not pcall(m.GetProductInfo,m,12))
    "#);
    vm.patch_client_data(json!({"items":{"7":{"Id":7,"Name":"Updated"}}})).unwrap();
    run(&mut vm, r#"
        local m=game:GetService("MarketplaceService")
        assert(m:GetProductInfoAsync(7).Name=="Updated")
        assert(not pcall(m.GetProductInfo,m,11))
    "#);
}

#[test]
fn marketplace_catalog_fallback_respects_explicit_masks_and_nested_aliases() {
    let mut data=snapshot();
    data["client_api"]=json!({"items":{
        "7":{"id":7,"displayName":"Blue","assetTypeId":8,"isLimited":true,"sales":0,
            "product":{"productId":21,"priceInRobux":0,"owned":true},
            "creator":{"creatorTargetId":33,"id":4,"creatorType":"Group","name":"Studio","hasVerifiedBadge":false}},
        "8":{"id":8,"name":"Hidden","PriceInRobux":null,"price":5,
            "ProductId":9,"productId":10,"product":{"id":22,"priceInRobux":7},
            "CreatorName":null,"creator":{"name":"Old","id":12,"Id":13,"type":"User"}},
        "9":{"id":9,"name":"Conflict","Name":"Other"},
        "10":{"id":10,"name":"Conflict","price":null,"product":{"priceInRobux":50}}
    }});
    let mut vm=Runtime::new(data,32).unwrap();
    run(&mut vm,r#"
        local m=game:GetService("MarketplaceService")
        local a=m:GetProductInfoAsync(7)
        assert(a.Name=="Blue" and a.AssetTypeId==8 and a.IsLimited and a.Sales==0)
        assert(a.PriceInRobux==0 and a.ProductId==21 and a.Owned==nil)
        assert(a.Creator.CreatorTargetId==33 and a.Creator.CreatorType=="Group")
        assert(a.Creator.HasVerifiedBadge==false and a.Creator.Name=="Studio")
        local b=m:GetProductInfo(8)
        assert(b.PriceInRobux==nil and b.ProductId==nil and b.Creator.Name==nil)
        assert(b.Creator.CreatorTargetId==nil and b.Creator.CreatorType=="User")
        assert(not pcall(m.GetProductInfo,m,9))
        assert(m:GetProductInfo(10).PriceInRobux==nil)
    "#);
}

#[test]
fn typed_catalog_ids_resolve_across_asset_bundle_and_marketplace_views() {
    let data = json!({
        "items":{"7":{"assetId":7,"displayName":"Hat","assetTypeId":8,"owned":true},
            "8":{"Id":8,"BundleId":8,"Name":"Wrong"},
            "9":{"AssetId":9,"assetId":10,"Name":"Mixed"}},
        "bundles":{"7":{"BundleId":7,"DisplayName":"Set","Items":[{"assetId":7}]},
            "8":{"Id":8,"assetId":8,"Name":"Wrong"}},
        "avatarCatalog":[7,{"BundleId":7},8,9],
        "recommendedBundles":{"0":[{"bundleId":7},{"bundleId":8,"assetId":8}]},
        "recommendedAssets":{"Hat":{"0":[{"assetId":7}]}},
        "bundlesByAsset":{"7":[{"bundleId":7}]}
    });
    for provider in [false,true] {
        let mut world = snapshot();
        world["client_api"] = json!({});
        let mut vm = Runtime::new(world,32).unwrap();
        if provider {
            vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
        } else { vm.patch_client_data(data.clone()).unwrap(); }
        run_to_completion(&mut vm,r#"
            local a=game:GetService("AvatarEditorService")
            local t=Enum.AvatarItemType
            local hat=a:GetItemDetailsAsync(7,t.Asset)
            assert(hat.Id==7 and hat.Name=="Hat" and hat.AssetType=="Hat" and not hat.Owned)
            local sets=a:GetBatchItemDetailsAsync({7,8,7},t.Bundle)
            assert(#sets==2 and sets[1].Id==7 and sets[1].Name=="Set" and sets[1]~=sets[2])
            assert(#a:GetBatchItemDetailsAsync({8,9},t.Asset)==0)
            assert(#a:SearchCatalog():GetCurrentPage()==2)
            assert(a:GetRecommendedAssets(Enum.AvatarAssetType.Hat)[1].Item.Name=="Hat")
            local rec=a:GetRecommendedBundlesAsync(0)
            assert(#rec==1 and rec[1].Id==7 and rec[1].Name=="Set")
            local set=game:GetService("AssetService"):GetBundleDetailsAsync(7)
            assert(set.Name=="Set" and set.Items[1].Id==7 and set.Items[1].Name=="Hat")
            assert(a:GetBundlesByAssetIdAsync(7):GetCurrentPage()[1].Name=="Set")
            assert(game:GetService("MarketplaceService"):GetProductInfo(7).Name=="Hat")
        "#);
    }
}

#[test]
fn catalog_details_validate_snapshot_and_provider_records_consistently() {
    let data = json!({
        "items":{
            "7":{"id":7,"name":"Hat","assetType":8,"owned":true,"creator":{"isEditable":true,"name":"Maker"}},
            "8":{"Id":8,"assetId":9},"9":{"Id":9,"itemType":"Bundle"},
            "10":{"Id":10,"id":11},"11":{"Id":11,"targetId":7}
        },
        "bundles":{"7":{"id":7,"name":"Set"},"8":{"Id":8,"bundleId":9}}
    });
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.patch_client_data(data.clone()).unwrap();
    let check=r#"
        local a=game:GetService("AvatarEditorService")
        local kind=Enum.AvatarItemType
        local hat=a:GetItemDetails(7,kind.Asset)
        assert(hat.Id==7 and hat.Name=="Hat" and hat.AssetType=="Hat")
        assert(hat.Owned==nil and hat.Creator.IsEditable==nil and hat.Creator.Name=="Maker")
        for id=8,11 do assert(not pcall(a.GetItemDetailsAsync,a,id,kind.Asset)) end
        local rows=a:GetBatchItemDetailsAsync({8,7,9,10,11,7},kind.Asset)
        assert(#rows==2 and rows[1].Name=="Hat" and rows[2].AssetType=="Hat")
        rows[1].Creator.Name="changed"
        assert(rows[2].Creator.Name=="Maker" and rows[2].Owned==nil)
        assert(not pcall(a.GetItemDetails,a,8,kind.Bundle))
        local sets=a:GetBatchItemDetails({7,8},kind.Bundle)
        assert(#sets==1 and sets[1].Name=="Set")
    "#;
    run(&mut vm,check);
    vm.patch_client_data(json!({"items":null,"bundles":null})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,check);
}

#[test]
fn wire_creator_and_asset_metadata_agree_across_services() {
    let mut data = snapshot();
    data["nodes"][0]["properties"]["PlaceId"] = json!(71);
    data["client_api"] = json!({"productInfo":{"Asset":{
        "71":{"assetTypeId":9,"assetId":71,"name":"Lobby","universeId":12,
              "creator":{"id":8,"creatorTargetId":33,"creatorType":"Group","name":"Studio",
                         "hasVerifiedBadge":false,"private":true}},
        "72":{"displayName":"Hat","assetTypeId":8,"productId":41,"priceInRobux":0,"description":"Blue"},
        "73":{"Name":"Conflict","AssetId":73,"assetId":74},
        "74":{"Name":"Wrong kind","infoType":"Bundle"},
        "75":{"Name":"Wrong target","targetId":76}
    }}});
    let mut vm = Runtime::new(data, 32).unwrap();
    run(&mut vm, r#"
        assert(game.CreatorId==33 and game.CreatorType==Enum.CreatorType.Group)
        local m=game:GetService("MarketplaceService")
        local c=m:GetProductInfo(71).Creator
        assert(c.Id==8 and c.CreatorTargetId==33 and c.CreatorType=="Group")
        assert(c.Name=="Studio" and c.HasVerifiedBadge==false and c.private==nil)
        local a=game:GetService("AvatarEditorService")
        local ty=Enum.AvatarItemType.Asset
        local p=a:GetItemDetailsAsync(71,ty)
        assert(p.CreatorTargetId==33 and p.CreatorType=="Group" and p.CreatorName=="Studio")
        assert(p.CreatorHasVerifiedBadge==false and p.Creator==nil)
        local rows=a:GetBatchItemDetailsAsync({72,73,74,75},ty)
        assert(#rows==1 and rows[1].AssetType=="Hat" and rows[1].Description=="Blue")
        assert(rows[1].Price==0 and rows[1].ProductId==41 and m:GetProductInfo(72).ProductId==41)
    "#);
}

#[test]
fn avatar_catalog_uses_typed_marketplace_rows_for_missing_details() {
    let mut initial=snapshot();
    initial["client_api"].as_object_mut().unwrap().remove("items");
    initial["client_api"]["avatarCatalog"]=json!([7,{"Id":7,"ItemType":"Bundle"},8,9]);
    initial["client_api"]["recommendedAssets"]=json!({"Hat":{"0":[7,9]}});
    initial["client_api"]["productInfo"]=json!({
        "Asset":{"7":{"AssetId":7,"Name":"Blue Hat","AssetTypeId":8,"PriceInRobux":15,
            "ProductId":41,"Owned":true,"Other":"hidden",
            "Creator":{"Name":"Studio","CreatorTargetId":33,"CreatorType":"Group","Private":true}},
            "8":{"Name":"Wrong","TargetId":10},"9":{"Name":"Wrong kind","InfoType":"Bundle"}},
        "Bundle":{"7":{"BundleId":7,"Name":"Blue Set","PriceInRobux":0}}
    });
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local ty=Enum.AvatarItemType
        local hat=a:GetItemDetailsAsync(7,ty.Asset)
        assert(hat.Id==7 and hat.Name=="Blue Hat" and hat.ItemType=="Asset" and hat.AssetType=="Hat")
        assert(hat.Price==15 and hat.ProductId==41 and hat.CreatorName=="Studio" and hat.CreatorTargetId==33)
        assert(hat.Owned==nil and hat.Other==nil and hat.Creator==nil)
        local set=a:GetItemDetailsAsync(7,ty.Bundle)
        assert(set.Name=="Blue Set" and set.Price==0 and set.AssetType==nil)
        assert(not pcall(a.GetItemDetailsAsync,a,8,ty.Asset))
        local rows=a:GetBatchItemDetailsAsync({7,8,9,10,7},ty.Asset)
        assert(#rows==2 and rows[1]~=rows[2] and rows[2].Name=="Blue Hat")
        assert(#a:SearchCatalogAsync({SearchKeyword="Blue"}):GetCurrentPage()==2)
        local recs=a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,0)
        assert(#recs==1 and recs[1].Item.AssetId==7 and recs[1].Item.Name=="Blue Hat")
        assert(recs[1].Creator.CreatorId==33 and recs[1].Creator.Name=="Studio")
        assert(recs[1].Product.Id==41 and recs[1].Product.PriceInRobux==15)
    "#);
    vm.patch_client_data(json!({"items":{},"bundles":{}})).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        assert(not pcall(a.GetItemDetailsAsync,a,7,Enum.AvatarItemType.Asset))
        assert(#a:SearchCatalog():GetCurrentPage()==0)
    "#);
    vm.patch_client_data(json!({"items":null,"bundles":null,"productInfo":null})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "items":{"7":{"Id":7,"Name":"Primary"}},
        "productInfo":{
            "Asset":{"7":{"Name":"Secondary"},"8":{"Name":"From provider","AssetTypeId":8}},
            "Bundle":{"7":{"Name":"Provider bundle","BundleId":7}}
        }
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local ty=Enum.AvatarItemType
        local rows=a:GetBatchItemDetailsAsync({7,8,10},ty.Asset)
        assert(#rows==2 and rows[1].Name=="Primary" and rows[2].Name=="From provider")
        assert(a:GetItemDetailsAsync(7,ty.Bundle).Name=="Provider bundle")
        assert(#a:SearchCatalog():GetCurrentPage()==3)
    "#);
}

#[test]
fn catalog_id_lists_resolve_by_kind_without_crossing_snapshot_topics() {
    let mut initial=snapshot();
    initial["client_api"]["items"]=json!({
        "2":{"Id":2,"Name":"Sky Hat","AssetType":8,"Owned":true},
        "4":{"Id":5,"Name":"Wrong"},
        "6":{"Id":6,"Name":"Wrong kind","ItemType":"Bundle"}
    });
    let mut vm=Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "avatarCatalog":[2,{"id":2,"itemType":"Bundle"},4,6,7,2,{"Id":3,"Name":"Direct"}],
        "items":{"7":{"Id":7,"Name":"Hidden"}},
        "bundles":{"2":{"id":2,"name":"Sky Set","bundleType":"BodyParts","isEditable":true}},
        "recommendedBundles":{"2":[2,88]},
        "recommendedAssets":{"Hat":{"0":[2,4,6,7]}}
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local page=a:SearchCatalogAsync({SearchKeyword="sky"}):GetCurrentPage()
        assert(#page==2,tostring(#page))
        assert(page[1].ItemType=="Asset" and page[1].Name=="Sky Hat" and page[1].Owned==nil)
        assert(page[2].ItemType=="Bundle" and page[2].Name=="Sky Set" and page[2].IsEditable==nil)
        assert(#a:SearchCatalog():GetCurrentPage()==3)
        local assets=a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2)
        assert(#assets==1 and assets[1].Id==2 and assets[1].Owned==nil)
        local bundles=a:GetRecommendedBundlesAsync(2)
        assert(#bundles==1 and bundles[1].Name=="Sky Set")
    "#);
    vm.patch_client_data(json!({"items":{},"bundles":{},"recommendedBundles":{"2":[2]}})).unwrap();
    run(&mut vm,r#"
        local a=game.AvatarEditorService
        local page=a:SearchCatalog():GetCurrentPage()
        assert(#page==1 and page[1].Id==3)
        assert(#a:GetRecommendedBundlesAsync(2)==0)
    "#);
}

#[test]
fn host_asset_recommendations_match_the_public_item_creator_product_shape() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "recommendedAssets":{"Hat":{"0":{"data":[
            {"id":81,"itemType":"Asset","name":"Hat","productId":101,"price":0,
             "premiumPrice":0,"creatorName":"maker","creatorType":"Group","creatorTargetId":7,
             "itemRestrictions":["LimitedUnique"],"owned":true,"isForSale":false},
            {"Item":{"AssetId":82,"Name":"Cap","Owned":true},"Product":{"Id":102},"Creator":{"Name":"B"}}
        ],"nextPageCursor":"tail"}}},
        "recommendedAssetPages":{"Hat:0":{"tail":{"data":[
            {"Item":{"AssetId":81,"Name":"Duplicate"}},{"Id":82,"Name":"Duplicate"},
            {"Id":83,"Item":{"AssetId":84}},{"Id":85,"Name":"Unknown price"}
        ]}}}
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local rows=a:GetRecommendedAssets(Enum.AvatarAssetType.Hat)
        local x=rows[1]
        assert(x.Item.AssetId==81 and x.Item.Name=="Hat" and x.Item.PremiumPrice==0)
        assert(x.Creator.CreatorId==7 and x.Creator.CreatorType=="Group" and x.Creator.Name=="maker")
        assert(x.Product.Id==101 and x.Product.IsFree and x.Product.IsForSale==false)
        assert(x.Product.IsLimitedUnique and x.Product.IsLimited==false and x.Item.Owned==nil)
        assert(#rows==3 and rows[2].Item.Name=="Cap" and rows[2].Item.Owned==nil)
        assert(rows[2].Creator.Name=="B" and rows[2].Product.Id==102)
        assert(rows[3].Item.AssetId==85 and rows[3].Product.IsFree==nil)
    "#);
}

#[test]
fn recommendation_provider_segments_creators_boosts_and_cursor_chains() {
    let item = |id: &str, creator: i64| json!({
        "ItemId":id,"ReferenceId":id,"TracingId":"trace",
        "Creator":{"CreatorId":creator,"CreatorType":"User"}
    });
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let records=json!({
        "recommendations":{"4":{
            "PlayerSpecific:17:":{"UniverseId":12,"UserId":4,"TargetUserId":17,
                "data":[item("first",17)],"nextPageCursor":"a"},
            "PlayerSpecific:18:":{"UniverseId":12,"UserId":4,"TargetUserId":18,
                "data":[item("second",18)]},
            "PlayerSpecific:17:fast:tracks":{"UniverseId":12,"UserId":4,"TargetUserId":17,
                "BoostCustomTag":"fast:tracks","data":[item("boosted",17)]},
            "PlayerOwnedItems":{"UniverseId":12,"UserId":4,"data":[item("foreign",17)]}
        }},
        "recommendationPages":{"4":{
            "a":{"UserId":4,"UniverseId":12,"ConfigName":"PlayerSpecific","TargetUserId":17,
                "data":[item("two",17),item("three",17)],"nextPageCursor":"b"},
            "b":{"UserId":4,"UniverseId":12,"ConfigName":"PlayerSpecific","TargetUserId":17,
                "data":[item("four",17)],"nextPageCursor":"a"}
        }}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(records)))).unwrap();
    run(&mut vm,r#"
        local service=game:GetService("RecommendationService")
        local function feed(id,tag)
            return service:GenerateItemListAsync({ConfigName="PlayerSpecific",LocationId="lobby",
                CustomContexts={UserId=tostring(id)},BoostCustomTags={tag},PageSize=2})
        end
        local p=feed(17)
        local first=p:GetCurrentPage()
        assert(#first==2 and first[1].ItemId=="first" and first[2].ItemId=="two")
        assert(feed(18):GetCurrentPage()[1].ItemId=="second")
        assert(feed(17,"fast:tracks"):GetCurrentPage()[1].ItemId=="boosted")
        assert(not pcall(feed,19))
        assert(not pcall(service.GenerateItemListAsync,service,{ConfigName="PlayerOwnedItems",LocationId="lobby"}))
        assert(not pcall(p.AdvanceToNextPageAsync,p))
        assert(p:GetCurrentPage()[1].ItemId=="first" and not p.IsFinished)
        _G.saved=p
    "#);
    for _ in 0..10 {
        call(&mut vm,json!({"op":"poll","timeout_ms":100}));
        if run(&mut vm,"return _G.saved~=nil")==json!([true]) { break; }
    }
    assert_eq!(run(&mut vm,"return _G.saved~=nil"),json!([true]));
    vm.patch_client_data(json!({"recommendationPages":{"4":{"b":{
        "UserId":4,"UniverseId":12,"ConfigName":"PlayerSpecific","TargetUserId":17,
        "data":[item("four",17)]
    }}}})).unwrap();
    run(&mut vm,r#"
        local saved=_G.saved
        saved:AdvanceToNextPageAsync()
        local rows=saved:GetCurrentPage()
        assert(saved.IsFinished and #rows==2 and rows[1].ItemId=="three" and rows[2].ItemId=="four")
        _G.retried=true
    "#);
    call(&mut vm,json!({"op":"poll","timeout_ms":100}));
    assert_eq!(run(&mut vm,"return _G.retried"),json!([true]));
}

#[test]
fn recommendation_chunks_follow_the_selected_context_and_deduplicate() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let first = json!({"data":[{"Id":10,"Name":"First"}],"nextPageCursor":"same"});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "recommendedAssets":{"Hat":{"0":first,"2":first},"Shirt":{"2":first}},
        "recommendedAssetPages":{
            "Hat:0":{"same":{"data":[{"Id":11,"Name":"Default"}]}},
            "Hat:2":{"same":{"data":[{"Id":10,"Name":"Duplicate"},
                {"Id":20,"Name":"Wrong","ItemType":"Bundle"},{"Id":12,"Name":"Hat","Owned":true}]}},
            "Shirt:2":{"same":{"data":[{"Id":13,"Name":"Shirt"}]}}
        },
        "recommendedBundles":{"2":first},
        "recommendedBundlePages":{"2":{"same":{"data":[{"Id":14,"Name":"Set"}]}}}
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local hats=a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2)
        assert(#hats==2 and hats[1].Name=="First" and hats[2].Id==12 and hats[2].Owned==nil)
        assert(a:GetRecommendedAssets(Enum.AvatarAssetType.Hat,99)[2].Id==11)
        assert(a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Shirt,2)[2].Id==13)
        assert(a:GetRecommendedBundlesAsync(2)[2].Id==14)
    "#);
    vm.patch_client_data(json!({
        "recommendedAssets":{"Hat":{"0":first}},
        "recommendedAssetPages":{"Hat:0":{"same":{"data":[{"Id":15,"Name":"Snapshot"}]}}},
        "recommendedBundlePages":{}
    })).unwrap();
    run(&mut vm,r#"
        local a=game.AvatarEditorService
        assert(a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2)[2].Id==15)
        assert(not pcall(a.GetRecommendedBundles,a,2))
    "#);
}

#[test]
fn catalog_search_respects_sale_and_category_details_across_host_sources() {
    let mut data=snapshot();
    data["client_api"]=json!({
        "avatarCatalog":[{"Id":1,"Name":"First"},{"Id":2,"Name":"Second"},
            {"Id":3,"Name":"Third","Category":"Recommended","SalesType":3},
            {"Id":4,"Category":null,"SalesType":null},5,6],
        "items":{
            "1":{"id":1,"categoryFilter":"Featured","salesTypeFilter":4,"timedOptions":[1]},
            "2":{"id":2,"categories":["Featured","Recommended"],"salesType":"Premium"},
            "3":{"id":3,"categoryFilter":"Featured","salesTypeFilter":4},
            "4":{"id":4,"name":"Fourth","categoryFilter":"Featured","salesTypeFilter":4},
            "5":{"id":5,"name":"Hidden","priceStatus":"OffSale"},
            "6":{"id":6,"name":"Hidden too","itemStatus":["Off Sale"]}
        }
    });
    let mut vm=Runtime::new(data,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local cat,sale=Enum.CatalogCategoryFilter,Enum.SalesTypeFilter
        local function rows(p) return a:SearchCatalogAsync(p):GetCurrentPage() end
        assert(#rows({})==4 and #rows({IncludeOffSale=true})==6)
        local featured=rows({CategoryFilter=cat.Featured})
        assert(#featured==2 and featured[1].Id==1 and featured[2].Id==2)
        local timed=rows({SalesTypeFilter=sale.TimedOptions})
        assert(#timed==1 and timed[1].Id==1 and timed[1].TimedOptions==nil)
        local premium=rows({SalesTypeFilter=sale.Premium,CategoryFilter=cat.Recommended})
        assert(#premium==2 and premium[1].Id==2 and premium[2].Id==3)
    "#);
    vm.patch_client_data(json!({"items":null,"avatarCatalog":[7,{"Id":8,"Name":"Visible"}],
        "productInfo":{"Asset":{"7":{"name":"Not sold","isForSale":false},
            "8":{"name":"Older","isForSale":true,"sales":10}}}})).unwrap();
    run(&mut vm,r#"
        local a=game.AvatarEditorService
        local rows=a:SearchCatalog():GetCurrentPage()
        assert(#rows==1 and rows[1].Id==8 and rows[1].IsForSale==true)
        assert(#a:SearchCatalog({IncludeOffSale=true}):GetCurrentPage()==2)
    "#);
}

#[test]
fn catalog_detail_ranking_uses_period_and_preserves_inline_scores() {
    let mut data=snapshot();
    data["client_api"]=json!({
        "avatarCatalog":{"data":[{"Id":7,"Favorites":0,"CreateTime":1},
            {"Id":8,"Sales":null}],"nextPageCursor":"tail"},
        "avatarCatalogPages":{"tail":{"data":[{"Id":9,"Name":"C"}]}},
        "items":{
            "7":{"id":7,"name":"A","favoriteCount":90,"purchaseCount":2,"created":100,
                "aggregates":{"pastWeek":{"sales":10,"favorites":3,"debug":true}}},
            "8":{"id":8,"name":"B","favorites":12,"purchaseCount":200,"created":3,
                "Aggregates":{"PastWeek":{"Sales":5,"FavoriteCount":4}}},
            "9":{"id":9,"favorites":1,"sales":30,"createTime":2,
                "aggregates":{"pastWeek":{"purchaseCount":6,"favoriteCount":4}}}
        }
    });
    let mut vm=Runtime::new(data,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local orders=Enum.CatalogSortType
        local function check(sort,period,ids)
            local p=CatalogSearchParams.new()
            p.SortType,p.SortAggregation=sort,period
            local rows=a:SearchCatalogAsync(p):GetCurrentPage()
            assert(#rows==3)
            for i,id in ids do
                assert(rows[i].Id==id,tostring(sort).." "..tostring(period).." at "..i)
                assert(rows[i].Aggregates==nil and rows[i].Debug==nil)
            end
        end
        local all,week=Enum.CatalogSortAggregation.AllTime,Enum.CatalogSortAggregation.PastWeek
        check(orders.MostFavorited,all,{8,9,7})
        check(orders.Bestselling,all,{9,7,8})
        check(orders.RecentlyCreated,all,{8,9,7})
        check(orders.MostFavorited,week,{8,9,7})
        check(orders.Bestselling,week,{7,9,8})
    "#);
}

#[test]
fn catalog_search_filters_nested_products_and_creators_before_paging() {
    let data = json!({
        "avatarCatalog":[1,{"Id":2,"Name":"Current"},{"bundleId":3},
            {"Id":4,"creator":{"name":"New"},"product":{"priceInRobux":0}},
            {"Id":5,"Name":"Masked","product":{"priceInRobux":null},"creator":null},
            {"Id":6,"Name":"Inline","creator":{"name":"Team"},"priceInRobux":15}],
        "items":{
            "1":{"Id":1,"Name":"Off","product":{"isForSale":false}},
            "2":{"Id":2,"Creator":{"CreatorTargetId":12,"Name":"Team","Private":true},
                 "Product":{"PriceInRobux":25,"Private":true}},
            "4":{"Id":4,"Name":"Overlay","Price":90,"CreatorName":"Old","CreatorId":31},
            "5":{"Id":5,"Price":60,"CreatorName":"Hidden","CreatorId":5}
        },
        "bundles":{"3":{"BundleId":3,"Name":"Pack","creator":{"id":8,"name":"Team"},
            "product":{"priceInRobux":20}}}
    });
    for provider in [false, true] {
        let mut world = snapshot();
        world["client_api"] = if provider { json!({}) } else { data.clone() };
        let mut vm = Runtime::new(world,32).unwrap();
        if provider {
            vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
        }
        run(&mut vm,r#"
            local a=game:GetService("AvatarEditorService")
            local rows=a:SearchCatalog({CreatorName="Team",MinPrice=16,
                SortType=Enum.CatalogSortType.PriceLowToHigh}):GetCurrentPage()
            assert(#rows==2 and rows[1].Id==3 and rows[2].Id==2)
            assert(rows[1].CreatorTargetId==8 and rows[2].CreatorTargetId==12)
            assert(rows[2].Name=="Current" and rows[2].Creator==nil and rows[2].Product==nil)
            local all=a:SearchCatalogAsync():GetCurrentPage()
            assert(#all==5 and all[3].Price==0 and all[3].CreatorName=="New" and all[3].CreatorId==31)
            assert(all[4].Price==nil and all[4].CreatorName==nil and all[4].CreatorTargetId==nil)
            assert(all[5].Price==15 and all[5].CreatorName=="Team")
            assert(#a:SearchCatalog({IncludeOffSale=true}):GetCurrentPage()==6)
        "#);
    }
}

#[test]
fn named_catalog_results_fill_missing_filters_without_replacing_inline_fields() {
    let mut data=snapshot();
    data["client_api"]=json!({
        "avatarCatalog":[
            {"id":7,"name":"Current","Price":0},
            {"id":8,"Name":"Pricey","assetType":8},
            {"Id":9,"Name":"Masked","CreatorName":null,"AssetTypeId":8},
            {"Id":10,"Name":"Independent"},
            {"Id":11,"Name":"Bundle","ItemType":"Bundle"}
        ],
        "items":{
            "7":{"id":7,"name":"Older","price":35,"assetType":8,"creatorName":"Sky","debug":"private"},
            "8":{"id":8,"price":50,"assetType":9,"creatorName":"Sky"},
            "9":{"id":9,"price":5,"assetType":9,"creatorName":"Sky"},
            "10":{"id":99,"price":85,"creatorName":"Wrong"}
        },
        "bundles":{"11":{"id":11,"bundleType":1,"price":12,"creatorName":"Sky"}}
    });
    let mut vm=Runtime::new(data,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local rows=a:SearchCatalogAsync({CreatorName="Sky",MaxPrice=10}):GetCurrentPage()
        assert(#rows==1 and rows[1].Name=="Current" and rows[1].Price==0)
        assert(rows[1].AssetType=="Hat" and rows[1].Debug==nil)
        local all=a:SearchCatalog():GetCurrentPage()
        assert(#all==5 and all[2].Price==50 and all[2].AssetType=="Hat")
        assert(all[3].CreatorName==nil and all[3].AssetType==nil and all[3].AssetTypeId==8)
        assert(all[4].Price==nil and all[4].CreatorName==nil)
        assert(all[5].BundleType=="BodyParts" and all[5].Price==12)
    "#);
}

#[test]
fn catalog_search_hydrates_partial_references_before_filtering() {
    let mut data=snapshot();
    data["client_api"]=json!({
        "avatarCatalog":{"data":[
            {"assetId":7,"price":0,"creatorName":null},
            {"bundleId":7,"price":8},
            {"Id":8,"Name":null},{"Id":9,"Price":4},
            {"assetId":7,"bundleId":7,"name":"Ambiguous"},
            {"Id":10,"displayName":"Inline","Price":3}
        ],"nextPageCursor":"next"},
        "avatarCatalogPages":{"next":{"data":[{"Id":7,"Name":"Duplicate"},{"Id":11,"assetType":8}]}},
        "items":{
            "7":{"id":7,"displayName":"Blue Hat","price":45,"assetType":8,"creatorName":"Old","owned":true},
            "8":{"id":8,"name":"Masked"},
            "9":{"id":99,"name":"Wrong"},
            "11":{"id":11,"name":"Blue Cap","price":2}
        },
        "bundles":{"7":{"id":7,"name":"Blue Set","bundleType":1,"price":50}}
    });
    let mut vm=Runtime::new(data,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local rows=a:SearchCatalogAsync({SortType=Enum.CatalogSortType.PriceLowToHigh}):GetCurrentPage()
        assert(#rows==4,#rows)
        assert(rows[1].Name=="Blue Hat" and rows[1].Price==0 and rows[1].ItemType=="Asset")
        assert(rows[1].CreatorName==nil and rows[1].Owned==nil)
        assert(rows[2].Name=="Blue Cap" and rows[2].AssetType=="Hat")
        assert(rows[3].Name=="Inline" and rows[4].Name=="Blue Set" and rows[4].ItemType=="Bundle")
        local hats=a:SearchCatalog({SearchKeyword="Blue",MaxPrice=2,AssetTypes={Enum.AvatarAssetType.Hat}})
        assert(#hats:GetCurrentPage()==2)
    "#);
}

#[test]
fn catalog_search_combines_host_chunks_before_sorting_and_paging() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let rows: Vec<_> = (1..=10).map(|id| json!({"Id":id,"Name":"Hat","Price":id})).collect();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "avatarCatalog":{"data":rows,"nextPageCursor":"more"},
        "avatarCatalogPages":{
            "more":{"data":[],"nextPageCursor":"tail"},
            "tail":{"data":[{"Id":1,"Name":"Duplicate","Price":0},
                {"id":1,"name":"Set","itemType":"Bundle","product":{"priceInRobux":0},"owned":true},
                {"Id":11,"Name":"Last","Product":{"PriceInRobux":10}}],"nextPageCursor":""}
        }
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        _G.search=a:SearchCatalogAsync({Limit=10,SortType=Enum.CatalogSortType.PriceLowToHigh})
        local first=_G.search:GetCurrentPage()
        assert(#first==10 and not _G.search.IsFinished)
        assert(first[1].ItemType=="Bundle" and first[1].Name=="Set" and first[1].Owned==nil)
        assert(first[1].Price==0)
        assert(first[2].Id==1 and first[2].Name=="Hat")
        assert(a:SearchCatalog({SearchKeyword="last"}):GetCurrentPage()[1].Id==11)
    "#);
    vm.patch_client_data(json!({"avatarCatalogPages":{}})).unwrap();
    run(&mut vm,r#"
        _G.search:AdvanceToNextPageAsync()
        local last=_G.search:GetCurrentPage()
        assert(#last==2 and last[1].Id==10 and last[2].Id==11 and _G.search.IsFinished)
        assert(last[2].Price==10)
        local a=game.AvatarEditorService
        assert(not pcall(a.SearchCatalog,a),"missing continuation")
    "#);
    vm.patch_client_data(json!({"avatarCatalogPages":{"more":{"data":[],"nextPageCursor":"more"}}})).unwrap();
    run(&mut vm,r#"
        local a=game.AvatarEditorService
        assert(not pcall(a.SearchCatalog,a),"cyclic continuation")
    "#);
}

#[test]
fn catalog_search_filters_sorts_and_freezes_host_results() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let mut items: Vec<_> = (1..=12).map(|id| json!({
        "id":id,"name":"Blue Hat","itemType":"Asset","assetType":8,"price":13-id,
        "creatorTargetId":42,"creatorName":"Artist","creatorType":"Group","owned":true
    })).collect();
    items.push(json!({"id":13,"name":"Blue Set","bundleType":"BodyParts","itemType":"Bundle",
        "price":20,"isOffSale":true,"itemRestrictions":["Collectible"]}));
    items.push(json!({"id":14,"name":"Red Hat","assetType":8,"price":50}));
    let data = json!({"avatarCatalog":items});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local a=game:GetService("AvatarEditorService")
        local p=CatalogSearchParams.new()
        p.Limit,p.SearchKeyword,p.MaxPrice=10,"bLUe",11
        p.AssetTypes={Enum.AvatarAssetType.Hat}
        p.CreatorId,p.CreatorName,p.CreatorType=42,"artist",Enum.CreatorTypeFilter.Group
        p.SortType=Enum.CatalogSortType.PriceLowToHigh
        savedSearch=a:SearchCatalogAsync(p)
        p.Limit=120
        local page=savedSearch:GetCurrentPage()
        assert(#page==10 and not savedSearch.IsFinished and page[1].Id==12 and page[1].Owned==nil)
        page[1].Name="modified"
        assert(savedSearch:GetCurrentPage()[1].Name=="Blue Hat")
        assert(#a:SearchCatalog(p):GetCurrentPage()==11)
        local bundles={BundleTypes={Enum.BundleType.BodyParts},SalesTypeFilter=Enum.SalesTypeFilter.Collectibles}
        assert(#a:SearchCatalog(bundles):GetCurrentPage()==0)
        bundles.IncludeOffSale=true
        assert(a:SearchCatalog(bundles):GetCurrentPage()[1].Id==13)
    "#);
    vm.patch_client_data(json!({"avatarCatalog":[]})).unwrap();
    run(&mut vm,r#"
        savedSearch:AdvanceToNextPageAsync()
        assert(savedSearch.IsFinished and savedSearch:GetCurrentPage()[1].Id==2)
        assert(#game:GetService("AvatarEditorService"):SearchCatalog():GetCurrentPage()==0)
    "#);
}

#[test]
fn sound_input_selection_rechecks_host_records_and_is_world_local() {
    let mut vm = Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "inputDevices":{"Test input":{"left":true,"right":false}}
    }))))).unwrap();
    run(&mut vm,r#"
        audio=game:GetService("SoundService")
        audio:SetInputDevice("Test input","left")
        assert(not pcall(audio.SetInputDevice,audio,"Test input","right"))
        local source,pin=audio:GetInputDevice()
        assert(source=="Test input" and pin=="left")
        local original=getthreadidentity()
        setthreadidentity(2)
        local readable=pcall(function() return audio:GetInputDevice() end)
        setthreadidentity(original)
        assert(not readable)
    "#);
    let mut other = Runtime::new(snapshot(),32).unwrap();
    let read = r#"return game:GetService("SoundService"):GetInputDevice()"#;
    assert_eq!(run(&mut other,read),json!(["",""]));
    vm.patch_client_data(json!({"inputDevices":{"Test input":{"left":false}}})).unwrap();
    assert_eq!(run(&mut vm,read),json!(["",""]));
    vm.patch_client_data(json!({"inputDevices":null})).unwrap();
    assert_eq!(run(&mut vm,read),json!(["",""]));
}

#[test]
fn audio_flat_aliases_preserve_search_filters_and_reject_mixed_identities() {
    let mut initial=snapshot();
    initial["client_api"]["audioCatalog"]=json!([
        {"assetId":"7"},8,9,10,11,12,
        {"id":13,"title":"Cloud","artist":"Sky","durationSeconds":9,"tags":["Wind"],"audioType":"Music"},
        {"Id":14,"assetId":15,"Title":"Wrong"}
    ]);
    initial["client_api"]["audioMetadata"]=json!({
        "7":{"assetId":7,"assetTypeId":3,"title":"Breeze","artist":"Sky","audioType":"Music",
            "durationSeconds":5,"tags":["Wind"],"creator":{"userId":2,"name":"Maker","private":true}},
        "8":{"Id":8,"id":88,"Title":"Wrong"},
        "9":{"AssetId":9,"assetTypeId":10,"Title":"Model"},
        "10":{"assetId":11,"asset":{"id":10,"assetTypeId":3,"title":"Wrong"}},
        "11":{"AssetTypeId":3,"InfoType":"Bundle","Title":"Set"},
        "12":{"Id":12,"targetId":22,"Title":"Wrong"}
    });
    let mut vm=Runtime::new(initial,32).unwrap();
    run_to_completion(&mut vm,r#"
        local svc=game:GetService("AssetService")
        local rows=svc:GetAudioMetadataAsync({7,8,9,10,11,12})
        assert(rows[1].Title=="Breeze" and rows[1].Artist=="Sky" and rows[1].Duration==5)
        assert(rows[1].AudioType==Enum.AudioSubType.Music)
        for i=2,6 do assert(not rows[i].Title,tostring(i)) end
        local p=Instance.new("AudioSearchParams")
        local all=svc:SearchAudioAsync(p):GetCurrentPage()
        assert(#all==2,tostring(#all))
        p.Artist,p.Tag,p.MinDuration="sky","wind",4
        p.SortType=Enum.AudioSortType.LongestToShortest
        local hits=svc:SearchAudioAsync(p):GetCurrentPage()
        assert(#hits==2 and hits[1].Id==13 and hits[2].Id==7)
        assert(hits[2].Creator.Name=="Maker" and hits[2].Creator.Id==2 and not hits[2].Creator.private)
    "#);
}

#[test]
fn audio_partial_rows_use_matching_metadata_before_filtering_and_paging() {
    let mut initial = snapshot();
    initial["client_api"] = json!({
        "audioCatalog":[{"Id":7,"name":"New","durationInSeconds":4},
            {"assetId":8,"uses":100},{"Id":9,"tags":null},{"Id":10,"Title":"Wrong"},
            {"Id":11,"durationSeconds":0},7],
        "audioMetadata":{
            "7":{"Title":"Old","Artist":"Sky","Duration":50,"Tags":["Wind"],"private":true},
            "8":{"asset":{"id":8,"assetTypeId":3,"title":"Cloud","artist":"Sky",
                "durationSeconds":6,"tags":["Wind"]}},
            "9":{"Artist":"Sky","Duration":8,"Tags":["Wind"]},
            "10":{"Id":7,"Artist":"Sky","Duration":9,"Tags":["Wind"]},
            "11":{"Artist":"Sky","Duration":10,"Tags":["Wind"]}
        }
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    run_to_completion(&mut vm, r#"
        local a=game:GetService("AssetService")
        local p=Instance.new("AudioSearchParams")
        p.Artist,p.Tag,p.MinDuration,p.MaxPageSize="sky","wind",1,1
        p.SortType=Enum.AudioSortType.LongestToShortest
        local pages=a:SearchAudioAsync(p)
        local first=pages:GetCurrentPage()[1]
        assert(first and first.Id==8 and first.Title=="Cloud" and first.Uses==100)
        pages:AdvanceToNextPageAsync()
        local last=pages:GetCurrentPage()[1]
        assert(pages.IsFinished and last.Id==7 and last.Title=="New" and not last.private)
        assert(a:GetAudioMetadataAsync({7})[1].Title=="Old")
    "#);
}

#[test]
fn audio_lists_and_metadata_share_validated_local_records() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "audioCatalog":[7,{"AssetId":"8"},9,7,10,11],
        "audioMetadata":{
            "7":{"asset":{"id":7,"assetTypeId":3,"title":"Rain","durationSeconds":6}},
            "8":{"Id":8,"Title":"Wind","DurationInSeconds":2,"Tags":["Nature"],"Extra":true},
            "9":{"Id":8,"Title":"Wrong"},
            "10":{"asset":{"id":10,"assetTypeId":10,"title":"Model"}}
        }
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AssetService")
        local p=Instance.new("AudioSearchParams")
        p.SortType=Enum.AudioSortType.ShortestToLongest
        p.MaxPageSize=1
        audioPages=a:SearchAudioAsync(p)
        local r=audioPages:GetCurrentPage()[1]
        assert(r and r.Id==8 and r.Title=="Wind" and r.Extra==nil)
        assert(not audioPages.IsFinished)
        local m=a:GetAudioMetadataAsync({8,7,9,10,11})
        assert(m[1].Duration==2 and m[2].Title=="Rain" and not m[3].Title and not m[4].Title and not m[5].Title)
    "#);
    vm.patch_client_data(json!({
        "audioCatalog":[{"Id":7},8,{"Id":12,"Title":"Direct","Duration":3}],
        "audioMetadata":{"7":{"asset":{"id":7,"assetTypeId":3,"title":"New"}},
            "8":{"AssetId":"88","Title":"Wrong"}}
    })).unwrap();
    run(&mut vm,r#"
        audioPages:AdvanceToNextPageAsync()
        assert(audioPages.IsFinished and audioPages:GetCurrentPage()[1].Title=="Rain")
        local a=game.AssetService
        local m=a:GetAudioMetadataAsync({7,8})
        assert(m[1].Title=="New" and not m[2].Title)
        local rows=a:SearchAudioAsync(Instance.new("AudioSearchParams")):GetCurrentPage()
        assert(#rows==2 and rows[1].Title=="New" and rows[2].Title=="Direct")
    "#);
}

#[test]
fn decal_layers_use_host_pixels_and_preserve_maps_on_failure() {
    let mut initial = snapshot();
    initial["client_api"]["imageAssets"] = json!({
        "11":{"Width":1,"Height":1,"RgbaBase64":"/wAA/w=="},
        "12":{"Width":1,"Height":1,"RgbaBase64":"AP8AAA=="}
    });
    initial["client_api"]["assetVersionHistory"] = json!({"11":{"2":77}});
    initial["client_api"]["imageVersions"] = json!({"77":{"Width":1,"Height":1,"RgbaBase64":"AAD/gA=="}});
    let mut vm = Runtime::new(initial,32).unwrap();
    run_to_completion(&mut vm,r#"
        local a=game:GetService("AssetService")
        local red,blue=Content.fromAssetId(11),Content.fromUri("rbxassetid://11?version=2")
        local function bytes(map)
            return buffer.tostring(map.Object:ReadPixelsBuffer(Vector2.zero,Vector2.one))
        end
        local base={ColorMap=red,MetalnessMap=red}
        local d=a:CreateDecalAsync(base)
        assert(bytes(d.ColorMapContent)==string.char(255,0,0,255))
        local t=a:CreateTextureAsync({NormalMap=blue})
        assert(bytes(t.NormalMapContent)==string.char(0,0,255,128))
        a:ComposeDecalAsync(d,{base,{ColorMap=blue,MetalnessMap=Content.fromAssetId(12)}})
        assert(d.ColorMapContent==Content.none and d.MetalnessMapContent==Content.none)
        local block=Instance.new("Part",workspace)
        block.Anchored=true
        d.Parent=block
        assert(not pcall(a.ComposeDecalAsync,a,d,{base,{ColorMap=blue,NormalMap=Content.fromAssetId(99)}}))
        assert(d.ColorMapContent==Content.none and d.MetalnessMapContent==Content.none)
    "#);
    // Composed maps belong to the renderer, not public EditableImage handles.
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use std::io::Read;
    let reply = vm.call(json!({"op":"render","parts":true})).unwrap();
    successful(&reply).unwrap();
    let frame = &reply["frame"];
    let key = frame["parts"][0]["decals"][0]["localTexture"].as_str().unwrap();
    let png = STANDARD.decode(frame["localImages"][key].as_str().unwrap()).unwrap();
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&png[41..]).read_to_end(&mut raw).unwrap();
    assert_eq!(&raw[1..], &[127,0,128,255]);
}

#[test]
fn editable_image_uri_resolves_independent_bounded_host_pixels() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "imageAssets":{
            "11":{"Width":2,"Height":1,"RgbaBase64":"/wAA/wD/AIA="},
            "12":false,
            "13":{"Width":1025,"Height":1,"RgbaBase64":"AAAAAA=="},
            "14":{"Width":2,"Height":1,"RgbaBase64":"AAAAAA=="},
            "15":{"Width":1,"Height":1,"RgbaBase64":"!!!!AA=="}
        },
        "assetVersions":{"11":{"VersionNumber":3,"AssetVersionId":100},"16":99,
            "17":{"VersionNumber":2,"AssetVersionId":99}},
        "latestVersionUri":{"17":"rbxassetid://17?version=3"},
        "assetVersionHistory":{"11":{"2":99},"12":{"2":99},"17":{"3":101}},
        "imageVersions":{"99":{"Width":1,"Height":1,"RgbaBase64":"AAD//w=="},
            "101":{"Width":1,"Height":1,"RgbaBase64":"/wAA/w=="}}
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local a=game:GetService("AssetService")
        local function image(uri) return a:CreateEditableImageAsync(Content.fromUri(uri)) end
        local function bytes(im) return buffer.tostring(im:ReadPixelsBuffer(Vector2.zero,im.Size)) end
        local red=image("rbxassetid://11")
        assert(red.Size==Vector2.new(2,1) and bytes(red)==string.char(255,0,0,255,0,255,0,128))
        red:WritePixelsBuffer(Vector2.zero,red.Size,buffer.create(8))
        assert(bytes(image("rbxassetid://11?version=3"))~=bytes(red))
        assert(bytes(image("rbxassetid://11?version=2"))==string.char(0,0,255,255))
        assert(bytes(image("https://www.roblox.com/asset/?id=16"))==string.char(0,0,255,255))
        local latest=a:GetLatestVersionUriAsync(Content.fromAssetId(17))
        assert(bytes(image(latest.Uri))==string.char(255,0,0,255))
        assert(bytes(image("rbxassetid://17?version=2"))==string.char(0,0,255,255))
        local stats=game:GetService("Stats")
        local before=stats:GetMemoryUsageMbForTag("GraphicsTexture")
        for _,bad in {"11?version=99","12?version=2","13","14","15","99"} do
            assert(not pcall(image,"rbxassetid://"..bad),bad)
        end
        assert(stats:GetMemoryUsageMbForTag("GraphicsTexture")<=before)
        assert(bytes(red)==string.rep(string.char(0),8))
    "#);
}

#[test]
fn package_membership_follows_scoped_chunks_and_rejects_partial_lists() {
    let mut vm = Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "packages":{
            "7":{"data":[3],"nextPageCursor":"more"},
            "8":{"items":[11],"nextPageCursor":"more"},
            "9":{"data":[1],"nextPageCursor":"missing"},
            "10":{"data":[2],"nextPageCursor":"a"},
            "11":{"data":[3],"nextPageCursor":"bad"},
            "12":[{"AssetId":2,"assetId":3}],
            "13":[{"ItemType":"Asset","type":"Bundle","Id":2}]
        },
        "packagePages":{
            "7":{"more":{"PackageId":7,"data":[],"nextPageCursor":"end"},
                 "end":{"packageId":7,"Items":[{"assetId":5},3]}},
            "8":{"more":{"AssetIds":[12],"nextPageCursor":""}},
            "10":{"a":{"data":[3],"nextPageCursor":"b"},"b":{"data":[4],"nextPageCursor":"a"}},
            "11":{"bad":{"PackageId":11,"packageId":12,"data":[5]}}
        }
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local svc=game:GetService("AssetService")
        assert(table.concat(svc:GetAssetIdsForPackageAsync(7),",")=="3,5,3")
        assert(table.concat(svc:GetAssetIdsForPackage(8),",")=="11,12")
        for id=9,13 do assert(not pcall(svc.GetAssetIdsForPackageAsync,svc,id),tostring(id)) end
    "#);
    vm.patch_client_data(json!({"packagePages":{"9":{"missing":{"data":[7]}}}})).unwrap();
    run_to_completion(&mut vm,r#"
        assert(table.concat(game:GetService("AssetService"):GetAssetIdsForPackageAsync(9),",")=="1,7")
    "#);
}

#[test]
fn package_and_version_records_project_only_matching_asset_fields() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "packages":{
            "7":{"PackageId":7,"Items":[42,{"AssetId":81,"Name":"a"},{"Id":42,"Type":"Asset"}]},
            "8":{"data":[{"assetId":12}]},
            "9":{"PackageId":8,"AssetIds":[1]},
            "10":[42,{"Id":3,"Type":"UserOutfit"}],
            "11":[0]
        },
        "assetVersions":{
            "42":{"AssetId":42,"AssetVersionId":1200,"VersionNumber":6},
            "43":{"assetId":43,"assetVersionId":1300,"versionNumber":7},
            "44":{"AssetId":99,"AssetVersionId":1400,"VersionNumber":8},
            "45":{"VersionNumber":9},"46":1600
        },
        "latestVersionUri":{"43":"rbxassetid://43?version=11"}
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local assets=game:GetService("AssetService")
        local insert=game:GetService("InsertService")
        local ids=assets:GetAssetIdsForPackageAsync(7)
        assert(#ids==3 and ids[1]==42 and ids[2]==81 and ids[3]==42 and ids.PackageId==nil)
        ids[1]=0
        assert(assets:GetAssetIdsForPackage(7)[1]==42 and assets:GetAssetIdsForPackage(8)[1]==12)
        for _,n in {9,10,11} do assert(not pcall(assets.GetAssetIdsForPackageAsync,assets,n)) end
        assert(insert:GetLatestAssetVersionAsync(42)==1200 and insert:GetLatestAssetVersionAsync(43)==1300)
        assert(assets:GetLatestVersionUriAsync(Content.fromAssetId(42)).Uri=="rbxassetid://42?version=6")
        assert(assets:GetLatestVersionUriAsync(Content.fromAssetId(43)).Uri=="rbxassetid://43?version=11")
        assert(not pcall(insert.GetLatestAssetVersionAsync,insert,44))
        assert(not pcall(assets.GetLatestVersionUriAsync,assets,Content.fromAssetId(44)))
        assert(not pcall(insert.GetLatestAssetVersionAsync,insert,45))
        assert(not pcall(assets.GetLatestVersionUriAsync,assets,Content.fromAssetId(46)))
    "#);
}

#[test]
fn animation_pages_follow_user_scoped_chunks_without_inventory_fallback() {
    let mut initial = snapshot();
    initial["client_api"]["inventoryAccess"] = json!(false);
    initial["client_api"]["animations"] = json!({
        "7":{"data":[71,{"Id":72,"Name":"custom"}],"nextPageCursor":"shared"},
        "8":{"data":[],"nextPageCursor":"shared"},
        "9":{"data":[],"nextPageCursor":"missing"}
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "items":{"71":{"Name":"walk","AssetType":"WalkAnimation","Private":true}},
        "animationPages":{
            "7":{"shared":{"data":(73..=122).collect::<Vec<_>>()}},
            "8":{"shared":{"data":[{"AssetId":81,"Name":"jump"}]}}
        }
    }))))).unwrap();
    run(&mut vm,r#"
        for _,class in {"AnimationClipProvider","KeyframeSequenceProvider"} do
            local svc=game:GetService(class)
            local page=svc:GetAnimationsAsync(7)
            local first=page:GetCurrentPage()
            assert(#first==50 and not page.IsFinished and first[50].Id==120)
            assert(first[1].Name=="walk" and not first[1].Private and first[2].Name=="custom")
            page:AdvanceToNextPageAsync()
            assert(page.IsFinished and page:GetCurrentPage()[2].Id==122)
            local other=svc:GetAnimations(8):GetCurrentPage()
            assert(#other==1 and other[1].AssetId==81 and other[1].Name=="jump")
            assert(not pcall(svc.GetAnimationsAsync,svc,9))
            assert(#svc:GetAnimationsAsync(4):GetCurrentPage()==0)
        end
    "#);
}

#[test]
fn inventory_readers_reject_foreign_owners_and_ambiguous_items() {
    let mut initial = snapshot();
    initial["client_api"]["inventory"] = json!({"UserId":4,"data":[
        {"AssetId":12,"Id":120,"IsFavorite":true},
        {"Id":13,"UserId":5,"IsFavorite":true},
        {"Id":14,"ItemType":2,"IsFavorite":true},
        {"AssetId":15,"assetId":16,"IsFavorite":true},
        {"Id":17,"id":18,"IsFavorite":true},
        {"Id":19,"IsOwned":false,"IsFavorite":true},
        {"Id":20,"BundleId":20,"IsFavorite":true},
        {"Id":21,"ItemType":"Asset","userId":4}
    ]});
    initial["client_api"]["outfits"] = json!({"userId":5,"data":[33]});
    initial["client_api"]["animations"] = json!({"7":{"UserId":7,"data":[{"Id":71,"UserId":8},72]}});
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local m=game:GetService("MarketplaceService")
        local p=game.Players.LocalPlayer
        local bag=a:GetInventoryAsync({}):GetCurrentPage()
        assert(#bag==2 and bag[1].AssetId==12 and bag[2].Id==21,#bag)
        assert(m:PlayerOwnsAsset(p,12) and m:PlayerOwnsAsset(p,21))
        assert(a:GetFavoriteAsync(12,Enum.AvatarItemType.Asset))
        for id=13,20 do
            assert(not m:PlayerOwnsAssetAsync(p,id),id)
            assert(not a:GetFavoriteAsync(id,Enum.AvatarItemType.Asset),id)
        end
        assert(not pcall(a.GetOutfitsAsync,a))
        local anim=game:GetService("AnimationClipProvider"):GetAnimationsAsync(7):GetCurrentPage()
        assert(#anim==1 and anim[1].Id==72)
    "#);
    vm.patch_client_data(json!({"inventory":{"data":[1],"nextPageCursor":"more"},
        "inventoryPages":{"more":{"userId":4,"UserId":5,"data":[{"Id":22,"IsFavorite":true}]}}})).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        assert(not pcall(a.GetInventoryAsync,a,{}))
        assert(not pcall(a.GetFavoriteAsync,a,22,Enum.AvatarItemType.Asset))
        assert(not game.MarketplaceService:PlayerOwnsAsset(game.Players.LocalPlayer,22))
    "#);
}

#[test]
fn inventory_membership_survives_missing_metadata_and_normalizes_host_rows() {
    let mut initial = snapshot();
    initial["client_api"] = json!({
        "inventoryAccess":true,
        "inventory":{"data":[90,{"assetId":91,"assetTypeId":8,"name":"Mine","isFavorite":true}],
                     "nextPageCursor":"tail"},
        "inventoryPages":{"tail":{"data":[92,90,{"assetId":93,"assetType":"Animation"}]}},
        "items":{"91":{"Name":"Other","AssetType":"Shirt"},"92":{"Id":99,"Name":"Wrong"}},
        "outfits":[87,{"outfitId":88,"name":"Summer","source":"Created","type":"Avatar"}],
        "outfitDetails":{"88":{"Source":"Purchased","Type":"Shoes"}}
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local bag=a:GetInventoryAsync({}):GetCurrentPage()
        assert(#bag==5 and bag[1].Id==90 and bag[3].Id==92 and bag[4].Id==90)
        assert(bag[3].Name==nil and bag[2].Name=="Mine" and bag[2].AssetId==91)
        local hats=a:GetInventory({Enum.AvatarAssetType.Hat}):GetCurrentPage()
        assert(#hats==1 and hats[1].Id==91 and hats[1].AssetTypeId==8)
        assert(a:GetFavoriteAsync(91,Enum.AvatarItemType.Asset))
        local fits=a:GetOutfitsAsync():GetCurrentPage()
        assert(#fits==2 and fits[1].Id==87)
        local created=a:GetOutfits(Enum.OutfitSource.Created,Enum.OutfitType.Avatar):GetCurrentPage()
        assert(#created==1 and created[1].Id==88 and created[1].Name=="Summer")
    "#);
}

#[test]
fn host_inventory_chunks_filter_retry_and_reject_cursor_cycles() {
    let mut initial = snapshot();
    let first: Vec<_> = (1..=51).map(|id| json!({"Id":id,"Name":"Cap","AssetType":"Hat"})).collect();
    initial["client_api"]["inventory"] = json!({"data":first,"nextPageCursor":"more"});
    initial["client_api"]["outfits"] = json!({"data":[],"nextPageCursor":"a"});
    initial["client_api"]["outfitPages"] = json!({
        "a":{"data":[],"nextPageCursor":"b"},"b":{"data":[],"nextPageCursor":"a"}
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        _G.chunked=a:GetInventory({Enum.AvatarAssetType.Hat})
        assert(#_G.chunked:GetCurrentPage()==50 and not _G.chunked.IsFinished)
        assert(not pcall(_G.chunked.AdvanceToNextPageAsync,_G.chunked),"missing continuation")
        assert(_G.chunked:GetCurrentPage()[1].Id==1 and not _G.chunked.IsFinished)
        assert(not pcall(a.GetOutfitsAsync,a),"cycle")
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "inventoryPages":{
            "more":{"data":[{"Id":52,"AssetType":"Shirt"}],"nextPageCursor":"end"},
            "end":{"data":[{"Id":53,"AssetType":"Hat","IsFavorite":true},{"Id":54,"AssetTypeId":24}]}
        }
    }))))).unwrap();
    run(&mut vm,r#"
        _G.chunked:AdvanceToNextPageAsync()
        local rows=_G.chunked:GetCurrentPage()
        assert(_G.chunked.IsFinished and #rows==2 and rows[1].Id==51 and rows[2].Id==53)
        assert(game:GetService("AvatarEditorService"):GetFavoriteAsync(53,Enum.AvatarItemType.Asset))
        local clips=game:GetService("AnimationClipProvider"):GetAnimationsAsync(4):GetCurrentPage()
        assert(#clips==1 and clips[1].Id==54)
    "#);
}

#[test]
fn inventory_pages_resolve_one_matching_row_ahead_and_recheck_access() {
    use std::{cell::Cell, rc::Rc};
    struct Counting(Rc<Cell<usize>>);
    impl headless_luau::rust_host::client_data::Provider for Counting {
        fn lookup(&self, q: headless_luau::rust_host::client_data::Query<'_>) -> Option<Value> {
            if q.topic != "items" { return None; }
            let id = q.key?.parse::<usize>().ok()?;
            self.0.set(self.0.get()+1);
            Some(json!({"Name":"entry","AssetType":if id%2==0 {"Hat"} else {"Shirt"}}))
        }
    }
    let count = Rc::new(Cell::new(0));
    let mut initial = snapshot();
    initial["client_api"]["items"] = json!({});
    initial["client_api"]["inventory"] = json!((1..=205).collect::<Vec<_>>());
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(Counting(count.clone())))).unwrap();
    run(&mut vm,r#"
        _G.bag=game:GetService("AvatarEditorService"):GetInventoryAsync({Enum.AvatarAssetType.Hat})
        local rows=_G.bag:GetCurrentPage()
        assert(#rows==50 and rows[50].Id==100 and not _G.bag.IsFinished)
    "#);
    assert_eq!(count.get(),102);
    vm.patch_client_data(json!({"inventoryAccess":false})).unwrap();
    run(&mut vm,r#"
        assert(not pcall(_G.bag.AdvanceToNextPageAsync,_G.bag))
        assert(not pcall(_G.bag.GetCurrentPage,_G.bag))
    "#);
    assert_eq!(count.get(),102);
    vm.patch_client_data(json!({"inventoryAccess":true})).unwrap();
    run(&mut vm,r#"
        assert(_G.bag:GetCurrentPage()[1].Id==2)
        _G.bag:AdvanceToNextPageAsync()
        assert(_G.bag:GetCurrentPage()[1].Id==102 and not _G.bag.IsFinished)
        _G.bag:AdvanceToNextPageAsync()
        local last=_G.bag:GetCurrentPage()
        assert(#last==2 and last[2].Id==204 and _G.bag.IsFinished)
    "#);
    assert_eq!(count.get(),205);
    let mut outfits = vec![json!({"Source":"Created","Type":"Avatar","Name":"fit"}); 50];
    outfits.push(json!({"Source":"Purchased","Type":"Avatar","Name":"skip"}));
    vm.patch_client_data(json!({"outfits":outfits})).unwrap();
    run(&mut vm,r#"
        local page=game:GetService("AvatarEditorService"):GetOutfitsAsync(Enum.OutfitSource.Created)
        assert(page.IsFinished and #page:GetCurrentPage()==50)
        page:AdvanceToNextPageAsync()
        assert(#page:GetCurrentPage()==50)
    "#);
}

#[test]
fn free_search_pages_filter_before_offset_and_stop_after_one_page() {
    struct UnexpectedLookup;
    impl headless_luau::rust_host::client_data::Provider for UnexpectedLookup {
        fn lookup(&self, q: headless_luau::rust_host::client_data::Query<'_>) -> Option<Value> {
            assert_ne!(q.topic, "productInfo", "read past the requested page");
            None
        }
    }
    let mut initial = snapshot();
    let mut rows = vec![json!({"Id":500,"Name":"Oak"}),json!({"Id":500,"Name":"Fir."})];
    for id in 1..=101 {
        rows.push(json!({"Name":"FirX"}));
        rows.push(json!({"Id":id,"Name":"Fir.","Price":1}));
        rows.push(json!({"Id":id,"AssetName":"Red FIR."}));
    }
    initial["client_api"]["freeDecals"] = json!(rows);
    rows.push(json!(999));
    initial["client_api"]["freeModels"] = json!(rows);
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(UnexpectedLookup))).unwrap();
    run(&mut vm,r#"
        local ins=game:GetService("InsertService")
        for page=0,4 do
            local p=ins:GetFreeModelsAsync("fiR.",page)[1]
            assert(p.CurrentStartIndex==page*20+1 and #p.Results==21)
            for i,row in p.Results do assert(row.Id==page*20+i) end
        end
        local last=ins:GetFreeDecalsAsync("fir.",5)[1].Results
        assert(#last==1 and last[1].Id==101)
        assert(#ins:GetFreeDecalsAsync("fir.",6)[1].Results==0)
        assert(#ins:GetFreeModelsAsync("",1e20)[1].Results==0)
    "#);
}

#[test]
fn free_store_checks_all_price_and_identity_aliases_before_paging() {
    let mut initial=snapshot();
    initial["client_api"]["freeModels"]=json!([
        {"Id":1,"Name":"Paid","priceInRobux":2},
        {"Id":2,"Name":"Deleted","isContentDeleted":true},
        {"Id":3,"Name":"Wrong","assetTypeId":13},
        {"Id":4,"Name":"Mixed","targetId":99},
        {"Id":5,"Name":"Bundle","itemType":"Bundle"},
        {"Id":6,"Name":"Off","priceStatus":"Off Sale"},
        {"Id":7,"Name":"Paid","Price":0,"price":3},
        {"Id":8,"Name":"Wrong","asset":{"id":8,"assetTypeId":10,"name":"Wrong","isForSale":false},
         "creatorStoreProduct":{"purchasePrice":{"quantity":{"significand":0}}}},
        {"id":9,"name":"Pine","creator":{"name":"Studio"},"assetVersionId":45}
    ]);
    let mut vm=Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "freeDecals":{"data":[{"assetId":"10"},{"assetId":11,"assetName":"Leaf","assetTypeId":13,
            "priceInRobux":0,"creatorName":"Artist"},{"id":12,"name":"Missing price","assetTypeId":13}]},
        "productInfo":{"Asset":{"10":{"assetId":10,"name":"Oak","assetTypeId":13,"price":0}}}
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local ins=game:GetService("InsertService")
        local m=ins:GetFreeModelsAsync("",0)[1].Results
        assert(#m==1 and m[1].AssetId==9,tostring(#m))
        assert(m[1].CreatorName=="Studio" and m[1].AssetVersionId==45)
        local d=ins:GetFreeDecals("",0)[1].Results
        assert(#d==2 and d[1].AssetId==10 and d[1].Name=="Oak")
        assert(d[2].AssetId==11 and d[2].Name=="Leaf" and d[2].CreatorName=="Artist")
    "#);
}

#[test]
fn partial_free_store_rows_join_only_matching_available_assets() {
    let mut initial = snapshot();
    initial["client_api"] = json!({
        "freeModels":{"data":[
            {"assetId":1,"creatorName":"Local"},
            {"Id":2,"Name":"Tree New","Price":0},
            {"Id":3,"Price":0},{"Id":4,"AssetTypeId":10},
            {"Id":5,"assetVersionId":8},{"Id":6,"Price":0},
            {"Id":7,"price":1},{"Id":8,"isForSale":false},
            {"Id":9,"Price":0},{"Id":10,"name":null}
        ]},
        "freeDecals":[{"Id":11,"AssetVersionId":44}],
        "items":{
            "1":{"name":"Tree A","assetTypeId":10,"price":0,"creatorName":"Old","assetVersionId":3},
            "2":{"name":"Old","assetTypeId":10,"creator":{"name":"Artist"}},
            "3":{"name":"Tree Paid","assetTypeId":10,"price":4},
            "4":{"name":"Tree Leaf","assetTypeId":13,"price":0},
            "5":{"asset":{"id":5,"name":"Tree B","assetTypeId":10,"assetVersionId":1},
                 "creatorStoreProduct":{"purchasePrice":{"quantity":{"significand":0}}}},
            "6":{"id":99,"name":"Tree Bad","assetTypeId":10},
            "7":{"name":"Tree Paid","assetTypeId":10,"price":0},
            "8":{"name":"Tree Off","assetTypeId":10,"price":0},
            "9":{"name":"Tree Unknown"},
            "10":{"name":"Tree Masked","assetTypeId":10,"price":0},
            "11":{"Name":"Tree Decal","AssetTypeId":13,"Price":0}
        }
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local ins=game:GetService("InsertService")
        local rows=ins:GetFreeModelsAsync("tree",0)[1].Results
        assert(#rows==3,tostring(#rows))
        assert(rows[1].AssetId==1 and rows[1].CreatorName=="Local" and rows[1].AssetVersionId==3)
        assert(rows[2].Name=="Tree New" and rows[2].CreatorName=="Artist")
        assert(rows[3].Name=="Tree B" and rows[3].AssetVersionId==8)
        local decals=ins:GetFreeDecalsAsync("Tree",0)[1].Results
        assert(#decals==1 and decals[1].AssetId==11 and decals[1].AssetVersionId==44)
    "#);
}

#[test]
fn store_references_resolve_local_assets_without_assuming_type_or_price() {
    let mut data = snapshot();
    data["client_api"] = json!({
        "freeModels":[1,2,3,4,5,6,7],"freeDecals":[1,2,3,4,5,6,7],"audioCatalog":[1,7],
        "items":{
            "1":{"id":1,"name":"Tree","assetTypeId":10,"price":0,"private":true},
            "2":{"Id":2,"Name":"Leaf","AssetTypeId":13,"Price":0},
            "3":{"Id":3,"Name":"Paid","AssetTypeId":10,"Price":5},
            "4":{"Id":4,"Name":"Unknown","AssetTypeId":10},
            "5":{"Id":6,"Name":"Wrong","AssetTypeId":10,"Price":0},
            "6":{"Id":6,"Name":"Bundle","ItemType":"Bundle","AssetTypeId":10,"Price":0},
            "7":{"Id":7,"Name":"Rain","AssetTypeId":3,"Duration":6}
        }
    });
    let mut vm = Runtime::new(data, 32).unwrap();
    run(&mut vm, r#"
        local ins=game:GetService("InsertService")
        local models=ins:GetFreeModelsAsync("",0)[1].Results
        assert(#models==1 and models[1].AssetId==1 and models[1].private==nil)
        local decals=ins:GetFreeDecalsAsync("",0)[1].Results
        assert(#decals==1 and decals[1].Name=="Leaf")
        local a=game:GetService("AssetService")
        local rows=a:SearchAudioAsync(Instance.new("AudioSearchParams")):GetCurrentPage()
        assert(#rows==1 and rows[1].Title=="Rain" and rows[1].Duration==6)
    "#);
    vm.patch_client_data(json!({"productInfo":{"Asset":{
        "7":{"assetId":7,"name":"Storm","assetTypeId":3,"durationSeconds":9}
    }}})).unwrap();
    run(&mut vm, r#"
        local rows=game.AssetService:GetAudioMetadataAsync({7,1})
        assert(rows[1].Title=="Storm" and rows[1].Duration==9 and not rows[2].Title)
        assert(#game.InsertService:GetFreeModelsAsync("",0)[1].Results==0)
    "#);
    vm.patch_client_data(json!({"audioMetadata":{}})).unwrap();
    run(&mut vm, "assert(not game.AssetService:GetAudioMetadataAsync({7})[1].Title)");
}

#[test]
fn free_store_lists_validate_prices_types_and_resolve_asset_ids() {
    let mut initial=snapshot();
    initial["client_api"]["freeModels"]=json!([
        {"Id":1,"Name":"Tree Paid","PriceInRobux":8},
        {"Id":2,"Name":"Tree Decal","AssetTypeId":13},
        {"Id":3,"Name":"Tree Legacy","Extra":true},
        {"asset":{"id":4,"name":"Tree Store","assetTypeId":10},
         "creatorStoreProduct":{"purchasePrice":{"quantity":{"significand":0}}}},
        5,5,6,7,8,9,10,11
    ]);
    let mut vm=Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "freeDecals":[5,{"AssetId":6},6,{"Name":"Tree Paid","Price":2}],
        "productInfo":{"Asset":{
            "5":{"Name":"Tree Model","AssetTypeId":10,"PriceInRobux":0,"Creator":{"Name":"Artist"},"Owned":true},
            "6":{"Name":"Tree Decal","AssetTypeId":13,"PriceInRobux":0},
            "7":{"Name":"Tree Paid","AssetTypeId":10,"PriceInRobux":3},
            "8":{"Name":"Tree Unknown","AssetTypeId":10},
            "9":{"Name":"Tree Mismatch","AssetTypeId":10,"AssetId":4,"PriceInRobux":0},
            "10":{"Name":"Tree Offsale","AssetTypeId":10,"PriceInRobux":0,"IsForSale":false},
            "11":{"Name":"Tree Tickets","AssetTypeId":10,"PriceInTickets":0}
        }}
    }))))).unwrap();
    run(&mut vm,r#"
        local ins=game:GetService("InsertService")
        local rows=ins:GetFreeModelsAsync("tree",0)[1].Results
        assert(#rows==3,tostring(#rows))
        assert(rows[1].Id==3 and rows[1].Extra==nil and rows[2].AssetId==4)
        assert(rows[3].AssetId==5 and rows[3].CreatorName=="Artist" and rows[3].Owned==nil)
        local decals=ins:GetFreeDecalsAsync("tree",0)[1].Results
        assert(#decals==1 and decals[1].AssetId==6)
    "#);
    vm.patch_client_data(json!({"productInfo":{},"freeDecals":[]})).unwrap();
    run(&mut vm,r#"
        local ins=game.InsertService
        assert(#ins:GetFreeModelsAsync("tree",0)[1].Results==2)
        assert(#ins:GetFreeDecalsAsync("tree",0)[1].Results==0)
    "#);
}

#[test]
fn insert_archive_pages_keep_source_scope_and_retry_missing_tails() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "baseSets":{"data":[{"AssetSetId":1}],"nextPageCursor":"next"},
        "baseSetPages":{"next":{"data":[{"CategoryId":2}]}},
        "userSets":{"4":{"UserId":4,"data":[{"CategoryId":3}],"nextPageCursor":"next"},
                    "5":{"data":[],"nextPageCursor":"next"}},
        "userSetPages":{"4":{"next":{"userId":4,"data":[{"AssetSetId":4}]}},
                        "5":{"next":{"UserId":5,"userId":4,"data":[{"CategoryId":5}]}}},
        "userCategories":{"6":{"data":[],"nextPageCursor":"next"}},
        "userCategoryPages":{"6":{"next":{"data":[{"CategoryId":6}]}}},
        "assetCollections":{"3":{"CategoryId":3,"data":[7],"nextPageCursor":"next"},
                            "4":{"data":[7],"nextPageCursor":"next"},
                            "5":{"data":[],"nextPageCursor":"a"},
                            "6":{"data":[],"nextPageCursor":"next"}},
        "assetCollectionPages":{"3":{"next":{"categoryId":3,"data":[{"AssetId":8,"Name":"Oak"},7]}},
                                "4":{"next":{"CategoryId":3,"data":[7]}},
                                "5":{"a":{"data":[],"nextPageCursor":"b"},"b":{"data":[],"nextPageCursor":"a"}}},
        "productInfo":{"Asset":{"7":{"AssetId":7,"Name":"Pine"}}}
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local s=game:GetService("InsertService")
        assert(s:GetBaseCategories()[2].CategoryId=="2")
        assert(s:GetUserCategories(4)[2].AssetSetId=="4")
        assert(s:GetUserCategories(6)[1].CategoryId=="6")
        assert(not pcall(s.GetUserSets,s,5))
        local rows=s:GetCollection(3)
        assert(#rows==3 and rows[1].Name=="Pine" and rows[2].Name=="Oak" and rows[3].AssetId==7)
        for id=4,6 do assert(not pcall(s.GetCollection,s,id),tostring(id)) end
    "#);
    vm.patch_client_data(json!({
        "assetCollectionPages":{"6":{"next":{"data":[7]}}},
        "baseCategories":{"data":[],"nextPageCursor":"next"},
        "baseCategoryPages":{"next":{"data":[{"CategoryId":17}],"nextPageCursor":""}}
    })).unwrap();
    run_to_completion(&mut vm,r#"
        assert(game.InsertService:GetCollection(6)[1].Name=="Pine")
        local categories=game.InsertService:GetBaseCategories()
        assert(#categories==1 and categories[1].CategoryId=="17")
        assert(game.InsertService:GetBaseSets()[2].CategoryId=="2")
    "#);
}

#[test]
fn insert_service_reads_archived_sets_without_granting_asset_access() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "baseSets":[{"AssetSetId":11,"Name":"Starter","Private":1}],
        "userSets":{"4":[{"categoryId":"12","name":"Mine","imageAssetId":33,"setType":2}]},
        "assetCollections":{"12":[7,8,{"AssetId":9,"Name":"Bridge","CreatorName":"Art","Private":true}]},
        "productInfo":{"Asset":{"7":{"AssetId":7,"AssetTypeId":10,"Name":"Tree","Creator":{"Name":"Dev"}},
                                "8":{"AssetId":88,"Name":"Wrong"}}},
        "modelAssets":{"7":false}
    }))))).unwrap();
    run_to_completion(&mut vm,r#"
        local s=game:GetService("InsertService")
        local base=s:GetBaseSets()[1]
        assert(base.AssetSetId=="11" and base.CategoryId=="11" and not base.Private)
        base.Name="changed"
        assert(s:GetBaseCategories()[1].Name=="Starter")
        local user=s:GetUserSets(User.fromId(4))[1]
        assert(user.Name=="Mine" and user.AssetSetId=="12" and user.SetType=="2" and user.ImageAssetId=="33")
        assert(s:GetUserCategories(4)[1].CategoryId=="12" and #s:GetUserSets(5)==0)
        local items=s:GetCollection(12)
        assert(#items==2 and items[1].AssetId==7 and items[1].CreatorName=="Dev")
        assert(items[2].Name=="Bridge" and items[2].Private==nil)
        assert(select('#',s:ApproveAssetId(7))==0 and select('#',s:ApproveAssetVersionId(3))==0)
        assert(not pcall(s.LoadAsset,s,7))
        local obj=Instance.new("Model")
        assert(select('#',s:Insert(obj))==0 and obj.Parent==workspace)
        obj:Destroy()
        assert(not pcall(s.Insert,s,{}))
    "#);
    vm.patch_client_data(json!({"userCategories":{"4":[]},"baseCategories":[],
        "assetCollections":{"12":[]},"userSets":{"4":[{"AssetSetId":1,"CategoryId":2}]}})).unwrap();
    run_to_completion(&mut vm,r#"
        local s=game.InsertService
        assert(#s:GetUserCategories(4)==0 and #s:GetBaseCategories()==0 and #s:GetCollection(12)==0)
        assert(not pcall(s.GetUserSets,s,4))
    "#);
}

#[test]
fn store_chunks_sort_audio_globally_and_stop_after_one_free_page() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let models: Vec<_>=(1..=20).map(|id| json!({"Id":id,"AssetTypeId":10,"Name":"Tree","Price":0})).collect();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "audioCatalog":{"data":[7],"nextPageCursor":"next"},
        "audioCatalogPages":{"next":{"data":[7,8]}},
        "audioMetadata":{"7":{"Title":"Rain","Duration":6},"8":{"Title":"Wind","Duration":2}},
        "freeModels":{"data":models,"nextPageCursor":"next"},
        "freeModelsPages":{"next":{"data":[
            {"Id":20,"Name":"Tree","Price":0,"AssetTypeId":10},
            {"Id":21,"Name":"Tree","Price":1,"AssetTypeId":10},
            {"Id":22,"Name":"Tree","Price":0,"AssetTypeId":10}],
            "nextPageCursor":"missing"}},
        "freeDecals":{"data":[{"Name":"Tree"}],"nextPageCursor":"next"},
        "freeDecalsPages":{"next":{"data":[{"Id":23,"Name":"Tree","Price":0,"AssetTypeId":13}]}}
    }))))).unwrap();
    run(&mut vm,r#"
        local p=Instance.new("AudioSearchParams")
        p.SortType=Enum.AudioSortType.ShortestToLongest
        p.MaxPageSize=1
        local audio=game:GetService("AssetService"):SearchAudioAsync(p)
        assert(audio:GetCurrentPage()[1].Title=="Wind" and not audio.IsFinished)
        audio:AdvanceToNextPageAsync()
        assert(audio:GetCurrentPage()[1].Title=="Rain" and audio.IsFinished)
        local ins=game:GetService("InsertService")
        local rows=ins:GetFreeModelsAsync("tree",0)[1].Results
        assert(#rows==21 and rows[21].AssetId==22)
        assert(not pcall(ins.GetFreeModelsAsync,ins,"tree",1),"missing page")
        local decals=ins:GetFreeDecals("tree",0)[1].Results
        assert(#decals==1 and decals[1].AssetId==23)
    "#);
}

#[test]
fn creator_store_host_rows_obey_type_price_and_metadata_identity() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let audio = json!({"asset":{"id":7,"assetTypeId":3,"title":"Rain","durationSeconds":5}});
    let store = |id,ty,price| json!({"asset":{"id":id,"assetTypeId":ty,"name":"Tree"},
        "creatorStoreProduct":{"purchasePrice":{"quantity":{"significand":price}}}});
    let data = json!({
        "audioCatalog":[audio],"audioMetadata":{"7":audio,"8":audio},
        "freeModels":[store(1,10,0),store(2,10,5),store(3,13,0)],
        "freeDecals":[store(4,13,0),store(5,13,1)]
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AssetService")
        local rows=a:GetAudioMetadataAsync({7,8,7})
        assert(rows[1].Title=="Rain" and rows[2].Title==nil and rows[3].Duration==5)
        local p=Instance.new("AudioSearchParams")
        p.SearchKeyword="rain"
        assert(a:SearchAudioAsync(p):GetCurrentPage()[1].Id==7)
        assert(a:SearchAudio(p):GetCurrentPage()[1].Id==7)
        local ins=game:GetService("InsertService")
        local models=ins:GetFreeModelsAsync("tree",0)[1].Results
        assert(#models==1 and models[1].AssetId==1)
        assert(#ins:GetFreeDecalsAsync("tree",0)[1].Results==1)
        assert(#ins:GetFreeDecalsAsync("lake",0)[1].Results==0)
        assert(ins:GetFreeModels("tree",0)[1].Results[1].AssetId==1)
        assert(ins:GetFreeDecals("tree",0)[1].Results[1].AssetId==4)
    "#);
}

#[test]
fn bundle_membership_pages_and_search_check_all_identity_fields() {
    let mut initial=snapshot();
    initial["client_api"]=json!({
        "items":{"7":{"Id":7,"assetId":8,"Name":"Wrong"}},
        "bundles":{
            "3":{"Id":3,"itemType":2,"Name":"Set","Items":[7]},
            "4":{"Id":4,"bundleId":5,"Name":"Bad"}
        },
        "avatarCatalog":[7,{"Id":4,"ItemType":"Bundle"},
            {"Id":8,"id":9,"Name":"Conflict"},{"id":3,"itemType":2}],
        "recommendedAssets":{"Hat":{"0":[7,{"Id":9,"TargetId":8,"Name":"Bad"}]}},
        "bundlesByAsset":{"7":{"data":[3],"nextPageCursor":"more"}},
        "bundlesByAssetPages":{"7":{"more":{"data":[3,{"Id":6,"Name":"Second"}]}}}
    });
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local results=a:SearchCatalog():GetCurrentPage()
        assert(#results==1 and results[1].Name=="Set")
        assert(#a:GetRecommendedAssets(Enum.AvatarAssetType.Hat)==0)
        local svc=game:GetService("AssetService")
        assert(not pcall(svc.GetBundleDetailsAsync,svc,4))
        assert(svc:GetBundleDetailsAsync(3).Items[1].Name==nil)
        local p=a:GetBundlesByAssetIdAsync(7)
        local rows=p:GetCurrentPage()
        assert(p.IsFinished and #rows==2 and rows[1].Name=="Set" and rows[2].Id==6)
        assert(rows[1].BundledItems[1].Name==nil)
    "#);
}

#[test]
fn partial_bundle_members_and_recommendations_respect_inline_masks() {
    let data = json!({
        "items":{
            "1":{"Id":1,"Name":"Original","AssetType":"DynamicHead","SupportsHeadShapes":true},
            "2":{"Id":2,"Name":"Hat","Creator":{"creatorTargetId":31,"creatorType":"Group","name":"Team"},
                 "Product":{"productId":42,"priceInRobux":0,"isForSale":false}},
            "3":{"Id":3,"Name":"Masked","price":null,"creatorName":null,
                 "product":{"priceInRobux":4},"creator":{"name":"Hidden"}}
        },
        "bundles":{"9":{"Id":9,"Items":[
            {"Id":1,"Name":"Custom"},{"Id":1,"assetTypeId":8},
            {"Id":1,"name":null,"supportsHeadShapes":false},
            {"Id":1,"assetType":null},{"Id":1,"Type":"UserOutfit"}
        ],"Price":null,"product":{"priceInRobux":10,"productId":43},
        "creator":{"creatorType":"User","creatorTargetId":7}}},
        "bundlesByAsset":{"1":[9]},
        "recommendedAssets":{"Hat":{"0":[2,3]}}
    });
    for provider in [false, true] {
        let mut initial = snapshot();
        initial["client_api"] = if provider { json!({}) } else { data.clone() };
        let mut vm = Runtime::new(initial, 32).unwrap();
        if provider {
            vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
        }
        run(&mut vm, r#"
            local a=game:GetService("AvatarEditorService")
            local b=a:GetBundlesByAssetIdAsync(1):GetCurrentPage()[1]
            local m=b.BundledItems
            assert(m[1].Name=="Custom" and m[1].AssetType=="DynamicHead" and m[1].SupportsHeadShapes)
            assert(m[2].Name=="Original" and m[2].AssetType=="Hat" and m[2].SupportsHeadShapes==nil)
            assert(m[3].Name==nil and m[3].AssetType=="DynamicHead" and m[3].SupportsHeadShapes==false)
            assert(m[4].Name=="Original" and m[4].AssetType==nil)
            assert(m[5].Name==nil and m[5].AssetType==nil)
            assert(b.Price==nil and b.ProductId==43 and b.CreatorType=="User" and b.CreatorTargetId==7)
            local r=a:GetRecommendedAssets(Enum.AvatarAssetType.Hat)
            assert(r[1].Creator.CreatorId==31 and r[1].Creator.CreatorType=="Group" and r[1].Creator.Name=="Team")
            assert(r[1].Item.Price==0 and r[1].Product.IsFree and r[1].Product.Id==42 and r[1].Product.IsForSale==false)
            assert(r[2].Item.Price==nil and r[2].Product.IsFree==nil and r[2].Creator.Name==nil)
            local p=game:GetService("MarketplaceService"):GetProductInfo(2)
            assert(p.Creator.CreatorTargetId==31 and p.ProductId==42 and p.PriceInRobux==0 and p.IsForSale==false)
        "#);
    }
}

#[test]
fn bundle_details_and_pages_resolve_public_host_members_by_kind() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.patch_client_data(json!({"items":null})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "items":{"9":{"Id":9,"Name":"Head","AssetType":"DynamicHead","SupportsHeadShapes":true,"Private":true}},
        "productInfo":{"Asset":{"8":{"Name":"Hat","AssetTypeId":8,"AssetId":8}},
            "Bundle":{"6":{"Name":"Fallback","PriceInRobux":25}}},
        "bundles":{"4":{"id":4,"name":"Look","bundleType":1,"private":"hidden",
            "items":[8,{"Id":9},{"id":9,"type":"UserOutfit","name":"Style","private":1}],
            "creator":{"name":"Maker","id":23},"product":{"priceInRobux":12}},
            "5":{"Id":15,"Name":"Wrong"}},
        "bundlesByAsset":{"8":[4,6,{"Id":7,"Name":"Inline","BundledItems":[8]}]}
    }))))).unwrap();
    run(&mut vm,r#"
        local asset=game:GetService("AssetService")
        local b=asset:GetBundleDetailsAsync(4)
        assert(b.Id==4 and b.BundleType=="BodyParts" and b.Name=="Look" and b.Private==nil)
        assert(#b.Items==3 and b.Items[1].Name=="Hat" and b.Items[1].AssetType=="Hat")
        assert(b.Items[2].Type=="Asset" and b.Items[2].SupportsHeadShapes and b.Items[2].Private==nil)
        assert(b.Items[3].Type=="UserOutfit" and b.Items[3].Name=="Style" and b.Items[3].Private==nil)
        assert(not pcall(asset.GetBundleDetailsAsync,asset,5))
        b.Items[1].Name="changed"
        local rows=game:GetService("AvatarEditorService"):GetBundlesByAssetIdAsync(8):GetCurrentPage()
        assert(#rows==3 and rows[1].ItemType=="Bundle" and rows[1].BundledItems[1].Name=="Hat")
        assert(rows[1].CreatorName=="Maker" and rows[1].Price==12 and rows[1].Private==nil)
        assert(rows[2].Name=="Fallback" and rows[2].Price==25 and rows[2].BundledItems==nil)
        assert(rows[3].BundledItems[1].Id==8)
    "#);
    vm.patch_client_data(json!({"items":{},"bundles":{"4":{"Id":4,"BundledItems":[8,9]}}})).unwrap();
    run(&mut vm,r#"
        local b=game:GetService("AssetService"):GetBundleDetailsAsync(4)
        assert(b.Items[1].Id==8 and b.Items[1].Name==nil and b.Items[2].Name==nil)
    "#);
}

#[test]
fn catalog_provider_resolves_items_pages_and_recommendations() {
    let mut world = snapshot();
    world["client_api"].as_object_mut().unwrap().remove("items");
    let mut vm = Runtime::new(world, 32).unwrap();
    let data = json!({
        "items":{
            "2":{"id":2,"itemType":"Asset","assetType":8,"name":"Cap","Owned":true,"isEditable":true},
            "4":{"Id":5},"6":{"Id":6,"ItemType":"Bundle"}
        },
        "bundles":{"3":{"Id":3,"Name":"Set"}},
        "bundlesByAsset":{"2":[3,999,{"id":7}]},
        "recommendedBundles":{"3":[{"id":7}]},
        "recommendedAssets":{"Hat":{"0":[{"id":9}],"2":[{"id":8}]}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local a=game:GetService("AvatarEditorService")
        local kind=Enum.AvatarItemType.Asset
        local item=a:GetItemDetailsAsync(2,kind)
        assert(item.Name=="Cap" and item.AssetType=="Hat" and item.Owned==nil and item.IsEditable==nil)
        assert(not pcall(a.GetItemDetailsAsync,a,4,kind))
        assert(not pcall(a.GetItemDetailsAsync,a,6,kind))
        local rows=a:GetBatchItemDetailsAsync({2,999,2},kind)
        assert(#rows==2 and rows[1].Id==2 and rows[2].Id==2 and rows[1]~=rows[2])
        assert(game:GetService("AssetService"):GetBundleDetailsAsync(3).Name=="Set")
        local page=a:GetBundlesByAssetIdAsync(2,10):GetCurrentPage()
        assert(#page==2 and page[1].Name=="Set" and page[2].Id==7)
        assert(a:GetRecommendedBundlesAsync(3)[1].Id==7)
        assert(a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2)[1].Id==8)
        assert(a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,99)[1].Id==9)
    "#);
    vm.patch_client_data(json!({"items":{},"bundles":{},"recommendedAssets":{}})).unwrap();
    run(&mut vm, r#"
        local a=game:GetService("AvatarEditorService")
        assert(#a:GetBatchItemDetailsAsync({2},Enum.AvatarItemType.Asset)==0)
        assert(#a:GetBundlesByAssetIdAsync(2,10):GetCurrentPage()==1)
        assert(#a:GetRecommendedAssetsAsync(Enum.AvatarAssetType.Hat,2)==0)
    "#);
}

#[test]
fn outfit_views_share_host_data_and_legacy_catalog_methods() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "outfitDetails":{"7":{"Id":7,"Name":"Sky","IsEditable":true,
            "Scale":{"Width":0.75},"BodyColors":{"HeadColor":"ff0000"},
            "Assets":[{"Id":123,"AssetType":{"Id":11,"Name":"Shirt"}},
                {"Id":90,"AssetType":"Hat"}]},
            "8":{"Id":9,"Assets":[]}},
        "outfitAvatar":{"10":{"assets":[],"name":"Keyed"}},
        "recommendedAssets":{"Hat":{"0":[2]}},
        "recommendedBundles":{"4":[{"id":5}]},
        "inventory":[{"AssetType":"Hat","Id":2,"IsFavorite":true}],
        "outfits":[{"Id":7,"Source":"Created","Type":"Avatar"}]
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local p=game.Players
        local o=a:GetOutfitDetailsAsync(7)
        assert(o.Id==7 and o.Name=="Sky" and o.IsEditable==false)
        assert(o.BodyColors.HeadColor==Color3.new(1,0,0))
        o.Assets[1].Id=99
        assert(a:GetOutfitDetails(7).Assets[1].Id==123)
        local d=p:GetHumanoidDescriptionFromOutfitId(7)
        assert(d.Shirt==123 and d.HatAccessory=="90" and d.WidthScale==.75 and d.HeadColor==Color3.new(1,0,0))
        assert(p:GetHumanoidDescriptionFromOutfitIdAsync(7).Shirt==123)
        assert(a:GetOutfitDetailsAsync(10).Id==10)
        assert(not pcall(a.GetOutfitDetails,a,8))
        assert(not pcall(p.GetHumanoidDescriptionFromOutfitIdAsync,p,8))
        local ty=Enum.AvatarItemType.Asset
        assert(a:GetItemDetails(2,ty).Name=="Jacket")
        assert(#a:GetBatchItemDetails({2,2},ty)==2)
        assert(a:GetRecommendedAssets(Enum.AvatarAssetType.Hat)[1].Id==2)
        assert(a:GetRecommendedBundles(4)[1].Id==5)
        assert(a:GetInventory({}):GetCurrentPage()[1].Id==2)
        assert(a:GetFavorite(2,ty))
        assert(a:GetOutfits():GetCurrentPage()[1].Id==7)
    "#);
    vm.patch_client_data(json!({
        "outfitDetails":{"7":{"Name":"Snapshot"}},
        "outfitAvatar":{"7":{"assets":[],"bodyColors":{"headColor":{"$color3":[0,1,0]}}}}
    })).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService"):GetOutfitDetails(7)
        assert(a.Name=="Snapshot" and #a.Assets==0 and a.BodyColors.HeadColor==Color3.new(0,1,0))
        assert(game.Players:GetHumanoidDescriptionFromOutfitIdAsync(7).HeadColor==a.BodyColors.HeadColor)
    "#);
}

#[test]
fn avatar_provider_drives_descriptions_rigs_and_outfit_details() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({
        "appearance":{"4":{"userId":4,"playerAvatarType":"R6",
            "bodyColors":{"headColorId":21,"torsoColorId":21},
            "bodyColor3s":{"torsoColor3":"00ff00"},"assets":[],
            "emotes":[{"name":"Hello","assetId":12,"slot":5},{"name":"Wave","assetId":10,"slot":2},
                {"name":"Hidden","assetId":9,"slot":2},{"name":"Hello","assetId":13,"slot":7}]},
            "5":{"userId":3,"assets":[]}},
        "outfitAvatar":{"7":{"outfitModel":{"id":7,"scale":{"width":0.8},
            "assets":[{"id":222,"assetType":{"id":11,"name":"Shirt"}}]}},
            "9":{"outfitModel":{"id":7,"assets":[]}}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local p=game.Players
        local a=p:GetCharacterAppearanceInfoAsync(4)
        assert(a.playerAvatarType=="R6" and a.bodyColors.headColorId==21)
        local d=p:GetHumanoidDescriptionFromUserIdAsync(4)
        assert(d.HeadColor==BrickColor.new(21).Color and d.TorsoColor==Color3.new(0,1,0))
        local e=d:GetEmotes()
        assert(e.Hello[1]==12 and e.Hello[2]==13 and e.Wave[1]==10 and not e.Hidden)
        local slots=d:GetEquippedEmotes()
        assert(#slots==3 and slots[1].Name=="Wave" and slots[2].Slot==5)
        local rig=p:CreateHumanoidModelFromUserIdAsync(4)
        assert(rig.Humanoid.RigType==Enum.HumanoidRigType.R6)
        assert(rig.Humanoid:GetAppliedDescription():GetEmotes().Wave[1]==10)
        assert(p:CreateHumanoidModelFromUserId(4).Humanoid.RigType==Enum.HumanoidRigType.R6)
        local outfit=p:GetHumanoidDescriptionFromOutfitIdAsync(7)
        local details=game:GetService("AvatarEditorService"):GetOutfitDetailsAsync(7)
        assert(outfit.Shirt==222 and math.abs(outfit.WidthScale-.8)<.001)
        assert(details.Assets[1].Id==222 and details.IsEditable==false)
        assert(not pcall(p.GetCharacterAppearanceInfoAsync,p,5))
        assert(not pcall(p.GetHumanoidDescriptionFromOutfitIdAsync,p,9))
    "#);
    vm.patch_client_data(json!({"appearance":{"4":{"playerAvatarType":"R15","assets":[]}}})).unwrap();
    run(&mut vm,r#"
        local p=game.Players
        assert(p:GetCharacterAppearanceInfoAsync(4).playerAvatarType=="R15")
        assert(next(p:GetHumanoidDescriptionFromUserId(4):GetEmotes())==nil)
    "#);
}

#[test]
fn relationships_resolve_local_group_references_on_each_page() {
    let mut initial = snapshot();
    initial["client_api"]["groupInfo"] = json!({
        "21":{"id":21,"name":"Studio","roles":[{"name":"Secret","rank":1,"isPublic":false}]},
        "22":{"Id":22,"id":23,"Name":"Incorrect"}
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "enemies":{"8":[21,{"Id":21,"Name":"Inline"},22,99]},
        "allies":{"8":{"0":{"groupId":8,"relationshipType":"Allies","nextRowIndex":1,
            "relatedGroups":[{"id":21}]},
            "1":{"groupId":8,"relationshipType":"Allies","relatedGroups":[23]}}},
        "groupInfo":{"23":{"name":"Last","owner":{"userId":7,"username":"Maker"},"private":1}}
    }))))).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        local enemies=g:GetEnemiesAsync(8):GetCurrentPage()
        assert(#enemies==4 and enemies[1].Id==21 and enemies[1].Name=="Studio")
        assert(#enemies[1].Roles==0 and enemies[2].Name=="Inline")
        assert(enemies[3].Id==22 and enemies[3].Name==nil and enemies[4].Id==99)
        assert(not pcall(g.GetGroupInfoAsync,g,22))
        local p=g:GetAlliesAsync(8)
        assert(not p.IsFinished and p:GetCurrentPage()[1].Name=="Studio")
        p:AdvanceToNextPageAsync()
        local last=p:GetCurrentPage()[1]
        assert(p.IsFinished and last.Name=="Last" and last.Owner.Id==7 and last.private==nil)
    "#);
}

#[test]
fn relationship_pages_keep_source_and_retry_missing_host_rows() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let mut data = json!({
        "allies":{"8":{"0":{"groupId":8,"relationshipType":"Allies","nextRowIndex":7,
            "relatedGroups":[{"id":21,"name":"Studio","owner":{"userId":4,"username":"Test","extra":1},
            "roles":[{"rank":5,"name":"Artist"},{"rank":8,"name":"Hidden","isPublic":false}]}]}}},
        "enemies":{"8":[{"Id":9,"Name":"Other","Owner":null,"internal":true}]}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
    run(&mut vm, r#"
        local g=game:GetService("GroupService")
        sides=g:GetAlliesAsync(8)
        local t=sides:GetCurrentPage()[1]
        assert(not sides.IsFinished and t.Id==21 and t.Owner.Id==4 and t.Owner.extra==nil)
        assert(#t.Roles==1 and t.Roles[1].Rank==5)
        t.Owner.Id=99
        t.Roles[1].Name="Changed"
        assert(not pcall(sides.AdvanceToNextPageAsync,sides))
        local original=sides:GetCurrentPage()[1]
        assert(original.Owner.Id==4 and original.Roles[1].Name=="Artist")
        local e=g:GetEnemiesAsync(8)
        assert(e.IsFinished and e:GetCurrentPage()[1].Name=="Other")
        assert(e:GetCurrentPage()[1].internal==nil)
    "#);
    vm.patch_client_data(json!({"allies":{"8":[{"Id":100,"Name":"New"}]}})).unwrap();
    data["allies"]["8"]["7"] = json!({"groupId":8,"relationshipType":"Allies",
        "relatedGroups":[{"id":22,"name":"Last","owner":null}]});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        sides:AdvanceToNextPageAsync()
        assert(sides.IsFinished and sides:GetCurrentPage()[1].Id==22)
        local newer=game:GetService("GroupService"):GetAlliesAsync(8)
        assert(newer.IsFinished and newer:GetCurrentPage()[1].Id==100)
    "#);
}

#[test]
fn server_friend_queries_read_each_host_page_once_per_call() {
    use std::{cell::Cell, rc::Rc};
    struct Pages(Rc<Cell<usize>>);
    impl headless_luau::rust_host::client_data::Provider for Pages {
        fn lookup(&self, q: headless_luau::rust_host::client_data::Query<'_>) -> Option<Value> {
            let page = match (q.topic, q.key, q.subkey) {
                ("friendPages", Some("4"), _) => json!({"data":[4,10],"nextPageCursor":"tail"}),
                ("friendPageChunks", Some("4"), Some("tail")) => json!({"data":[8,8]}),
                _ => return None,
            };
            self.0.set(self.0.get()+1);
            Some(page)
        }
    }
    let mut initial = snapshot();
    for uid in 8..=12 {
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "id":format!("p{uid}"),"class_name":"Player","name":format!("P{uid}"),
            "parent":"players","properties":{"UserId":uid}
        }));
    }
    let calls = Rc::new(Cell::new(0));
    let mut vm = Runtime::new(initial,32).unwrap();
    vm.set_client_data_provider(Some(Box::new(Pages(calls.clone())))).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local list=p:GetFriendsInServerAsync()
        assert(#list==2 and list[1]==game.Players.P8 and list[2]==game.Players.P10)
    "#);
    assert_eq!(calls.get(),2);
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local rows=p:GetFriendsOnlineAsync(1)
        assert(#rows==1 and rows[1].VisitorId==8)
        assert(#p:GetFriendsInUniverseAsync()==2)
    "#);
    assert_eq!(calls.get(),6);
    vm.patch_client_data(json!({"friendPages":{"4":[]}})).unwrap();
    run(&mut vm,"assert(#game.Players.LocalPlayer:GetFriendsInServerAsync()==0)");
    assert_eq!(calls.get(),6);
}

#[test]
fn desktop_friend_pages_validate_continuity_and_project_only_public_fields() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","name":"Other","class_name":"Player","parent":"players","properties":{"UserId":8}
    }));
    let mut vm = Runtime::new(initial, 32).unwrap();
    let first = json!({"offset":0,"next":1,"total":2,"friends":[{"user_id":7,"name":"Sky","display_name":"Cloud","presence":{"kind":2}}]});
    let tail = json!({"offset":1,"next":null,"total":2,"friends":[{"user_id":8,"name":"Other"}]});
    vm.patch_client_data(json!({"friendPages":{"4":first},"friendPageChunks":{"4":{"1":tail}}})).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p.LocalPlayer:IsFriendsWithAsync(8))
        local rows=p:GetFriendsAsync(4):GetCurrentPage()
        assert(#rows==2 and rows[1].DisplayName=="Cloud" and rows[1].presence==nil)
        assert(rows[2].Id==8 and rows[2].Username=="Other")
        lost=0
        game:GetService("StarterGui"):GetCore("PlayerUnfriendedEvent").Event:Connect(function() lost+=1 end)
    "#);
    for bad in [
        json!({"offset":0,"total":2,"friends":[7]}),
        json!({"offset":1,"total":3,"friends":[7,9]}),
        json!({"offset":1,"total":2,"friends":[7],"user_id":9}),
        json!({"offset":1,"total":2,"friends":[{"user_id":7,"name":"Sky"}]}),
        json!({"offset":1,"total":2,"friends":[{"user_id":9,"Id":8}]}),
        json!({"offset":1,"total":2,"friends":[]}),
    ] {
        vm.patch_client_data(json!({"friendPageChunks":{"4":{"1":bad}}})).unwrap();
        run(&mut vm, r#"assert(not pcall(game.Players.GetFriendsAsync,game.Players,4))"#);
        vm.patch_client_data(json!({"friendPageChunks":{"4":{"1":tail}}})).unwrap();
    }
    run(&mut vm, "task.wait(); assert(lost==0)");
}

#[test]
fn friend_checks_and_pages_follow_the_same_user_scoped_chunks() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let first: Vec<_>=(10..60).map(|id| json!({"Id":id,"Username":format!("user{id}")})).collect();
    let mut data=json!({
        "friendPages":{"4":{"data":first,"nextPageCursor":"more"},
            "8":{"data":[],"nextPageCursor":"more"}},
        "friendPageChunks":{"8":{"more":{"data":[{"Id":90,"Username":"Other"}]}}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        assert(p:IsFriendsWithAsync(10))
        assert(not pcall(p.IsFriendsWith,p,90))
        assert(not pcall(game.Players.GetFriendsAsync,game.Players,4))
        assert(game.Players:GetFriendsAsync(8):GetCurrentPage()[1].Id==90)
    "#);
    data["friendPageChunks"]["4"]=json!({"more":{"userId":4,"data":[
        {"id":10,"name":"Duplicate"},{"id":77,"name":"Sky","displayName":"Cloud","private":1},
        {"Id":78,"id":79,"Username":"Conflicting"},4
    ]}});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        assert(p:IsFriendsWithAsync(77) and p:IsBestFriendsWith(User.fromId(77)))
        assert(not p:IsBestFriendsWith(4) and not p:IsFriendsWith(78) and not p:IsFriendsWith(90))
        local pages=game.Players:GetFriendsAsync(User.fromId(4))
        assert(not pages.IsFinished and #pages:GetCurrentPage()==50)
        pages:AdvanceToNextPageAsync()
        local rows=pages:GetCurrentPage()
        assert(pages.IsFinished and #rows==1 and rows[1].Id==77)
        assert(rows[1].Username=="Sky" and rows[1].DisplayName=="Cloud" and rows[1].private==nil)
    "#);
}

#[test]
fn session_groups_are_local_fallbacks_not_other_players_roles() {
    let mut initial = snapshot();
    initial["groups"] = json!({"21":{"rank":255,"role":"Owner"}});
    for (name, uid) in [("Artist", 8), ("Guest", 9)] {
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "id":name,"name":name,"class_name":"Player","parent":"players","properties":{"UserId":uid}
        }));
    }
    initial["client_api"]["groupRoles"] = json!({
        "8":{"data":[{"group":{"id":21},"role":{"id":3,"rank":5,"name":"Artist"}}]},
        "9":{"data":[]}
    });
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p.LocalPlayer:GetRoleInGroupAsync(21)=="Owner")
        assert(p.Artist:GetRankInGroupAsync(21)==5 and p.Artist:GetRoleInGroup(21)=="Artist")
        assert(not p.Guest:IsInGroupAsync(21) and not p.Guest:IsInGroup(21))
        assert(p.Guest:GetRankInGroup(21)==0 and p.Guest:GetRoleInGroupAsync(21)=="Guest")
    "#);
    vm.patch_client_data(json!({"groupRoles":{"4":{"data":[]}}})).unwrap();
    run(&mut vm, r#"
        local p=game.Players.LocalPlayer
        assert(not p:IsInGroup(21) and p:GetRankInGroupAsync(21)==0 and p:GetRoleInGroup(21)=="Guest")
    "#);
}

#[test]
fn group_membership_rejects_conflicting_identity_fields_inside_a_valid_page() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    for invalid in [
        json!({"userId":4,"UserId":9,"group":{"id":21}}),
        json!({"userId":9,"group":{"id":21}}),
        json!({"groupId":22,"group":{"id":21}}),
        json!({"group":{"id":21,"Id":22}}),
    ] {
        vm.patch_client_data(json!({
            "groupRoles":{"4":{"userId":4,"data":[],"nextPageCursor":"more"}},
            "groupRolePages":{"4":{"more":{"userId":4,"data":[invalid]}}}
        })).unwrap();
        run(&mut vm,r#"
            local p=game.Players.LocalPlayer
            local g=game:GetService("GroupService")
            assert(not pcall(p.IsInGroupAsync,p,21))
            assert(not pcall(p.GetRankInGroupAsync,p,21))
            assert(not pcall(g.GetGroupsAsync,g,4))
            assert(not pcall(g.GetRolesInGroupAsync,g,4,21))
        "#);
    }
}

#[test]
fn group_role_visibility_is_consistent_across_summaries_and_pages() {
    let mut initial = snapshot();
    initial["client_api"]["groupRoles"]=json!({"4":{"data":[
        {"group":{"id":21,"name":"Studio"},"roles":[
            {"id":1,"rank":100,"name":"Private","IsPublic":false},
            {"id":2,"rank":1,"name":"Default","IsBaseRole":true},
            {"id":3,"rank":99,"name":"Hidden","isPublic":false}
        ],"role":{"id":3,"rank":99,"name":"Hidden"}}
    ],"nextPageCursor":"tail"}});
    initial["client_api"]["groupRolePages"]=json!({"4":{"tail":{"data":[
        {"group":{"id":21},"roles":[{"id":4,"rank":5,"name":"Artist","extra":true},
                                    {"id":4,"rank":6,"name":"Duplicate"}],
         "role":{"id":5,"rank":7,"name":"Builder"}}
    ]}}});
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local g=game:GetService("GroupService")
        assert(p:IsInGroupAsync(21))
        assert(p:GetRoleInGroup(21)=="Artist" and p:GetRankInGroupAsync(21)==5)
        local list=g:GetGroupsAsync(4)
        assert(#list==1 and list[1].Role=="Artist" and list[1].Rank==5)
        local result=g:GetRolesInGroupAsync(4,21)
        assert(result.IsMember and #result.Roles==2)
        assert(result.Roles[1].Name=="Artist" and result.Roles[1].extra==nil)
        assert(result.Roles[2].Name=="Builder")
        result.Roles[1].Name="Edited"
        assert(g:GetRolesInGroupAsync(4,21).Roles[1].Name=="Artist")
    "#);
}

#[test]
fn late_public_roles_fill_group_summaries_without_replacing_earlier_roles() {
    let mut initial = snapshot();
    initial["client_api"]["groupRoles"]=json!({"4":{"data":[
        {"group":{"id":21,"name":"Studio"},"isPrimary":true,
         "roles":[{"id":1,"rank":99,"name":"Hidden","isPublic":false}]},
        {"group":{"id":22,"name":"Club"},"role":{"id":4,"rank":1,"name":"First"}}
    ],"nextPageCursor":"tail"}});
    initial["client_api"]["groupRolePages"]=json!({"4":{"tail":{"data":[
        {"group":{"id":21},"roles":[{"id":2,"rank":1,"name":"Base","isBaseRole":true},
                                     {"id":3,"rank":5,"name":"Artist"}]},
        {"group":{"id":22},"role":{"id":5,"rank":7,"name":"Second"}}
    ]}}});
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local g=game:GetService("GroupService")
        assert(p:IsInGroupAsync(21) and p:GetRankInGroupAsync(21)==5 and p:GetRoleInGroup(21)=="Artist")
        assert(p:GetRoleInGroupAsync(21)=="Artist" and p:GetRankInGroup(21)==5)
        assert(p:GetRoleInGroupAsync(99)=="Guest" and p:GetRankInGroupAsync(99)==0)
        local list=g:GetGroupsAsync(4)
        assert(#list==2 and list[1].Name=="Studio" and list[1].IsPrimary)
        assert(list[1].Rank==5 and list[1].Role=="Artist")
        assert(list[2].Role=="First" and p:GetRankInGroup(22)==1)
        local r=g:GetRolesInGroupAsync(4,21)
        assert(r.IsMember and #r.Roles==1 and r.Roles[1].Name=="Artist")
        assert(#g:GetRolesInGroupAsync(4,22).Roles==2)
    "#);
}

#[test]
fn continuation_overrides_are_scoped_to_their_owner() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "groupRoles":{"4":{"data":[],"nextPageCursor":"tail"}},
        "groupRolePages":{"4":{"tail":{"userId":4,"data":[
            {"group":{"id":21},"role":{"id":3,"rank":5,"name":"Artist"}}
        ]}}},
        "friendPages":{"4":{"data":[],"nextPageCursor":"tail"}},
        "friendPageChunks":{"4":{"tail":{"userId":4,"data":[{"Id":77,"Username":"Sky"}]}}}
    }))))).unwrap();
    vm.patch_client_data(json!({
        "groupRolePages":{"5":{"tail":{"data":[]}}},
        "friendPageChunks":{"5":{"tail":{"data":[]}}}
    })).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        local p=game.Players.LocalPlayer
        assert(p:GetRoleInGroupAsync(21)=="Artist")
        assert(g:GetGroupsAsync(4)[1].Id==21)
        assert(g:GetRolesInGroupAsync(4,21).Roles[1].Rank==5)
        assert(p:IsFriendsWithAsync(77))
        assert(game.Players:GetFriendsAsync(4):GetCurrentPage()[1].Username=="Sky")
    "#);
    vm.patch_client_data(json!({
        "groupRolePages":{"4":{"different":{"data":[]}}},
        "friendPageChunks":{"4":{"tail":null}}
    })).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        assert(not pcall(p.GetRoleInGroupAsync,p,21))
        assert(not pcall(p.IsFriendsWithAsync,p,77))
    "#);
    vm.patch_client_data(json!({"groupRolePages":{"4":null}})).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        assert(not pcall(g.GetGroupsAsync,g,4))
    "#);
}

#[test]
fn paged_group_membership_is_user_scoped_and_retries_incomplete_lists() {
    let mut vm=Runtime::new(snapshot(),32).unwrap();
    let mut data=json!({
        "groupRoles":{
            "4":{"data":[{"group":{"id":1,"name":"First"}}],"nextPageCursor":"next"},
            "5":{"data":[],"nextPageCursor":"next"}
        },
        "groupRolePages":{"5":{"next":{"data":[{"group":{"id":99}}]}}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data.clone())))).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        local p=game.Players.LocalPlayer
        assert(p:IsInGroupAsync(1))
        assert(not pcall(g.GetGroupsAsync,g,4),"partial group list")
        assert(not pcall(p.IsInGroupAsync,p,22),"unknown membership")
        assert(g:GetGroupsAsync(5)[1].Id==99)
    "#);
    data["groupRolePages"]["4"]=json!({
        "next":{"userId":4,"data":[{"group":{"id":22,"name":"Studio"},
            "roles":[{"id":2,"rank":9,"name":"Private","isPublic":false},
                     {"id":3,"rank":6,"name":"Artist"}]}],"nextPageCursor":"last"},
        "last":{"data":[{"group":{"id":22},"roles":[{"id":3,"rank":6,"name":"Artist"},
                    {"id":4,"rank":8,"name":"Builder"}]}]}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        local p=game.Players.LocalPlayer
        local groups=g:GetGroupsAsync(4)
        assert(#groups==2 and groups[2].Id==22 and groups[2].Role=="Artist")
        assert(p:IsInGroupAsync(22) and p:GetRankInGroup(22)==6 and p:GetRoleInGroup(22)=="Artist")
        assert(not p:IsInGroupAsync(99))
        local r=g:GetRolesInGroupAsync(4,22)
        assert(r.IsMember and #r.Roles==2 and r.Roles[2].Name=="Builder")
    "#);
    vm.patch_client_data(json!({"groupRolePages":{"4":{"next":{"userId":5,"data":[]}}}})).unwrap();
    run(&mut vm,r#"
        local g=game:GetService("GroupService")
        assert(not pcall(g.GetRolesInGroupAsync,g,4,22))
    "#);
}

#[test]
fn group_and_badge_records_agree_across_service_and_player_methods() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({
        "groupInfo":{"8":{"id":8,"name":"Studio","owner":null,"roles":[
            {"name":"Artist","rank":5},{"name":"Hidden","rank":9,"isPublic":false}
        ],"internal":1},"9":{"id":88,"name":"Wrong"}},
        "groupRoles":{"4":{"data":[
            {"group":{"id":8,"name":"Studio","emblemId":71,"emblemUrl":"rbxassetid://71"},
             "isPrimary":true,"roles":[{"id":1,"isPublic":false,"rank":9,"name":"Hidden"},
             {"id":2,"rank":5,"name":"Artist"}]},
            {"group":{"id":8,"name":"Duplicate"}},
            {"group":{"id":9},"isMember":false}
        ]}},
        "badges":{"4":{"42":123456789,"43":false}},
        "badgeInfo":{"42":{"id":42,"name":"Arrival","description":"Welcome","enabled":false,"iconImageId":71}}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local g=game:GetService("GroupService")
        local p=game.Players.LocalPlayer
        local groups=g:GetGroupsAsync(4)
        assert(#groups==1 and groups[1].Id==8 and groups[1].Name=="Studio")
        assert(groups[1].IsPrimary and not groups[1].IsInClan and groups[1].EmblemId==71)
        assert(groups[1].Rank==5 and groups[1].Role=="Artist")
        assert(p:IsInGroupAsync(8) and p:GetRankInGroup(8)==5 and p:GetRoleInGroup(8)=="Artist")
        assert(g:GetRolesInGroupAsync(4,8).Roles[1].Id==2)
        local info=g:GetGroupInfoAsync(8)
        assert(info.Owner==nil and info.internal==nil and #info.Roles==1)
        assert(not pcall(g.GetGroupInfoAsync,g,9))
        local b=game:GetService("BadgeService")
        assert(b:UserHasBadgeAsync(4,42) and not b:UserHasBadgeAsync(4,43))
        assert(b:CheckUserBadgesAsync(4,{42,43})[1]==42)
        local badge=b:GetBadgeInfoAsync(42)
        assert(not badge.IsEnabled and badge.Name=="Arrival" and badge.IconImageId==71)
    "#);
    vm.patch_client_data(json!({"groupRoles":{"4":{"data":[]}},"badges":{"4":{"42":false}}})).unwrap();
    run(&mut vm,r#"
        assert(#game:GetService("GroupService"):GetGroupsAsync(4)==0)
        assert(not game.Players.LocalPlayer:IsInGroupAsync(8))
        assert(not game:GetService("BadgeService"):UserHasBadgeAsync(4,42))
    "#);
}

#[test]
fn client_metadata_and_wrap_content_preserve_supplied_values() {
    let mut world = snapshot();
    world["nodes"].as_array_mut().unwrap().push(json!({
        "id":"wrap","class_name":"WrapLayer","name":"Layer","parent":"ws",
        "properties":{"ScaleOnlyDeformationMap":{"$content":{"source_type":1,"uri_hex":"726278617373657469643a2f2f37"}}}
    }));
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm, r#"
        local layer=Instance.new("WrapLayer")
        local base=game:GetService("ContentProvider").BaseUrl
        assert(base.."asset/?id=7"=="https://www.roblox.com/asset/?id=7")
        assert(Instance.new("Player").AgeChecked==Enum.AgeCheckStatus.Unchecked)
        assert(layer.RotateScaleDeformationMap==Content.none and layer.ScaleOnlyDeformationMap==Content.none)
        assert(workspace.Layer.ScaleOnlyDeformationMap.Uri=="rbxassetid://7")
        assert(workspace.Layer.RotateScaleDeformationMap==Content.none)
        assert(workspace.InsertPoint==Vector3.zero)
        assert(workspace.ReplicationFrequency==Enum.ReplicationMode.Automatic)
        assert(workspace.ReplicationThroughput==Enum.ReplicationMode.Automatic)
        assert(game.Players.LocalPlayer.FrustumStreaming==Enum.FrustumStreamingMode.Default)
        assert(math.abs(game:GetService("Selection").SelectionThickness-.02)<1e-6)
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"clientSettings":{
        "Version":42,"SelectionThickness":0.125,"BaseUrl":"https://www.roblox.com/custom/"
    }}))))).unwrap();
    run(&mut vm,r#"
        assert(game:GetService("CoreGui").Version==42)
        assert(game:GetService("ContentProvider").BaseUrl=="https://www.roblox.com/custom/")
        assert(game:GetService("Selection").SelectionThickness==.125)
    "#);
    vm.patch_client_data(json!({"clientSettings":{
        "Version":43,"SelectionThickness":-1,"BaseUrl":"https://example.invalid/"
    }})).unwrap();
    run(&mut vm,r#"
        assert(game:GetService("CoreGui").Version==43)
        assert(math.abs(game:GetService("Selection").SelectionThickness-.02)<1e-6)
        assert(not pcall(function() return game:GetService("ContentProvider").BaseUrl end))
    "#);
}

#[test]
fn fullscreen_changes_reach_event_only_listeners_and_follow_host_state() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    run(&mut vm,r#"
        gs=UserSettings().GameSettings
        assert(not gs:InFullScreen())
        flips={}
        gs.FullscreenChanged:Connect(function(...)
            local args=table.pack(...)
            assert(args.n==1 and type(args[1])=="boolean")
            table.insert(flips,args[1])
        end)
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"clientSettings":{"Fullscreen":true}}))))).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs:InFullScreen() and #flips==1 and flips[1]==true)
        general=0
        gs.Changed:Connect(function(k) if k=="Fullscreen" then general+=1 end end)
    "#);
    for state in [true, false, false] {
        vm.patch_client_data(json!({"clientSettings":{"Fullscreen":state}})).unwrap();
    }
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(not gs:InFullScreen() and #flips==2 and flips[2]==false and general==1)
    "#);
    vm.patch_client_data(json!({"clientSettings":null})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs:InFullScreen() and #flips==3 and flips[3]==true and general==2)
    "#);
    vm.set_client_data_provider(None).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(not gs:InFullScreen() and #flips==4 and flips[4]==false and general==3)
        local original=getthreadidentity()
        setthreadidentity(2)
        assert(not pcall(function() gs.Fullscreen=true end))
        setthreadidentity(original)
        gs.Fullscreen=true
        gs.Fullscreen=true
        task.wait()
        assert(gs:InFullScreen() and #flips==5 and flips[5]==true and general==4)
    "#);
}

#[test]
fn master_volume_follows_host_until_overridden() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    run(&mut vm,r#"
        gs=UserSettings().GameSettings
        assert(gs.MasterVolume==1)
        changes=0
        gs:GetPropertyChangedSignal("MasterVolume"):Connect(function() changes+=1 end)
    "#);
    for volume in [0.25, 0.25, 2.0, 0.5] {
        vm.patch_client_data(json!({"clientSettings":{"MasterVolume":volume}})).unwrap();
    }
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs.MasterVolume==.5 and changes==3,tostring(gs.MasterVolume)..":"..changes)
        gs.MasterVolume=.5
    "#);
    vm.patch_client_data(json!({"clientSettings":{"MasterVolume":0}})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs.MasterVolume==.5 and changes==3)
    "#);
}

#[test]
fn camera_and_graphics_preferences_follow_effective_host_changes() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    run(&mut vm,r#"
        gs=UserSettings():GetService("UserGameSettings")
        assert(gs.SavedQualityLevel==Enum.SavedQualitySetting.Automatic)
        assert(gs:GetCameraYInvertValue()==1)
        qualityChanges=0
        gs:GetPropertyChangedSignal("SavedQualityLevel"):Connect(function() qualityChanges+=1 end)
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"clientSettings":{
        "SavedQualityLevel":7,"CameraYInverted":true,"MouseSensitivity":2.5,"GamepadCameraSensitivity":1.75
    }}))))).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs.SavedQualityLevel==Enum.SavedQualitySetting.QualityLevel7,tostring(gs.SavedQualityLevel))
        assert(gs:GetCameraYInvertValue()==-1 and gs.MouseSensitivity==2.5)
        assert(gs.GamepadCameraSensitivity==1.75 and qualityChanges==1,tostring(gs.GamepadCameraSensitivity)..":"..qualityChanges)
        gs.MouseSensitivity=1.25
    "#);
    vm.patch_client_data(json!({"clientSettings":{
        "SavedQualityLevel":7,"CameraYInverted":false,"MouseSensitivity":3,"GamepadCameraSensitivity":-1
    }})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs.MouseSensitivity==1.25 and gs.GamepadCameraSensitivity==1,"overrides")
        assert(gs:GetCameraYInvertValue()==1 and qualityChanges==1)
    "#);
    vm.patch_client_data(json!({"clientSettings":{"SavedQualityLevel":11}})).unwrap();
    run_to_completion(&mut vm,r#"
        task.wait()
        assert(gs.SavedQualityLevel==Enum.SavedQualitySetting.Automatic and qualityChanges==2,qualityChanges)
        assert(gs:GetCameraYInvertValue()==-1)
        gs.SavedQualityLevel=Enum.SavedQualitySetting.QualityLevel3
        assert(gs.SavedQualityLevel==Enum.SavedQualitySetting.QualityLevel3)
    "#);
}

#[test]
fn workspace_settings_follow_typed_host_updates_but_not_over_received_properties() {
    let mut world = snapshot();
    world["nodes"][1]["properties"] = json!({"StreamingTargetRadius":512});
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm,r#"
        assert(workspace.StreamingEnabled == false)
        assert(workspace.StreamingMinRadius == 64 and workspace.StreamingTargetRadius == 512)
        assert(workspace.ClientAnimatorThrottling == Enum.ClientAnimatorThrottlingMode.Default)
        assert(workspace.Retargeting == Enum.AnimatorRetargetingMode.Default)
        assert(workspace.LuauTypeCheckMode == Enum.LuauTypeCheckMode.Default)
        assert(game.Players.Archivable and game.Players.BanningEnabled and not game.Players.UseStrafingAnimations)
    "#);
    let data = json!({
        "workspaceSettings":{
            "StreamingEnabled":true,"StreamingMinRadius":128,"StreamingTargetRadius":2048,
            "StreamingIntegrityMode":"MinimumRadiusPause","StreamingAdaptiveRadius":true,
            "ClientAnimatorThrottling":"Enabled","Retargeting":1,"LuauTypeCheckMode":"Strict",
            "ReplicationFrequency":"Medium","ReplicationThroughput":"Low","InsertPoint":[2,3,-4],
            "Gravity":0
        },
        "frustumStreaming":{"4":"Automatic"}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        assert(workspace.StreamingEnabled and workspace.StreamingAdaptiveRadius)
        assert(workspace.StreamingMinRadius == 128 and workspace.StreamingTargetRadius == 512)
        assert(workspace.StreamingIntegrityMode == Enum.StreamingIntegrityMode.MinimumRadiusPause)
        assert(workspace.ClientAnimatorThrottling == Enum.ClientAnimatorThrottlingMode.Enabled)
        assert(workspace.Retargeting == Enum.AnimatorRetargetingMode.Disabled)
        assert(workspace.LuauTypeCheckMode == Enum.LuauTypeCheckMode.Strict)
        assert(workspace.ReplicationFrequency == Enum.ReplicationMode.Medium)
        assert(workspace.ReplicationThroughput == Enum.ReplicationMode.Low)
        assert(workspace.InsertPoint == Vector3.new(2,3,-4) and workspace.Gravity>0)
        assert(game.Players.LocalPlayer.FrustumStreaming == Enum.FrustumStreamingMode.Automatic)
    "#);
    vm.patch_client_data(json!({"workspaceSettings":{
        "StreamingEnabled":false,"StreamingMinRadius":-1,"Retargeting":"invalid"
    }})).unwrap();
    run(&mut vm,r#"
        assert(not workspace.StreamingEnabled and workspace.StreamingMinRadius == 64)
        assert(workspace.Retargeting == Enum.AnimatorRetargetingMode.Default)
    "#);
}

#[test]
fn thumbnail_variants_and_readiness_follow_host_updates() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({"userThumbnails":{
        "4/HeadShot/Size48x48":{"Content":"rbxassetid://37","IsReady":true},
        "4/AvatarBust/Size180x180":{"Content":"rbxassetid://38","IsReady":false},
        "4/AvatarThumbnail/Size420x420":{"IsReady":true}
    }});
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local p,t,s=game.Players,Enum.ThumbnailType,Enum.ThumbnailSize
        local uri,ready=p:GetUserThumbnailAsync(4,t.HeadShot,s.Size48x48)
        assert(ready and uri=="rbxassetid://37")
        uri,ready=p:GetUserThumbnailAsync(4,t.AvatarBust,s.Size180x180)
        assert(not ready and uri=="rbxassetid://38")
        uri,ready=p:GetUserThumbnailAsync(4,t.AvatarThumbnail,s.Size420x420)
        assert(not ready and uri=="rbxthumb://type=Avatar&id=4&w=420&h=420")
        for _,size in s:GetEnumItems() do
            local w=size.Name:match("Size(%d+)x")
            uri,ready=p:GetUserThumbnailAsync(7,t.HeadShot,size)
            assert(not ready and uri=="rbxthumb://type=AvatarHeadShot&id=7&w="..w.."&h="..w)
        end
        uri,ready=p:GetUserThumbnailAsync(User.fromId(4),t.HeadShot,s.Size48x48)
        assert(not ready and uri=="")
        assert(not pcall(p.GetUserThumbnailAsync,p,4,s.Size48x48,t.HeadShot))
        assert(not pcall(p.GetUserThumbnailAsync,p,4,t.HeadShot))
    "#);
    vm.patch_client_data(json!({"userThumbnails":{
        "4/AvatarBust/Size180x180":{"Content":"rbxassetid://39","IsReady":true}
    }})).unwrap();
    run(&mut vm,r#"
        local uri,ready=game.Players:GetUserThumbnailAsync(4,Enum.ThumbnailType.AvatarBust,Enum.ThumbnailSize.Size180x180)
        assert(ready and uri=="rbxassetid://39")
    "#);
}

#[test]
fn friend_pages_validate_inline_profiles_and_preserve_first_position() {
    let mut initial = snapshot();
    initial["client_api"]["friendPages"] = json!({"4":[
        7, {"id":8,"username":"Blue","display_name":"Sky","Private":true},
        {"Id":7,"Username":"Gold","name":"Gold"},
        {"Id":9,"Username":"Wrong","username":"Other"},
        {"Id":10,"Username":"Red","DisplayName":"A","displayName":"B"},
        {"Id":11,"name":"a".repeat(65)},
        {"Id":12,"name":"Green","displayName":"a".repeat(257)}
    ]});
    initial["client_api"]["userInfo"] = json!({"9":{"Username":"Resolved"}});
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local page=game.Players:GetFriendsAsync(4):GetCurrentPage()
        assert(#page==3,tostring(#page))
        assert(page[1].Id==7 and page[1].Username=="Gold")
        assert(page[2].Id==8 and page[2].Username=="Blue")
        assert(page[2].DisplayName=="Sky" and page[2].Private==nil)
        assert(page[3].Id==9 and page[3].Username=="Resolved")
    "#);
}

#[test]
fn friend_ids_resolve_public_profiles_without_crossing_players() {
    let mut initial = snapshot();
    initial["friends"] = json!([77, 88, 77, 99, 4, -1, 101]);
    initial["client_api"]["userInfo"] = json!({"88":{"Username":"Blue","DisplayName":"Sky"}});
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "userInfo":{"77":{"Username":"Gold","Extra":true},"99":{"Id":23,"Username":"Wrong"}},
        "friendPages":{"8":[{"Id":88},{"Id":77,"Username":"Direct"}]}
    }))))).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        local rows=p:GetFriendsAsync(4):GetCurrentPage()
        assert(#rows==2,tostring(#rows))
        assert(rows[1].Id==77 and rows[1].Username=="Gold" and rows[1].DisplayName=="Gold")
        assert(rows[1].Extra==nil and rows[2].Id==88 and rows[2].DisplayName=="Sky")
        assert(#p:GetFriendsAsync(99):GetCurrentPage()==0)
        local other=p:GetFriendsAsync(8):GetCurrentPage()
        assert(#other==2 and other[1].Username=="Blue" and other[2].Username=="Direct")
    "#);
    vm.patch_client_data(json!({"friendPages":{"4":[]}})).unwrap();
    run(&mut vm, r#"
        assert(#game.Players:GetFriendsAsync(4):GetCurrentPage()==0)
        assert(not game.Players.LocalPlayer:IsFriendsWith(77))
    "#);
    vm.patch_client_data(json!({"friendPages":{"4":[77,101,77]}})).unwrap();
    run(&mut vm, r#"
        assert(game.Players.LocalPlayer:IsFriendsWithAsync(101))
        local rows=game.Players:GetFriendsAsync(4):GetCurrentPage()
        assert(#rows==1 and rows[1].Username=="Gold")
    "#);
}

#[test]
fn local_friend_ids_do_not_leak_into_other_players() {
    let mut world = snapshot();
    world["friends"] = json!([99]);
    world["nodes"].as_array_mut().unwrap().push(json!({
        "id":"other","name":"Guest","class_name":"Player","parent":"players","properties":{"UserId":8}
    }));
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm, r#"
        assert(game.Players.LocalPlayer:IsFriendsWith(99))
        assert(not game.Players.Guest:IsFriendsWith(99))
    "#);
    vm.patch_client_data(json!({"friendPages":{"8":[{"Id":77,"Username":"Sky"}]}})).unwrap();
    run(&mut vm, r#"
        assert(game.Players.Guest:IsFriendsWithAsync(77))
        assert(not game.Players.LocalPlayer:IsFriendsWithAsync(77))
        assert(game.Players.LocalPlayer:IsFriendsWith(99))
    "#);
}

#[test]
fn host_pages_keep_independent_cursors_and_filter_experience_records() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let friends: Vec<_> = (1..=101).map(|i|json!({
        "Id":100+i,"Username":format!("User{i}"),"DisplayName":format!("Friend{i}"),"Extra":true
    })).collect();
    let data = json!({
        "friendPages":{"4":friends},
        "friendsOnline":{"4":[{"VisitorId":101,"IsOnline":true},{"VisitorId":102,"IsOnline":true}]},
        "gamePlaces":{"12":[{"PlaceId":20,"Name":"Lobby"},{"PlaceId":21,"Name":"Other","UniverseId":99}]},
        "developerProducts":{"12":[{"ProductId":42,"Name":"Paint","PriceInRobux":3,"Extra":true},
            {"ProductId":43,"Name":"Other","UniverseId":99}]}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm,r#"
        local players=game:GetService("Players")
        assert(players.LocalPlayer:IsFriendsWith(101))
        assert(players.LocalPlayer:IsFriendsWithAsync(201))
        assert(not players.LocalPlayer:IsFriendsWith(202))
        assert(#players.LocalPlayer:GetFriendsOnline(1)==1)
        assert(players.LocalPlayer:GetFriendsOnline()[2].VisitorId==102)
        local a,b=players:GetFriendsAsync(4),players:GetFriendsAsync(4)
        assert(a:IsA("FriendPages") and not a.IsFinished)
        local first=a:GetCurrentPage()
        assert(#first==50 and first[1].DisplayName=="Friend1" and first[1].Extra==nil)
        first[1].Id=0
        assert(a:GetCurrentPage()[1].Id==101)
        a:AdvanceToNextPageAsync()
        assert(not a.IsFinished and a:GetCurrentPage()[1].Id==151)
        assert(b:GetCurrentPage()[1].Id==101)
        a:AdvanceToNextPageAsync()
        assert(a.IsFinished and #a:GetCurrentPage()==1 and a:GetCurrentPage()[1].Id==201)
        assert(#players:GetFriendsAsync(8):GetCurrentPage()==0)
        local places=game:GetService("AssetService"):GetGamePlacesAsync()
        assert(places:IsA("StandardPages") and places.IsFinished)
        assert(#places:GetCurrentPage()==1 and places:GetCurrentPage()[1].PlaceId==20)
        local products=game:GetService("MarketplaceService"):GetDeveloperProductsAsync():GetCurrentPage()
        assert(#products==1 and products[1].ProductId==42 and products[1].PriceInRobux==3)
        assert(products[1].Extra==nil)
    "#);
    vm.patch_client_data(json!({"friendPages":{"4":[]},"gamePlaces":{"12":[{"PlaceId":25,"Name":"Next"}]}})).unwrap();
    run(&mut vm,r#"
        assert(game.Players:GetFriendsAsync(4).IsFinished)
        assert(not game.Players.LocalPlayer:IsFriendsWith(101))
        assert(#game.Players:GetFriendsAsync(4):GetCurrentPage()==0)
        assert(game.AssetService:GetGamePlacesAsync():GetCurrentPage()[1].Name=="Next")
    "#);
}

#[test]
fn bulk_profiles_and_id_only_friend_pages_respect_host_masks() {
    let mut initial = snapshot();
    for (id,uid) in [("Blue",7),("Red",8),("Green",9),("TwinA",10),("TwinB",10)] {
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "class_name":"Player","id":id,"name":id,"parent":"players",
            "properties":{"UserId":uid,"DisplayName":format!("{id} Sky"),"HasVerifiedBadge":true}
        }));
    }
    initial["client_api"]["friendPages"]=json!({"4":[8,9,7,10,7]});
    initial["client_api"]["userInfo"]=json!({"8":null,"9":{"Id":99,"Username":"Wrong"}});
    let mut vm=Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local rows=game:GetService("UserService"):GetUserInfosByUserIdsAsync({8,9,7,10,7})
        assert(#rows==1,tostring(#rows))
        assert(rows[1].Id==7 and rows[1].DisplayName=="Blue Sky" and rows[1].HasVerifiedBadge)
        oldFriends=game.Players:GetFriendsAsync(4)
        local page=oldFriends:GetCurrentPage()
        assert(#page==1 and page[1].Id==7 and page[1].DisplayName=="Blue Sky")
        assert(page[1].HasVerifiedBadge==nil)
    "#);
    vm.patch_client_data(json!({"userInfo":{"7":{"Username":"NewBlue"}}})).unwrap();
    run(&mut vm,r#"
        local page=game.Players:GetFriendsAsync(4):GetCurrentPage()
        assert(#page==3 and page[1].Id==8 and page[2].Id==9 and page[3].Username=="NewBlue")
        assert(oldFriends:GetCurrentPage()[1].Username=="Blue")
    "#);
}

#[test]
fn offline_player_directory_uses_current_roster_and_profile_precedence() {
    let mut initial = snapshot();
    initial["nodes"].as_array_mut().unwrap().extend([
        json!({"class_name":"Player","id":"visitor","name":"Visitor","parent":"players",
            "properties":{"UserId":42,"DisplayName":"Nickname"}}),
        json!({"class_name":"Player","id":"outside","name":"Outside","parent":"ws",
            "properties":{"UserId":43}}),
        json!({"class_name":"Player","id":"a","name":"Rival","parent":"players","properties":{"UserId":44}}),
        json!({"class_name":"Player","id":"b","name":"RIVAL","parent":"players","properties":{"UserId":45}}),
    ]);
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p:GetNameFromUserIdAsync(4)=="Tester")
        assert(p:GetUserIdFromNameAsync("vIsItOr")==42)
        assert(p:GetNameFromUserIdAsync(42)=="Visitor")
        for _,name in {"Nickname","Outside","rival"} do
            assert(not pcall(p.GetUserIdFromNameAsync,p,name),name)
        end
        assert(not pcall(p.GetNameFromUserIdAsync,p,43))
    "#);
    vm.patch_client_data(json!({"userInfo":{"42":{"Username":"Current"},"4":null}})).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p:GetNameFromUserIdAsync(42)=="Current")
        assert(p:GetUserIdFromNameAsync("current")==42)
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Visitor"))
        assert(not pcall(p.GetNameFromUserIdAsync,p,4))
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Tester"))
    "#);
    vm.patch_client_data(json!({"userInfo":null})).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p:GetUserIdFromNameAsync("Visitor")==42)
        p.Visitor:Destroy()
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Visitor"))
        assert(not pcall(p.GetNameFromUserIdAsync,p,42))
    "#);
}

#[test]
fn offline_player_directory_rejects_ambiguous_ids_in_both_directions() {
    let mut initial = snapshot();
    // A profile outside Luau's safe integer range must not shadow Blue.
    initial["client_api"]["userInfo"] = json!({"9007199254740992":{"Username":"Blue"}});
    for (id, uid) in [("Blue", 7_i64), ("Red", 7), ("Large", 1 << 53)] {
        initial["nodes"].as_array_mut().unwrap().push(json!({
            "class_name":"Player","id":id,"name":id,"parent":"players",
            "properties":{"UserId":uid}
        }));
    }
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(not pcall(p.GetNameFromUserIdAsync,p,7))
        for _,name in {"Blue","Red","Large"} do
            assert(not pcall(p.GetUserIdFromNameAsync,p,name),name)
        end
        local service=game:GetService("UserService")
        assert(#service:GetUserInfosByUserIdsAsync({7,2^53})==0)
        p.Red:Destroy()
        assert(p:GetUserIdFromNameAsync("blue")==7)
        assert(p:GetNameFromUserIdAsync(7)=="Blue")
        local users=service:GetUserInfosByUserIdsAsync({7,2^53})
        assert(#users==1 and users[1].Username=="Blue")
    "#);
}

#[test]
fn profile_only_snapshots_resolve_unique_usernames_and_follow_patches() {
    let mut initial = snapshot();
    initial["client_api"]["userInfo"] = json!({
        "7":{"Id":7,"Username":"Sky","DisplayName":"Cloud"},
        "8":{"Id":9,"Username":"Wrong"},
        "10":{"Username":"Twin"},"11":{"Username":"TWIN"},
        "012":{"Username":"BadKey"},"13":{"Username":"Masked"}
    });
    initial["client_api"]["userIds"] = json!({"masked":null});
    let mut vm = Runtime::new(initial, 32).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(p:GetUserIdFromNameAsync(" sKy ")==7)
        assert(p:GetNameFromUserIdAsync(7)=="Sky")
        for _,name in {"Cloud","Wrong","Twin","BadKey","Masked"} do
            assert(not pcall(p.GetUserIdFromNameAsync,p,name),name)
        end
    "#);
    vm.patch_client_data(json!({"userInfo":{"7":{"Username":"NewName"},"11":{"Username":"Twin"}}})).unwrap();
    run(&mut vm, r#"
        local p=game.Players
        assert(not pcall(p.GetUserIdFromNameAsync,p,"Sky"))
        assert(p:GetUserIdFromNameAsync("newname")==7)
        assert(p:GetUserIdFromNameAsync("twin")==11)
    "#);
    vm.patch_client_data(json!({"userInfo":null})).unwrap();
    run(&mut vm, r#"assert(not pcall(game.Players.GetUserIdFromNameAsync,game.Players,"newname"))"#);
}

#[test]
fn public_user_records_resolve_offline_and_refresh_without_rejoining() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let data = json!({
        "userInfo":{
            "4":{"Username":"Tester","DisplayName":"Local"},
            "7":{"Id":7,"Username":"Sky","DisplayName":"Cloud","HasVerifiedBadge":true,"Extra":17},
            "8":{"Id":9,"Username":"Wrong"},
            "9":{"Username":false}
        },
        "userIds":{"sky":7}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data)))).unwrap();
    run(&mut vm, r#"
        local us = game:GetService("UserService")
        local players = game:GetService("Players")
        assert(players.LocalPlayer.DisplayName == "Local")
        assert(players:GetUserIdFromNameAsync("sKy") == 7)
        assert(players:GetNameFromUserIdAsync(7) == "Sky")
        local rows = us:GetUserInfosByUserIdsAsync({7,4,7,8,9})
        assert(#rows == 2 and rows[1].Id == 7 and rows[2].Id == 4)
        assert(rows[1].HasVerifiedBadge and rows[1].DisplayName == "Cloud")
        assert(rows[1].Extra == nil and rows[2].DisplayName == "Local")
        rows[1].DisplayName = "changed"
        assert(us:GetUserInfosByUserIdsAsync({7})[1].DisplayName == "Cloud")
    "#);
    vm.patch_client_data(json!({"userInfo":{"4":{"Username":"Tester","DisplayName":"New"},"7":null}})).unwrap();
    run(&mut vm, r#"
        assert(game.Players.LocalPlayer.DisplayName == "New")
        assert(#game.UserService:GetUserInfosByUserIdsAsync({7}) == 0)
        assert(not pcall(function() game.Players:GetNameFromUserIdAsync(7) end))
    "#);
    vm.set_client_data_provider(None).unwrap();
    vm.patch_client_data(json!({"userInfo":null})).unwrap();
    run(&mut vm, r#"
        assert(game.Players.LocalPlayer.DisplayName == "Tester")
        assert(not pcall(function() game.Players:GetUserIdFromNameAsync("Sky") end))
    "#);
}

#[test]
fn upcoming_events_resolve_scoped_references_and_refresh_details() {
    let mut initial = snapshot();
    initial["client_api"]["upcomingEvents"] = json!([
        "later", {"Id":"later"}, {"EventId":"first","GameId":12},
        "missing", "wrong", "cancel", "outside", {"Id":"masked","UniverseId":13},
        {"Id":"inline"}, {"Id":"inline","Title":"Broken"},
        {"Id":"inline","Title":"Inline","StartTime":4102444800_i64,"EndTime":4200000000_i64}
    ]);
    let event = |id: &str| json!({
        "Id":id,"Title":id,"StartTime":4102444800_i64,"EndTime":4200000000_i64,
        "UniverseId":12,"Extra":true
    });
    let mut records = json!({
        "later":event("later"),"first":event("first"),"wrong":event("other"),
        "outside":event("outside"),"cancel":event("cancel"),"masked":event("masked")
    });
    records["outside"]["GameId"] = json!(13);
    records["cancel"]["Status"] = json!("Cancelled");
    records["later"]["StartTime"] = json!(4150000000_i64);
    let mut vm = Runtime::new(initial, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "experienceEvent":records,"rsvp":{"first":"Going"}
    }))))).unwrap();
    run(&mut vm,r#"
        local s=game:GetService("SocialService")
        local events=s:GetUpcomingExperienceEventsAsync()
        assert(#events==3 and events[1].Id=="first" and events[2].Id=="inline" and events[3].Id=="later")
        assert(events[1].Extra==nil and events[1].UserRsvpStatus==Enum.RsvpStatus.Going)
        assert(s:GetExperienceEventAsync("inline").Title=="Inline")
        assert(not s:GetExperienceEventAsync("wrong") and not s:GetExperienceEventAsync("outside"))
        assert(s:GetEventRsvpStatusAsync("first")==Enum.RsvpStatus.Going)
    "#);
    vm.patch_client_data(json!({"experienceEvent":{"first":false},"upcomingEvents":["first","later"]})).unwrap();
    run(&mut vm,r#"
        local s=game:GetService("SocialService")
        local events=s:GetUpcomingExperienceEventsAsync()
        assert(#events==1 and events[1].Id=="later" and not s:GetExperienceEventAsync("first"))
    "#);
}

#[test]
fn provider_resolves_media_events_and_read_only_service_queries() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.patch_client_data(json!({"upcomingEvents":null,"headShapes":null}))
        .unwrap();
    let data = json!({
        "video":{"rbxassetid://33":{"Width":1,"Height":1,"TimeLength":1,
            "Frames":[{"Time":0,"Pixels":{"$buffer_hex":"FF11AAFF"}}]}},
        "upcomingEvents":[{"Id":"demo","Title":"Example","UniverseId":12,
          "StartTime":4102444800_i64,"EndTime":4102531200_i64}],
        "rsvp":{"demo":"Going"},"callInvites":{"4":true},
        "campaign":{"demo":{"4":{"IsEligible":true}}},"canPromptOptIn":true,
        "chatPair":{"4":{"4":true}},"directChat":{"4":{"4":true}},
        "joinData":{"4":{"LaunchData":"start","TeleportData":"private"}},
        "profile":{"4":{"Description":"Test"}},
        "textGenerations":[{"UserPrompt":"example","Result":{"GeneratedText":"reply","Model":"record","ContextToken":"two"}}],
        "startPlaces":{"12":123},"playable":{"45":true},
        "topProducts":{"Asset":[{"Id":1},{"Id":2}]},"productScore":{"2":3},
        "subscriptionProduct":{"basic":{"Name":"Basic"}},
        "subscription":{"4":{"basic":{"IsSubscribed":false,"IsRenewing":false}}},
        "subscriptionPayments":{"4":{"basic":[]}},
        "robloxSubscription":{"4":{"IsSubscribed":false}},
        "passOwnership":{"4":{"7":{"IsOwned":false}}},
        "transferEligibility":{"4":{"8":"SenderNotEligible"}},
        "outfits":[{"Id":33,"Source":"Purchased","Type":"Shoes"}],
        "headShapes":["test"],"assetVersions":{"30":123},
        "latestVersionUri":{"30":"rbxassetid://30?version=5"}
    });
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(data))))
        .unwrap();
    run_to_completion(
        &mut vm,
        r#"
        local p=game.Players.LocalPlayer
        assert(p:GetJoinData().LaunchData=="start" and p:GetJoinData().TeleportData==nil)
        assert(game.Players:GetProfileConfigurationFromUserIdAsync(4).Description=="Test")
        local s=game:GetService("SocialService")
        assert(s:GetUpcomingExperienceEventsAsync()[1].Title=="Example")
        assert(s:GetExperienceEventAsync("demo").Title=="Example")
        assert(s:GetEventRsvpStatusAsync("demo")==Enum.RsvpStatus.Going)
        assert(s:CanSendCallInviteAsync(p))
        local chat=game:GetService("TextChatService")
        assert(chat:CanUsersChatAsync(4,4) and #chat:CanUsersDirectChatAsync(4,{4})==1)
        assert(game:GetService("AdService"):GetCampaignEligibilityAsync("demo").IsEligible)
        assert(game:GetService("ExperienceNotificationService"):CanPromptOptInAsync())
        local g=Instance.new("TextGenerator")
        g.SystemPrompt=""
        assert(g:GenerateTextAsync({UserPrompt="example"}).GeneratedText=="reply")
        local store=game:GetService("MarketplaceService")
        assert(store:RecommendTopProductsAsync({Enum.InfoType.Asset})[1].Id==2)
        assert(not store:GetPassOwnershipAsync(p,7).IsOwned)
        assert(store:GetSubscriptionProductInfoAsync("basic").Name=="Basic")
        assert(not store:GetUserSubscriptionStatusAsync(p,"basic").IsSubscribed)
        assert(not pcall(store.GetUserSubscriptionDetailsAsync,store,p,"basic"))
        assert(not pcall(store.GetUserSubscriptionPaymentHistoryAsync,store,p,"basic"))
        assert(not store:GetRobloxSubscriptionDetailsAsync(p).IsSubscribed)
        assert(store:CanUsersTransferRobuxAsync(p,8)==Enum.RobuxTransferEligibility.SenderNotEligible)
        local c=game:GetService("CaptureService")
        assert(c:InternalCheckPlayabilityAsync(45) and c:InternalGetStartPlaceIdAsync(12)==123)
        local a=game:GetService("AvatarEditorService")
        assert(a:GetHeadShapesAsync()[1]=="test")
        assert(a:GetOutfitsAsync(Enum.OutfitSource.Purchased,Enum.OutfitType.Shoes):GetCurrentPage()[1].Id==33)
        assert(game:GetService("InsertService"):GetLatestAssetVersionAsync(30)==123)
        assert(game:GetService("AssetService"):GetLatestVersionUriAsync(Content.fromAssetId(30)).Uri=="rbxassetid://30?version=5")
        local video=Instance.new("VideoPlayer",workspace)
        video.VideoContent=Content.fromAssetId(33)
        assert(video:LoadAsync()==Enum.AssetFetchStatus.Success)
        video:Play()
        assert(video.IsPlaying)
        video:Pause()
        local sampler=game:GetService("VideoService"):CreateVideoSamplerAsync(video.VideoContent)
        assert(sampler:GetSamplesAtTimesAsync({.5})[1].Time==0)
        video:Unload()
        assert(not video.IsLoaded)
    "#,
    );
}

#[test]
fn presence_accepts_scoped_host_rows_and_excludes_hidden_or_conflicting_records() {
    let mut initial = snapshot();
    initial["client_api"]["friendsOnline"] = json!({"4":{"userPresences":[
        {"userId":8,"userPresenceType":0,"universeId":12},
        {"user_id":9,"kind":4,"location":"hidden"},
        {"VisitorId":10,"userId":99,"userPresenceType":2},
        {"VisitorId":11,"isOnline":false},
        {"userId":12,"userPresenceType":2,"placeId":81,"gameId":"job-a","universeId":12,
         "lastLocation":"Plaza","lastOnline":"yesterday","other":"private"},
        {"user_id":13,"kind":2,"location":"Harbor","job_id":"job-b","place_id":82,"universe_id":12},
        {"user_id":14,"kind":1,"location":"","job_id":null,"place_id":null,"universe_id":null},
        {"userId":15,"userPresenceType":2,"gameId":"12","universeId":13},
        {"VisitorId":16,"UniverseId":12,"universeId":13},
        {"userId":17,"userPresenceType":4,"IsOnline":true},
        {"userId":18,"kind":2,"userPresenceType":0}
    ]}});
    initial["client_api"]["userInfo"] = json!({"12":{"Username":"Sky","DisplayName":"Cloud"}});
    let mut vm = Runtime::new(initial,32).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local list=p:GetFriendsOnlineAsync()
        assert(#list==4,tostring(#list))
        local a,b,c=list[1],list[2],list[3]
        assert(a.VisitorId==12 and a.UserName=="Sky" and a.DisplayName=="Cloud")
        assert(a.GameId=="job-a" and a.UniverseId==12 and a.PlaceId==81)
        assert(a.LastLocation=="Plaza" and a.LastOnline=="yesterday" and a.other==nil)
        assert(b.VisitorId==13 and b.PresenceType==2 and b.LastLocation=="Harbor")
        assert(b.PlaceId==82 and b.GameId=="job-b" and b.UniverseId==12)
        assert(c.VisitorId==14 and c.IsOnline and not c.GameId and not c.PlaceId)
        assert(list[4].VisitorId==15)
        local here=p:GetFriendsInUniverseAsync()
        assert(#here==2 and here[1].VisitorId==12 and here[2].VisitorId==13)
        assert(p:GetFriendsWhoPlayedAsync()[2]==13)
    "#);
}

#[test]
fn presence_resolves_only_selected_online_friends() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "friendsOnline":{"4":[4,{},false,{"VisitorId":1,"IsOnline":false},
            {"VisitorId":2,"Id":3},8,8,{"UserId":9,"UniverseId":12,"Extra":true},
            {"VisitorId":10,"UniverseId":13,"UserName":"Direct"}]},
        "userInfo":{"8":{"Username":"Eight","DisplayName":"E"},
                    "9":{"Username":"Nine"}}
    }))))).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local rows=p:GetFriendsOnlineAsync(2)
        assert(#rows==2 and rows[1].VisitorId==8 and rows[1].UserName=="Eight")
        assert(rows[1].DisplayName=="E" and rows[1].IsOnline)
        assert(rows[2].UserName=="Nine" and rows[2].Extra==nil)
        local here=p:GetFriendsInUniverseAsync()
        assert(#here==1 and here[1].VisitorId==9)
        assert(p:GetFriendsOnline()[3].UserName=="Direct")
    "#);
    vm.patch_client_data(json!({"friendsInUniverse":{"4":[8,9,{"VisitorId":10,"UniverseId":13}]},
        "userInfo":{"8":false}})).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local rows=p:GetFriendsInUniverseAsync()
        assert(#rows==2 and rows[1].VisitorId==8 and not rows[1].UserName)
        assert(p:GetFriendsWhoPlayedAsync()[2]==9)
    "#);
}

#[test]
fn derived_records_respect_inventory_scope_and_universe() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.patch_client_data(json!({
        "inventory":[{"Id":1,"AssetType":"Hat"},{"Id":2,"AssetTypeId":61,"IsFavorite":true},
            {"Id":3,"AssetType":"RunAnimation"}],
        "friendsOnline":{"4":[{"VisitorId":10,"UniverseId":12},{"VisitorId":11,"UniverseId":13},
            {"VisitorId":10,"UniverseId":12},{"VisitorId":12,"IsOnline":false,"UniverseId":12}]}
    }))
    .unwrap();
    run(
        &mut vm,
        r#"
        local p=game.Players.LocalPlayer
        local a=game:GetService("AvatarEditorService")
        assert(a:GetFavoriteAsync(2,Enum.AvatarItemType.Asset))
        for _,class in {"AnimationClipProvider","KeyframeSequenceProvider"} do
            local svc=game:GetService(class)
            local rows=svc:GetAnimationsAsync(p.UserId):GetCurrentPage()
            assert(#rows==2 and rows[1].Id==2 and rows[2].Id==3)
            assert(svc:GetAnimations(p.UserId):GetCurrentPage()[2].Id==3)
            assert(#svc:GetAnimationsAsync(12):GetCurrentPage()==0)
        end
        local friends=p:GetFriendsInUniverseAsync()
        assert(#friends==1 and friends[1].VisitorId==10)
        assert(p:GetFriendsWhoPlayedAsync()[1]==10)
    "#,
    );
    vm.patch_client_data(json!({"inventoryAccess":false}))
        .unwrap();
    run(
        &mut vm,
        r#"
        assert(#game:GetService("AnimationClipProvider"):GetAnimationsAsync(4):GetCurrentPage()==0)
        assert(#game:GetService("KeyframeSequenceProvider"):GetAnimations(4):GetCurrentPage()==0)
        local a=game:GetService("AvatarEditorService")
        assert(not pcall(a.GetFavoriteAsync,a,2,Enum.AvatarItemType.Asset))
    "#,
    );
}
impl headless_luau::rust_host::client_data::Provider for Records {
    fn lookup(&self, q: headless_luau::rust_host::client_data::Query<'_>) -> Option<Value> {
        Some(match (q.topic, q.key, q.subkey) {
            ("region", Some("4"), None) => json!("gb"),
            ("badges", Some("4"), Some("3")) => json!(1730000000),
            ("inventory", None, None) => json!([{"Id":12,"AssetType":"Hat"}]),
            ("speech", Some("a"), Some("local")) => json!({"Rate":self.0,"Samples":[0,1,0,-1]}),
            ("canChat", Some("4"), None) => json!(true),
            ("packages", Some("17"), None) => json!([101, 102]),
            ("inventoryAccess" | "pluginTest" | "localGalleryAccess", _, _) => {
                panic!("permissions cannot come from records")
            }
            _ => return None,
        })
    }
}

#[test]
fn avatar_provider_controls_conformance_clothing_and_rig_collision() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "avatarRules":{
            "Scales":{"Height":{"Min":0.75,"Max":0.85,"Increment":0.05}},
            "WearableAssetTypes":[{"Name":"Hat","MaxNumber":1}],
            "DefaultClothingAssetLists":{"DefaultShirtAssetIds":[41],"DefaultPantAssetIds":[42]}
        },
        "dynamicHeads":{"12":{"13":{"Id":14}}},
        "experienceAvatarRules":{"AvatarCollisionRules":{
            "CollisionMode":"SingleCollider","SingleColliderSize":{"$vector3":[2,4,2]}}}
    }))))).unwrap();
    run(&mut vm,r#"
        local a=game:GetService("AvatarEditorService")
        local rules=a:GetAvatarRulesAsync()
        assert(rules.Scales.Height.Max==.85)
        rules.Scales.Height.Max=2
        local d=Instance.new("HumanoidDescription")
        d.Head,d.Face,d.HatAccessory=12,13,"21,22"
        local fixed=a:ConformToAvatarRulesAsync(d)
        assert(math.abs(fixed.HeightScale-.85)<.001 and fixed.HatAccessory=="21")
        assert(fixed.Head==14 and fixed.Face==0 and d.Head==12 and d.Face==13)
        local clothed=a:CheckApplyDefaultClothingAsync(d)
        assert(clothed.Shirt==41 and clothed.Pants==42 and d.Shirt==0)
        assert(a:GetAvatarRules().Scales.Height.Max==.85)
        assert(a:ConformToAvatarRules(d).HatAccessory=="21")
        assert(a:CheckApplyDefaultClothing(d).Pants==42)
        local rig=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),Enum.HumanoidRigType.R15)
        rig.Humanoid:ApplyAvatarRulesAsync(nil)
        assert(rig.Humanoid.UsesAvatarCollider and rig.CollisionPart.Size==Vector3.new(2,4,2))
        rig.Humanoid:ApplyAvatarRulesAsync({})
        assert(not rig.Humanoid.UsesAvatarCollider and not rig:FindFirstChild("CollisionPart"))
    "#);
}

#[test]
fn locale_changes_notify_only_when_visible_values_change() {
    let mut world = snapshot();
    world["nodes"][1]["attributes"] = json!({"LocaleId":"","RobloxLocaleId":"","SystemLocaleId":""});
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm, r#"
        local l=game:GetService("LocalizationService")
        local p=game.Players.LocalPlayer
        local function watch(obj,key)
            obj:GetPropertyChangedSignal(key):Connect(function()
                workspace:SetAttribute(key,(workspace:GetAttribute(key) or "")..obj[key]..";")
            end)
            obj.Changed:Connect(function(name)
                if name==key then
                    workspace:SetAttribute("n"..key,(workspace:GetAttribute("n"..key) or 0)+1)
                end
            end)
        end
        watch(p,"LocaleId")
        watch(l,"RobloxLocaleId")
        watch(l,"SystemLocaleId")
    "#);
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "clientSettings":{"RobloxLocaleId":"fr-FR","SystemLocaleId":"de-DE"}
    }))))).unwrap();
    let flush = |vm: &mut Runtime| run(vm, "task.wait()");
    flush(&mut vm);
    vm.patch_client_data(json!({"playerLocales":{"4":"fr-fr"}})).unwrap();
    vm.patch_client_data(json!({"clientSettings":{"RobloxLocaleId":"es-MX","SystemLocaleId":"de-de"}})).unwrap();
    flush(&mut vm);
    vm.patch_client_data(json!({"playerLocales":null})).unwrap();
    flush(&mut vm);
    vm.set_client_data_provider(None).unwrap();
    vm.patch_client_data(json!({"clientSettings":null})).unwrap();
    run(&mut vm, r#"
        task.wait()
        for _,key in {"LocaleId","RobloxLocaleId"} do
            assert(workspace:GetAttribute(key)=="fr-fr;es-mx;en-us;",key)
            assert(workspace:GetAttribute("n"..key)==3)
        end
        assert(workspace:GetAttribute("SystemLocaleId")=="de-de;en-us;")
        assert(workspace:GetAttribute("nSystemLocaleId")==2)
    "#);
}

#[test]
fn remote_locale_changes_reach_independent_signal_subscriptions() {
    let mut world = snapshot();
    world["nodes"][1]["attributes"] = json!({"remote":"","local":""});
    world["nodes"].as_array_mut().unwrap().push(json!({
        "id":"remote","class_name":"Player","name":"Guest","parent":"players",
        "properties":{"UserId":5}
    }));
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm, r#"
        local p=game.Players.LocalPlayer
        local guest=game.Players.Guest
        guest.Changed:Connect(function(key)
            if key=="LocaleId" then
                workspace:SetAttribute("remote",workspace:GetAttribute("remote")..guest.LocaleId)
            end
        end)
        p:GetPropertyChangedSignal("LocaleId"):Connect(function()
            workspace:SetAttribute("local",workspace:GetAttribute("local")..p.LocaleId)
        end)
    "#);
    vm.patch_client_data(json!({"clientSettings":{"RobloxLocaleId":"ja-JP"}})).unwrap();
    run(&mut vm, r#"
        task.wait()
        assert(workspace:GetAttribute("remote")=="")
        assert(workspace:GetAttribute("local")=="ja-jp")
    "#);
    vm.patch_client_data(json!({"playerLocales":{"5":"it-IT"}})).unwrap();
    run(&mut vm, r#"
        task.wait()
        assert(workspace:GetAttribute("remote")=="it-it")
        assert(workspace:GetAttribute("local")=="ja-jp")
    "#);
}

#[test]
fn party_changes_notify_once_after_provider_and_snapshot_updates() {
    let mut world = snapshot();
    world["nodes"][1]["attributes"] = json!({"general":0,"specific":0});
    let mut vm = Runtime::new(world, 32).unwrap();
    run(&mut vm,r#"
        local p=game.Players.LocalPlayer
        local function count(key)
            workspace:SetAttribute(key,(workspace:GetAttribute(key) or 0)+1)
        end
        p.Changed:Connect(function(key)
            if key=="PartyId" then count("general") end
        end)
        p:GetPropertyChangedSignal("PartyId"):Connect(function()
            count("specific")
            workspace:SetAttribute("observed",p.PartyId)
        end)
    "#);
    let check = |vm: &mut Runtime, n: usize, party: &str| {
        run(vm,&format!(r#"
            task.wait()
            assert(workspace:GetAttribute("general")=={n},tostring(workspace:GetAttribute("general")))
            assert(workspace:GetAttribute("specific")=={n})
            assert(workspace:GetAttribute("observed")=="{party}")
        "#));
    };
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"partyId":{"4":"a"}}))))).unwrap();
    check(&mut vm,1,"a");
    vm.patch_client_data(json!({"partyId":{"4":"a"}})).unwrap();
    vm.patch_client_data(json!({"party":{"a":[4,5]}})).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({"partyId":{"4":"b"}}))))).unwrap();
    check(&mut vm,1,"a");
    vm.patch_client_data(json!({"partyId":null})).unwrap();
    check(&mut vm,2,"b");
    vm.set_client_data_provider(None).unwrap();
    check(&mut vm,3,"");
}

#[test]
fn party_provider_separates_server_players_from_the_full_roster() {
    let mut world = snapshot();
    world["nodes"][0]["properties"]["PlaceId"] = json!(77);
    world["nodes"][0]["properties"]["JobId"] = json!("here");
    let mut vm = Runtime::new(world, 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(LocalCatalog(json!({
        "partyId":{"4":"alpha"},
        "party":{"alpha":[
            {"UserId":4,"PlaceId":77,"JobId":"here","Extra":true},
            {"UserId":5,"PlaceId":78,"JobId":"there","PrivateServerId":"private"},
            {"UserId":5},6,{"UserId":7,"PartyId":"beta"},0,{},false
        ]}
    }))))).unwrap();
    run(&mut vm,r#"
        local s=game:GetService("SocialService")
        local p=game.Players.LocalPlayer
        assert(p.PartyId=="alpha")
        local connected=s:GetPlayersByPartyId(p.PartyId)
        assert(#connected==1 and connected[1]==p)
        local rows=s:GetPartyAsync(p.PartyId)
        assert(#rows==3 and rows[1].UserId==4 and not rows[1].Extra)
        assert(rows[2].PlaceId==78 and rows[2].JobId=="there" and rows[2].PrivateServerId=="private")
        assert(rows[3].UserId==6 and rows[3].JobId==nil)
        rows[1].UserId=99
        assert(s:GetPartyAsync("alpha")[1].UserId==4)
        assert(not pcall(s.GetPartyAsync,s,string.rep("x",513)))
        assert(not pcall(s.GetPlayersByPartyId,s,string.rep("x",513)))
    "#);
    vm.patch_client_data(json!({"partyId":{"4":"beta"},"party":{"alpha":[]}})).unwrap();
    run(&mut vm,r#"
        local s=game:GetService("SocialService")
        local p=game.Players.LocalPlayer
        assert(p.PartyId=="beta" and #s:GetPlayersByPartyId("alpha")==0)
        local row=s:GetPartyAsync("beta")[1]
        assert(#s:GetPartyAsync("alpha")==0 and row.UserId==4)
        assert(row.PlaceId==77 and row.JobId=="here")
    "#);
}

#[test]
fn badge_provider_is_called_once_per_unique_validated_id() {
    use headless_luau::rust_host::client_data::{Provider, Query};
    use std::sync::{Arc, Mutex};
    struct Awards(Arc<Mutex<Vec<String>>>);
    impl Provider for Awards {
        fn lookup(&self, q: Query<'_>) -> Option<Value> {
            if q.topic != "badges" { return None; }
            assert_eq!(q.key, Some("4"));
            let key = q.subkey.unwrap();
            self.0.lock().unwrap().push(key.to_owned());
            (key == "7").then(|| json!({"badgeId":7,"awardedDate":"2020-01-01T00:00:00.125Z"}))
        }
    }
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    vm.set_client_data_provider(Some(Box::new(Awards(calls.clone())))).unwrap();
    vm.patch_client_data(json!({"badges":{"4":{"8":false}}})).unwrap();
    run(&mut vm, r#"
        local b=game:GetService("BadgeService")
        assert(not pcall(b.CheckUserBadgesAsync,b,4,{7,-1}))
        assert(not pcall(b.GetUserBadgesAsync,b,5,{7}))
        local rows=b:GetUserBadgesAsync(4,{7,7,8,9,9})
        assert(#rows==1 and rows[1].AwardedDate.UnixTimestampMillis==1577836800125)
    "#);
    assert_eq!(*calls.lock().unwrap(), ["7", "9"]);
}

#[test]
fn lookup_and_patch_are_session_local_and_preserve_consent() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(Records(4))))
        .unwrap();
    let source = r#"
        local p=game.Players.LocalPlayer
        local a=game:GetService("AvatarEditorService")
        local inv,items=pcall(a.GetInventoryAsync,a,{Enum.AvatarAssetType.Hat})
        local badges=game:GetService("BadgeService"):GetUserBadgesAsync(p.UserId,{3})
        local ids=game:GetService("AssetService"):GetAssetIdsForPackageAsync(17)
        assert(game:GetService("AssetService"):GetAssetIdsForPackage(17)[1]==101)
        local region=game:GetService("LocalizationService"):GetCountryRegionForPlayerAsync(p)
        return region,game:GetService("TextChatService"):CanUserChatAsync(p.UserId),
               inv and items:GetCurrentPage()[1].Id or -1,badges[1].BadgeId,ids[2]
    "#;
    assert_eq!(run(&mut vm, source), json!(["GB", true, 12.0, 3.0, 102.0]));
    vm.patch_client_data(json!({"canChat":{"4":false},"region":{"4":"ca"},"inventoryAccess":null}))
        .unwrap();
    assert!(vm
        .patch_client_data(json!({"region":null,"bad.key":1}))
        .is_err());
    assert_eq!(run(&mut vm, source), json!(["CA", false, -1.0, 3.0, 102.0]));
    vm.patch_client_data(json!({"region":null,"canChat":null}))
        .unwrap();
    assert_eq!(run(&mut vm, source), json!(["GB", true, -1.0, 3.0, 102.0]));
    vm.set_client_data_provider(None).unwrap();
    run(
        &mut vm,
        r#"
        local s=game:GetService("LocalizationService")
        assert(not pcall(s.GetCountryRegionForPlayerAsync,s,game.Players.LocalPlayer))
    "#,
    );
}

#[test]
fn provider_replacement_invalidates_cached_audio_without_world_reload() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    vm.set_client_data_provider(Some(Box::new(Records(4))))
        .unwrap();
    run(
        &mut vm,
        r#"
        speech=Instance.new("AudioTextToSpeech")
        speech.VoiceId,speech.Text="a","local"
        assert(speech:LoadAsync()==Enum.AssetFetchStatus.Success and speech.TimeLength==1)
        speech:Play()
    "#,
    );
    vm.patch_client_data(json!({"region":{"4":"fr"}})).unwrap();
    run(&mut vm, "speech:LoadAsync(); assert(speech.IsPlaying)");
    vm.set_client_data_provider(Some(Box::new(Records(8))))
        .unwrap();
    run(
        &mut vm,
        "assert(speech:LoadAsync()==Enum.AssetFetchStatus.Success and speech.TimeLength==.5)",
    );
    vm.set_client_data_provider(None).unwrap();
    run(
        &mut vm,
        "assert(speech:LoadAsync()==Enum.AssetFetchStatus.Failure and not speech.IsLoaded)",
    );
}
#[test]
fn session_snapshots_support_client_methods_and_keep_sessions_independent() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    let mut other = snapshot();
    other["client_api"] = json!({"items":{}});
    let mut guest = Runtime::new(other, 32).unwrap();
    let source = r#"
        local e=game:GetService("AvatarEditorService")
        local items=e:GetBatchItemDetailsAsync({2},Enum.AvatarItemType.Asset)
        local s=game:GetService("SocialService")
        local profile=game.Players.LocalPlayer.User
        local voice=Instance.new("AudioTextToSpeech")
        voice.VoiceId="v"
        voice.Text="Test"
        return #items, items[1] and items[1].Name or "-", pcall(e.GetHeadShapesAsync,e),
            #s:GetUpcomingExperienceEventsAsync(),profile.DomainId,
            game:GetService("TextChatService"):CanUserChatAsync(profile),
            voice:LoadAsync()==Enum.AssetFetchStatus.Success
    "#;
    let expected = json!([1.0, "Jacket", true, 1.0, 12.0, true, true]);
    assert_eq!(run(&mut vm, source), expected);
    assert_eq!(
        run(&mut guest, source),
        json!([0.0, "-", false, 0.0, 12.0, false, false])
    );
    assert_eq!(run(&mut vm, source), expected);
    run(
        &mut vm,
        r#"
        kept=Instance.new("AudioTextToSpeech")
        kept.VoiceId,kept.Text="v","Test"
        assert(kept:LoadAsync()==Enum.AssetFetchStatus.Success and kept.TimeLength==1)
    "#,
    );
    call(
        &mut vm,
        json!({"op":"update","timeout_ms":500,"delta":{
            "version":1,"delta":true,"sequence":1,"actions":[],
            "client_api":{"speech":{"v":{"Test":{"Rate":4,"Samples":[0.5,0.5]}}}}
        }}),
    );
    assert_eq!(
        run(
            &mut vm,
            r#"
        local fresh=Instance.new("AudioTextToSpeech")
        fresh.VoiceId,fresh.Text="v","Test"
        assert(fresh:LoadAsync()==Enum.AssetFetchStatus.Success)
        assert(kept:LoadAsync()==Enum.AssetFetchStatus.Success)
        return kept.TimeLength,fresh.TimeLength
    "#
        ),
        json!([0.5, 0.5])
    );
    call(
        &mut vm,
        json!({"op":"update","timeout_ms":500,"delta":{
            "version":1,"delta":true,"sequence":2,"actions":[],"client_api":{"items":{}}
        }}),
    );
    assert_eq!(
        run(
            &mut vm,
            "return kept:LoadAsync()==Enum.AssetFetchStatus.Failure,kept.IsLoaded"
        ),
        json!([true, false])
    );
    assert_eq!(
        run(&mut vm, source),
        json!([0.0, "-", false, 0.0, 12.0, false, false])
    );
}

#[test]
fn saved_preview_requires_explicit_review_on_the_runtime_owner() {
    let mut vm = Runtime::new(snapshot(), 32).unwrap();
    assert!(vm.take_capture_review().unwrap().is_none());
    run(
        &mut vm,
        r#"
        c=game:GetService("CaptureService")
        c:TakeScreenshotCaptureAsync(function(_,v) saved=v end)
    "#,
    );
    for _ in 0..4 {
        call(&mut vm, json!({"op":"poll","timeout_ms":100}));
    }
    assert_eq!(
        run(
            &mut vm,
            r#"
        c:PromptSaveCapturesToGallery({saved},function() end)
        return c:StartUploadCaptureAsync(saved).Name
    "#
        ),
        json!(["IneligibleCapture"])
    );
    vm.set_capture_review(true).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        local status,id=c:StartUploadCaptureAsync(saved)
        handle=id
        return status.Name,c:CheckUploadCaptureStatusAsync(handle).Name
    "#
        ),
        json!(["Success", "UploadPending"])
    );
    let review = vm.take_capture_review().unwrap().unwrap();
    assert_eq!(review.capture.frames[0].rgba.len(), 320 * 240 * 4);
    assert!(review.complete(Outcome::Moderated));
    assert_eq!(
        run(
            &mut vm,
            "return c:CheckUploadCaptureStatusAsync(handle).Name"
        ),
        json!(["CaptureModerated"])
    );
    vm.set_capture_review(false).unwrap();
    assert!(vm.take_capture_review().unwrap().is_none());
    vm.close();
    assert!(vm.set_capture_review(true).is_err());
}
