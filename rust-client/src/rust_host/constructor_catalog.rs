//! Keep the constructor catalog encoded until a class is actually requested.
//! The encoded bytes are static; decoded classes are shared across VM/Actors.
use serde::Deserialize;
use serde_json::{value::RawValue, Value};
use std::{collections::HashMap, sync::OnceLock};

#[derive(Deserialize)]
struct Encoded<'a> {
    #[serde(borrow)]
    classes: HashMap<&'a str, &'a RawValue>,
}
struct Entry {
    raw: &'static RawValue,
    decoded: OnceLock<Value>,
}
struct Catalog {
    entries: HashMap<&'static str, Entry>,
}
impl Catalog {
    fn new(source: &'static str) -> Self {
        let encoded: Encoded<'static> =
            serde_json::from_str(source).expect("pinned constructor catalog");
        Self {
            entries: encoded
                .classes
                .into_iter()
                .map(|(name, raw)| {
                    (
                        name,
                        Entry {
                            raw,
                            decoded: OnceLock::new(),
                        },
                    )
                })
                .collect(),
        }
    }
    fn get(&self, class: &str) -> Option<&Value> {
        let entry = self.entries.get(class)?;
        Some(entry.decoded.get_or_init(|| {
            serde_json::from_str(entry.raw.get()).expect("pinned constructor entry")
        }))
    }
}
static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Classes a real 0.751 client's Instance.new makes for an executor thread
/// (identity 8) although the pinned 745 catalog, measured from a game script
/// on a server, refuses them (read on a real 0.751 client, 23 Dec 2026).
/// Sorted for binary search.
pub(super) const ENGINE_THREAD_CREATABLE: &[&str] = &[
    "CSGDictionaryService",
    "CustomLog",
    "FlyweightService",
    "HeightmapImporterService",
    "MemoryStoreService",
    "NonReplicatedCSGDictionaryService",
    "ProximityPromptService",
    "RealtimeMedia",
    "TestService",
    "VirtualInputManager",
];

/// The fresh, unparented instance Instance.new makes of an
/// ENGINE_THREAD_CREATABLE class: Name is the class name (CustomLog's is
/// empty) and the properties read what a real 0.751 client's fresh instance
/// read (23 Dec 2026). A service made this way is a plain instance, not the
/// DataModel's service.
pub(super) fn engine_thread_record(name: &str) -> Option<&'static Value> {
    static RECORDS: OnceLock<HashMap<&'static str, Value>> = OnceLock::new();
    RECORDS
        .get_or_init(|| {
            ENGINE_THREAD_CREATABLE
                .iter()
                .map(|&class| {
                    let mut record = serde_json::json!({
                        "name": if class == "CustomLog" { "" } else { class },
                        "creatable": true,
                        "properties": {"archivable":{"value":true,"writable":true}}
                    });
                    if let Some(reflected) = super::super::reflection::class(class) {
                        for property in reflected.properties() {
                            if let Some(value) = property.default_value() {
                                record["properties"][property.name] = serde_json::json!({
                                    "value":value,"writable":!property.read_only()
                                });
                            }
                        }
                    }
                    // Members the compact schema has no default for.
                    let extra: &[(&str, Value, bool)] = match class {
                        "TestService" => &[
                            ("Enabled", Value::Bool(false), false),
                            ("ErrorCount", Value::from(0), false),
                            ("Is30FpsThrottleEnabled", Value::Bool(true), false),
                            ("TestCount", Value::from(0), false),
                            ("WarnCount", Value::from(0), false),
                        ],
                        "RealtimeMedia" => &[
                            ("AudioInputActive", Value::Bool(false), false),
                            ("IsConnected", Value::Bool(false), false),
                            ("IsConnectionWeak", Value::Bool(false), false),
                        ],
                        _ => &[],
                    };
                    for (key, value, writable) in extra {
                        record["properties"][*key] =
                            serde_json::json!({"value":value,"writable":writable});
                    }
                    (class, record)
                })
                .collect()
        })
        .get(name)
}

