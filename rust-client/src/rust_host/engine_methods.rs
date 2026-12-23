//! Additional gameplay bindings. Cold modules are loaded only when used.
//! State stays on the owning Instance or in a bounded per-VM service.
use super::{
    signals, values,
    world::{self, WorldRef},
};
use mlua::{Function, Lua, MultiValue, Result, Table, Value};
#[path = "session_facts.rs"]
mod facts;
#[path = "commerce.rs"]
mod commerce;
#[path = "feature_params.rs"]
mod feature_params;

// Keep payloads in Lua user values so cycles between callbacks and their
// containing service results can be collected by the VM.
struct ServiceObject;
pub(super) fn service_object(ud: &mlua::AnyUserData) -> bool {
    ud.is::<ServiceObject>()
}
pub(super) fn capture_uri(v: &Value) -> Option<String> {
    let Value::UserData(u) = v else { return None };
    if !service_object(u) {
        return None;
    }
    let table = u.user_value::<Table>().ok()?;
    let class = table.raw_get::<String>("ClassName").ok()?;
    if !matches!(class.as_str(), "ScreenshotCapture" | "VideoCapture") {
        return None;
    }
    table.raw_get("FilePathString").ok()
}
struct Pages;
impl mlua::UserData for Pages {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "Instance");
    }
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_function(
            mlua::MetaMethod::Index,
            |_, (obj, key): (mlua::AnyUserData, String)| {
                obj.user_value::<Table>()?.raw_get::<Value>(key)
            },
        );
        methods.add_meta_function(mlua::MetaMethod::ToString, |_, obj: mlua::AnyUserData| {
            obj.user_value::<Table>()?.raw_get::<String>("ClassName")
        });
    }
}
fn make_pages(lua: &Lua, data: Table) -> Result<mlua::AnyUserData> {
    let object = lua.create_userdata(Pages)?;
    object.set_user_value(data)?;
    Ok(object)
}
impl mlua::UserData for ServiceObject {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "Object");
    }
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_function(
            mlua::MetaMethod::Index,
            |_, (object, key): (mlua::AnyUserData, String)| {
                object.user_value::<Table>()?.raw_get::<Value>(key)
            },
        );
        methods.add_meta_function(
            mlua::MetaMethod::ToString,
            |_, object: mlua::AnyUserData| {
                object.user_value::<Table>()?.raw_get::<String>("ClassName")
            },
        );
    }
}
fn make_object(lua: &Lua, data: Table) -> Result<mlua::AnyUserData> {
    let object = lua.create_userdata(ServiceObject)?;
    data.set_readonly(true);
    object.set_user_value(data)?;
    Ok(object)
}
// Yielding implementations need to run as Luau functions. Perform the same
// receiver, capability and argument checks as the native method path, then
// return to Luau before invoking the body so task.wait() can suspend it.
pub(super) fn yielding(
    lua: &Lua,
    ctx: &WorldRef,
    class: &'static str,
    key: &str,
    module: Table,
) -> Result<Option<Value>> {
    let cached = format!("__dispatch_{key}");
    if let Some(f) = module.raw_get::<Option<Function>>(cached.as_str())? {
        return Ok(Some(Value::Function(f)));
    }
    let body = module.raw_get::<Function>(key)?;
    let spec = super::method_params::spec(class, key);
    let serial = super::enums::parallel_unsafe(class, key) == Some(true);
    let weak = std::rc::Rc::downgrade(ctx);
    let name = key.to_owned();
    let check = lua.create_function(move |lua, mut args: MultiValue| {
        let ctx = weak
            .upgrade()
            .ok_or_else(|| mlua::Error::runtime("World released"))?;
        super::reflection::check_method_capability(lua, class, &name)?;
        if serial {
            world::require_serial(lua, &ctx, &name)?;
        }
        let receiver = args.pop_front().unwrap_or(Value::Nil);
        let id = world::instance_id_in(&receiver, &ctx)
            .filter(|id| world::is_a(&ctx, id, class) && ctx.borrow().nodes.is_live(id))
            .ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "Expected ':' not '.' calling member function {name}"
                ))
            })?;
        #[cfg(test)]
        world::note_dispatch(&ctx, &id, &name);
        let _ = id;
        if let Some(rule) = &spec {
            args = rule.apply(lua, args)?;
        }
        args.push_front(receiver);
        Ok(args)
    })?;
    let f = lua
        .load("local check,body = ...; return function(...) return body(check(...)) end")
        .set_name(key)
        .call::<Function>((check, body))?;
    module.raw_set(cached, f.clone())?;
    Ok(Some(Value::Function(f)))
}

fn run_tests(lua: &Lua, ctx: &WorldRef, _: &str, key: &str) -> Result<Option<Value>> {
    yielding(
        lua,
        ctx,
        "TestService",
        key,
        library(lua, ctx, "Rove.Testing", include_str!("testing.luau"))?,
    )
}

type Methods = &'static [(&'static str, &'static [&'static str])];

fn avatar_rules(lua: &Lua, ctx: &WorldRef, _: &str, key: &str) -> Result<Option<Value>> {
    yielding(
        lua,
        ctx,
        "Humanoid",
        key,
        library(
            lua,
            ctx,
            "Rove.AvatarRules",
            include_str!("avatar_rules.luau"),
        )?,
    )
}
fn catalog(lua: &Lua, ctx: &WorldRef, _: &str, key: &str) -> Result<Option<Value>> {
    yielding(
        lua,
        ctx,
        "Players",
        key,
        library(lua, ctx, "Rove.Catalog", include_str!("catalog.luau"))?,
    )
}
pub(super) fn catalog_search(lua: &Lua, ctx: &WorldRef, params: Value) -> Result<MultiValue> {
    let rows = super::web_lookup::search_rows(lua, ctx)?;
    library(lua, ctx, "Rove.Catalog", include_str!("catalog.luau"))?
        .raw_get::<Function>("search")?
        .call((params, rows))
}

pub(super) fn asset_uri_id(uri: &str) -> Option<u64> {
    let digits = uri.strip_prefix("rbxassetid://")
        .or_else(|| uri.strip_prefix("https://www.roblox.com/asset/?id="))
        .filter(|s| s.bytes().all(|c| c.is_ascii_digit()))?;
    digits.parse::<u64>().ok().filter(|id| (1..1<<53).contains(id))
}

// An asset ID identifies a single type even while its frame data is absent.
// Retain only numeric identities, not discarded images or their host records.
#[derive(Default)]
struct ImageIds(std::collections::HashSet<u64>);

pub(super) fn animated_image_clips(lua: &Lua, ctx: &WorldRef, uri: &str) -> Result<Option<Table>> {
    let Some(key) = asset_uri_id(uri) else { return Ok(None) };
    let id = key.to_string();
    let data = super::client_data::keyed_record(lua, ctx, "animatedImages", &id);
    let Some(data) = data.filter(|row| row.is_object()) else {
        if lua.app_data_ref::<ImageIds>().is_some_and(|ids| ids.0.contains(&key)) {
            return Err(mlua::Error::runtime("Animated image unavailable"));
        }
        return Ok(None);
    };
    if lua.app_data_ref::<ImageIds>().is_none() {
        lua.set_app_data(ImageIds::default());
    }
    {
        let mut ids = lua.app_data_mut::<ImageIds>().unwrap();
        if ids.0.len() >= 4096 && !ids.0.contains(&key) {
            return Err(mlua::Error::runtime("Animated image identity budget exceeded"));
        }
        ids.0.insert(key);
    }
    let provider = world::ensure_client_service(lua, ctx, "AnimationClipProvider")?;
    let module = library(lua, ctx, "Rove.AnimatedImages", include_str!("animated_images.luau"))?;
    module.get::<Function>("playerClips")?.call((provider, id, values::from_json(lua, &data)?)).map(Some)
}