pub(super) fn class(name: &str) -> Option<&'static Value> {
    // The old catalog measured these from an ordinary script and only
    // recorded the required capability. Keep that gate and populate the
    // data properties from the same 751 schema used for received objects.
    static RULES: OnceLock<Value> = OnceLock::new();
    static MACHINE: OnceLock<Value> = OnceLock::new();
    static STREAM: OnceLock<Value> = OnceLock::new();
    static VIDEO_INPUT: OnceLock<Value> = OnceLock::new();
    static NOISE: OnceLock<Value> = OnceLock::new();
    static TRACKER: OnceLock<Value> = OnceLock::new();
    static PLUGIN_ACTION: OnceLock<Value> = OnceLock::new();
    static PLUGIN_CAPS: OnceLock<Value> = OnceLock::new();
    static PLUGIN_SCRIPTS: OnceLock<Value> = OnceLock::new();
    if name == "RelativeGui" {
        static RELATIVE: OnceLock<Value> = OnceLock::new();
        return Some(RELATIVE.get_or_init(|| {
            // No additional members in 751. Use the common GuiObject
            // fields, excluding any Frame-specific members.
            let mut record = class("Frame").expect("Frame catalog").clone();
            record["name"] = name.into();
            record["create_capability"] = "RobloxScript".into();
            record["properties"].as_object_mut().unwrap().retain(|key, _| {
                super::super::reflection::property("GuiObject", key).is_some()
            });
            record["properties"]["InputSink"] = serde_json::json!({
                "value":{"$enum":{"type":"InputSink","name":"None","value":0}},"writable":true
            });
            // A fresh RelativeGui is coloured like a fresh Frame, 163/162/165
            // on a 27/42/53 border (read on a real 0.751 client, 23 Dec 2026);
            // the GuiObject defaults in the schema are white on black.
            for key in ["BackgroundColor3", "BorderColor3"] {
                if let Some(value) = super::instance_new_default("Frame", key) {
                    record["properties"][key] = serde_json::json!({"value":value,"writable":true});
                }
            }
            record
        }));
    }
    let restricted = match name {
        "AvatarAbilityRules" => Some(&RULES),
        "StateMachineDefinition" => Some(&MACHINE),
        "TrackerStreamAnimation" => Some(&STREAM),
        "VideoDeviceInput" => Some(&VIDEO_INPUT),
        "Noise" => Some(&NOISE),
        "RTAnimationTracker" => Some(&TRACKER),
        "PluginAction" => Some(&PLUGIN_ACTION),
        "PluginCapabilities" => Some(&PLUGIN_CAPS),
        "StandalonePluginScripts" => Some(&PLUGIN_SCRIPTS),
        _ => None,
    };
    if let Some(slot) = restricted {
        let class = super::super::reflection::class(name)?;
        return Some(slot.get_or_init(|| {
            let capability = match name {
                "PluginAction" | "PluginCapabilities" | "StandalonePluginScripts" => "Plugin",
                _ => "RobloxScript",
            };
            // Their default Names are not the class name ("Instance",
            // "kRTAnimationTrackerName"; read on a real 0.751 client, 23 Dec 2026).
            let mut record = serde_json::json!({
                "name":rove_client_core::default_names::default_name(name),"creatable":true,"create_capability":capability,
                "properties":{"archivable":{"value":true,"writable":true}}
            });
            for property in class.properties() {
                if let Some(value) = property.default_value() {
                    record["properties"][property.name] = serde_json::json!({
                        "value":value,"writable":!property.read_only()
                    });
                }
            }
            // Non-replicated action fields are omitted from the compact
            // schema. Use the defaults and read-only flags in the full dump.
            if name == "PluginAction" {
                for (key, value, writable) in [
                    ("ActionId", Value::from(""), false),
                    ("AllowBinding", Value::Bool(true), false),
                    ("StatusTip", Value::from(""), false),
                    ("Checked", Value::Bool(false), true),
                    ("DefaultShortcut", Value::from(""), true),
                    ("Enabled", Value::Bool(true), true),
                    ("Text", Value::from(""), true),
                    ("Visible", Value::Bool(true), true),
                ] {
                    record["properties"][key] = serde_json::json!({"value":value,"writable":writable});
                }
            }
            // Active requests capture; it does not establish that a camera
            // supplied a frame. Readiness is runtime-only and not serialized.
            if name == "VideoDeviceInput" {
                record["properties"]["IsReady"] = serde_json::json!({"value":false,"writable":false});
            }
            if name == "RTAnimationTracker" {
                // Hidden, non-replicated defaults from the 751 full dump.
                // An active request does not imply any tracking input.
                record["properties"] = serde_json::json!({
                    "archivable":{"value":true,"writable":true},
                    "Active":{"value":false,"writable":true},
                    "EnableFallbackAudioInput":{"value":false,"writable":true},
                    "SessionName":{"value":"","writable":true},
                    "TrackerMode":{"value":{"$enum":{"type":"TrackerMode","name":"None","value":0}},"writable":false},
                    "TrackerType":{"value":{"$enum":{"type":"TrackerType","name":"Face","value":1}},"writable":true}
                });
            }
            record
        }));
    }
    // 751 data objects absent from the measured 745 constructor table.
    // Keep each record lazy and shared, including its typed defaults.
    // Editor records use the 751 Full-API-Dump defaults, including
    // non-replicated fields that are absent from the compact table.
    match name {
        "Breakpoint" => {
            static RECORD: OnceLock<Value> = OnceLock::new();
            return Some(RECORD.get_or_init(|| serde_json::json!({
                "name":name,"creatable":true,
                "properties":{
                    "archivable":{"value":true,"writable":true},
                    "Condition":{"value":"","writable":true},
                    "ContinueExecution":{"value":false,"writable":true},
                    "Enabled":{"value":true,"writable":true},
                    "Id":{"value":0,"writable":false},
                    "Line":{"value":0,"writable":false},
                    "LogMessage":{"value":"","writable":true},
                    "MetaBreakpointId":{"value":0,"writable":false},
                    "RemoveOnHit":{"value":false,"writable":true},
                    "Script":{"value":"","writable":false},
                    "Valid":{"value":true,"writable":false},
                    "Verified":{"value":false,"writable":false}
                }
            })));
        }
        "DebuggerWatch" => {
            static RECORD: OnceLock<Value> = OnceLock::new();
            return Some(RECORD.get_or_init(|| serde_json::json!({
                "name":name,"creatable":true,"create_capability":"LocalUser",
                "properties":{
                    "archivable":{"value":true,"writable":true},
                    "Expression":{"value":"","writable":true}
                }
            })));
        }
        "StudioAttachment" => {
            static RECORD: OnceLock<Value> = OnceLock::new();
            return Some(RECORD.get_or_init(|| serde_json::json!({
                "name":name,"creatable":true,
                "properties":{
                    "archivable":{"value":true,"writable":true},
                    "AutoHideParent":{"value":false,"writable":true},
                    "IsArrowVisible":{"value":false,"writable":true},
                    "Offset":{"value":{"$vector2":[0,0]},"writable":true},
                    "SourceAnchorPoint":{"value":{"$vector2":[0,0]},"writable":true},
                    "TargetAnchorPoint":{"value":{"$vector2":[0,0]},"writable":true}
                }
            })));
        }
        "StudioCallout" => {
            static RECORD: OnceLock<Value> = OnceLock::new();
            return Some(RECORD.get_or_init(|| serde_json::json!({
                "name":name,"creatable":true,
                "properties":{
                    "archivable":{"value":true,"writable":true},
                    "AnchorPoint":{"value":{"$vector2":[0.5,0]},"writable":true},
                    "IsArrowVisible":{"value":true,"writable":true},
                    "IsNextVisible":{"value":false,"writable":true},
                    "RowName":{"value":"","writable":true},
                    "Text":{"value":"","writable":true},
                    "Title":{"value":"","writable":true}
                }
            })));
        }
        _ => {}
    }
    if matches!(name, "AudioStreamReader" | "AudioStreamWriter") {
        static READER: OnceLock<Value> = OnceLock::new();
        static WRITER: OnceLock<Value> = OnceLock::new();
        let slot = if name == "AudioStreamReader" { &READER } else { &WRITER };
        return Some(slot.get_or_init(|| serde_json::json!({
            "name":name,"creatable":true,"properties":{
                "archivable":{"value":true,"writable":true},
                "Layout":{"value":{"$enum":{"type":"AudioChannelLayout","name":"Mono","value":0}},"writable":true},
                "WindowSize":{"value":{"$enum":{"type":"AudioWindowSize","name":"Medium","value":1}},"writable":true},
                "SampleFormat":{"value":{"$enum":{"type":"AudioSampleFormat","name":"Float32","value":1}},"writable":false},
                "SampleRate":{"value":48000,"writable":false}
            }
        })));
    }
    if matches!(name, "ParticleEmitter" | "ParticleEmitter2D" | "PhysicsActivitySensor") {
        static EMITTER: OnceLock<Value> = OnceLock::new();
        static EMITTER_2D: OnceLock<Value> = OnceLock::new();
        static ACTIVITY: OnceLock<Value> = OnceLock::new();
        let slot = match name {
            "ParticleEmitter" => &EMITTER,
            "ParticleEmitter2D" => &EMITTER_2D,
            _ => &ACTIVITY,
        };
        return Some(slot.get_or_init(|| {
            let mut record = pinned(name).expect("pinned constructor entry").clone();
            let content = |uri: &str| {
                let hex: String = uri.bytes().map(|b| format!("{b:02x}")).collect();
                serde_json::json!({"value":{"$content":{"source_type":1,"uri_hex":hex}},"writable":true})
            };
            if name == "PhysicsActivitySensor" {
                // A sensor that has sensed nothing yet reads Active true
                // (read on a real 0.751 client, 23 Dec 2026, and on a server).
                record["properties"]["Active"] = serde_json::json!({"value":true,"writable":false});
            } else {
                // The engine's own detail and warp textures, which 0.751 added
                // after the 745 table (read on a real 0.751 client, 23 Dec 2026).
                record["properties"]["DetailContent"] = content("rbxassetid://114817445425875");
                record["properties"]["WarpContent"] = content("rbxassetid://136564188360271");
            }
            record
        }));
    }
    if name == "CustomFaceControls" {
        static CUSTOM_FACE: OnceLock<Value> = OnceLock::new();
        return Some(CUSTOM_FACE.get_or_init(|| {
            // Share one inherited channel catalog across local instances.
            let mut record = class("FaceControls").expect("FaceControls catalog").clone();
            // Named like its base class (read on a real 0.751 client, 23 Dec 2026).
            record["name"] = rove_client_core::default_names::default_name(name).into();
            record["parent"] = "FaceControls".into();
            record["create_capability"] = "RobloxScript".into();
            record["properties"]["CustomControlNames"] =
                serde_json::json!({"value":"","writable":true});
            record
        }));
    }
    if name == "AnimationBinding" {
        static BINDING: OnceLock<Value> = OnceLock::new();
        return Some(BINDING.get_or_init(|| serde_json::json!({
            "name":name,"creatable":true,"properties":{
                "archivable":{"value":true,"writable":true},
                "SlotName":{"value":""},"Target":{"value":null}
            }
        })));
    }
    if matches!(name, "FollowRotationBoneBehavior" | "FollowTwistBoneBehavior") {
        static ROTATION: OnceLock<Value> = OnceLock::new();
        static TWIST: OnceLock<Value> = OnceLock::new();
        let twist = name == "FollowTwistBoneBehavior";
        let slot = if twist { &TWIST } else { &ROTATION };
        return Some(slot.get_or_init(|| {
            let mut properties = serde_json::json!({
                "archivable":{"value":true,"writable":true},
                "CounterRotate":{"value":false,"writable":true},
                "Driver":{"value":null,"writable":true},
                "Weight":{"value":0.5,"writable":true}
            });
            if twist {
                properties["Axis"] = serde_json::json!({
                    "value":{"$enum":{"type":"Axis","name":"X","value":0}},"writable":true
                });
                properties["AxisMode"] = serde_json::json!({
                    "value":{"$enum":{"type":"FollowTwistBoneAxisMode","name":"Local","value":0}},"writable":true
                });
                for key in ["StartBone","EndBone"] {
                    properties[key] = serde_json::json!({"value":null,"writable":true});
                }
            }
            serde_json::json!({"name":name,"creatable":true,"properties":properties})
        }));
    }
    if name == "AvatarEffectDescription" {
        static EFFECT: OnceLock<Value> = OnceLock::new();
        return Some(EFFECT.get_or_init(|| serde_json::json!({
            "name":name,"creatable":true,"properties":{
                "archivable":{"value":true,"writable":true},
                "AssetId":{"value":0,"writable":true},
                "EffectType":{"value":{"$enum":{"type":"AvatarEffectType","name":"None","value":0}},"writable":true}
            }
        })));
    }
    if name == "PlayerRole" {
        static ROLE: OnceLock<Value> = OnceLock::new();
        return Some(ROLE.get_or_init(|| serde_json::json!({
            "name":name,"creatable":true,"properties":{
                "archivable":{"value":true,"writable":true},
                "Text":{"value":"","writable":true},"Priority":{"value":0,"writable":true},
                "Color":{"value":{"$color3":[57./255.,59./255.,61./255.]},"writable":true}
            }
        })));
    }
    if name == "NavigationGenerator" {
        static GENERATOR: OnceLock<Value> = OnceLock::new();
        return Some(GENERATOR.get_or_init(|| serde_json::json!({
            "name":name, "creatable":true, "properties":{
                "Archivable":{"value":true}, "Enabled":{"value":true}, "Radius":{"value":200},
                "GenerationScope":{"value":{"$enum":{"type":"NavigationGenerationScope","name":"All","value":0}}},
                "CFrame":{"value":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}
            }
        })));
    }
    if name == "NavigationMeshConfiguration" {
        static CONFIG: OnceLock<Value> = OnceLock::new();
        return Some(CONFIG.get_or_init(|| serde_json::json!({
            "name":name, "creatable":true, "properties":{
                "Archivable":{"value":true}, "AgentHeight":{"value":5}, "AgentRadius":{"value":1.5},
                "AgentMaxStepHeight":{"value":2}, "AgentMaxSlopeAngle":{"value":45.5},
                "SupportedMaterials":{"value":""}
            }
        })));
    }
    // The 751 reflection schema adds navigation classes after the pinned catalog.
    if name == "NavigationModifier" {
        static MODIFIER: OnceLock<Value> = OnceLock::new();
        return Some(MODIFIER.get_or_init(|| serde_json::json!({
            "name":name, "creatable":true, "properties":{
                "Archivable":{"value":true}, "ClearanceScale":{"value":0},
                "Label":{"value":""}, "Mode":{"value":{"$enum":{"type":"NavigationModifierMode","value":0}}}
            }
        })));
    }
    if name == "NavigationLink" {
        static LINK: OnceLock<Value> = OnceLock::new();
        return Some(LINK.get_or_init(|| serde_json::json!({
            "name":"NavigationLink", "creatable":true, "properties":{
                "Archivable":{"value":true}, "Bidirectional":{"value":true},
                "StartAttachment":{"value":null}, "EndAttachment":{"value":null},
                "Label":{"value":"Jump"}, "TraversalType":{"value":"Jump"}
            }
        })));
    }
    pinned(name)
}