pub(super) fn sync_video_frame(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<bool> {
    library(lua, ctx, "Rove.Media", include_str!("media.luau"))?
        .raw_get::<Function>("syncFrame")?
        .call(world::instance(lua, ctx, id)?)
}

pub(super) fn video_available(lua: &Lua, ctx: &WorldRef, uri: &str) -> Result<bool> {
    library(lua, ctx, "Rove.Media", include_str!("media.luau"))?
        .raw_get::<Function>("videoAvailable")?
        .call(uri)
}

pub(super) fn image_content(lua: &Lua, ctx: &WorldRef, uri: &str) -> Result<Value> {
    library(lua, ctx, "Rove.AssetOperations", include_str!("asset_operations.luau"))?
        .raw_get::<Function>("imageContent")?
        .call(uri)
}

pub(super) fn mesh_content(lua: &Lua, ctx: &WorldRef, uri: mlua::LuaString) -> Result<Value> {
    library(lua, ctx, "Rove.AssetOperations", include_str!("asset_operations.luau"))?
        .raw_get::<Function>("meshContent")?
        .call(uri)
}

pub(super) fn catalog_reader(
    lua: &Lua,
    ctx: &WorldRef,
    name: &str,
    fetch: Function,
) -> Result<Function> {
    library(lua, ctx, "Rove.Catalog", include_str!("catalog.luau"))?
        .raw_get::<Function>("reader")?
        .call((name, fetch))
}
fn generate(lua: &Lua, ctx: &WorldRef, _: &str, key: &str) -> Result<Option<Value>> {
    yielding(
        lua,
        ctx,
        "ProceduralModel",
        key,
        library(
            lua,
            ctx,
            "Rove.Assembly",
            include_str!("assembly_methods.luau"),
        )?,
    )
}

// Install listeners only on authored generators. Do not scan for models or
// require modules from received worlds as a side effect of a frame tick.
pub(super) fn watch_generator(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<()> {
    if lua
        .app_data_ref::<super::scheduler::SchedulerRef>()
        .is_none()
        || !ctx.borrow().nodes.get(id).is_some_and(|n| !n.server_owned)
    {
        return Ok(());
    }
    let f = library(
        lua,
        ctx,
        "Rove.Assembly",
        include_str!("assembly_methods.luau"),
    )?
    .raw_get::<Function>("observe")?;
    f.call(world::instance(lua, ctx, id)?)
}

pub(super) fn install(ctx: &WorldRef) {
    for key in ["IsLoaded", "TimeLength", "Resolution"] {
        world::register_class_keyed_getter(ctx, "VideoFrame", key, |lua, ctx, id, _| {
            sync_video_frame(lua, ctx, id)?;
            Ok(None)
        });
    }
    commerce::install(ctx);
    feature_params::install(ctx);
    const FEATURES: &str = include_str!("feature_tables.luau");
    world::register_class_keyed_getter(ctx, "FeatureMatchingService", "LoadAsync", |lua, ctx, _, key| {
        yielding(lua, ctx, "FeatureMatchingService", key, library(lua, ctx, "Rove.FeatureTables", FEATURES)?)
    });
    local_methods(
        ctx,
        "Rove.FeatureTables",
        FEATURES,
        &[
            ("FeatureMatchingService", &["CreateTable", "Load"]),
            ("FeatureMatchingTable", &["GetSchema"]),
        ],
    );
    const RECS: &str = include_str!("recommendations.luau");
    local_methods(ctx, "Rove.Recommendations", RECS, &[
        ("RecommendationService", &["LogActionEvent", "LogImpressionEvent", "LogPreferenceEvent"]),
    ]);
    for name in ["GenerateItemListAsync", "RemoveItemAsync"] {
        world::register_class_keyed_getter(ctx, "RecommendationService", name, |lua, ctx, _, key| {
            yielding(lua, ctx, "RecommendationService", key, library(lua, ctx, "Rove.Recommendations", RECS)?)
        });
    }
    super::lifecycle::script_coverage::install(ctx);
    // No AssetManagement provider on this client. Reject before interpreting
    // any input. Never treat a session-protected value as an ordinary asset id.
    world::register_method(
        ctx,
        "ContentProvider",
        "RegisterDefaultSessionKey",
        |_, _, _, _| {
            Err(mlua::Error::runtime(
                "RegisterDefaultSessionKey requires an AssetManagement provider",
            ))
        },
    );
    local_methods(
        ctx,
        "Rove.TextGeneration",
        include_str!("text_generation.luau"),
        &[("TextGenerator", &["GenerateTextAsync"])],
    );
    local_methods(
        ctx,
        "Rove.Captures",
        include_str!("captures.luau"),
        &[
            (
                "CaptureService",
                &[
                    "CaptureScreenshot",
                    "CheckUploadCaptureStatusAsync",
                    "GetDeviceInfo",
                    "InternalCheckPlayabilityAsync",
                    "InternalGetStartPlaceIdAsync",
                    "PromptCaptureGalleryPermissionAsync",
                    "PromptSaveCapturesToGallery",
                    "PromptShareCapture",
                    "ReadCapturesFromGalleryAsync",
                    "StartUploadCaptureAsync",
                    "StartVideoCaptureAsync",
                    "StopVideoCapture",
                    "TakeScreenshotCaptureAsync",
                ],
            ),
            (
                "TestService",
                &[
                    "CaptureScreenshotAsync",
                    "StartAudioCaptureAsync",
                    "StartVideoCaptureAsync",
                    "StopAudioCaptureAsync",
                    "StopVideoCaptureAsync",
                ],
            ),
            ("RenderingTest", &["RenderdocTriggerCapture"]),
        ],
    );
    world::register_class_keyed_getter(
        ctx,
        "CaptureService",
        "UploadCaptureAsync",
        |lua, ctx, _, key| {
            yielding(
                lua,
                ctx,
                "CaptureService",
                key,
                library(lua, ctx, "Rove.Captures", include_str!("captures.luau"))?,
            )
        },
    );
    interaction::install(ctx);
    local_methods(
        ctx,
        "Rove.InterfaceInput",
        include_str!("interface_input.luau"),
        &[
            ("UserInputService", &["CreateVirtualInput"]),
            ("ContextActionService", &["BindActivate", "UnbindActivate"]),
        ],
    );
    local_methods(
        ctx,
        "Rove.Media",
        include_str!("media.luau"),
        &[
            (
                "AudioTextToSpeech",
                &["LoadAsync", "Play", "Pause", "Unload", "GetWaveformAsync"],
            ),
            ("VideoPlayer", &["LoadAsync", "Play", "Pause", "Unload"]),
            ("HapticEffect", &["Play", "Stop", "SetWaveformKeys", "GetWaveformKeys"]),
            ("SoundService", &["SetInputDevice", "GetInputDevice"]),
            ("VideoService", &["CreateVideoSamplerAsync"]),
        ],
    );
    local_methods(
        ctx,
        "Rove.Catalog",
        include_str!("catalog.luau"),
        &[
            ("AnimationClipProvider", &["GetAnimations", "GetAnimationsAsync"]),
            ("KeyframeSequenceProvider", &["GetAnimations", "GetAnimationsAsync"]),
        ],
    );
    world::register_class_keyed_getter(ctx, "Humanoid", "ApplyAvatarRulesAsync", avatar_rules);
    local_methods(
        ctx,
        "Rove.AvatarRules",
        include_str!("avatar_rules.luau"),
        &[(
            "AvatarEditorService",
            &[
                "GetAvatarRules",
                "GetAvatarRulesAsync",
                "ConformToAvatarRules",
                "ConformToAvatarRulesAsync",
                "CheckApplyDefaultClothing",
                "CheckApplyDefaultClothingAsync",
            ],
        )],
    );
    const ASSETS: &str = include_str!("asset_operations.luau");
    for name in ["GetAnimatedImageClipsChangedSignal", "AddAnimatedImageClipAsync",
        "GetAnimatedImageClipFramesAsync", "GetAnimatedImageClipsAsync",
        "GetAnimatedImageFrameIndexAtTimeAsync"] {
        world::register_class_keyed_getter(ctx, "AnimationClipProvider", name, |lua, ctx, _, key| {
            let module = library(lua, ctx, "Rove.AnimatedImages", include_str!("animated_images.luau"))?;
            yielding(lua, ctx, "AnimationClipProvider", key, module)
        });
    }
    world::register_class_keyed_getter(ctx, "TextDocument", "ReadAsync", |lua, ctx, _, key| {
        yielding(lua, ctx, "TextDocument", key, library(lua, ctx, "Rove.AssetOperations", ASSETS)?)
    });
    for name in ["CreateDecalAsync", "CreateTextureAsync", "GetLatestVersionUriAsync", "LoadAssetAsync"] {
        world::register_class_keyed_getter(ctx, "AssetService", name, |lua, ctx, _, key| {
            yielding(lua, ctx, "AssetService", key, library(lua, ctx, "Rove.AssetOperations", ASSETS)?)
        });
    }
    for name in [
        "GetBaseCategories", "GetBaseSets", "GetUserCategories", "GetUserSets", "GetCollection",
        "GetLatestAssetVersionAsync", "LoadAsset", "loadAsset", "LoadAssetVersion", "CreateMeshPartAsync",
    ] {
        world::register_class_keyed_getter(ctx, "InsertService", name, |lua, ctx, _, key| {
            yielding(lua, ctx, "InsertService", key, library(lua, ctx, "Rove.AssetOperations", ASSETS)?)
        });
    }
    local_methods(
        ctx,
        "Rove.AssetOperations",
        ASSETS,
        &[
            ("Player", &["LoadCharacterAppearance"]),
            (
                "AssetService",
                &[
                    "CreateAssetAsync",
                    "CreateAssetVersionAsync",
                ],
            ),
            (
                "InsertService",
                &[
                    "ApproveAssetId",
                    "ApproveAssetVersionId",
                    "Insert",
                ],
            ),
        ],
    );
    local_methods(
        ctx,
        "Rove.Catalog",
        include_str!("catalog.luau"),
        &[
            (
                "AvatarEditorService",
                &[
                    "GetFavoriteAsync",
                    "GetFavorite",
                    "GetHeadShapesAsync",
                    "GetInventoryAsync",
                    "GetInventory",
                    "GetOutfitsAsync",
                    "GetOutfits",
                ],
            ),
            ("AssetService", &["GetAssetIdsForPackage", "GetAssetIdsForPackageAsync"]),
        ],
    );
    world::register_class_keyed_getter(ctx, "Players", "GetCharacterAppearanceAsync", catalog);
    world::register_class_keyed_getter(ctx, "Players", "CreateHumanoidModelFromUserId", catalog);
    world::register_class_keyed_getter(
        ctx,
        "Players",
        "CreateHumanoidModelFromUserIdAsync",
        catalog,
    );
    local_methods(
        ctx,
        "Rove.Assembly",
        include_str!("assembly_methods.luau"),
        &[
            ("GeometryService", &["CalculateConstraintsToPreserve"]),
            (
                "Dragger",
                &["MouseDown", "MouseMove", "AxisRotate", "MouseUp"],
            ),
            ("Workspace", &["JoinToOutsiders", "UnjoinFromOutsiders"]),
        ],
    );
    for key in ["ForceGeneration", "WaitForGenerationAsync"] {
        world::register_class_keyed_getter(ctx, "ProceduralModel", key, generate);
    }
    local_methods(
        ctx,
        "Rove.Interactions",
        include_str!("service_interactions.luau"),
        &[
            (
                "AdService",
                &[
                    "GetAdAvailabilityNowAsync",
                    "GetCampaignEligibilityAsync",
                    "RegisterAdOpportunityAsync",
                    "RegisterDisclosureButton",
                    "RegisterImpressionSource",
                    "UnregisterAdOpportunity",
                ],
            ),
            (
                "AnalyticsService",
                &[
                    "GetDurationLoggerTimestamp",
                    "LogCustomEvent",
                    "LogEconomyEvent",
                    "LogFunnelStepEvent",
                    "LogJourneyEvent",
                    "LogOnboardingFunnelStepEvent",
                    "LogProgressionCompleteEvent",
                    "LogProgressionEvent",
                    "LogProgressionFailEvent",
                    "LogProgressionStartEvent",
                ],
            ),
            (
                "ExperienceNotificationService",
                &["CanPromptOptInAsync", "PromptOptIn"],
            ),
            (
                "MarketplaceService",
                &[
                    "CanUsersTransferRobuxAsync",
                    "GetRobloxSubscriptionDetailsAsync",
                    "OpenShop",
                    "PromptBulkPurchase",
                    "PromptCancelSubscription",
                    "PromptRobloxSubscriptionPurchase",
                    "PromptVIPServerPurchase",
                    "RankProductsAsync",
                    "RecommendTopProductsAsync",
                ],
            ),
            ("Player", &["PromptAgeCheck"]),
            (
                "GuiService",
                &[
                    "CloseInspectMenu",
                    "DismissNotification",
                    "InspectPlayerFromHumanoidDescription",
                    "InspectPlayerFromUserId",
                    "SendNotification",
                ],
            ),
            (
                "SocialService",
                &[
                    "PromptFeedbackSubmissionAsync",
                    "PromptLinkSharing",
                    "PromptLinkSharingAsync",
                    "PromptPhoneBook",
                    "PromptRsvpToEventAsync",
                ],
            ),
            ("TeleportService", &["PromptExperienceDetailsAsync"]),
            ("GroupService", &["PromptJoinAsync"]),
            (
                "AvatarEditorService",
                &[
                    "PromptAllowInventoryReadAccess",
                    "PromptCreateOutfit",
                    "PromptDeleteOutfit",
                    "PromptRenameOutfit",
                    "PromptSaveAvatar",
                    "PromptSetFavorite",
                    "PromptUpdateOutfit",
                ],
            ),
        ],
    );
    // When the session has no record these ask Roblox, as the 0.751 client
    // does, and wait for the reply on the caller's thread.
    for name in ["GetSubscriptionProductInfoAsync", "GetUserSubscriptionStatusAsync"] {
        world::register_class_keyed_getter(ctx, "MarketplaceService", name, |lua, ctx, _, key| {
            yielding(lua, ctx, "MarketplaceService", key,
                library(lua, ctx, "Rove.Interactions", include_str!("service_interactions.luau"))?)
        });
    }
    world::register_class_keyed_getter(ctx, "SocialService", "PromptRateExperienceAsync", |lua, ctx, _, key| {
        yielding(lua, ctx, "SocialService", key,
            library(lua, ctx, "Rove.Interactions", include_str!("service_interactions.luau"))?)
    });
    // These methods can wait for session friend IDs. Calling them through
    // local_methods would put a non-yieldable Rust frame under the lookup.
    for name in [
        "GetFriendsInServerAsync", "GetFriendsInUniverseAsync", "GetFriendsOnlineAsync",
        "GetFriendsOnline", "GetFriendsWhoPlayedAsync",
    ] {
        world::register_class_keyed_getter(ctx, "Player", name, |lua, ctx, _, key| {
            yielding(lua, ctx, "Player", key,
                library(lua, ctx, "Rove.SessionViews", include_str!("session_views.luau"))?)
        });
    }
    local_methods(
        ctx,
        "Rove.SessionViews",
        include_str!("session_views.luau"),
        &[
            (
                "Player",
                &[
                    "GetJoinData",
                    "AddReplicationFocus",
                    "RemoveReplicationFocus",
                ],
            ),
            ("LogService", &["GetLogHistoryAsync"]),
            ("LocalizationService", &["GetCountryRegionForPlayerAsync"]),
            ("Players", &["GetProfileConfigurationFromUserIdAsync"]),
            ("Dialog", &["GetCurrentPlayers"]),
            ("PlayerViewService", &["GetDeviceCameraCFrame"]),
            (
                "TextChatService",
                &[
                    "CanUserChatAsync",
                    "CanUsersChatAsync",
                    "CanUsersDirectChatAsync",
                ],
            ),
            (
                "SocialService",
                &[
                    "GetPlayersByPartyId",
                    "GetPartyAsync",
                    "GetUpcomingExperienceEventsAsync",
                    "GetExperienceEventAsync",
                    "GetEventRsvpStatusAsync",
                    "CanSendCallInviteAsync",
                    "HideSelfView",
                    "ShowSelfView",
                ],
            ),
            ("TextService", &["GetTextSizeOffsetAsync"]),
            (
                "Stats",
                &[
                    "GetHarmonyQualityLevel",
                    "GetMemoryCategoryNames",
                    "GetMemoryUsageMbAllCategories",
                    "GetMemoryUsageMbAllCategoriesFiltered",
                    "GetMemoryUsageMbFiltered",
                    "ResetHarmonyMemoryTarget",
                    "SetHarmonyMemoryTarget",
                ],
            ),
        ],
    );
    facts::install(ctx);
    for key in ["TestCount", "WarnCount", "ErrorCount"] {
        world::register_class_keyed_getter(ctx, "TestService", key, |_, ctx, id, key| {
            let count = world::stored_property(ctx, id, key)
                .and_then(|v| v.as_f64())
                .unwrap_or_default();
            Ok(Some(Value::Integer(count as _)))
        });
    }
    world::register_class_keyed_getter(ctx, "TestService", "RunTestsAsync", run_tests);
    world::register_class_keyed_getter(ctx, "TestService", "Enabled", |_, ctx, id, _| {
        // The local runner is available offline. Honor an explicit session
        // setting, and leave testing disabled for an ordinary live client.
        let enabled = world::stored_property(ctx, id, "Enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| {
                let world = ctx.borrow();
                world
                    .snapshot
                    .get("offline_sandbox")
                    .and_then(|v| v.as_bool())
                    == Some(true)
                    || world
                        .snapshot
                        .get("job_id")
                        .and_then(|v| v.as_str())
                        .is_none_or(str::is_empty)
            });
        Ok(Some(Value::Boolean(enabled)))
    });
    local_methods(
        ctx,
        "Rove.Testing",
        include_str!("testing.luau"),
        &[(
            "TestService",
            &[
                "Check",
                "Checkpoint",
                "Done",
                "Error",
                "Fail",
                "FetchTestControlsAsync",
                "GetTestControlSchema",
                "GetTestControls",
                "ListTests",
                "RegisterSuite",
                "RegisterTest",
                "RequestValidationAsync",
                "Require",
                "ResetTestControl",
                "ResetTestRegistry",
                "ScopeTime",
                "SetTestControl",
                "SignalProfilingCapture",
                "SignalProfilingStart",
                "SignalProfilingStop",
                "StartTestSession",
                "StopTestSession",
                "TakeSnapshot",
                "Warn",
                "getTestSessionProviderStats",
                "isFeatureEnabled",
            ],
        )],
    );
    local_methods(
        ctx,
        "Rove.Controls",
        include_str!("control_state.luau"),
        &[
            (
                "ControlState",
                &[
                    "AddBoolField",
                    "AddCFrameField",
                    "AddInstanceField",
                    "AddIntField",
                    "AddNumberField",
                    "AddUnitVector3Field",
                    "AddVector2Field",
                    "AddVector3Field",
                    "GetChangedState",
                    "GetReplicationWeight",
                    "GetState",
                    "SetField",
                    "UpdateFields",
                    "HasField",
                ],
            ),
            (
                "VRService",
                &["SetTouchpadMode", "GetTouchpadMode", "RequestNavigation"],
            ),
            ("Chat", &["RegisterChatCallback", "InvokeChatCallback"]),
        ],
    );
    local_methods(
        ctx,
        "Rove.Authoring",
        include_str!("authoring.luau"),
        &[
            ("Tween", &["Play", "Pause", "Cancel"]),
            ("Seat", &["Sit"]),
            ("VehicleSeat", &["Sit"]),
            ("Workspace", &["PGSIsEnabled"]),
            (
                "HumanoidRigDescription",
                &[
                    "GetJoint",
                    "GetR15JointLabels",
                    "SetJoint",
                    "SetTposeAdjustment",
                ],
            ),
            ("DigitsRigDescription", &["SetJoint"]),
            (
                "AnimationRigData",
                &[
                    "LoadFromModel",
                    "GetNames",
                    "GetParents",
                    "GetTransforms",
                    "GetPreTransforms",
                    "GetPostTransforms",
                    "GetLabels",
                ],
            ),
            (
                "AnimationNodeDefinition",
                &[
                    "AddInputPin",
                    "RemoveInputPin",
                    "GetOrderedInputPinNames",
                    "SetOrderedInputPinNames",
                ],
            ),
            ("DataStoreIncrementOptions", &["GetMetadata", "SetMetadata"]),
            ("DataStoreSetOptions", &["GetMetadata", "SetMetadata"]),
            ("DataStoreOptions", &["SetExperimentalFeatures"]),
            (
                "AudioDeviceInput",
                &["GetUserIdAccessList", "SetUserIdAccessList"],
            ),
            ("GeneratedFolder", &["SetPrimaryPart"]),
        ],
    );
    world::register_method(ctx, "AnimationRigData", "Inspect", inspect_rig);
}

fn inspect_rig(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    if ctx.borrow().snapshot["client_api"]["pluginTest"].as_bool() != Some(true)
        || !super::scheduler::has_capability(lua, "Plugin")
    {
        return Err(mlua::Error::runtime("Inspect requires PluginOrOpenCloud"));
    }
    let state = state_objects(lua)?.raw_get::<Option<Table>>(id)?;
    let rig = state.map(|s| s.raw_get::<Option<Table>>("rig")).transpose()?.flatten();
    let Some(rig) = rig else {
        // Imported binary rig payloads are not decoded into authored joints.
        // Don't report a populated but unreadable rig as an empty one.
        for key in ["Generic", "name", "parent", "label", "preTransform", "postTransform", "transform"] {
            if world::stored_property(ctx, id, key).is_some_and(|v| {
                v["$bytes_hex"].as_str().or_else(|| v.as_str()).is_some_and(|s| !s.is_empty())
            }) {
                return Err(mlua::Error::runtime("Cannot inspect undecoded animation rig data"));
            }
        }
        return Ok(MultiValue::from_vec(vec![Value::Table(lua.create_table()?)]));
    };
    // The 751 dump specifies Array. Return independent records using the
    // names of the six joint fields, with zero denoting a root parent.
    let columns = [
        ("Name", rig.raw_get::<Table>("GetNames")?),
        ("Parent", rig.raw_get::<Table>("GetParents")?),
        ("Label", rig.raw_get::<Table>("GetLabels")?),
        ("PreTransform", rig.raw_get::<Table>("GetPreTransforms")?),
        ("PostTransform", rig.raw_get::<Table>("GetPostTransforms")?),
        ("Transform", rig.raw_get::<Table>("GetTransforms")?),
    ];
    let count = columns[0].1.raw_len();
    let rows = lua.create_table_with_capacity(count, 0)?;
    for i in 1..=count {
        let row = lua.create_table_with_capacity(0, columns.len())?;
        for (key, column) in &columns {
            row.raw_set(*key, column.raw_get::<Value>(i)?)?;
        }
        rows.raw_set(i, row)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(rows)]))
}

fn local_methods(ctx: &WorldRef, slot: &'static str, source: &'static str, groups: Methods) {
    for &(class, names) in groups {
        for &name in names {
            world::register_method_closure(ctx, class, name, move |lua, ctx, id, mut args| {
                let module = library(lua, ctx, slot, source)?;
                let f = module.raw_get::<Function>(name)?;
                args.push_front(world::instance(lua, ctx, id)?);
                f.call(args)
            });
        }
    }
}

const STATE: &str = "Rove.Engine.InstanceState";

// Local previews keep authored joints separate from opaque asset bytes.
type RigJoint = (String, u16, i32, [[f64; 12]; 3]);
const TRANSFORMS: [&str; 3] = ["GetPreTransforms", "GetPostTransforms", "GetTransforms"];

pub(super) fn snapshot_rig(lua: &Lua, id: &str) -> Result<Option<serde_json::Value>> {
    let Some(objects) = lua.named_registry_value::<Option<Table>>(STATE)? else { return Ok(None) };
    let Some(state) = objects.raw_get::<Option<Table>>(id)? else { return Ok(None) };
    let Some(rig) = state.raw_get::<Option<Table>>("rig")? else { return Ok(None) };
    let names = rig.raw_get::<Table>("GetNames")?;
    let parents = rig.raw_get::<Table>("GetParents")?;
    let labels = rig.raw_get::<Table>("GetLabels")?;
    let mut rows = Vec::<RigJoint>::with_capacity(names.raw_len());
    for index in 1..=names.raw_len() {
        let mut frames = [[0.; 12]; 3];
        for (key, data) in TRANSFORMS.into_iter().zip(&mut frames) {
            let ud = rig.raw_get::<Table>(key)?.raw_get::<mlua::AnyUserData>(index)?;
            let cf = super::cframe::userdata_value(&ud)?;
            if !cf.rotation_known || !cf.position.iter().chain(&cf.rotation).all(|v| v.is_finite()) {
                return Err(mlua::Error::runtime("Invalid animation rig transform"));
            }
            data[..3].copy_from_slice(&cf.position);
            data[3..].copy_from_slice(&cf.rotation);
        }
        let label = super::enums::enum_item_value(&labels.raw_get(index)?)?;
        rows.push((names.raw_get(index)?, parents.raw_get(index)?, label, frames));
    }
    serde_json::to_value(rows).map(Some).map_err(mlua::Error::external)
}