/// The class's record in the measured 745 table, as pinned.
fn pinned(name: &str) -> Option<&'static Value> {
    CATALOG
        .get_or_init(|| Catalog::new(include_str!("../../../runtime/class-constructors-745.json")))
        .get(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lazy_catalog_preserves_every_class_default_without_decoding_other_classes() {
        let source = include_str!("../../../runtime/class-constructors-745.json");
        let catalog = Catalog::new(source);
        assert!(catalog
            .entries
            .values()
            .all(|entry| entry.decoded.get().is_none()));
        assert!(catalog.get("Part").is_some());
        assert_eq!(
            catalog
                .entries
                .values()
                .filter(|entry| entry.decoded.get().is_some())
                .count(),
            1
        );
        let original: Value = serde_json::from_str(source).unwrap();
        for (name, expected) in original["classes"].as_object().unwrap() {
            assert_eq!(catalog.get(name), Some(expected), "{name}");
            // A TouchTransmitter cannot be constructed, so its record has no
            // name; the server makes it as "TouchInterest" (read on a real
            // 0.751 client, 23 Dec 2026).
            // Noise, PluginAction, RTAnimationTracker and StateMachineDefinition
            // are not creatable by a game script, so the 745 record has no
            // name; a real 0.751 client names them as default_names does.
            let fallback = match name.as_str() {
                "TouchTransmitter" | "Noise" | "PluginAction" | "RTAnimationTracker"
                | "StateMachineDefinition" => rove_client_core::default_names::default_name(name),
                other => other,
            };
            let default = expected["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(fallback);
            assert_eq!(rove_client_core::default_names::default_name(name), default, "{name}");
        }
        assert!(catalog.get("NotARealClass").is_none());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    assert!(std::ptr::eq(
                        catalog.get("Part").unwrap(),
                        catalog.get("Part").unwrap()
                    ))
                });
            }
        });
    }
}