pub(super) fn validate_rig(rows: &serde_json::Value) -> Result<usize> {
    use serde::Deserialize;
    let rows = rows.as_array().filter(|a| (1..=1024).contains(&a.len()))
        .ok_or_else(|| mlua::Error::runtime("Invalid animation rig size"))?;
    for (i, row) in rows.iter().enumerate() {
        let (_, parent, label, frames) = RigJoint::deserialize(row).map_err(mlua::Error::external)?;
        if usize::from(parent) > i || super::enums::catalog_name("RigLabel", label.into()).is_none()
            || !frames.iter().flatten().all(|n| (*n as f32).is_finite()) {
            return Err(mlua::Error::runtime("Invalid animation rig joint"));
        }
    }
    Ok(rows.len())
}

pub(super) fn restore_rig(lua: &Lua, id: &str, rows: &serde_json::Value) -> Result<()> {
    let rows = rows.as_array().ok_or_else(|| mlua::Error::runtime("Invalid animation rig"))?;
    let rig = lua.create_table()?;
    for key in ["GetNames","GetParents","GetLabels"].into_iter().chain(TRANSFORMS) {
        rig.raw_set(key, lua.create_table_with_capacity(rows.len(), 0)?)?;
    }
    for (i, row) in rows.iter().enumerate() {
        use serde::Deserialize;
        let (name,parent,label,frames) = RigJoint::deserialize(row).map_err(mlua::Error::external)?;
        let label = super::enums::enum_item_by_value(lua, "RigLabel", label)?
            .ok_or_else(|| mlua::Error::runtime("Invalid animation rig label"))?;
        rig.raw_get::<Table>("GetNames")?.raw_set(i+1, name)?;
        rig.raw_get::<Table>("GetParents")?.raw_set(i+1, parent)?;
        rig.raw_get::<Table>("GetLabels")?.raw_set(i+1, label)?;
        for (key, data) in TRANSFORMS.into_iter().zip(frames) {
            let cf = super::cframe::CFrameValue::new(data[..3].try_into().unwrap(), data[3..].try_into().unwrap());
            rig.raw_get::<Table>(key)?.raw_set(i+1, super::cframe::new_userdata(lua, cf)?)?;
        }
    }
    let objects = state_objects(lua)?;
    let state = lua.create_table()?;
    state.raw_set("rig", rig)?;
    objects.raw_set(id, state)
}

pub(super) fn reset_animation_pins(
    lua: &Lua, ctx: &WorldRef, id: &str, previous: Option<&serde_json::Value>,
) -> Result<()> {
    // Untouched nodes derive defaults lazily. Avoid loading the authoring
    // module or allocating per-node state when there is nothing to reset.
    if !signals::has_receivers(lua, ctx, id, "InputPinsChanged")? {
        if let Some(objects) = lua.named_registry_value::<Option<Table>>(STATE)? {
            if let Some(state) = objects.raw_get::<Option<Table>>(id)? {
                state.raw_set("pins", Value::Nil)?;
            }
        }
        return Ok(());
    }
    let module = library(lua, ctx, "Rove.Authoring", include_str!("authoring.luau"))?;
    let old = previous.map(|v| world::value_from_json(lua, ctx, v)).transpose()?;
    module.raw_get::<Function>("resetPins")?.call((world::instance(lua, ctx, id)?, old))
}

fn state_objects(lua: &Lua) -> Result<Table> {
    Ok(match lua.named_registry_value::<Option<Table>>(STATE)? {
        Some(t) => t,
        None => {
            let t = lua.create_table()?;
            lua.set_named_registry_value(STATE, &t)?;
            lua.set_app_data(Stateful);
            t
        }
    })
}

// Share immutable authored data, never active playback or session state.
pub(super) fn clone_authored(lua: &Lua, source: &str, target: &str, key: &str) -> Result<()> {
    let Some(objects) = lua.named_registry_value::<Option<Table>>(STATE)? else {
        return Ok(());
    };
    if let Some(state) = objects.raw_get::<Option<Table>>(source)? {
        if let Some(keys) = state.raw_get::<Option<Table>>(key)? {
            let copy = lua.create_table_with_capacity(0, 1)?;
            copy.raw_set(key, keys)?;
            objects.raw_set(target, copy)?;
        }
    }
    Ok(())
}

// The private table holds the lifetime of loaded media, including while
// paused. Reads from a disconnected wire must not create instance state.
pub(super) fn media_clip(lua: &Lua, id: &str) -> Option<mlua::AnyUserData> {
    lua.named_registry_value::<Table>(STATE)
        .ok()?
        .raw_get::<Table>(id)
        .ok()?
        .raw_get("clip")
        .ok()
}
struct Stateful;
#[derive(Default)]
struct Running(std::collections::BTreeSet<String>);
pub(super) fn step(lua: &Lua, ctx: &WorldRef, dt: f64) -> Result<()> {
    let Some(active) = lua.app_data_ref::<Running>() else {
        return Ok(());
    };
    if active.0.is_empty() || dt <= 0. {
        return Ok(());
    }
    let ids = active.0.iter().cloned().collect::<Vec<_>>();
    drop(active);
    for id in ids {
        if ctx.borrow().nodes.is_live(&id) {
            let slot = if matches!(
                ctx.borrow().nodes.class_name(&id),
                Some("CaptureService" | "TestService")
            ) {
                "Rove.Captures"
            } else {
                "Rove.Media"
            };
            let tick = lua
                .named_registry_value::<Table>(slot)?
                .raw_get::<Function>("tick")?;
            tick.call::<()>((world::instance(lua, ctx, &id)?, dt))?;
        } else if let Some(mut active) = lua.app_data_mut::<Running>() {
            active.0.remove(&id);
        }
    }
    Ok(())
}
pub(super) fn forget(lua: &Lua, id: &str) {
    super::lifecycle::script_coverage::forget(lua, id);
    if let Some(mut active) = lua.app_data_mut::<Running>() {
        active.0.remove(id);
    }
    super::editable::forget_projection(lua, id);
    super::editable::forget_wireframe(lua, id);
    super::playback::forget_recording(lua, id);
    if lua.app_data_ref::<Stateful>().is_some() {
        if let Ok(objects) = lua.named_registry_value::<Table>(STATE) {
            let _ = objects.raw_remove(id);
        }
    }
}
fn capture_index(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    lua.create_function(move |_, (uri, frames): (String, Option<Table>)| {
        let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
        let Some(frames) = frames else {
            ctx.borrow_mut().recorded_frames.remove(&uri);
            return Ok(());
        };
        let mut samples = Vec::with_capacity(frames.raw_len());
        for row in frames.sequence_values::<Table>() {
            let row = row?;
            let image = super::editable::retain_frame(&row.raw_get("Captured")?)?;
            samples.push((row.raw_get::<f64>("Time")?, image.id().to_owned()));
        }
        ctx.borrow_mut().recorded_frames.insert(uri, samples);
        Ok(())
    })
}

fn library(lua: &Lua, ctx: &WorldRef, slot: &str, source: &str) -> Result<Table> {
    if let Some(table) = lua.named_registry_value::<Option<Table>>(slot)? {
        return Ok(table);
    }
    let weak = std::rc::Rc::downgrade(ctx);
    let current = move |obj: &Value| {
        let w = weak
            .upgrade()
            .ok_or_else(|| mlua::Error::runtime("world released"))?;
        let id = world::instance_id_in(obj, &w)
            .filter(|id| w.borrow().nodes.is_live(id))
            .ok_or_else(|| mlua::Error::runtime("expected a live Instance"))?;
        Ok::<_, mlua::Error>((w, id))
    };
    let owner = current.clone();
    let fire = lua.create_function(move |lua, (obj, key, args): (Value, String, MultiValue)| {
        let (ctx, id) = owner(&obj)?;
        signals::fire(lua, &ctx, &id, &key, args)
    })?;
    let owner = current.clone();
    let set = lua.create_function(move |lua, (obj, key, value): (Value, String, Value)| {
        let (ctx, id) = owner(&obj)?;
        let value = values::to_json(lua, &value)?;
        if world::get_property(&ctx, &id, &key).ok().as_ref() != Some(&value) {
            world::set_engine_property(&ctx, &id, &key, value, None)?;
            world::emit_property_changed(lua, &ctx, &id, &key)?;
        }
        Ok(())
    })?;
    let owner = current.clone();
    let state = lua.create_function(move |lua, obj: Value| {
        let (_, id) = owner(&obj)?;
        let objects = state_objects(lua)?;
        if let Some(t) = objects.raw_get::<Option<Table>>(id.as_str())? {
            return Ok(t);
        }
        let t = lua.create_table()?;
        objects.raw_set(id, t.clone())?;
        Ok(t)
    })?;
    let owner = current.clone();
    let active = lua.create_function(move |lua, (obj, enable): (Value, bool)| {
        let (_, id) = owner(&obj)?;
        if lua.app_data_ref::<Running>().is_none() {
            lua.set_app_data(Running::default());
        }
        let mut list = lua.app_data_mut::<Running>().unwrap();
        if enable {
            if list.0.len() >= 1024 && !list.0.contains(&id) {
                return Err(mlua::Error::runtime("Too many media timelines"));
            }
            list.0.insert(id);
        } else {
            list.0.remove(&id);
        }
        Ok(())
    })?;
    let local = lua.create_function(move |_, obj: Value| {
        let (ctx, id) = current(&obj)?;
        let local = ctx.borrow().nodes.get(&id).is_some_and(|n| !n.server_owned);
        Ok(local)
    })?;
    let table: Table = lua.load(source).set_name(slot).call((
        fire,
        set,
        local,
        state,
        lua.create_function(make_object)?,
        facts::reader(lua, ctx)?,
        facts::output(lua, ctx)?,
        lua.create_function(make_pages)?,
        active,
        interaction::constrain(lua, ctx)?,
        lua.create_function({
            let weak = std::rc::Rc::downgrade(ctx);
            move |lua, (ui, limit, uri): (bool, usize, Option<String>)| {
                let w = weak
                    .upgrade()
                    .ok_or_else(|| mlua::Error::runtime("World released"))?;
                super::editable::snapshot(lua, &w, ui, limit, uri)
            }
        })?,
        if slot == "Rove.Testing" {
            Some(lua.create_function(|lua, (invoke, seconds): (Function, f64)| {
                let outcome = super::scheduler::callback_with_timeout(
                    lua, invoke, MultiValue::new(), std::time::Duration::from_secs_f64(seconds),
                )?;
                use super::scheduler::TaskOutcome;
                Ok(match outcome {
                    TaskOutcome::Completed(_) => (false, false),
                    TaskOutcome::Cancelled => (false, true),
                    _ => (true, false),
                })
            })?)
        } else if slot == "Rove.Assembly" {
            let weak = std::rc::Rc::downgrade(ctx);
            Some(lua.create_function(move |_, (a, b, tolerance): (Value, Value, f64)| {
                let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                super::geometry::parts_within(&ctx, &a, &b, tolerance)
            })?)
        } else if slot == "Rove.Media" {
            let weak = std::rc::Rc::downgrade(ctx);
            Some(lua.create_function(move |lua, obj: Value| {
                let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                let id = world::instance_id_in(&obj, &ctx)
                    .filter(|id| world::is_a(&ctx, id, "HapticEffect"))
                    .ok_or_else(|| mlua::Error::runtime("Expected HapticEffect"))?;
                let Some(raw) = world::stored_property(&ctx, &id, "WaveformData") else {
                    return Ok(None);
                };
                let invalid = || mlua::Error::runtime("Invalid haptic waveform data");
                let bytes = values::decode_hex(raw["$bytes_hex"].as_str().ok_or_else(invalid)?, 16 + 256*18)?;
                let keys = animation_codec::decode_float_keys(&bytes).ok_or_else(invalid)?;
                let out = lua.create_table_with_capacity(keys.len(), 0)?;
                for k in keys {
                    out.raw_push(lua.create_userdata(super::sequences::FloatCurveKey {
                        time: k.time, value: k.value, interpolation: k.mode.into(),
                        left: (k.tangent_flags & 1 != 0).then_some(k.left),
                        right: (k.tangent_flags & 2 != 0 && k.mode == 2).then_some(k.right),
                    })?)?;
                }
                Ok(Some(out))
            })?)
        } else if slot == "Rove.InterfaceInput" {
            Some(interaction::touch_factory(lua, ctx)?)
        } else if slot == "Rove.AnimatedImages" {
            let weak = std::rc::Rc::downgrade(ctx);
            Some(lua.create_function(move |lua, (provider, key): (Value, String)| {
                let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                let id = world::instance_id_in(&provider, &ctx)
                    .ok_or_else(|| mlua::Error::runtime("Expected AnimationClipProvider"))?;
                signals::signal(lua, &ctx, &id, &key)
            })?)
        } else if slot == "Rove.Interactions" {
            Some(super::rating_host::binding(lua)?)
        } else if slot == "Rove.Captures" {
            Some(super::capture_host::binding(lua, ctx)?)
        } else if slot == "Rove.AvatarRules" {
            Some(super::avatar_collision::binding(lua,ctx)?)
        } else if slot == "Rove.SessionViews" {
            Some(super::web_lookup::server_friends(lua, ctx)?)
        } else if slot == "Rove.FeatureTables" {
            Some(lua.create_function(feature_params::check_session)?)
        } else {
            None
        },
        if slot == "Rove.Captures" {
            Some(capture_index(lua, ctx)?)
        } else if slot == "Rove.Interactions" {
            Some(super::web_lookup::subscription_readers(lua, ctx)?.0)
        } else if slot == "Rove.Assembly" {
            let weak = std::rc::Rc::downgrade(ctx);
            Some(lua.create_function(move |lua, (ws, parts): (Value, Table)| {
                let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                super::joint_graph::join_outside_surfaces(lua, &ctx, ws, parts)
            })?)
        } else { None },
        if slot == "Rove.Interactions" {
            Some(super::web_lookup::subscription_readers(lua, ctx)?.1)
        } else if slot == "Rove.Assembly" {
            let weak = std::rc::Rc::downgrade(ctx);
            Some(lua.create_function(move |lua, src: Value| {
                let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                super::joint_graph::preservation_joints(lua, &ctx, src)
            })?)
        } else { None },
    ))?;
    lua.set_named_registry_value(slot, &table)?;
    Ok(table)
}

#[cfg(test)]
#[path = "engine_methods_tests.rs"]
mod tests;

#[path = "interface_input.rs"]
mod interaction;
pub(super) use interaction::{activate, ui_pointer};
