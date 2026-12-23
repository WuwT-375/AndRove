// Diagnostic / self-test harness: several helpers and record fields here are
// scaffolding that isn't wired into the normal client path.
#![allow(dead_code)]

use super::{
    pathfinding::{self, AgentParameters, NavigationWaypoint},
    values,
    world::{self, WorldRef},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use mlua::{Function, Lua, MultiValue, ObjectLike, Value};
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
struct State {
    place_settings: BTreeMap<String, bool>,
    avatar_ranges: BTreeMap<&'static str, super::value_types::NumberRange>,
    hit_touch_mode: Option<i32>,
    plugin_settings: BTreeMap<String, Json>,
    navigation_configs: BTreeMap<String, BTreeSet<String>>,
    navigation_coverage: Option<pathfinding::CoverageCache>,
    followers: BTreeMap<String, Follower>,
    follower_gc: Option<mlua::Table>,
    navigation_monitor: Option<Box<pathfinding::NavigationMonitor>>,
    // Only IDs, so resetting or destroying the last owner frees the route.
    recent_followers: std::collections::VecDeque<String>,
    #[cfg(test)]
    route_builds: usize,
    tests: BTreeMap<String, Json>,
    suites: BTreeMap<String, TestSuiteState>,
    test_cases: BTreeMap<String, TestCaseState>,
    active_test: Option<String>,
    last_run: Vec<String>,
    runners: BTreeMap<String, Json>,
    previews: BTreeMap<i32, PreviewState>,
    next_preview: i32,
    next_platform_request: u64,
    platform_serializations: BTreeMap<u64, PendingSerialization>,
    platform_requests: BTreeMap<u64, PendingPlatform>,
    screenshots: BTreeMap<i64, ScreenshotRequest>,
    next_screenshot: i64,
}

struct PreviewState {
    instance_id: String,
    meshes: Json,
    bake: Option<super::wrap_preview::PublishSkinning>,
    loaded: Option<(crate::render_assets::DecodedMesh, crate::render_assets::DecodedMesh)>,
    deformed: Option<crate::render_assets::DecodedMesh>,
    pending: Option<PreviewMeshLoad>,
    load_error: Option<String>,
}

struct PreviewMeshLoad {
    receiver: std::sync::mpsc::Receiver<Result<(crate::render_assets::DecodedMesh, crate::render_assets::DecodedMesh), String>>,
    deadline: Instant,
}

struct ScreenshotRequest {
    additional_info: String,
    dispatched_at: Option<Instant>,
}

#[derive(Clone)]
struct Follower {
    factory_created: bool,
    agent: AgentParameters,
    destination: Option<[f64; 3]>,
    arrival_radius: f64,
    root_height: f64,
    position: Option<[f64; 3]>,
    checked: Option<u64>,
    search_origin: [f64; 3],
    #[cfg(test)]
    searches: usize,
    waypoints: Rc<Vec<NavigationWaypoint>>,
    index: usize,
    link_start: Option<usize>,
}

impl Default for Follower {
    fn default() -> Self {
        Self {
            agent: AgentParameters::default(),
            factory_created: false,
            destination: None,
            arrival_radius: 0.0,
            root_height: 0.,
            position: None,
            checked: None,
            search_origin: [0.; 3],
            #[cfg(test)]
            searches: 0,
            waypoints: Rc::default(),
            index: 0,
            link_start: None,
        }
    }
}

impl Follower {
    fn feet(&self, [x, y, z]: [f64; 3]) -> [f64; 3] {
        [x, y - self.root_height, z]
    }

    fn at_destination(&self, position: [f64; 3]) -> bool {
        self.destination.is_some_and(|goal| {
            distance(position, goal) <= self.arrival_radius
                || distance(self.feet(position), goal) <= self.arrival_radius
        })
    }

    fn advance_walk(&mut self, previous: Option<[f64; 3]>, position: [f64; 3]) {
        if self.link_start.is_some() { return; }
        if self.at_destination(position) {
            self.index = self.waypoints.len();
            return;
        }
        // A single update can cross several points. Consume only the ordered
        // prefix on the swept segment; never skip a turn or an outgoing action.
        let from = self.feet(previous.unwrap_or(position));
        let position = self.feet(position);
        let delta: [f64; 3] = std::array::from_fn(|i| position[i] - from[i]);
        let length2 = delta.iter().map(|v| v * v).sum::<f64>();
        let mut last = 0.;
        while let Some(point) = self.waypoints.get(self.index) {
            if point.action != "Walk" { break; }
            let t = if length2 > 0. {
                let dot = (0..3).map(|i| (point.position[i] - from[i]) * delta[i]).sum::<f64>();
                (dot / length2).clamp(0., 1.)
            } else { 1. };
            if t < last { break; }
            let closest = std::array::from_fn(|i| from[i] + t * delta[i]);
            // The end of a snapped path can differ from the requested goal.
            // Intermediate points tolerate a small amount of steering error.
            let tolerance = if self.index + 1 == self.waypoints.len() { 1e-5 } else { 0.25 };
            if distance(point.position, closest) > tolerance { break; }
            self.index += 1;
            last = t;
        }
    }

    fn route_status(&self) -> i32 {
        if self.link_start.is_some() {
            3
        } else if self.index >= self.waypoints.len()
            || self.position.is_some_and(|p| self.at_destination(p))
        {
            4
        } else {
            2
        }
    }
}

struct PendingSerialization {
    thread: mlua::Thread,
    job: mlua::Thread,
    account: std::sync::Arc<std::sync::Mutex<crate::allocation::RobloxSession>>,
    request: Option<crate::platform_content::PlatformContentRequest>,
    path: String,
    deadline: Instant,
}

struct PendingPlatform {
    thread: mlua::Thread,
    receiver: std::sync::mpsc::Receiver<Result<String, String>>,
    deadline: Instant,
}

#[derive(Clone)]
struct TestSuiteState {
    name: String,
    timeout_sec: f64,
    tests: Vec<String>,
    tags: Vec<String>,
}

#[derive(Clone)]
struct TestCaseState {
    instance_id: String,
    result_instance_id: Option<String>,
    suite_name: String,
    test_name: String,
    callback: Function,
    timeout_sec: f64,
    tags: Vec<String>,
    status: String,
    failures: Vec<Json>,
    passed_checks: i64,
    failed_checks: i64,
    skip_reason: String,
    uncaught_error: String,
    duration: f64,
}

fn state(lua: &Lua) -> mlua::AppDataRef<'_, Rc<RefCell<State>>> {
    if let Some(state) = lua.app_data_ref::<Rc<RefCell<State>>>() {
        return state;
    }
    let state = Rc::new(RefCell::new(State::default()));
    lua.set_app_data(state.clone());
    lua.app_data_ref::<Rc<RefCell<State>>>()
        .expect("state was installed")
}

fn expect_class(ctx: &WorldRef, id: &str, class: &str, method: &str) -> mlua::Result<()> {
    if ctx.borrow().nodes.class_name(id) == Some(class) {
        Ok(())
    } else {
        Err(mlua::Error::RuntimeError(format!(
            "{method} requires {class}"
        )))
    }
}

fn one_string(args: &MultiValue, method: &str) -> mlua::Result<String> {
    match args.front() {
        Some(Value::String(value)) => Ok(value.to_str()?.to_owned()),
        _ => Err(mlua::Error::RuntimeError(format!(
            "{method} expects one string argument"
        ))),
    }
}

fn one_bool(args: &MultiValue, method: &str) -> mlua::Result<bool> {
    match args.front() {
        Some(Value::Boolean(value)) => Ok(*value),
        _ => Err(mlua::Error::RuntimeError(format!(
            "{method} expects one boolean argument"
        ))),
    }
}

fn enum_value(lua: &Lua, kind: &str, name: &str, _value: i32) -> mlua::Result<Value> {
    super::enums::enum_item(lua, kind, name).map(Value::UserData)
}

fn enum_number(item: &Value) -> Option<i32> {
    match item {
        Value::UserData(item) => match item.get::<Value>("Value").ok()? {
            Value::Integer(value) => Some(value as i32),
            Value::Number(value) => Some(value as i32),
            _ => None,
        },
        Value::Integer(value) => Some(*value as i32),
        Value::Number(value) => Some(*value as i32),
        _ => None,
    }
}

fn vec3(lua: &Lua, value: &Value) -> mlua::Result<[f64; 3]> {
    let encoded = values::to_json(lua, value)?;
    let components = encoded["$vector3"]
        .as_array()
        .filter(|values| values.len() == 3)
        .cloned()
        .unwrap_or_default();
    let mut out = [0.0; 3];
    for (index, component) in components.iter().enumerate() {
        out[index] = component
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| mlua::Error::RuntimeError("expected a finite Vector3".into()))?;
    }
    Ok(out)
}

fn lua_vec3(lua: &Lua, value: [f64; 3]) -> mlua::Result<Value> {
    values::from_json(lua, &json!({"$vector3": value}))
}

fn json_vec3(encoded: &Json) -> mlua::Result<[f64; 3]> {
    let components = encoded["$vector3"]
        .as_array()
        .filter(|values| values.len() == 3)
        .cloned()
        .unwrap_or_default();
    let mut out = [0.0; 3];
    for (index, component) in components.iter().enumerate() {
        out[index] = component
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| mlua::Error::RuntimeError("expected a finite Vector3".into()))?;
    }
    Ok(out)
}

fn descendants(ctx: &WorldRef, root: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(id) = pending.pop() {
        result.push(id.clone());
        pending.extend(world::children(ctx, &id));
    }
    result
}

fn account_availability(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![enum_value(
        lua,
        "AccountLinkAvailability",
        "Available",
        0,
    )?]))
}

fn prompt_account_link(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let url = one_string(&args, "PromptAccountLinkAsync")?;
    let valid = url::Url::parse(&url).ok().is_some_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("authorize.roblox.com" | "apis.roblox.com")
            )
            && url.username().is_empty()
            && !url.path().is_empty()
    });
    let result = if valid {
        "ExternalFlowStarted"
    } else {
        "Failed"
    };
    Ok(MultiValue::from_vec(vec![enum_value(
        lua,
        "PromptAccountLinkResult",
        result,
        if valid { 0 } else { 5 },
    )?]))
}

fn set_use_2022_materials(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    expect_class(ctx, id, "MaterialService", "SetUse2022Materials")?;
    let enabled = one_bool(&args, "SetUse2022Materials")?;
    world::set_property(lua, ctx, id, "Use2022Materials", json!(enabled))?;
    Ok(MultiValue::new())
}

const FACS_FIELDS: &[&str] = &[
    "ChinRaiser",
    "ChinRaiserUpperLip",
    "Corrugator",
    "EyesLookDown",
    "EyesLookLeft",
    "EyesLookRight",
    "EyesLookUp",
    "FlatPucker",
    "Funneler",
    "JawDrop",
    "JawLeft",
    "JawRight",
    "LeftBrowLowerer",
    "LeftCheekPuff",
    "LeftCheekRaiser",
    "LeftDimpler",
    "LeftEyeClosed",
    "LeftEyeUpperLidRaiser",
    "LeftInnerBrowRaiser",
    "LeftLipCornerDown",
    "LeftLipCornerPuller",
    "LeftLipStretcher",
    "LeftLowerLipDepressor",
    "LeftNoseWrinkler",
    "LeftOuterBrowRaiser",
    "LeftUpperLipRaiser",
    "LipPresser",
    "LipsTogether",
    "LowerLipSuck",
    "MouthLeft",
    "MouthRight",
    "Pucker",
    "RightBrowLowerer",
    "RightCheekPuff",
    "RightCheekRaiser",
    "RightDimpler",
    "RightEyeClosed",
    "RightEyeUpperLidRaiser",
    "RightInnerBrowRaiser",
    "RightLipCornerDown",
    "RightLipCornerPuller",
    "RightLipStretcher",
    "RightLowerLipDepressor",
    "RightNoseWrinkler",
    "RightOuterBrowRaiser",
    "RightUpperLipRaiser",
    "TongueDown",
    "TongueOut",
    "TongueUp",
    "UpperLipSuck",
];

fn facial_weights(ctx: &WorldRef, id: &str) -> mlua::Result<[f64; FACS_FIELDS.len()]> {
    if !world::is_a(ctx, id, "FaceControls") {
        return Err(mlua::Error::RuntimeError("Expected a FaceControls instance".into()));
    }
    let mut weights = [0.; FACS_FIELDS.len()];
    for (&field, weight) in FACS_FIELDS.iter().zip(&mut weights) {
        *weight = world::face_number(ctx, id, field)?
            .filter(|v| v.is_finite())
            .ok_or_else(|| mlua::Error::RuntimeError(format!("Invalid facial weight: {field}")))?;
    }
    Ok(weights)
}

fn get_static_facial_pose(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    // A pose is a value snapshot, not a clone of the head's descendants.
    // Share constructor defaults for all the neutral weights.
    let fields = FACS_FIELDS.iter().zip(facial_weights(ctx, id)?)
        .filter(|(_, value)| *value != 0.)
        .map(|(&field, value)| (field.to_owned(), json!(value)))
        .collect();
    let pose = world::create_initialized_instance(
        lua, ctx, "FaceControls", None, Some(("FaceControls", fields)), None,
    )?;
    Ok(MultiValue::from_vec(vec![pose]))
}

fn set_static_facial_pose(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let pose = args.front().filter(|value| world::instance_belongs_to(value, ctx))
        .and_then(world::instance_id).ok_or_else(|| {
        mlua::Error::RuntimeError("SetStaticFacialPose expects a FaceControls instance".into())
    })?;
    let weights = facial_weights(ctx, &pose)?;
    let current = facial_weights(ctx, id)?;
    for ((&field, value), previous) in FACS_FIELDS.iter().zip(weights).zip(current) {
        if value != previous {
            world::set_property(lua, ctx, id, field, json!(value))?;
        }
    }
    Ok(MultiValue::new())
}

fn vip_server_numeric_id(
    _: &Lua,
    ctx: &WorldRef,
    _: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let world = ctx.borrow();
    let id = world
        .snapshot
        .get("private_server")
        .and_then(|server| {
            server.get("numeric_id").and_then(Json::as_i64).or_else(|| {
                server
                    .get("id")
                    .and_then(Json::as_str)
                    .and_then(|id| id.parse::<i64>().ok())
            })
        })
        .unwrap_or(0);
    Ok(MultiValue::from_vec(vec![Value::Integer(id)]))
}

fn set_switch_to_game_held(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let held = one_bool(&args, "SetSwitchToGameHeld")?;
    state(lua)
        .borrow_mut()
        .place_settings
        .insert("SwitchToGameHeld".into(), held);
    Ok(MultiValue::new())
}

fn slim_eligibility_problems(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let model = args.front().and_then(|v| world::instance_id_in(v, ctx)).ok_or_else(|| {
        mlua::Error::RuntimeError("GetSlimEligibilityProblems expects a Model".into())
    })?;
    expect_class(ctx, &model, "Model", "GetSlimEligibilityProblems")?;
    let mut problems = Vec::new();
    let descendants = descendants(ctx, &model);
    if descendants
        .iter()
        .any(|id| ctx.borrow().nodes.class_name(id) == Some("Humanoid"))
    {
        problems.push(enum_value(
            lua,
            "SlimEligibilityProblemType",
            "HasHumanoid",
            2,
        )?);
    }
    if descendants.iter().any(|id| {
        world::get_property(ctx, id, "Anchored")
            .ok()
            .and_then(|v| v.as_bool())
            == Some(false)
    }) {
        problems.push(enum_value(
            lua,
            "SlimEligibilityProblemType",
            "PartNotAnchored",
            1,
        )?);
    }
    if descendants.iter().any(|id| {
        ctx.borrow().nodes.class_name(id) == Some("MeshPart")
            && world::get_property(ctx, id, "MeshId")
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
                .is_empty()
    }) {
        problems.push(enum_value(
            lua,
            "SlimEligibilityProblemType",
            "CsgMissingAssetId",
            3,
        )?);
    }
    if world::get_property(ctx, &model, "SlimEnabled")
        .ok()
        .and_then(|value| value.as_bool())
        == Some(true)
    {
        problems.push(enum_value(
            lua,
            "SlimEligibilityProblemType",
            "AncestorIsSlimEnabled",
            4,
        )?);
    }
    let array = lua.create_table()?;
    for (index, problem) in problems.into_iter().enumerate() {
        array.set(index + 1, problem)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(array)]))
}

fn plugin_get_setting(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let key = one_string(&args, "GetSettingAsync")?;
    let value = state(lua)
        .borrow()
        .plugin_settings
        .get(&key)
        .cloned()
        .unwrap_or(Json::Null);
    Ok(MultiValue::from_vec(vec![values::from_json(lua, &value)?]))
}

fn plugin_set_setting(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let key = one_string(&args, "SetSettingAsync")?;
    let value = args
        .get(1)
        .map(|value| values::to_json(lua, value))
        .transpose()?
        .unwrap_or(Json::Null);
    state(lua).borrow_mut().plugin_settings.insert(key, value);
    Ok(MultiValue::new())
}

fn place_setting_get(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    method: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let enabled = state(lua)
        .borrow()
        .place_settings
        .get(method)
        .cloned()
        .unwrap_or(true);
    Ok(MultiValue::from_vec(vec![Value::Boolean(enabled)]))
}

fn place_setting_set(
    lua: &Lua,
    _: &WorldRef,
    _: &str,
    method: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let enabled = one_bool(&args, method)?;
    state(lua)
        .borrow_mut()
        .place_settings
        .insert(method.into(), enabled);
    Ok(MultiValue::new())
}

fn hit_touch_get(lua: &Lua, _: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let mode = state(lua).borrow().hit_touch_mode.unwrap_or(0);
    let name = match mode {
        1 => "UseCollider",
        2 => "UseHitbox",
        _ => "UseParts",
    };
    Ok(MultiValue::from_vec(vec![enum_value(
        lua,
        "AvatarSettingsHitAndTouchDetectionMode",
        name,
        mode,
    )?]))
}

fn hit_touch_set(lua: &Lua, _: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let mode = args
        .front()
        .and_then(enum_number)
        .filter(|mode| (0..=2).contains(mode))
        .ok_or_else(|| {
            mlua::Error::RuntimeError(
                "SetHitAndTouchDetectionMode expects an AvatarSettingsHitAndTouchDetectionMode"
                    .into(),
            )
        })?;
    state(lua).borrow_mut().hit_touch_mode = Some(mode);
    Ok(MultiValue::new())
}

fn navigation_add(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let configuration = args.front().and_then(|v| world::instance_id_in(v, ctx)).ok_or_else(|| {
        mlua::Error::RuntimeError(
            "AddNavigationMeshConfiguration expects a NavigationMeshConfiguration".into(),
        )
    })?;
    expect_class(
        ctx,
        &configuration,
        "NavigationMeshConfiguration",
        "AddNavigationMeshConfiguration",
    )?;
    if !ctx.borrow().nodes.is_live(id) || !ctx.borrow().nodes.is_live(&configuration) {
        return Err(mlua::Error::RuntimeError("Cannot register destroyed navigation objects".into()));
    }
    let s = state(lua);
    let mut s = s.borrow_mut();
    s.navigation_coverage = None;
    s.navigation_configs
        .entry(id.to_owned()).or_default()
        .insert(configuration);
    Ok(MultiValue::new())
}

fn navigation_remove(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let configuration = args.front().and_then(|v| world::instance_id_in(v, ctx)).ok_or_else(|| {
        mlua::Error::RuntimeError(
            "RemoveNavigationMeshConfiguration expects a NavigationMeshConfiguration".into(),
        )
    })?;
    expect_class(ctx, &configuration, "NavigationMeshConfiguration", "RemoveNavigationMeshConfiguration")?;
    let s = state(lua);
    let mut s = s.borrow_mut();
    s.navigation_coverage = None;
    if let Some(configs) = s.navigation_configs.get_mut(id) {
        configs.remove(&configuration);
        if configs.is_empty() { s.navigation_configs.remove(id); }
    }
    Ok(MultiValue::new())
}

pub(super) fn clone_navigation_follower(
    lua: &Lua, source: &str, target: &str, ids: &std::collections::HashMap<String, String>,
) {
    let state = state(lua);
    let mut state = state.borrow_mut();
    let agent = state.followers.get(source)
        .map(|f| f.agent.cloned_for_tree(ids)).unwrap_or_else(AgentParameters::navigation_default);
    // The new follower has its own destination, progress and search cache.
    state.followers.insert(target.to_owned(), Follower {
        agent, factory_created: true, ..Follower::default()
    });
}

pub(super) fn clone_navigation_generator(
    lua: &Lua, source: &str, target: &str, ids: &std::collections::HashMap<String, String>,
) {
    let Some(s) = lua.app_data_ref::<Rc<RefCell<State>>>() else { return };
    let mut state = s.borrow_mut();
    let Some(configs) = state.navigation_configs.get(source) else { return };
    // Registrations are stored outside the ordinary Instance properties.
    // Remap references inside this clone, retaining external configurations.
    let copied = configs.iter().map(|id| ids.get(id).unwrap_or(id).clone()).collect();
    state.navigation_configs.insert(target.to_owned(), copied);
    state.navigation_coverage = None;
}

pub(super) fn forget_navigation_object(lua: &Lua, id: &str) {
    let Some(s) = lua.app_data_ref::<Rc<RefCell<State>>>() else { return };
    let mut state = s.borrow_mut();
    state.navigation_coverage = None;
    state.navigation_configs.retain(|generator, configs| {
        configs.remove(id);
        generator != id && !configs.is_empty()
    });
}

// A weak value disappears after collection. Avoid scanning all retained
// followers on every creation while a script is building a batch.
fn prune_followers(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let state = state(lua);
    let mut state = state.borrow_mut();
    if state.follower_gc.is_none() {
        // Once armed, finish the last partial batch after a collection,
        // even if an earlier sweep left fewer than 32 records.
        if state.followers.len() < 32 { return Ok(()); }
        let marker = lua.create_table()?;
        let meta = lua.create_table()?;
        meta.set("__mode", "v")?;
        marker.set_metatable(Some(meta))?;
        state.follower_gc = Some(marker);
    }
    let marker = state.follower_gc.as_ref().unwrap();
    if !marker.raw_get::<Value>(1)?.is_nil() { return Ok(()); }
    marker.raw_set(1, lua.create_table()?)?;
    let cache = world::instance_cache_table(lua, ctx)?;
    let mut gone = Vec::new();
    {
        let w = ctx.borrow();
        for (id, follower) in &state.followers {
            if !follower.factory_created || w.nodes.parent(id).flatten().is_some()
                || w.nodes.live_class_name(id) != Some("NavigationPathFollower")
                || world::instance_belongs_to(&cache.raw_get_existing_str::<Value>(id.as_bytes())?, ctx)
                || super::signals::has_instance_signals(lua, ctx, id)
                || !w.live_children(id).is_empty()
                || w.nodes.tags_of(id).is_some_and(|tags| !tags.is_empty())
            { continue; }
            gone.push(id.clone());
        }
        pathfinding::protect_object_references(&w, "NavigationPathFollower", &mut gone);
    }
    if gone.is_empty() { return Ok(()); }
    for id in &gone { state.followers.remove(id); }
    ctx.borrow_mut().forget_unreferenced_paths(&gone);
    Ok(())
}

fn auto_generation(options: Option<&Value>) -> mlua::Result<bool> {
    Ok(match options {
        Some(Value::Table(table)) => table.get::<Option<bool>>("AutoGenerateNavigation")?.unwrap_or(true),
        _ => true,
    })
}

pub(super) fn navigation_query_parameters(
    lua: &Lua, ctx: &WorldRef, options: Option<&Value>,
) -> mlua::Result<AgentParameters> {
    let mut agent = pathfinding::navigation_parameters(ctx, options.cloned())?;
    if !auto_generation(options)? {
        let s = state(lua);
        let mut s = s.borrow_mut();
        let State { navigation_configs, navigation_coverage, .. } = &mut *s;
        agent.refresh_coverage(ctx, false, navigation_configs, navigation_coverage);
    }
    Ok(agent)
}

fn create_path_follower(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let agent = pathfinding::navigation_parameters(ctx, args.front().cloned())?;
    let auto_generate = auto_generation(args.front())?;
    prune_followers(lua, ctx)?;
    let instance = world::create_internal_instance(lua, ctx, "NavigationPathFollower", None)?;
    let id = world::instance_id(&instance).ok_or_else(|| mlua::Error::RuntimeError("path follower creation failed".into()))?;
    world::set_property(lua, ctx, &id, "AutoGenerateNavigation", Json::Bool(auto_generate))?;
    state(lua).borrow_mut().followers.insert(id.clone(), Follower { agent, factory_created: true, ..Follower::default() });
    follower_status(lua, ctx, &id, 0)?;
    Ok(MultiValue::from_vec(vec![instance]))
}

pub(super) fn forget_follower(lua: &Lua, id: &str) {
    let Some(state) = lua.app_data_ref::<Rc<RefCell<State>>>() else { return };
    let mut state = state.borrow_mut();
    state.followers.remove(id);
    if state.followers.is_empty() {
        state.recent_followers = Default::default();
        state.navigation_monitor = None;
        state.follower_gc = None;
    }
}

// Snapshot followers can predate the local registry. A destroyed handle,
// however, must not recreate a route or its cost tables.
fn live_follower<'a>(state: &'a mut State, ctx: &WorldRef, id: &str) -> mlua::Result<&'a mut Follower> {
    if !ctx.borrow().nodes.is_live(id) {
        return Err(mlua::Error::RuntimeError("NavigationPathFollower was destroyed".into()));
    }
    Ok(register_follower(&mut state.followers, id))
}

fn register_follower<'a>(followers: &'a mut BTreeMap<String, Follower>, id: &str) -> &'a mut Follower {
    followers.entry(id.into()).or_insert_with(|| Follower {
        agent: AgentParameters::navigation_default(),
        ..Follower::default()
    })
}

fn follower_allow_all(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let mut state = state.borrow_mut();
    let follower = live_follower(&mut state, ctx, id)?;
    if pathfinding::navigation_allowed(&mut follower.agent, None) {
        follower.checked = None;
    }
    Ok(MultiValue::new())
}

fn follower_set_allowed(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let table = args
        .front()
        .and_then(|value| value.as_table())
        .ok_or_else(|| {
            mlua::Error::RuntimeError("SetAllowedTraversalTypes expects an array".into())
        })?;
    // Sequence iteration stops silently at holes. Validate every key before
    // changing permissions so a malformed update cannot drop a live link.
    let invalid = || mlua::Error::RuntimeError(
        "SetAllowedTraversalTypes expects a dense array of nonempty strings".into());
    let mut allowed = BTreeSet::new();
    let mut count = 0;
    let len = table.raw_len();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(invalid());
        }
        let Value::String(name) = value else { return Err(invalid()) };
        let name = name.to_str().map_err(|_| invalid())?;
        if name.is_empty() { return Err(invalid()); }
        allowed.insert(name.to_owned());
        count += 1;
    }
    if count != len { return Err(invalid()); }
    let state = state(lua);
    let mut state = state.borrow_mut();
    let follower = live_follower(&mut state, ctx, id)?;
    if pathfinding::navigation_allowed(&mut follower.agent, Some(allowed)) {
        follower.checked = None;
    }
    Ok(MultiValue::new())
}

fn follower_set_costs(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let table = args
        .front()
        .and_then(|value| value.as_table())
        .ok_or_else(|| mlua::Error::RuntimeError("SetCosts expects a dictionary".into()))?;
    let costs = pathfinding::parse_navigation_costs(table)?;
    let state = state(lua);
    let mut state = state.borrow_mut();
    let follower = live_follower(&mut state, ctx, id)?;
    if pathfinding::navigation_costs(&mut follower.agent, costs) {
        follower.checked = None;
    }
    Ok(MultiValue::new())
}

fn follower_status(lua: &Lua, ctx: &WorldRef, id: &str, status: i32) -> mlua::Result<()> {
    let (name, value) = match status {
        1 => ("Waiting", 1),
        2 => ("TraversingPath", 2),
        3 => ("TraversingLink", 3),
        4 => ("Arrived", 4),
        5 => ("Failed", 5),
        _ => ("Ready", 0),
    };
    // Rewriting an unchanged status dirties the world on every Update,
    // invalidating coverage for all other followers on the same frame.
    if world::stored_property(ctx, id, "Status").is_some_and(|current|
        current["$enum"]["name"].as_str() == Some(name)
            && current["$enum"]["value"].as_i64() == Some(i64::from(value))
    ) {
        return Ok(());
    }
    let encoded = values::to_json(
        lua,
        &enum_value(lua, "NavigationPathFollowerStatus", name, value)?,
    )?;
    world::set_property(lua, ctx, id, "Status", encoded)
}

fn follower_set_destination(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let destination = args
        .front()
        .ok_or_else(|| mlua::Error::RuntimeError("SetDestination expects a Vector3".into()))
        .and_then(|value| vec3(lua, value))?;
    let arrival_radius = match args.get(1) {
        Some(Value::Integer(value)) if *value >= 0 => *value as f64,
        Some(Value::Number(value)) if value.is_finite() && *value >= 0.0 => *value,
        None | Some(Value::Nil) => 0.0,
        _ => return Err(mlua::Error::RuntimeError("arrivalRadius must be a nonnegative number".into())),
    };
    let state = state(lua);
    let mut state = state.borrow_mut();
    let follower = live_follower(&mut state, ctx, id)?;
    follower.destination = Some(destination);
    follower.link_start = None;
    follower.checked = None;
    follower.arrival_radius = arrival_radius;
    follower.root_height = 0.;
    follower.waypoints = Rc::default();
    follower.position = None;
    follower.index = 0;
    drop(state);
    follower_status(lua, ctx, id, 1)?;
    Ok(MultiValue::new())
}

fn follower_update(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let auto_generate = world::get_property(ctx, id, "AutoGenerateNavigation")?.as_bool().unwrap_or(true);
    let position = args.front().ok_or_else(|| mlua::Error::RuntimeError("Update expects a Vector3".into())).and_then(|value| vec3(lua, value))?;
    let state = state(lua);
    let (previous, compute, can_generate) = {
        let mut state = state.borrow_mut();
        let State { followers, navigation_monitor, navigation_configs, navigation_coverage, .. } = &mut *state;
        let follower = match followers.get_mut(id) {
            Some(follower) => follower,
            None if ctx.borrow().nodes.is_live(id) => register_follower(followers, id),
            None => return Err(mlua::Error::RuntimeError("NavigationPathFollower was destroyed".into())),
        };
        let previous = follower.position.replace(position);
        if follower.agent.refresh_coverage(ctx, auto_generate, navigation_configs, navigation_coverage) {
            follower.checked = None;
        }
        let can_generate = auto_generate || follower.destination.is_some_and(|goal| {
            follower.agent.covered(position) && follower.agent.covered(goal)
        });
        if !can_generate && (follower.checked.is_some() || !follower.waypoints.is_empty()) {
            follower.checked = None;
            follower.waypoints = Rc::default();
            follower.link_start = None;
            follower.index = 0;
        }
        let compute = follower.destination.filter(|_| can_generate).and_then(|destination| {
            match follower.agent.refresh_configuration(ctx) {
                Ok(true) => follower.checked = None,
                Ok(false) => {}
                Err(_) => {
                    follower.checked = None;
                    follower.link_start = None;
                    follower.waypoints = Rc::default();
                    follower.index = 0;
                    return None;
                }
            }
            // Share one change cursor across followers, separate from Path
            // signal delivery so Update cannot consume Blocked notifications.
            let monitor = navigation_monitor.get_or_insert_with(Default::default);
            let revision = monitor.navigation_revision(ctx);
            if follower.checked.is_some_and(|checked| monitor.unaffected(
                checked, &follower.agent, follower.search_origin, destination,
            )) {
                follower.checked = Some(revision);
            }
            let displaced = follower.checked == Some(revision) && previous != Some(position)
                && follower.link_start.is_none() && (follower.waypoints.is_empty()
                    || (!follower.at_destination(position) && {
                        // A completed path has no steering corridor left. Stay
                        // near its snapped endpoint during a jump, but restart
                        // even for short horizontal moves outside the goal.
                        let remaining = &follower.waypoints[follower.index.saturating_sub(1)..];
                        let end = remaining[0].position;
                        (follower.index == follower.waypoints.len()
                            && (position[0] - end[0]).hypot(position[2] - end[2]) > 1e-5)
                            || follower.agent.off_route(ctx, monitor, follower.feet(position), remaining)
                    }));
            (follower.checked != Some(revision) || displaced).then(|| {
                // Mid-link positions can snap to the wrong floor. Recheck
                // the edge from its entrance, not from midair.
                let start = follower.link_start.map_or(position, |i| follower.waypoints[i].position);
                // Displacement invalidates progress, not the path itself.
                // Only reuse it when both the origin and revision still match.
                let reuse = (displaced && start == follower.search_origin)
                    .then(|| Rc::clone(&follower.waypoints));
                (follower.agent.clone(), start, destination, revision, reuse)
            })
        });
        (previous, compute, can_generate)
    };
    let computed = compute.map(|(agent, start, destination, revision, reuse)| {
        let shared = reuse.or_else(|| {
            let s = state.borrow();
            s.recent_followers.iter().rev().find_map(|source| {
                if source == id { return None; }
                let other = s.followers.get(source)?;
                (other.checked == Some(revision) && other.search_origin == start
                    && other.destination == Some(destination) && other.agent == agent)
                    .then(|| Rc::clone(&other.waypoints))
            })
        });
        let points = shared.unwrap_or_else(|| {
            #[cfg(test)]
            { state.borrow_mut().route_builds += 1; }
            let (status, points) = pathfinding::navigation_compute(ctx, &agent, start, destination);
            Rc::new(if status == "Success" { points } else { Vec::new() })
        });
        (revision, start, points)
    });
    let status = {
        let mut state = state.borrow_mut();
        if computed.is_some() {
            let recent = &mut state.recent_followers;
            let prior = recent.iter().position(|key| key == id).and_then(|i| recent.remove(i));
            if recent.len() >= 8 { recent.pop_front(); }
            recent.push_back(prior.unwrap_or_else(|| id.to_owned()));
        }
        let follower = state.followers.get_mut(id).unwrap();
        let mut sweep_start = previous;
        if let Some((revision, start, waypoints)) = computed {
            follower.search_origin = start;
            #[cfg(test)]
            { follower.searches += 1; }
            follower.checked = Some(revision);
            if waypoints.is_empty() {
                follower.link_start = None;
                follower.index = 0;
            } else {
                // The route is on the floor; Update may track the root.
                // A link recheck starts at the original entrance, not the
                // current body position, so retain its calibrated height.
                if follower.link_start.is_none() {
                    let offset = position[1] - waypoints[0].position[1];
                    follower.root_height = if (0.0..=follower.agent.height).contains(&offset) {
                        offset
                    } else { 0. };
                }
            }
            // Returning to the original start can produce the exact same
            // path. Its old cursor and sweep still belong to the prior trip.
            let restart = previous != Some(position) && follower.link_start.is_none();
            if !waypoints.is_empty() && (restart || follower.waypoints != waypoints) {
                sweep_start = None;
                if let Some(i) = follower.link_start.filter(|&i| {
                    waypoints.len() >= 2 && follower.waypoints.get(i..i+2) == waypoints.get(..2)
                }) {
                    follower.link_start = Some(0);
                    follower.index = follower.index.saturating_sub(i).min(waypoints.len());
                } else {
                    follower.link_start = None;
                    // Skip only an ordinary start, not an outgoing jump or link.
                    follower.index = usize::from(waypoints.len() > 1 && waypoints[0].action == "Walk");
                }
            }
            follower.waypoints = waypoints;
        }
        if follower.destination.is_none() {
            0
        } else if follower.waypoints.is_empty() {
            if can_generate { 5 } else { 1 }
        } else {
            follower.advance_walk(sweep_start, position);
            follower.route_status()
        }
    };
    follower_status(lua, ctx, id, status)?;
    Ok(MultiValue::new())
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn follower_next_position(
    lua: &Lua,
    _: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let state = state.borrow();
    let Some(follower) = state.followers.get(id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let Some(waypoint) = follower.waypoints.get(follower.index) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    Ok(MultiValue::from_vec(vec![lua_vec3(lua, waypoint.position)?]))
}

fn follower_next_waypoint(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let (waypoint, status) = {
        let mut state = state.borrow_mut();
        let Some(follower) = state.followers.get_mut(id) else {
            return Ok(MultiValue::from_vec(vec![Value::Nil]));
        };
        let Some(waypoint) = follower.waypoints.get(follower.index).cloned() else {
            return Ok(MultiValue::from_vec(vec![Value::Nil]));
        };
        follower.index = follower.index.saturating_add(1).min(follower.waypoints.len());
        (waypoint, follower.route_status())
    };
    follower_status(lua, ctx, id, status)?;
    Ok(MultiValue::from_vec(vec![follower_waypoint_value(lua, &waypoint)?]))
}

fn follower_waypoint_value(lua: &Lua, waypoint: &NavigationWaypoint) -> mlua::Result<Value> {
    let table = lua.create_table()?;
    table.set("position", lua_vec3(lua, waypoint.position)?)?;
    table.set("action", super::enums::enum_item(lua, "PathWaypointAction", waypoint.action)?)?;
    table.set("label", waypoint.label.as_str())?;
    Ok(Value::Table(table))
}

fn follower_previous_waypoint(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let (waypoint, status) = {
        let mut state = state.borrow_mut();
        let Some(follower) = state.followers.get_mut(id) else {
            return Ok(MultiValue::from_vec(vec![Value::Nil]));
        };
        if follower.index == 0 {
            return Ok(MultiValue::from_vec(vec![Value::Nil]));
        }
        follower.index -= 1;
        (follower.waypoints.get(follower.index).cloned(), follower.route_status())
    };
    let Some(waypoint) = waypoint else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    follower_status(lua, ctx, id, status)?;
    Ok(MultiValue::from_vec(vec![follower_waypoint_value(lua, &waypoint)?]))
}

fn follower_enter_link(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let linked = state(lua).borrow_mut().followers.get_mut(id).is_some_and(|follower| {
        if follower.link_start.is_some() || !follower.waypoints.get(follower.index)
            .is_some_and(|waypoint| matches!(waypoint.action, "Jump" | "Custom")) {
            return false;
        }
        follower.link_start = Some(follower.index);
        true
    });
    if linked {
        follower_status(lua, ctx, id, 3)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Boolean(linked)]))
}

fn follower_exit_link(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let status = state(lua).borrow_mut().followers.get_mut(id).and_then(|follower| {
        let entrance = follower.link_start.take()?;
        // Explicit waypoint reads may already have advanced past the entrance.
        // A position-only caller must not be sent back to the same link.
        follower.index = follower.index.max(entrance + 1).min(follower.waypoints.len());
        if let Some(position) = follower.position {
            follower.advance_walk(None, position);
        }
        Some(follower.route_status())
    });
    if let Some(status) = status {
        follower_status(lua, ctx, id, status)?;
    }
    Ok(MultiValue::new())
}

fn follower_reset(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let mut state = state.borrow_mut();
    {
        let follower = live_follower(&mut state, ctx, id)?;
        follower.destination = None;
        follower.root_height = 0.;
        follower.link_start = None;
        follower.checked = None;
        follower.position = None;
        follower.waypoints = Rc::default();
        follower.index = 0;
    }
    drop(state);
    follower_status(lua, ctx, id, 0)?;
    Ok(MultiValue::new())
}

fn register_runner(lua: &Lua, _: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let name = one_string(&args, "RegisterRunner")?;
    let runner = args
        .get(1)
        .and_then(|value| value.as_table())
        .ok_or_else(|| {
            mlua::Error::RuntimeError("RegisterRunner expects a runner dictionary".into())
        })?;
    let runner = values::to_json(lua, &Value::Table(runner.clone()))?;
    state(lua).borrow_mut().runners.insert(name, runner);
    Ok(MultiValue::new())
}

fn test_timeout(options: Option<&mlua::Table>) -> mlua::Result<f64> {
    let seconds = options.map(|table| table.get::<Option<f64>>("TimeoutSec")).transpose()?.flatten().unwrap_or(10.0);
    if seconds.is_finite() && seconds > 0.0 && seconds <= 60.0 {
        Ok(seconds)
    } else {
        Err(mlua::Error::RuntimeError("TimeoutSec must be in (0, 60]".into()))
    }
}

fn test_tags(options: Option<&mlua::Table>) -> mlua::Result<Vec<String>> {
    options.map(|table| table.get::<Option<Vec<String>>>("Tags")).transpose()?.flatten().map_or(Ok(Vec::new()), |tags| {
        if tags.len() <= 64 && tags.iter().all(|tag| tag.len() <= 128) {
            Ok(tags)
        } else {
            Err(mlua::Error::RuntimeError("test tags exceed their bounds".into()))
        }
    })
}

fn new_test_suite(lua: &Lua, ctx: &WorldRef, name: String, timeout_sec: f64, tags: Vec<String>) -> mlua::Result<Value> {
    let instance = world::create_internal_instance(lua, ctx, "TestSuite", None)?;
    let id = world::instance_id(&instance).ok_or_else(|| mlua::Error::RuntimeError("suite creation failed".into()))?;
    world::set_property(lua, ctx, &id, "SuiteName", Json::String(name.clone()))?;
    world::set_property(lua, ctx, &id, "TimeoutSec", Json::from(timeout_sec))?;
    state(lua).borrow_mut().suites.insert(id.clone(), TestSuiteState { name, timeout_sec, tests: Vec::new(), tags });
    Ok(instance)
}

fn register_suite(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let name = one_string(&args, "RegisterSuite")?;
    let options = args.get(1).and_then(|value| value.as_table());
    let instance = new_test_suite(lua, ctx, name, test_timeout(options)?, test_tags(options)?)?;
    Ok(MultiValue::from_vec(vec![instance]))
}

fn register_test_case(
    lua: &Lua,
    ctx: &WorldRef,
    suite_id: Option<&str>,
    args: &MultiValue,
) -> mlua::Result<MultiValue> {
    let name = args.front().and_then(|value| value.as_string()).map(|value| value.to_str().map(|text| text.to_owned())).transpose()?
        .ok_or_else(|| mlua::Error::RuntimeError("RegisterTest expects a test name".into()))?;
    let callback = args.get(1).and_then(|value| value.as_function()).cloned()
        .ok_or_else(|| mlua::Error::RuntimeError("RegisterTest expects a callback".into()))?;
    let options = args.get(2).and_then(|value| value.as_table());
    let timeout_override = options.map(|table| table.get::<Option<f64>>("TimeoutSec")).transpose()?.flatten();
    let tags = test_tags(options)?;
    let requested_suite = options.and_then(|table| table.get::<Option<String>>("SuiteName").ok()).flatten();
    let suite_instance = if let Some(id) = suite_id {
        world::instance(lua, ctx, id)?
    } else if let Some(suite) = options.and_then(|table| table.get::<Option<Value>>("Suite").ok()).flatten() {
        suite
    } else {
        let state = state(lua);
        let existing = state.borrow().suites.iter().find(|(_, suite)| Some(&suite.name) == requested_suite.as_ref()).map(|(id, _)| id.clone());
        if let Some(id) = existing.or_else(|| requested_suite.is_none().then(|| state.borrow().suites.keys().next().cloned()).flatten()) {
            world::instance(lua, ctx, &id)?
        } else {
            new_test_suite(lua, ctx, requested_suite.unwrap_or_else(|| "Default".into()), if timeout_override.is_some() { test_timeout(options)? } else { 10.0 }, Vec::new())?
        }
    };
    let suite_instance_id = world::instance_id(&suite_instance).ok_or_else(|| mlua::Error::RuntimeError("RegisterTest requires a TestSuite".into()))?;
    let suite = state(lua).borrow().suites.get(&suite_instance_id).cloned()
        .ok_or_else(|| mlua::Error::RuntimeError("RegisterTest requires a registered TestSuite".into()))?;
    let timeout_sec = if timeout_override.is_some() { test_timeout(options)? } else { suite.timeout_sec };
    let mut test_id = format!("{}/{}", suite.name, name);
    let mut suffix = 2;
    while state(lua).borrow().test_cases.contains_key(&test_id) {
        test_id = format!("{}/{name}#{suffix}", suite.name);
        suffix += 1;
    }
    let instance = world::create_internal_instance(lua, ctx, "TestCase", None)?;
    let instance_id = world::instance_id(&instance).ok_or_else(|| mlua::Error::RuntimeError("test case creation failed".into()))?;
    for (key, value) in [
        ("SuiteName", Json::String(suite.name.clone())),
        ("TestName", Json::String(name.clone())),
        ("TestId", Json::String(test_id.clone())),
        ("TimeoutSec", Json::from(timeout_sec)),
    ] {
        world::set_property(lua, ctx, &instance_id, key, value)?;
    }
    let case = TestCaseState {
        instance_id: instance_id.clone(), result_instance_id: None, suite_name: suite.name, test_name: name,
        callback, timeout_sec, tags, status: "Pass".into(), failures: Vec::new(), passed_checks: 0,
        failed_checks: 0, skip_reason: String::new(), uncaught_error: String::new(), duration: 0.0,
    };
    let state = state(lua);
    let mut state = state.borrow_mut();
    state.test_cases.insert(test_id.clone(), case);
    state.suites.get_mut(&suite_instance_id).expect("registered suite").tests.push(test_id);
    Ok(MultiValue::from_vec(vec![instance]))
}

fn register_test_service(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    register_test_case(lua, ctx, None, &args)
}

fn register_test_suite(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    register_test_case(lua, ctx, Some(id), &args)
}

fn test_case_assert(lua: &Lua, _: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let condition = args.front().and_then(|value| value.as_boolean()).unwrap_or(false);
    let description = args.get(1).and_then(|value| value.as_string()).map(|value| value.to_str().map(|text| text.to_owned())).transpose()?.unwrap_or_else(|| "assertion failed".into());
    let state = state(lua);
    let mut state = state.borrow_mut();
    let case = state.test_cases.values_mut().find(|case| case.instance_id == id).ok_or_else(|| mlua::Error::RuntimeError("unknown TestCase".into()))?;
    if condition {
        case.passed_checks += 1;
    } else {
        case.failed_checks += 1;
        case.status = "Fail".into();
        case.failures.push(json!({"message":description,"matcher":"Assert","line":args.get(2).and_then(|value| value.as_integer()).unwrap_or(0)}));
    }
    Ok(MultiValue::new())
}

fn test_case_message(_: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let message = args.front().and_then(|value| value.as_string()).map(|value| value.to_str().map(|text| text.to_owned())).transpose()?.unwrap_or_default();
    let mut world = ctx.borrow_mut();
    let output = world.effects.entry("test_output").or_insert_with(|| Json::Array(Vec::new()));
    output.as_array_mut().expect("test output array").push(Json::String(message));
    Ok(MultiValue::new())
}

fn test_case_tags(lua: &Lua, _: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let state = state.borrow();
    let tags = state.suites.get(id).map(|suite| suite.tags.clone())
        .or_else(|| state.test_cases.values().find(|case| case.instance_id == id).map(|case| case.tags.clone()))
        .or_else(|| state.test_cases.values().find(|case| case.result_instance_id.as_deref() == Some(id)).map(|case| case.tags.clone()))
        .unwrap_or_default();
    Ok(MultiValue::from_vec(vec![values::from_json(lua, &Json::from(tags))?]))
}

fn test_result_failures(lua: &Lua, _: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let failures = state(lua).borrow().test_cases.values().find(|case| case.result_instance_id.as_deref() == Some(id)).map(|case| case.failures.clone()).unwrap_or_default();
    Ok(MultiValue::from_vec(vec![values::from_json(lua, &Json::Array(failures))?]))
}

fn test_run_get_tests(lua: &Lua, ctx: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let result_ids = state(lua).borrow().last_run.clone();
    let results = lua.create_table_with_capacity(result_ids.len(), 0)?;
    for (index, id) in result_ids.into_iter().enumerate() {
        results.set(index + 1, world::instance(lua, ctx, &id)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(results)]))
}

fn run_tests(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let filter = args.front().and_then(|value| value.as_table());
    let suite_filter = filter.and_then(|table| table.get::<Option<String>>("SuiteName").ok()).flatten();
    let test_filter = filter.and_then(|table| table.get::<Option<String>>("TestName").ok()).flatten();
    let case_ids = state(lua).borrow().test_cases.iter().filter(|(_, case)| {
        suite_filter.as_ref().is_none_or(|name| &case.suite_name == name)
            && test_filter.as_ref().is_none_or(|name| &case.test_name == name)
    }).map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let started = Instant::now();
    let mut passed = 0;
    let mut failed = 0;
    let mut skipped = 0;
    let mut timed_out = 0;
    let mut result_ids = Vec::new();
    for test_id in case_ids {
        let case = state(lua).borrow().test_cases.get(&test_id).cloned().expect("registered test case");
        let result = world::create_internal_instance(lua, ctx, "TestResult", None)?;
        let result_id = world::instance_id(&result).ok_or_else(|| mlua::Error::RuntimeError("test result creation failed".into()))?;
        result_ids.push(result_id.clone());
        {
            let state = state(lua);
            let mut state = state.borrow_mut();
            state.active_test = Some(test_id.clone());
            let case = state.test_cases.get_mut(&test_id).expect("registered test case");
            case.result_instance_id = Some(result_id.clone());
            case.status = "Pass".into();
            case.failures.clear();
            case.passed_checks = 0;
            case.failed_checks = 0;
            case.uncaught_error.clear();
            case.skip_reason.clear();
        }
        let case_started = Instant::now();
        let outcome = super::scheduler::callback_with_timeout(
            lua,
            case.callback,
            MultiValue::from_vec(vec![world::instance(lua, ctx, &case.instance_id)?]),
            Duration::from_secs_f64(case.timeout_sec),
        );
        let elapsed = case_started.elapsed().as_secs_f64();
        let case = {
            let state = state(lua);
            let mut state = state.borrow_mut();
            state.active_test = None;
            let case = state.test_cases.get_mut(&test_id).expect("registered test case");
            case.duration = elapsed;
            match outcome {
                Ok(super::scheduler::TaskOutcome::Completed(_)) => {}
                Ok(super::scheduler::TaskOutcome::TimedOut(message)) => {
                    case.status = "TimedOut".into();
                    case.uncaught_error = message;
                }
                Ok(super::scheduler::TaskOutcome::Cancelled) => case.status = "Cancelled".into(),
                Ok(super::scheduler::TaskOutcome::Yielded(_)) => {}
                Ok(super::scheduler::TaskOutcome::Error(message)) | Err(mlua::Error::RuntimeError(message)) => {
                    case.status = "Fail".into();
                    case.uncaught_error = message;
                }
                Err(error) => {
                    case.status = "Fail".into();
                    case.uncaught_error = error.to_string();
                }
            }
            case.clone()
        };
        match case.status.as_str() {
            "Pass" => passed += 1,
            "Skipped" => skipped += 1,
            "TimedOut" => timed_out += 1,
            _ => failed += 1,
        }
        let status = values::to_json(lua, &enum_value(lua, "TestCaseStatus", &case.status, 0)?)?;
        for (key, value) in [
            ("SuiteName", Json::String(case.suite_name.clone())),
            ("TestName", Json::String(case.test_name.clone())),
            ("TestId", Json::String(test_id.clone())),
            ("Duration", Json::from(case.duration)),
            ("FailedChecks", Json::from(case.failed_checks)),
            ("PassedChecks", Json::from(case.passed_checks)),
            ("SkipReason", Json::String(case.skip_reason.clone())),
            ("UncaughtError", Json::String(case.uncaught_error.clone())),
            ("Status", status),
        ] {
            world::set_property(lua, ctx, &result_id, key, value)?;
        }
    }
    let total = result_ids.len() as i64;
    let status = if total == 0 { "NoTests" } else if failed + timed_out > 0 { "Fail" } else { "Pass" };
    let run = world::create_internal_instance(lua, ctx, "TestRunResult", None)?;
    let run_id = world::instance_id(&run).ok_or_else(|| mlua::Error::RuntimeError("test run creation failed".into()))?;
    for (key, value) in [
        ("Duration", Json::from(started.elapsed().as_secs_f64())),
        ("Failed", Json::from(failed)),
        ("Passed", Json::from(passed)),
        ("Skipped", Json::from(skipped)),
        ("TimedOut", Json::from(timed_out)),
        ("Total", Json::from(total)),
        ("Cancelled", Json::from(0)),
        ("Unsupported", Json::from(0)),
        ("Summary", Json::String(format!("{passed} passed, {failed} failed, {timed_out} timed out, {skipped} skipped"))),
        ("Status", values::to_json(lua, &enum_value(lua, "TestRunStatus", status, 0)?)?),
    ] {
        world::set_property(lua, ctx, &run_id, key, value)?;
    }
    state(lua).borrow_mut().last_run = result_ids;
    Ok(MultiValue::from_vec(vec![run]))
}

fn declare_test(lua: &Lua, _: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let test = args
        .front()
        .and_then(|value| value.as_table())
        .ok_or_else(|| mlua::Error::RuntimeError("DeclareTest expects a test dictionary".into()))?;
    let test = values::to_json(lua, &Value::Table(test.clone()))?;
    let id = test
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or("test")
        .to_owned();
    state(lua).borrow_mut().tests.insert(id.clone(), test);
    Ok(MultiValue::from_vec(vec![Value::String(
        lua.create_string(id)?,
    )]))
}

fn discovery_is_open(lua: &Lua, _: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let open = !state(lua).borrow().tests.is_empty();
    Ok(MultiValue::from_vec(vec![Value::Boolean(open)]))
}

fn discovery_report_error(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let source = args
        .front()
        .and_then(|v| world::instance_id_in(v, ctx))
        .ok_or_else(|| mlua::Error::RuntimeError("ReportError expects a local Instance".into()))?;
    let message = args
        .get(1)
        .and_then(|value| value.as_string())
        .ok_or_else(|| mlua::Error::RuntimeError("ReportError expects a message string".into()))?
        .to_str()?.to_owned();
    let id = format!("{source}:{message}");
    state(lua).borrow_mut().tests.insert(
        id.clone(),
        json!({"name":id,"status":"Failed","error":message}),
    );
    Ok(MultiValue::from_vec(vec![Value::String(
        lua.create_string(id)?,
    )]))
}

fn tests_get(lua: &Lua, _: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let array = lua.create_table()?;
    for (index, test) in state.borrow().tests.values().enumerate() {
        array.set(index + 1, values::from_json(lua, test)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(array)]))
}

fn tests_result(lua: &Lua, _: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let id = one_string(&args, "ReportResult")?;
    let result = args
        .get(1)
        .and_then(|value| value.as_table())
        .ok_or_else(|| {
            mlua::Error::RuntimeError("ReportResult expects a result dictionary".into())
        })?;
    let result = values::to_json(lua, &Value::Table(result.clone()))?;
    state(lua).borrow_mut().tests.insert(id, result);
    Ok(MultiValue::new())
}

fn tests_started(lua: &Lua, _: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let id = one_string(&args, "ReportStarted")?;
    state(lua)
        .borrow_mut()
        .tests
        .insert(id.clone(), json!({"name":id,"status":"Running"}));
    Ok(MultiValue::new())
}

fn preview_meshes(_lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Json> {
    Ok(json!({
        "cage": world::get_property(ctx, id, "CageMeshContent")?,
        "reference": world::get_property(ctx, id, "ReferenceMeshContent")?,
        "hsr": world::get_property(ctx, id, "HSRContent")?,
        "bake": world::get_property(ctx, id, "HSRData")?,
    }))
}

fn preview_token(args: &MultiValue, method: &str) -> mlua::Result<i32> {
    args.front()
        .and_then(|value| match value {
            Value::Integer(value) => Some(*value as i32),
            Value::Number(value) => Some(*value as i32),
            _ => None,
        })
        .ok_or_else(|| mlua::Error::RuntimeError(format!("{method} expects a preview token")))
}

fn preview_begin(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    expect_class(ctx, id, "WrapLayer", "BeginReferenceFaceBindingPreview")?;
    let meshes = preview_meshes(lua, ctx, id)?;
    let hsr = world::get_property(ctx, id, "HSRData")?;
    let bake = super::wrap_preview::binary_value(&hsr)
        .and_then(|bytes| super::wrap_preview::parse_publish_skinning(&bytes));
    let state = state(lua);
    let mut state = state.borrow_mut();
    state.previews.retain(|_, preview| preview.instance_id != id);
    state.next_preview = if state.next_preview == i32::MAX { 1 } else { state.next_preview + 1 };
    let token = state.next_preview;
    state.previews.insert(token, PreviewState { instance_id: id.to_owned(), meshes, bake, loaded: None, deformed: None, pending: None, load_error: None });
    Ok(MultiValue::from_vec(vec![Value::Integer(token.into())]))
}

fn preview_cancel(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    expect_class(ctx, id, "WrapLayer", "CancelReferenceFaceBindingPreview")?;
    let token = preview_token(&args, "CancelReferenceFaceBindingPreview")?;
    let state = state(lua);
    let mut state = state.borrow_mut();
    let cancelled = state.previews.get(&token).is_some_and(|preview| preview.instance_id == id)
        && state.previews.remove(&token).is_some();
    Ok(MultiValue::from_vec(vec![Value::Boolean(cancelled)]))
}

fn preview_reference(value: &Json, kind: &str) -> mlua::Result<String> {
    if let Some(reference) = value.as_str().filter(|reference| !reference.is_empty()) {
        return Ok(reference.to_owned());
    }
    let content = value.get("$content").and_then(Json::as_object)
        .filter(|content| content.get("source_type").and_then(Json::as_i64) == Some(1));
    let hex = content.and_then(|content| content.get("uri_hex")).and_then(Json::as_str)
        .ok_or_else(|| mlua::Error::RuntimeError(format!("WrapLayer requires a nonempty {kind} mesh")))?;
    if hex.len() % 2 != 0 {
        return Err(mlua::Error::RuntimeError(format!("WrapLayer {kind} mesh URI is invalid")));
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks_exact(2) {
        let pair = std::str::from_utf8(pair).map_err(mlua::Error::external)?;
        bytes.push(u8::from_str_radix(pair, 16).map_err(mlua::Error::external)?);
    }
    let reference = String::from_utf8(bytes).map_err(mlua::Error::external)?;
    if reference.is_empty() {
        return Err(mlua::Error::RuntimeError(format!("WrapLayer requires a nonempty {kind} mesh")));
    }
    Ok(reference)
}

pub(crate) fn preview_asset_token(value: Option<&Json>) -> Option<i32> {
    let token = value?.as_str()?.strip_prefix("rbxtemp://wrap-preview/")?;
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

pub(crate) fn preview_asset(lua: &Lua, value: &Json) -> Option<Json> {
    let token = preview_asset_token(Some(value))?;
    state(lua).borrow().previews.get(&token)?.deformed.as_ref().map(|mesh| mesh.mesh_value())
}

fn preview_batch(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    expect_class(ctx, id, "WrapLayer", "PreviewReferenceFaceBindingBatch")?;
    let token = preview_token(&args, "PreviewReferenceFaceBindingBatch")?;
    let operations = args
        .get(1)
        .and_then(|value| value.as_table())
        .ok_or_else(|| mlua::Error::RuntimeError("PreviewReferenceFaceBindingBatch expects an operations array".into()))?;
    let valid_index = |value: Value| match value {
        Value::Integer(value) if (0..=u32::MAX as i64).contains(&value) => Some(value as u32),
        Value::Number(value) if value.is_finite() && value.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(&value) => Some(value as u32),
        _ => None,
    };
    let mut parsed = Vec::new();
    let mut operation_count = 0usize;
    let mut vertex_count = 0usize;
    for (index, operation) in operations.sequence_values::<mlua::Table>().enumerate() {
        let operation = operation?;
        operation_count += 1;
        if operation_count > 4096 {
            return Err(mlua::Error::RuntimeError("PreviewReferenceFaceBindingBatch exceeds the operation limit".into()));
        }
        let vertices = operation.get::<mlua::Table>("VertexIndices")
            .map_err(|_| mlua::Error::RuntimeError(format!("operations[{}].VertexIndices must be an array", index + 1)))?;
        let mut operation_vertices = Vec::new();
        for vertex in vertices.sequence_values::<Value>() {
            let vertex = vertex?;
            let Some(vertex) = valid_index(vertex) else {
                return Err(mlua::Error::RuntimeError(format!("operations[{}].VertexIndices contains an invalid vertex", index + 1)));
            };
            operation_vertices.push(vertex);
        }
        vertex_count = vertex_count.checked_add(operation_vertices.len())
            .filter(|count| *count <= 1_000_000)
            .ok_or_else(|| mlua::Error::RuntimeError("PreviewReferenceFaceBindingBatch exceeds the vertex limit".into()))?;
        let Some(face) = valid_index(operation.get::<Value>("ReferenceFaceIndex")?) else {
            return Err(mlua::Error::RuntimeError(format!("operations[{}].ReferenceFaceIndex must be a nonnegative integer", index + 1)));
        };
        let weight = match operation.get::<Value>("Weight")? {
            Value::Integer(value) => value as f32,
            Value::Number(value) if value.is_finite() => value as f32,
            _ => return Err(mlua::Error::RuntimeError(format!("operations[{}].Weight must be finite", index + 1))),
        };
        parsed.push(super::wrap_preview::ReferenceOperation { vertices: operation_vertices, face, weight });
    }
    if operation_count == 0 {
        return Err(mlua::Error::RuntimeError("WrapLayer:PreviewReferenceFaceBindingBatch needs at least one operation".into()));
    }
    let meshes = preview_meshes(lua, ctx, id)?;
    let state = state(lua);
    let mut state = state.borrow_mut();
    let Some(preview) = state.previews.get_mut(&token).filter(|preview| preview.instance_id == id) else {
        return Err(mlua::Error::RuntimeError("WrapLayer:PreviewReferenceFaceBindingBatch was given a token that is not the open preview's".into()));
    };
    if preview.meshes != meshes {
        return Err(mlua::Error::RuntimeError("WrapLayer:PreviewReferenceFaceBindingBatch found the layer's meshes changed while it loaded them".into()));
    }
    if preview.bake.is_none() {
        return Err(mlua::Error::RuntimeError("WrapLayer:PreviewReferenceFaceBindingBatch found no publish-time skinning bake in the layer's HSR data".into()));
    }
    if let Some(error) = &preview.load_error {
        return Err(mlua::Error::RuntimeError(format!("WrapLayer:PreviewReferenceFaceBindingBatch {error}")));
    }
    if preview.loaded.is_some() {
        let (cage, reference) = preview.loaded.as_ref().expect("loaded preview meshes");
        let bake = preview.bake.as_mut().expect("validated preview bake");
        let deformed = super::wrap_preview::apply_operations(cage, reference, bake, &parsed)
            .map_err(|error| mlua::Error::RuntimeError(format!("WrapLayer:PreviewReferenceFaceBindingBatch {error}")))?;
        preview.deformed = Some(deformed);
        let parent = ctx.borrow().nodes.parent(id).flatten()
            .filter(|parent| ctx.borrow().nodes.class_name(parent) == Some("MeshPart"));
        if let Some(parent) = parent {
            world::set_property(lua, ctx, &parent, "MeshContent", Json::String(format!("rbxtemp://wrap-preview/{token}")))?;
        }
        return Ok(MultiValue::from_vec(vec![Value::Boolean(true)]));
    }
    if preview.pending.is_some() {
        return Ok(MultiValue::from_vec(vec![Value::Boolean(false)]));
    }
    let cage = preview_reference(&preview.meshes["cage"], "render")?;
    let reference = preview_reference(&preview.meshes["reference"], "reference")?;
    let backend = lua.app_data_ref::<std::sync::Arc<dyn crate::animation_assets::AnimationBackend>>()
        .ok_or_else(|| mlua::Error::RuntimeError("WrapLayer asset backend is unavailable".into()))?.clone();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("wrap-preview-meshes".into()).spawn(move || {
        let result = (|| {
            let cage_bytes = backend.platform_mesh_bytes(&cage).map_err(|error| format!("could not load the render mesh: {error}"))?;
            let cage = crate::render_assets::decode_mesh(&cage_bytes).map_err(|error| format!("could not decode the render mesh: {error}"))?;
            let reference_bytes = backend.platform_mesh_bytes(&reference).map_err(|error| format!("could not load the reference mesh: {error}"))?;
            let reference = crate::render_assets::decode_mesh(&reference_bytes).map_err(|error| format!("could not decode the reference mesh: {error}"))?;
            Ok((cage, reference))
        })();
        let _ = sender.send(result);
    }).map_err(mlua::Error::external)?;
    preview.pending = Some(PreviewMeshLoad { receiver, deadline: Instant::now() + Duration::from_secs(30) });
    Ok(MultiValue::from_vec(vec![Value::Boolean(false)]))
}

fn export_gltf(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let instances = args
        .front()
        .and_then(|value| value.as_table())
        .ok_or_else(|| {
            mlua::Error::RuntimeError("Content export requires a nonempty instance array".into())
        })?;
    let format = args.get(1).and_then(enum_number).unwrap_or(0);
    if format != 0 {
        return Err(mlua::Error::RuntimeError(
            "This build supports only Enum.ContentExportFormat.Gltf".into(),
        ));
    }
    let mut parts = Vec::new();
    for instance in instances.sequence_values::<Value>() {
        let instance = instance?;
        let id = world::instance_id(&instance).ok_or_else(|| {
            mlua::Error::RuntimeError(
                "Content export instances must belong to the current DataModel".into(),
            )
        })?;
        if world::is_a(ctx, &id, "BasePart") {
            let size = json_vec3(&world::get_property(ctx, &id, "Size")?)?;
            let position = json_vec3(&world::get_property(ctx, &id, "Position")?)?;
            let name = world::get_property(ctx, &id, "Name")?
                .as_str()
                .unwrap_or("Part")
                .to_owned();
            parts.push((name, size, position));
        }
    }
    if parts.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "Content export requires a nonempty instance array".into(),
        ));
    }
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let cube = [
        [-0.5, -0.5, -0.5],
        [0.5, -0.5, -0.5],
        [0.5, 0.5, -0.5],
        [-0.5, 0.5, -0.5],
        [-0.5, -0.5, 0.5],
        [0.5, -0.5, 0.5],
        [0.5, 0.5, 0.5],
        [-0.5, 0.5, 0.5],
    ];
    let triangles = [
        0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 1, 5, 6, 1, 6, 2, 2, 6, 7, 2, 7, 3,
        3, 7, 4, 3, 4, 0,
    ];
    for (_, _size, _) in &parts {
        let base = positions.len() as u16;
        positions.extend_from_slice(&cube);
        indices.extend_from_slice(&triangles.map(|index| base + index));
    }
    let mut bytes = Vec::new();
    for position in positions
        .iter()
        .flat_map(|position| position.map(|component| component as f32))
    {
        bytes.extend_from_slice(&position.to_le_bytes());
    }
    for index in &indices {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    let nodes = parts
        .iter()
        .enumerate()
        .map(|(index, (name, size, position))| {
            json!({
                "name": name,
                "mesh": index,
                "scale": size,
                "translation": position,
            })
        })
        .collect::<Vec<_>>();
    let meshes = parts
        .iter()
        .map(|_| json!({"primitives":[{"attributes":{"POSITION":0},"indices":1,"mode":4}]}))
        .collect::<Vec<_>>();
    let document = json!({
        "asset": {"version":"2.0","generator":"Rove"},
        "scene": 0,
        "scenes": [{"nodes":(0..parts.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes,
        "buffers": [{"byteLength":bytes.len(),"uri":format!("data:application/octet-stream;base64,{}", STANDARD.encode(&bytes))}],
        "bufferViews": [
            {"buffer":0,"byteOffset":0,"byteLength":positions.len()*12,"target":34962},
            {"buffer":0,"byteOffset":positions.len()*12,"byteLength":indices.len()*2,"target":34963}
        ],
        "accessors": [
            {"bufferView":0,"componentType":5126,"count":positions.len(),"type":"VEC3"},
            {"bufferView":1,"componentType":5123,"count":indices.len(),"type":"SCALAR"}
        ]
    });
    let bytes = serde_json::to_vec(&document).map_err(mlua::Error::external)?;
    let result = lua.create_table()?;
    result.set("format", enum_value(lua, "ContentExportFormat", "Gltf", 0)?)?;
    result.set("buffer", Value::Buffer(lua.create_buffer(bytes)?))?;
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

fn model_serializer(lua: &Lua, object: Value, path: &str) -> mlua::Result<(Function, MultiValue)> {
    let save: Function = lua.globals().get("synsaveinstance")?;
    let options = lua.create_table()?;
    options.set("FilePath", path)?;
    options.set("Binary", true)?;
    options.set("ReadMe", false)?;
    options.set("Decompile", false)?;
    options.set("ShowStatus", false)?;
    Ok((save, MultiValue::from_vec(vec![object, Value::Table(options)])))
}

fn asset_id_uri(text: &str) -> Option<u64> {
    text.strip_prefix("rbxassetid://")?.parse::<u64>().ok().filter(|id| *id > 0)
}

fn update_target_id(lua: &Lua, value: &Value) -> mlua::Result<Option<u64>> {
    let text = match value {
        Value::String(text) => text.to_str()?.to_string(),
        _ => {
            let encoded = values::to_json(lua, value)?;
            let content = encoded.get("$content").and_then(Json::as_object)
                .filter(|content| content.get("source_type").and_then(Json::as_i64) == Some(1));
            let hex = content.and_then(|content| content.get("uri_hex")).and_then(Json::as_str)
                .ok_or_else(|| mlua::Error::RuntimeError("option 'UpdateTarget' must be a Content that holds an rbxassetid URI".into()))?;
            let mut bytes = Vec::new();
            for pair in hex.as_bytes().chunks_exact(2) {
                let pair = std::str::from_utf8(pair).map_err(mlua::Error::external)?;
                bytes.push(u8::from_str_radix(pair, 16).map_err(mlua::Error::external)?);
            }
            String::from_utf8(bytes).map_err(mlua::Error::external)?
        }
    };
    asset_id_uri(&text).ok_or_else(|| mlua::Error::RuntimeError("option 'UpdateTarget' must name a positive asset ID".into())).map(Some)
}

fn create_platform_content(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    if ctx.borrow().nodes.class_name(id) != Some("AssetService") {
        return Err(mlua::Error::RuntimeError("CreatePlatformContentAsync requires AssetService".into()));
    }
    let object = args.front().cloned().unwrap_or(Value::Nil);
    let object_id = world::instance_id(&object).ok_or_else(|| mlua::Error::RuntimeError("object must be an Instance".into()))?;
    let asset_type = args.get(1).and_then(enum_number).ok_or_else(|| mlua::Error::RuntimeError("assetType must be Enum.AssetType".into()))?;
    if !matches!(asset_type, 1 | 3 | 4 | 10 | 24 | 38) {
        return Err(mlua::Error::RuntimeError("only Decal, Sound, SpecialMesh, Model, Package, and Place objects have an encoder".into()));
    }
    let options = args.get(2).and_then(|value| value.as_table()).cloned();
    if let Some(table) = &options {
        for pair in table.clone().pairs::<String, Value>() {
            let (key, _) = pair?;
            if !matches!(key.as_str(), "Name" | "Description" | "CreatorType" | "CreatorId" | "IsPackage" | "UpdateTarget") {
                return Err(mlua::Error::RuntimeError(format!("unknown platform content option: {key}")));
            }
        }
    }
    let update_target = match options.as_ref().map(|table| table.get::<Option<Value>>("UpdateTarget")).transpose()?.flatten() {
        Some(value) => update_target_id(lua, &value)?,
        None => None,
    };
    let creator_type = match options.as_ref().map(|table| table.get::<Option<Value>>("CreatorType")).transpose()?.flatten() {
        Some(value) => enum_number(&value).ok_or_else(|| mlua::Error::RuntimeError("option 'CreatorType' expects Enum.AssetCreatorType".into()))?,
        None => 0,
    };
    let creator_id = options.as_ref().map(|table| table.get::<Option<u64>>("CreatorId")).transpose()?.flatten().filter(|id| *id > 0)
        .ok_or_else(|| mlua::Error::RuntimeError("option 'CreatorId' expects a positive integer".into()))?;
    if !matches!(creator_type, 0 | 1) {
        return Err(mlua::Error::RuntimeError("option 'CreatorType' must be User or Group".into()));
    }
    let is_package = options.as_ref().map(|table| table.get::<Option<bool>>("IsPackage")).transpose()?.flatten().unwrap_or(false);
    if is_package && asset_type != 10 {
        return Err(mlua::Error::RuntimeError("option 'IsPackage' applies only to Model assets".into()));
    }
    let name = options.as_ref().map(|table| table.get::<Option<String>>("Name")).transpose()?.flatten()
        .or_else(|| ctx.borrow().nodes.header_name(&object_id).map(|name| name.to_string()))
        .filter(|name| !name.is_empty() && name.len() <= 1024)
        .ok_or_else(|| mlua::Error::RuntimeError("option 'Name' can't be empty".into()))?;
    let description = options.as_ref().map(|table| table.get::<Option<String>>("Description")).transpose()?.flatten()
        .unwrap_or_else(|| "Created with CreatePlatformContentAsync".into());
    let account = lua.app_data_ref::<std::sync::Arc<std::sync::Mutex<crate::allocation::RobloxSession>>>()
        .ok_or_else(|| mlua::Error::RuntimeError("CreatePlatformContentAsync requires an authenticated session".into()))?.clone();
    let request_id = {
        let state = state(lua);
        let mut state = state.borrow_mut();
        state.next_platform_request = state.next_platform_request.wrapping_add(1).max(1);
        state.next_platform_request
    };
    let additional_parameters = match asset_type {
        4 => Some(json!({"DirectUploadMesh":"true"})),
        10 => Some(json!({"PublishAsPackage":if is_package { "true" } else { "false" }})),
        _ => None,
    };
    let request = crate::platform_content::PlatformContentRequest {
        asset_type: asset_type.into(), name, description, creator_type: creator_type.into(), creator_id, bytes: Vec::new(), additional_parameters, update_target,
    };
    if matches!(asset_type, 1 | 3 | 4) {
        let (required_class, property) = match asset_type {
            1 => ("Decal", "Texture"),
            3 => ("Sound", "SoundId"),
            4 => ("SpecialMesh", "MeshId"),
            _ => unreachable!(),
        };
        if ctx.borrow().nodes.class_name(&object_id) != Some(required_class) {
            return Err(mlua::Error::RuntimeError(format!("{required_class} object and valid content are required")));
        }
        let reference = world::get_property(ctx, &object_id, property)?;
        let reference = reference.as_str().ok_or_else(|| mlua::Error::RuntimeError(format!("{property} must be an asset URI")))?.to_owned();
        let backend = lua.app_data_ref::<std::sync::Arc<dyn crate::animation_assets::AnimationBackend>>()
            .ok_or_else(|| mlua::Error::RuntimeError("asset backend is unavailable".into()))?.clone();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let thread = lua.current_thread();
        super::scheduler::park(lua, &thread)?;
        std::thread::Builder::new().name("roblox-platform-content".into()).spawn(move || {
            let result = match asset_type {
                1 => backend.platform_image_bytes(&reference),
                3 => backend.platform_audio_bytes(&reference),
                4 => backend.platform_mesh_bytes(&reference),
                _ => unreachable!(),
            }.map_err(|error| error.to_string())
                .and_then(|bytes| {
                    let mut session = account.lock().map_err(|_| "asset session is unavailable".to_owned())?;
                    let mut request = request;
                    request.bytes = bytes;
                    crate::platform_content::create_platform_content(&mut session, request)
                        .map_err(|error| error.to_string())
                });
            let _ = sender.send(result);
        }).map_err(mlua::Error::external)?;
        state(lua).borrow_mut().platform_requests.insert(request_id, PendingPlatform {
            thread, receiver, deadline: Instant::now() + Duration::from_secs(30),
        });
        return Ok(MultiValue::from_vec(vec![Value::Integer(request_id as i64)]));
    }
    let (worker, args) = model_serializer(lua, object, &format!("platform-upload-{request_id}.rbxm"))?;
    let job = super::scheduler::enqueue_with_policy(lua, worker, args, super::scheduler::TaskPolicy::default())?;
    let thread = lua.current_thread();
    super::scheduler::park(lua, &thread)?;
    state(lua).borrow_mut().platform_serializations.insert(request_id, PendingSerialization {
        thread, job, account, request: Some(request), path: format!("platform-upload-{request_id}.rbxm"), deadline: Instant::now() + Duration::from_secs(30),
    });
    Ok(MultiValue::from_vec(vec![Value::Integer(request_id as i64)]))
}

fn platform_content_getter(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.class_name(id) != Some("AssetService") {
        return Ok(None);
    }
    let weak = Rc::downgrade(ctx);
    let id = id.to_owned();
    let begin = lua.create_function(move |lua, mut args: MultiValue| {
        let ctx = weak.upgrade().ok_or_else(|| mlua::Error::RuntimeError("world has been released".into()))?;
        let _receiver = args.pop_front();
        create_platform_content(lua, &ctx, &id, args)
    })?;
    Ok(Some(Value::Function(super::closures::register_then_yield(lua, begin, "CreatePlatformContentAsync")?)))
}

fn pump_previews(state: &Rc<RefCell<State>>) {
    let now = Instant::now();
    for preview in state.borrow_mut().previews.values_mut() {
        let outcome = match &preview.pending {
            Some(pending) => match pending.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) if pending.deadline > now => None,
                Err(std::sync::mpsc::TryRecvError::Empty) => Some(Err("mesh loading timed out".into())),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("mesh loading worker stopped".into())),
            },
            None => None,
        };
        let Some(outcome) = outcome else { continue };
        preview.pending = None;
        match outcome {
            Ok(meshes) => preview.loaded = Some(meshes),
            Err(error) => preview.load_error = Some(error),
        }
    }
}

pub(super) fn tick(lua: &Lua, _: &WorldRef) -> mlua::Result<()> {
    let Some(state) = lua.app_data_ref::<Rc<RefCell<State>>>() else {
        return Ok(());
    };
    pump_previews(&state);
    if state.borrow().platform_serializations.is_empty() && state.borrow().platform_requests.is_empty() {
        return Ok(());
    }
    let now = Instant::now();
    let scheduler = lua.app_data_ref::<super::scheduler::SchedulerRef>().map(|scheduler| scheduler.clone())
        .ok_or_else(|| mlua::Error::RuntimeError("platform upload scheduler is unavailable".into()))?;
    let serialized = {
        let mut state = state.borrow_mut();
        let mut completed = Vec::new();
        for (id, pending) in state.platform_serializations.iter_mut() {
            let outcome = super::scheduler::take_outcome(&scheduler, &pending.job);
            match outcome {
                Some(super::scheduler::TaskOutcome::Yielded(_)) | None if pending.deadline > now => {}
                Some(outcome) => completed.push((*id, Some(outcome))),
                None => completed.push((*id, Some(super::scheduler::TaskOutcome::TimedOut("instance serialization timed out".into())))),
            }
        }
        completed
    };
    for (id, outcome) in serialized {
        let mut pending = state.borrow_mut().platform_serializations.remove(&id).expect("completed serialization");
        match outcome {
            Some(super::scheduler::TaskOutcome::Completed(_)) => {
                let read: Function = lua.globals().get("readfile")?;
                let delete: Function = lua.globals().get("delfile")?;
                let bytes = read.call::<mlua::LuaString>(pending.path.as_str())?;
                delete.call::<()>(pending.path.as_str())?;
                if !bytes.as_bytes().starts_with(b"<roblox!") {
                    return Err(mlua::Error::RuntimeError("instance serializer did not produce binary RBXM".into()));
                }
                let mut request = pending.request.take().expect("platform request");
                request.bytes = bytes.as_bytes().to_vec();
                let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                let account = pending.account.clone();
                let thread = pending.thread.clone();
                std::thread::Builder::new().name("roblox-platform-content".into()).spawn(move || {
                    let result = account.lock().map_err(|_| "asset session is unavailable".to_owned())
                        .and_then(|mut session| crate::platform_content::create_platform_content(&mut session, request).map_err(|error| error.to_string()));
                    let _ = sender.send(result);
                }).map_err(mlua::Error::external)?;
                state.borrow_mut().platform_requests.insert(id, PendingPlatform {
                    thread, receiver, deadline: Instant::now() + Duration::from_secs(30),
                });
            }
            Some(outcome) => {
                let error = match outcome {
                    super::scheduler::TaskOutcome::Error(error) | super::scheduler::TaskOutcome::TimedOut(error) => error,
                    super::scheduler::TaskOutcome::Cancelled => "instance serialization was cancelled".into(),
                    _ => "instance serialization did not finish".into(),
                };
                super::scheduler::resume(lua, pending.thread, MultiValue::from_vec(vec![Value::Nil, Value::String(lua.create_string(error)?)]))?;
            }
            None => unreachable!(),
        }
    }
    let now = Instant::now();
    let completed = {
        let mut state = state.borrow_mut();
        let mut completed = Vec::new();
        for (id, pending) in state.platform_requests.iter_mut() {
            let outcome = match pending.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) if pending.deadline > now => None,
                Err(std::sync::mpsc::TryRecvError::Empty) => Some(Err("asset creation timed out".into())),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("asset creation worker stopped".into())),
            };
            if let Some(outcome) = outcome {
                completed.push((*id, outcome));
            }
        }
        completed
    };
    for (id, outcome) in completed {
        let pending = state.borrow_mut().platform_requests.remove(&id).expect("completed platform request");
        let values = match outcome {
            Ok(uri) => {
                let uri_hex: String = uri.bytes().map(|byte| format!("{byte:02x}")).collect();
                MultiValue::from_vec(vec![values::from_json(lua, &json!({"$content":{"source_type":1,"uri_hex":uri_hex}}))?])
            }
            Err(error) => MultiValue::from_vec(vec![Value::Nil, Value::String(lua.create_string(error)?)]),
        };
        super::scheduler::resume(lua, pending.thread, values)?;
    }
    Ok(())
}

fn screenshot_type(lua: &Lua) -> mlua::Result<Value> {
    enum_value(lua, "CaptureType", "Screenshot", 1)
}

pub(crate) fn save_screenshot_id(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    expect_class(ctx, id, "CaptureService", "SaveScreenshotCaptureWithId")?;
    let additional_info = match args.front() {
        None | Some(Value::Nil) => String::new(),
        Some(Value::String(value)) => value.to_str()?.to_owned(),
        _ => return Err(mlua::Error::RuntimeError("SaveScreenshotCaptureWithId expects an optional string".into())),
    };
    if additional_info.len() > 4096 {
        return Err(mlua::Error::RuntimeError("additionalInfo exceeds 4096 bytes".into()));
    }
    let state = state(lua);
    let mut state = state.borrow_mut();
    if state.screenshots.len() >= 16 {
        return Err(mlua::Error::RuntimeError("too many screenshot captures are pending".into()));
    }
    let capture_id = state.next_screenshot.checked_add(1)
        .ok_or_else(|| mlua::Error::RuntimeError("screenshot capture ID space exhausted".into()))?;
    state.next_screenshot = capture_id;
    state.screenshots.insert(capture_id, ScreenshotRequest { additional_info, dispatched_at: None });
    drop(state);
    super::signals::fire(lua, ctx, id, "CaptureBegan", MultiValue::from_vec(vec![screenshot_type(lua)?]))?;
    Ok(MultiValue::from_vec(vec![Value::Integer(capture_id)]))
}

pub(crate) fn take_screenshot_requests(lua: &Lua) -> Result<Vec<Json>, String> {
    let state = state(lua);
    let mut state = state.borrow_mut();
    let now = Instant::now();
    let mut requests = Vec::new();
    for (id, request) in state.screenshots.iter_mut() {
        if request.dispatched_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(30)) {
            continue;
        }
        request.dispatched_at = Some(now);
        requests.push(json!({"id":id}));
    }
    Ok(requests)
}

pub(crate) fn complete_screenshot(lua: &Lua, ctx: &WorldRef, payload: &Json) -> Result<Json, String> {
    let id = payload.get("id").and_then(Json::as_i64)
        .filter(|id| *id > 0)
        .ok_or("Invalid screenshot capture ID")?;
    let request = state(lua).borrow_mut().screenshots.remove(&id)
        .ok_or("Screenshot capture ID is unknown or already completed")?;
    let service = ctx.borrow().services.get("CaptureService").cloned()
        .ok_or("CaptureService is unavailable")?;
    let result = (|| {
        if let Some(error) = payload.get("error") {
            return Err(error.as_str().filter(|error| !error.is_empty())
                .ok_or("Invalid screenshot capture error")?.to_owned());
        }
        let encoded = payload.get("data").and_then(Json::as_str)
            .ok_or("Screenshot capture needs PNG data")?;
        let bytes = STANDARD.decode(encoded).map_err(|_| "Screenshot capture data is not base64".to_owned())?;
        if bytes.len() > 12 * 1024 * 1024 || bytes.len() < 33 {
            return Err("Screenshot capture exceeds the PNG size limit".into());
        }
        let (mime, width, height) = crate::render_assets::image_info(&bytes)
            .map_err(|_| "Screenshot capture is not a valid PNG".to_owned())?;
        if mime != "image/png"
            || !width.is_some_and(|width| (1..=8192).contains(&width))
            || !height.is_some_and(|height| (1..=8192).contains(&height))
        {
            return Err("Screenshot capture dimensions are invalid".into());
        }
        let path = format!("Screenshots/{id}.png");
        let makefolder: Function = lua.globals().get("makefolder").map_err(|error| error.to_string())?;
        makefolder.call::<()>("Screenshots").map_err(|error| error.to_string())?;
        let writefile: Function = lua.globals().get("writefile").map_err(|error| error.to_string())?;
        let data = lua.create_string(&bytes).map_err(|error| error.to_string())?;
        writefile.call::<()>((path.clone(), data)).map_err(|error| error.to_string())?;
        let info = values::from_json(lua, &json!({"contentId":path,"filePath":path,"type":"Screenshot"}))
            .map_err(|error| error.to_string())?;
        let Value::Table(info) = info else { return Err("Screenshot metadata could not be created".into()); };
        info.set("type", screenshot_type(lua).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        super::signals::fire(lua, ctx, &service, "CaptureSaved", MultiValue::from_vec(vec![Value::Table(info)]))
            .map_err(|error| error.to_string())?;
        super::signals::fire(lua, ctx, &service, "UserCaptureSaved", MultiValue::from_vec(vec![Value::String(lua.create_string(&path).map_err(|error| error.to_string())?)]))
            .map_err(|error| error.to_string())?;
        Ok(json!({"ok":true,"id":id,"contentId":path,"filePath":path,"additionalInfo":request.additional_info}))
    })();
    let ended = super::signals::fire(lua, ctx, &service, "CaptureEnded", MultiValue::from_vec(vec![
        screenshot_type(lua).map_err(|error| error.to_string())?,
    ])).map_err(|error| error.to_string());
    match (result, ended) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

pub fn install(_lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    world::register_method(
        ctx,
        "AuthService",
        "CanPromptAccountLinkAsync",
        account_availability,
    );
    world::register_method(
        ctx,
        "AuthService",
        "PromptAccountLinkAsync",
        prompt_account_link,
    );
    world::register_method(
        ctx,
        "MaterialService",
        "SetUse2022Materials",
        set_use_2022_materials,
    );
    world::register_method(
        ctx,
        "FaceControls",
        "GetStaticFacialPose",
        get_static_facial_pose,
    );
    world::register_method(
        ctx,
        "FaceControls",
        "SetStaticFacialPose",
        set_static_facial_pose,
    );
    world::register_method(
        ctx,
        "DataModel",
        "GetVipServerNumericId",
        vip_server_numeric_id,
    );
    world::register_method(
        ctx,
        "DeferredAssetManagerService",
        "SetSwitchToGameHeld",
        set_switch_to_game_held,
    );
    world::register_method(
        ctx,
        "ModelInfoService",
        "GetSlimEligibilityProblems",
        slim_eligibility_problems,
    );
    world::register_method(ctx, "Plugin", "GetSettingAsync", plugin_get_setting);
    world::register_method(ctx, "Plugin", "SetSettingAsync", plugin_set_setting);
    world::register_method(
        ctx,
        "PlaceSettings",
        "GetHitAndTouchDetectionMode",
        hit_touch_get,
    );
    world::register_method(
        ctx,
        "PlaceSettings",
        "SetHitAndTouchDetectionMode",
        hit_touch_set,
    );
    world::register_method(
        ctx,
        "NavigationGenerator",
        "AddNavigationMeshConfiguration",
        navigation_add,
    );
    world::register_method(
        ctx,
        "NavigationGenerator",
        "RemoveNavigationMeshConfiguration",
        navigation_remove,
    );
    world::register_method(ctx, "NavigationService", "CreatePathFollower", create_path_follower);
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "AllowAllTraversalTypes",
        follower_allow_all,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "SetAllowedTraversalTypes",
        follower_set_allowed,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "SetCosts",
        follower_set_costs,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "SetDestination",
        follower_set_destination,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "Update",
        follower_update,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "GetNextPosition",
        follower_next_position,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "GetNextWaypoint",
        follower_next_waypoint,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "GetPreviousWaypoint",
        follower_previous_waypoint,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "EnterLink",
        follower_enter_link,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "ExitLink",
        follower_exit_link,
    );
    world::register_method(
        ctx,
        "NavigationPathFollower",
        "Reset",
        follower_reset,
    );
    world::register_method(ctx, "TestService", "RegisterRunner", register_runner);
    // TestService registration and execution share the engine's per-service registry.
    world::register_method(ctx, "TestSuite", "RegisterTest", register_test_suite);
    world::register_method(ctx, "TestCase", "Assert", test_case_assert);
    world::register_method(ctx, "TestCase", "AssertLegacy", test_case_assert);
    world::register_method(ctx, "TestCase", "Check", test_case_assert);
    world::register_method(ctx, "TestCase", "Require", test_case_assert);
    world::register_method(ctx, "TestCase", "RequireLegacy", test_case_assert);
    world::register_method(ctx, "TestCase", "Message", test_case_message);
    world::register_method(ctx, "TestCase", "EndTest", test_case_message);
    world::register_method(ctx, "TestCase", "GetTestTags", test_case_tags);
    world::register_method(ctx, "TestSuite", "GetTestTags", test_case_tags);
    world::register_method(ctx, "TestResult", "GetFailures", test_result_failures);
    world::register_method(ctx, "TestResult", "GetTestTags", test_case_tags);
    world::register_method(ctx, "TestRunResult", "GetTests", test_run_get_tests);
    world::register_method(ctx, "TestDiscovery", "DeclareTest", declare_test);
    world::register_method(ctx, "TestDiscovery", "IsOpen", discovery_is_open);
    world::register_method(ctx, "TestDiscovery", "ReportError", discovery_report_error);
    world::register_method(ctx, "TestRunRequest", "GetTests", tests_get);
    world::register_method(ctx, "TestRunRequest", "ReportResult", tests_result);
    world::register_method(ctx, "TestRunRequest", "ReportStarted", tests_started);
    world::register_method(
        ctx,
        "WrapLayer",
        "BeginReferenceFaceBindingPreview",
        preview_begin,
    );
    world::register_method(
        ctx,
        "WrapLayer",
        "CancelReferenceFaceBindingPreview",
        preview_cancel,
    );
    world::register_method(
        ctx,
        "WrapLayer",
        "PreviewReferenceFaceBindingBatch",
        preview_batch,
    );
    world::register_method(
        ctx,
        "SerializationService",
        "ExportContentToBufferAsync",
        export_gltf,
    );
    world::register_getter(ctx, "CreatePlatformContentAsync", platform_content_getter);
    world::register_method(
        ctx,
        "CaptureService",
        "SaveScreenshotCaptureWithId",
        save_screenshot_id,
    );
    // World height is measured in studs, independently of build height scale.
    for (get, set, field) in [
        ("GetCustomBodyTypeScale", "SetCustomBodyTypeScale", "CustomBuildBodyType"),
        ("GetCustomHeadScale", "SetCustomHeadScale", "CustomBuildHead"),
        ("GetCustomHeight", "SetCustomHeight", "CustomWorldHeight"),
        ("GetCustomHeightScale", "SetCustomHeightScale", "CustomBuildHeight"),
        ("GetCustomProportionsScale", "SetCustomProportionsScale", "CustomBuildProportions"),
        ("GetCustomWidthScale", "SetCustomWidthScale", "CustomBuildWidth"),
    ] {
        world::register_method_closure(ctx, "PlaceSettings", get, move |lua, ctx, id, _| {
            expect_class(ctx, id, "PlaceSettings", get)?;
            let saved = state(lua).borrow().avatar_ranges.get(field).copied();
            let value = match saved {
                Some(range) => Value::UserData(lua.create_userdata(range)?),
                None => {
                    let default = world::instance_new_default("AvatarBodyRules", field)
                        .ok_or_else(|| mlua::Error::RuntimeError(format!("missing default for {field}")))?;
                    values::from_json(lua, &default)?
                }
            };
            Ok(MultiValue::from_vec(vec![value]))
        });
        world::register_method_closure(ctx, "PlaceSettings", set, move |lua, ctx, id, args| {
            expect_class(ctx, id, "PlaceSettings", set)?;
            let range = args.front().and_then(Value::as_userdata)
                .and_then(|ud| ud.borrow::<super::value_types::NumberRange>().ok().map(|v| *v))
                .ok_or_else(|| mlua::Error::RuntimeError(format!("{set} expects a NumberRange")))?;
            state(lua).borrow_mut().avatar_ranges.insert(field, range);
            Ok(MultiValue::new())
        });
    }
    for (get, set) in [
        ("GetEnableClimbing", "SetEnableClimbing"),
        ("GetEnableCrouching", "SetEnableCrouching"),
        ("GetEnableFallingDown", "SetEnableFallingDown"),
        ("GetEnableGettingUp", "SetEnableGettingUp"),
        ("GetEnableJumping", "SetEnableJumping"),
        ("GetEnableRunning", "SetEnableRunning"),
        ("GetEnableSitting", "SetEnableSitting"),
        ("GetEnableSprinting", "SetEnableSprinting"),
        ("GetEnableSwimming", "SetEnableSwimming"),
        ("GetEnableTurning", "SetEnableTurning"),
    ] {
        let method = get.trim_start_matches("GetEnable");
        world::register_method_closure(ctx, "PlaceSettings", get, move |lua, ctx, id, args| {
            place_setting_get(lua, ctx, id, method, args)
        });
        world::register_method_closure(ctx, "PlaceSettings", set, move |lua, ctx, id, args| {
            place_setting_set(lua, ctx, id, method, args)
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (Lua, WorldRef) {
        let snapshot = json!({"version":1,"sequence":1,"local_player":"player","services":{
            "Workspace":"workspace","Players":"players","AuthService":"auth","MaterialService":"materials","FaceControls":"face","CaptureService":"capture",
            "NavigationPathFollower":"follower","PlaceSettings":"places","WrapLayer":"wrap",
            "TestService":"tests","TestDiscovery":"discovery","TestRunRequest":"request",
            "SerializationService":"serialization","ModelInfoService":"models","Plugin":"plugin",
            "DeferredAssetManagerService":"deferred"
        },"nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
            {"id":"player","class_name":"Player","name":"Player","parent":"players","properties":{"Character":{"$ref":"character"}}},
            {"id":"character","class_name":"Model","name":"Character","parent":"player","properties":{}},
            {"id":"part","class_name":"MeshPart","name":"Part","parent":"workspace","properties":{"Size":{"$vector3":[2,4,6]},"Position":{"$vector3":[1,2,3]},"MeshContent":{"$content":{"source_type":0}}}},
            {"id":"decal","class_name":"Decal","name":"Decal","parent":"workspace","properties":{"Texture":"rbxassetid://7"}},
            {"id":"sound","class_name":"Sound","name":"Sound","parent":"workspace","properties":{"SoundId":"rbxassetid://8"}},
            {"id":"special_mesh","class_name":"SpecialMesh","name":"SpecialMesh","parent":"part","properties":{"MeshId":"rbxassetid://9"}},
            {"id":"face","class_name":"FaceControls","name":"FaceControls","parent":"workspace","properties":{}},
            {"id":"face2","class_name":"FaceControls","name":"FaceControls2","parent":"workspace","properties":{"JawDrop":0.75}},
            {"id":"follower","class_name":"NavigationPathFollower","name":"Follower","parent":"workspace","properties":{}},
            {"id":"places","class_name":"PlaceSettings","name":"PlaceSettings","parent":"workspace","properties":{}},
            {"id":"wrap","class_name":"WrapLayer","name":"WrapLayer","parent":"part","properties":{"CageMeshContent":{"$content":{"source_type":0}},"ReferenceMeshContent":{"$content":{"source_type":0}},"HSRContent":{"$content":{"source_type":0}},"HSRData":""}},
            {"id":"capture","class_name":"CaptureService","name":"CaptureService","parent":"workspace","properties":{}},
            {"id":"tests","class_name":"TestService","name":"TestService","parent":"workspace","properties":{}},
            {"id":"discovery","class_name":"TestDiscovery","name":"TestDiscovery","parent":"workspace","properties":{}},
            {"id":"request","class_name":"TestRunRequest","name":"TestRunRequest","parent":"workspace","properties":{}},
            {"id":"serialization","class_name":"SerializationService","name":"SerializationService","parent":"workspace","properties":{}},
            {"id":"models","class_name":"ModelInfoService","name":"ModelInfoService","parent":"workspace","properties":{}},
            {"id":"plugin","class_name":"Plugin","name":"Plugin","parent":"workspace","properties":{}},
            {"id":"deferred","class_name":"DeferredAssetManagerService","name":"DeferredAssetManagerService","parent":"workspace","properties":{}},
            {"id":"auth","class_name":"AuthService","name":"AuthService","parent":"workspace","properties":{}},
            {"id":"materials","class_name":"MaterialService","name":"MaterialService","parent":"workspace","properties":{}},
            {"id":"model","class_name":"Model","name":"Model","parent":"workspace","properties":{}},
            {"id":"humanoid","class_name":"Humanoid","name":"Humanoid","parent":"model","properties":{}},
            {"id":"mesh","class_name":"MeshPart","name":"Mesh","parent":"model","properties":{"Anchored":false}}
        ]});
        let world = Rc::new(RefCell::new(
            world::World::from_snapshot(&snapshot, None).unwrap(),
        ));
        let lua = Lua::new();
        super::super::install_bindings(&lua, &world).unwrap();
        (lua, world)
    }

    #[test]
    fn place_avatar_ranges_are_typed_independent_and_session_local() {
        for _ in 0..2 {
            let (lua, _world) = setup();
            lua.load(r##"
                local p = game:GetService("PlaceSettings")
                local ranges = {
                    BodyTypeScale = {NumberRange.new(0,1), NumberRange.new(.1,.7)},
                    HeadScale = {NumberRange.new(.95,1), NumberRange.new(.96,.99)},
                    Height = {NumberRange.new(5.5), NumberRange.new(5,6)},
                    HeightScale = {NumberRange.new(.9,1.05), NumberRange.new(.93,1.02)},
                    ProportionsScale = {NumberRange.new(0,1), NumberRange.new(.3,.5)},
                    WidthScale = {NumberRange.new(.7,1), NumberRange.new(.8,.9)},
                }
                for name,pair in ranges do
                    local get, set = p["GetCustom"..name], p["SetCustom"..name]
                    assert(get(p)==pair[1],name)
                    assert(select("#",set(p,pair[2]))==0)
                    assert(not pcall(set,p))
                    assert(not pcall(set,p,{Min=0,Max=1}))
                    assert(not pcall(set,p,Vector2.new(0,1)))
                end
                for name,pair in ranges do
                    assert(p["GetCustom"..name](p)==pair[2],name)
                end
            "##).exec().unwrap();
        }
    }

    #[test]
    fn static_pose_copies_only_weights_without_requiring_archivable() {
        let (lua, _world) = setup();
        lua.load(r#"
            local face = Instance.new("FaceControls")
            face.JawDrop = .75
            face.LeftEyeClosed = .25
            face.Archivable = false
            face:SetAttribute("metadata", true)
            Instance.new("Folder", face)
            local pose = face:GetStaticFacialPose()
            assert(pose and pose.Parent == nil and #pose:GetChildren() == 0)
            assert(pose:GetAttribute("metadata") == nil)
            assert(pose.JawDrop == .75 and pose.LeftEyeClosed == .25)
            pose.JawDrop = .5
            assert(face.JawDrop == .75)
            face.JawRight = .75
            face:SetStaticFacialPose(pose)
            assert(face.JawDrop == .5 and face.JawRight == 0)
            assert(not face.Archivable and #face:GetChildren() == 1)
        "#).exec().unwrap();
    }

    #[test]
    fn account_material_facs_and_slim_state_are_real() {
        let (lua, _) = setup();
        lua.load(r#"
            local auth = game:GetService("AuthService")
            local availability = auth:CanPromptAccountLinkAsync()
            assert(availability.Name == "Available" and availability.Value == 0)
            local started = auth:PromptAccountLinkAsync("https://authorize.roblox.com/oauth/authorize")
            assert(started.Name == "ExternalFlowStarted" and started.Value == 0)
            local failed = auth:PromptAccountLinkAsync("https://example.com/not-roblox")
            assert(failed.Name == "Failed" and failed.Value == 5)
        "#).exec().unwrap();
        lua.load(
            r#"
            local materials = game:GetService("MaterialService")
            materials:SetUse2022Materials(true)
            assert(materials.Use2022Materials == true)
            materials:SetUse2022Materials(false)
            assert(materials.Use2022Materials == false)
            local controls = game:GetService("FaceControls")
            controls:SetStaticFacialPose(workspace.FaceControls2)
            assert(controls.JawDrop == 0.75)
            local pose = controls:GetStaticFacialPose()
            assert(pose:IsA("FaceControls") and pose.JawDrop == 0.75)
        "#,
        )
        .exec()
        .unwrap();
        lua.load(r#"
            local problems = game:GetService("ModelInfoService"):GetSlimEligibilityProblems(workspace.Model)
            local names = {}
            for _, problem in ipairs(problems) do names[problem.Name] = true end
            assert(names.HasHumanoid and names.PartNotAnchored and names.CsgMissingAssetId)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_gc_preserves_reachable_followers() {
        let (lua, ctx) = setup();
        lua.load(r#"
            nav = game:GetService("NavigationService")
            held = nav:CreatePathFollower()
            ref = Instance.new("ObjectValue", workspace)
            ref.Value = nav:CreatePathFollower()
            folder = Instance.new("Folder", workspace)
            nav:CreatePathFollower().Parent = folder
            connection = nav:CreatePathFollower().Changed:Connect(function() end)
            for i=1,96 do nav:CreatePathFollower() end
        "#).exec().unwrap();
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        lua.load(r#"
            fresh = nav:CreatePathFollower()
            for _, f in {held, ref.Value, folder:GetChildren()[1], fresh} do
                f:SetDestination(Vector3.zero)
                assert(f.Status.Name == "Waiting")
            end
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.len(), 5);
        // The setup snapshot has an additional non-factory follower.
        assert_eq!(ctx.borrow().nodes.class_ids("NavigationPathFollower").len(), 6);
    }

    #[test]
    fn navigation_destroy_releases_routes_without_disturbing_other_followers() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Size, floor.Position, floor.Anchored = Vector3.new(100,2,20), Vector3.new(0,-1,0), true
            local function route()
                local f = nav:CreatePathFollower({WaypointSpacing=1})
                f:SetDestination(Vector3.xAxis*30)
                f:Update(Vector3.zero)
                assert(f:GetNextPosition())
                return f
            end
            survivor = route()
            for i = 1, 32 do
                local f = route()
                f:Destroy()
                pcall(function() f:SetDestination(Vector3.zero) end)
                pcall(function() f:SetCosts({Lift=1}) end)
            end
            assert(survivor:GetNextPosition())
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.len(), 1);
        lua.load("survivor:Reset()").exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().waypoints.capacity(), 0);
        lua.load("survivor:Destroy()").exec().unwrap();
        let s = state(&lua);
        assert!(s.borrow().followers.is_empty());
        assert!(s.borrow().navigation_monitor.is_none());
    }

    #[test]
    fn navigation_recovers_after_displacement_without_searching_on_long_strides() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            for _,z in {0, 80} do
                local floor = Instance.new("Part", workspace)
                floor.Size, floor.Position, floor.Anchored = Vector3.new(120,2,48), Vector3.new(0,-1,z), true
            end
            local f = nav:CreatePathFollower({WaypointSpacing=2, AgentCanJump=false})
            f:SetDestination(Vector3.new(48,0,0))
            f:Update(Vector3.new(-48,0,0))
            f:Update(Vector3.new(-12,0,0))
            assert(f:GetNextPosition().X > -12)
            f:Update(Vector3.new(-12,0,18))
            local nextPoint = f:GetNextPosition()
            assert(nextPoint and nextPoint.Z > 14, "still steering toward the old path")
            f:Update(Vector3.new(-12,0,80))
            assert(f.Status.Name == "Failed" and not f:GetNextPosition(), "stranded on another island")
            for _=1,20 do f:Update(Vector3.new(-12,0,80)) end
            f:Update(Vector3.new(16,0,0))
            assert(f.Status.Name == "TraversingPath" and f:GetNextPosition().X > 16)
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().searches, 4);
    }

    #[test]
    fn navigation_group_shares_route_storage_but_not_progress_or_costs() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            floor = Instance.new("Part", workspace)
            floor.Size, floor.Position, floor.Anchored = Vector3.new(120,2,20), Vector3.new(0,-1,0), true
            group = {}
            start, goal = Vector3.new(-48,0,0), Vector3.new(48,0,0)
            for i=1,32 do
                local f = nav:CreatePathFollower({WaypointSpacing=1})
                f:SetDestination(goal)
                f:Update(start)
                group[i] = f
            end
            local first = group[2]:GetNextPosition()
            group[1]:Update(Vector3.zero)
            assert(group[1]:GetNextPosition().X > 0 and group[2]:GetNextPosition() == first)
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().route_builds, 1);
        {
            let s = state(&lua);
            let s = s.borrow();
            let first = s.followers.values().next().unwrap().waypoints.as_ptr();
            assert!(s.followers.values().all(|f| f.waypoints.as_ptr() == first));
        }
        lua.load(r#"
            floor.Material = Enum.Material.Grass
            for _, f in group do f:Update(start) end
            group[2]:SetCosts({Grass=math.huge})
            group[2]:Update(start)
            assert(group[2].Status.Name == "Failed" and group[3]:GetNextPosition())
            group[1]:Reset()
            assert(group[3]:GetNextPosition())
            floor:Destroy()
            for i=3,32 do
                group[i]:Update(start)
                assert(group[i].Status.Name == "Failed")
            end
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().route_builds, 4);
    }

    #[test]
    fn navigation_followers_ignore_distant_terrain_but_not_missed_edits() {
        let (lua, _, _) = crate::rust_host::pathfinding_tests::setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local t = workspace.Terrain
            local function bridge(material)
                t:FillBlock(CFrame.new(0,-2,0), Vector3.new(16,4,16), material)
            end
            t:FillBlock(CFrame.new(0,-2,0), Vector3.new(64,4,16), Enum.Material.Grass)
            local start, goal = Vector3.new(-24,0,0), Vector3.new(24,0,0)
            local followers = {}
            for i=1,4 do
                local f = nav:CreatePathFollower({AgentCanJump=false})
                f:SetDestination(goal)
                f:Update(start)
                assert(f.Status.Name == "TraversingPath")
                followers[i] = f
            end
            local function update(expected)
                for _,f in followers do
                    f:Update(start)
                    assert(f.Status.Name == expected, f.Status.Name)
                end
            end
            for i=1,8 do
                t:FillBlock(CFrame.new(512+i*8,2,0), Vector3.one*8, Enum.Material.Rock)
                t:FillBlock(CFrame.new(-512-i*8,2,0), Vector3.one*8, Enum.Material.Rock)
                update("TraversingPath")
            end
            bridge(Enum.Material.Air)
            followers[1]:Update(start)
            t:FillBlock(CFrame.new(-512,2,0), Vector3.one*8, Enum.Material.Rock)
            update("Failed")
            -- Every follower must see the second region even after the
            -- first follower has consumed the change journal.
            t:FillBlock(CFrame.new(768,2,0), Vector3.one*8, Enum.Material.Rock)
            bridge(Enum.Material.Grass)
            update("TraversingPath")
        "#).exec().unwrap();
        for f in state(&lua).borrow().followers.values() {
            assert_eq!(f.searches, 3, "initial path, broken bridge, restored bridge");
        }
    }

    #[test]
    fn navigation_fall_reuses_clear_air_until_a_platform_appears() {
        let (lua, _) = setup();
        pathfinding::LANDING_PROBES.with(|count| count.set(0));
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function platform(y)
                local floor = Instance.new("Part", workspace)
                floor.Size, floor.Position, floor.Anchored = Vector3.new(80,2,40), Vector3.new(0,y-1,0), true
            end
            platform(0)
            local f = nav:CreatePathFollower({AgentCanJump=false})
            f:SetDestination(Vector3.new(30,0,0))
            f:Update(Vector3.zero)
            for i=1,60 do
                f:Update(Vector3.new(i/60, 18-i/10, 0))
                assert(f.Status.Name == "TraversingPath")
            end
            platform(12)
            f:Update(Vector3.new(1,12,0))
            assert(f.Status.Name == "Failed", f.Status.Name)
        "#).exec().unwrap();
        assert_eq!(pathfinding::LANDING_PROBES.with(|count| count.get()), 1);
    }

    #[test]
    fn navigation_nearby_followers_reuse_proven_empty_space() {
        let (lua, _, _) = crate::rust_host::pathfinding_tests::setup();
        pathfinding::LANDING_PROBES.with(|count| count.set(0));
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local t = workspace.Terrain
            t:FillBlock(CFrame.new(0,-2,0),Vector3.new(80,4,40),Enum.Material.Grass)
            t:FillBlock(CFrame.new(0,10,12),Vector3.new(80,4,8),Enum.Material.Water)
            for _,z in {0,2,-2,4,-4} do
                local f=nav:CreatePathFollower({
                    AgentRadius=z==0 and 2 or 1,
                    AgentCanJump=z<0, AgentCanClimb=z>0
                })
                f:SetDestination(Vector3.new(30,0,z))
                f:Update(Vector3.new(0,0,z))
                f:Update(Vector3.new(0,16,z))
                assert(f.Status.Name=="TraversingPath",f.Status.Name)
            end
        "#).exec().unwrap();
        assert_eq!(pathfinding::LANDING_PROBES.with(|count| count.get()),1);
    }

    #[test]
    fn navigation_falling_crowd_shares_independent_landing_probes() {
        let (lua, _, _) = crate::rust_host::pathfinding_tests::setup();
        pathfinding::LANDING_PROBES.with(|count| count.set(0));
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local t = workspace.Terrain
            t:FillBlock(CFrame.new(0,-2,0),Vector3.new(80,4,80),Enum.Material.Grass)
            local crowd={}
            for _,z in {-24,-8,8,24} do
                local f=nav:CreatePathFollower({AgentCanJump=false})
                f:SetDestination(Vector3.new(30,0,z))
                f:Update(Vector3.new(0,0,z))
                table.insert(crowd,{f,z})
            end
            for i=1,12 do
                for _,entry in crowd do
                    entry[1]:Update(Vector3.new(0,18-i/4,entry[2]))
                    assert(entry[1].Status.Name=="TraversingPath")
                end
            end
        "#).exec().unwrap();
        assert_eq!(pathfinding::LANDING_PROBES.with(|count| count.get()),4);
    }

    #[test]
    fn navigation_fall_ignores_remote_edits_but_detects_new_terrain_underfoot() {
        let (lua, _, _) = crate::rust_host::pathfinding_tests::setup();
        pathfinding::LANDING_PROBES.with(|count| count.set(0));
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local t = workspace.Terrain
            t:FillBlock(CFrame.new(0,-2,0),Vector3.new(80,4,40),Enum.Material.Grass)
            local f = nav:CreatePathFollower({AgentCanJump=false})
            f:SetDestination(Vector3.new(30,0,0))
            f:Update(Vector3.zero)
            for i=1,12 do
                for _,x in {-768,768} do
                    t:FillBlock(CFrame.new(x,14,i*8),Vector3.one*4,Enum.Material.Rock)
                end
                f:Update(Vector3.new(0,18-i/4,0))
                assert(f.Status.Name=="TraversingPath",f.Status.Name)
            end
            t:FillBlock(CFrame.new(768,14,200),Vector3.one*4,Enum.Material.Rock)
            t:FillBlock(CFrame.new(0,10,0),Vector3.new(80,4,40),Enum.Material.Rock)
            f:Update(Vector3.new(0,12,0))
            assert(f.Status.Name=="Failed",f.Status.Name)
        "#).exec().unwrap();
        assert_eq!(pathfinding::LANDING_PROBES.with(|count| count.get()),1);
    }

    #[test]
    fn navigation_rechecks_stacked_storeys_after_falling_and_returning() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            for _,y in {0, 16} do
                local floor = Instance.new("Part", workspace)
                floor.Size, floor.Position, floor.Anchored = Vector3.new(80,2,40), Vector3.new(0,y-1,0), true
            end
            local f = nav:CreatePathFollower({AgentCanJump=false, WaypointSpacing=2})
            f:SetDestination(Vector3.new(30,16,0))
            f:Update(Vector3.new(0,19,0))
            assert(f:GetNextPosition().Y == 16)
            f:Update(Vector3.new(0,11,0))
            assert(f:GetNextPosition().Y == 16, "changed route in midair")
            f:Update(Vector3.new(0,3,0))
            assert(f.Status.Name == "Failed" and not f:GetNextPosition(), "kept unreachable upper floor")
            f:Update(Vector3.new(0,19,0))
            assert(f.Status.Name == "TraversingPath" and f:GetNextPosition().Y == 16)
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().searches, 3);
    }

    #[test]
    fn navigation_tracks_root_height_without_consuming_other_floors() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Size, floor.Position, floor.Anchored = Vector3.new(80,2,20), Vector3.new(0,-1,0), true
            local goal = Vector3.xAxis * 24
            local f = nav:CreatePathFollower({WaypointSpacing=2, AgentHeight=5})
            for _, height in {3, 1.5, 0} do
                local lift = Vector3.yAxis * height
                f:SetDestination(goal, 0.25)
                f:Update(lift)
                f:Update(Vector3.xAxis * 9 + lift)
                local nextPoint = f:GetNextPosition()
                assert(nextPoint.X > 9 and nextPoint.X < 13 and nextPoint.Y == 0,
                    "root height "..height.." stuck at "..tostring(nextPoint))
                f:Update(Vector3.new(9, 12, 0))
                f:Update(Vector3.new(18, 12, 0))
                assert(f:GetNextPosition() == nextPoint, "advanced from another floor")
                f:Update(nextPoint + lift)
                f:Update(goal + lift - Vector3.xAxis * 0.125)
                assert(f.Status.Name == "Arrived" and not f:GetNextPosition())
            end
            f:SetDestination(goal)
            f:Update(Vector3.new(0, 12, 0))
            local first = f:GetNextPosition()
            f:Update(Vector3.new(12, 12, 0))
            assert(f:GetNextPosition() == first, "used out-of-body snap distance as root height")
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().searches, 4);
    }

    #[test]
    fn navigation_rewinds_partial_route_on_return_to_start() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav=game:GetService("NavigationService")
            local v=Vector3.new
            local floor=Instance.new("Part",workspace)
            floor.Anchored,floor.Size,floor.Position=true,v(100,2,20),v(0,-1,0)
            local f=nav:CreatePathFollower({WaypointSpacing=2,AgentCanJump=false})
            local start=v(-20,3,0)
            f:SetDestination(v(20,0,0))
            f:Update(start)
            local first=f:GetNextPosition()
            for i=1,10 do
                f:Update(v(10,3,0))
                assert(f:GetNextPosition().X>10)
                f:Update(start)
                assert(f:GetNextPosition()==first,"skipped waypoints on return")
            end
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().route_builds, 1);
    }

    #[test]
    fn navigation_follower_resumes_after_displacement_from_goal() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav=game:GetService("NavigationService")
            local v=Vector3.new
            local floor=Instance.new("Part",workspace)
            floor.Anchored,floor.Size,floor.Position=true,v(100,2,20),v(0,-1,0)
            local f=nav:CreatePathFollower({WaypointSpacing=2,AgentCanJump=false})
            local start,goal=v(-20,3,0),v(20,0,0)
            f:SetDestination(goal,0.5)
            f:Update(start)
            local first=f:GetNextPosition()
            f:Update(v(20,3,0))
            assert(f.Status.Name=="Arrived")
            f:Update(v(19.75,3,0))
            assert(f.Status.Name=="Arrived" and not f:GetNextPosition())
            -- Same start and goal as before: the route is identical but
            -- its exhausted cursor must not be reused.
            f:Update(start)
            assert(f.Status.Name=="TraversingPath" and f:GetNextPosition()==first,"stale arrival")
            f:Update(v(20,3,0))
            f:Update(v(4,3,0))
            assert(f.Status.Name=="TraversingPath" and f:GetNextPosition().X>4)
            f:Update(v(20,3,0))
            f:Update(v(19,3,0))
            assert(f.Status.Name=="TraversingPath" and f:GetNextPosition().X==20)
            f:Update(v(20,3,0))
            f:Update(v(0,3,80))
            assert(f.Status.Name=="Failed" and not f:GetNextPosition())
            f:Update(start)
            assert(f.Status.Name=="TraversingPath")
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().route_builds, 5);
    }

    #[test]
    fn navigation_position_updates_advance_walk_points_in_order() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Size, floor.Position, floor.Anchored = Vector3.new(80,2,20), Vector3.new(0,-1,0), true
            local goal = Vector3.xAxis * 24
            local f = nav:CreatePathFollower({WaypointSpacing=2})
            f:SetDestination(goal, 0.25)
            f:Update(Vector3.zero)
            local first = f:GetNextPosition()
            assert(first.X > 0 and first.X < 5)
            f:Update(first)
            assert(f:GetNextPosition().X > first.X, "stuck at reached point")
            f:Update(Vector3.xAxis * 15)
            local nextPoint = f:GetNextPosition()
            assert(nextPoint.X > 15 and nextPoint.X < 19, "missed intermediate steps")
            f:Update(Vector3.xAxis * 20 + Vector3.zAxis * 5)
            assert(f:GetNextPosition() == nextPoint, "cut across an off-route point")
            f:Update(nextPoint)
            assert(f:GetNextPosition().X > nextPoint.X)
            f:Update(goal - Vector3.xAxis * 0.125)
            assert(f.Status.Name == "Arrived" and not f:GetNextPosition())
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().searches, 1);
    }

    #[test]
    fn navigation_follower_replans_when_a_bridge_disappears_and_returns() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function slab(x)
                local part = Instance.new("Part", workspace)
                part.Anchored = true
                part.Size, part.Position = Vector3.new(30,2,16), Vector3.new(x,-1,0)
                return part
            end
            slab(-30)
            local bridge = slab(0)
            slab(30)
            local start, goal = Vector3.new(-30,0,0), Vector3.new(30,0,0)
            local follower = nav:CreatePathFollower({AgentCanJump=false})
            follower:SetDestination(goal)
            follower:Update(start)
            assert(follower.Status.Name == "TraversingPath")
            follower:GetNextWaypoint()
            local nextPoint = follower:GetNextPosition()
            assert(nextPoint)
            local hud = Instance.new("ScreenGui")
            follower:Update(start)
            assert(follower:GetNextPosition() == nextPoint, "unrelated edit reset progress")
            bridge.CanCollide = false
            follower:Update(start)
            assert(follower.Status.Name == "Failed" and not follower:GetNextPosition(), "stale bridge")
            for _ = 1, 50 do follower:Update(start) end
            bridge.CanCollide = true
            follower:Update(start)
            assert(follower.Status.Name == "TraversingPath" and follower:GetNextPosition())
            bridge:Destroy()
            follower:Update(start)
            assert(follower.Status.Name == "Failed")
            follower:Update(goal)
            assert(follower.Status.Name == "Arrived")
        "#).exec().unwrap();
        // Initial route, three bridge edits, and a new start after failure.
        assert_eq!(state(&lua).borrow().followers.values().next().unwrap().searches, 5);
    }

    #[test]
    fn navigation_follower_uses_live_settings_and_forbidden_link_costs() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function stop(y)
                local part = Instance.new("Part", workspace)
                part.Anchored = true
                part.Size, part.Position = Vector3.new(18,2,18), Vector3.new(0,y-1,0)
                local a = Instance.new("Attachment", part)
                a.Position = Vector3.yAxis
                return a
            end
            local low, high = stop(0), stop(24)
            local link = Instance.new("PathfindingLink", workspace)
            link.Attachment0, link.Attachment1, link.Label = low, high, "Lift"
            local f = nav:CreatePathFollower({AutoGenerateNavigation=false})
            local function expect(status)
                f:Update(low.WorldPosition)
                assert(f.Status.Name == status, f.Status.Name.." expected "..status)
            end
            f:SetDestination(high.WorldPosition)
            expect("Waiting")
            f.AutoGenerateNavigation = true
            expect("TraversingPath")
            f:SetCosts({Lift=math.huge})
            expect("Failed")
            assert(not f:GetNextPosition())
            for _,value in {0, -1, 0/0, false} do
                assert(not pcall(function() f:SetCosts({Lift=1, Bad=value}) end))
                expect("Failed")
            end
            f:SetCosts({})
            expect("TraversingPath")
            f.AutoGenerateNavigation = false
            f:SetDestination(high.WorldPosition)
            expect("Waiting")
            f.AutoGenerateNavigation = true
            expect("TraversingPath")
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_material_filters_refresh_routes_on_parts_and_terrain() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local cfg = Instance.new("NavigationMeshConfiguration")
            local options = {NavigationMeshConfiguration=cfg, AgentCanJump=false}
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,40)
            floor.Position, floor.Material = Vector3.new(0,-.5,0), Enum.Material.Ice
            workspace.Terrain:FillBlock(CFrame.new(0,-2,200), Vector3.new(96,4,40), Enum.Material.Grass)
            for _,z in {0,200} do
                local a,b = Vector3.new(-20,0,z), Vector3.new(20,0,z)
                local f = nav:CreatePathFollower(options)
                f:SetDestination(b)
                for _,list in {"Ice", "Grass", "Ice, Grass", "Metal", ""} do
                    cfg.SupportedMaterials = list
                    local ok = list == "" or string.find(list, z==0 and "Ice" or "Grass") ~= nil
                    local route = nav:FindPathAsync(a,b,options)
                    assert((route.status.Name=="Success")==ok, z.." "..list.." "..route.status.Name)
                    f:Update(a)
                    assert((f.Status.Name=="TraversingPath")==ok, z.." "..list.." "..f.Status.Name)
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_modifier_scales_clearance_for_model_walls() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,12)
            local walls = Instance.new("Model", workspace)
            for _,side in {-1,1} do
                local wall = Instance.new("Part", walls)
                wall.Anchored, wall.Size = true, Vector3.new(8,30,40)
                wall.Position = Vector3.new(0,15,side*21.5)
            end
            local m = Instance.new("NavigationModifier", walls)
            local start, goal = Vector3.new(-20,.5,0), Vector3.new(20,.5,0)
            local options = {AgentCanJump=false, AgentRadius=2}
            local f = nav:CreatePathFollower(options)
            f:SetDestination(goal)
            for _,scale in {0,.5,1,.6,2,0} do
                m.ClearanceScale = scale
                local fits = scale > 0 and scale < .75
                f:Update(start)
                assert((f.Status.Name=="TraversingPath")==fits, scale.." "..f.Status.Name)
                local route = nav:FindPathAsync(start,goal,options)
                assert((route.status.Name=="Success")==fits, scale.." "..route.status.Name)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_modifier_changes_invalidate_followers() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,12)
            local wall = Instance.new("Part", workspace)
            wall.Anchored, wall.Size = true, Vector3.new(4,30,100)
            wall.Position = Vector3.new(0,15,0)
            local m = Instance.new("NavigationModifier", wall)
            local modes = Enum.NavigationModifierMode
            assert(m.Mode == modes.Obstacle, typeof(m.Mode).." "..tostring(m.Mode))
            assert(m.Label == "" and m.ClearanceScale == 0, tostring(m.Label).." "..tostring(m.ClearanceScale))
            local start, goal = Vector3.new(-20,.5,0), Vector3.new(20,.5,0)
            local options = {AgentCanJump=false}
            local f = nav:CreatePathFollower(options)
            f:SetDestination(goal)
            local function check(expected)
                f:Update(start)
                assert((f.Status.Name=="TraversingPath")==expected, tostring(m.Mode).." "..f.Status.Name)
                local route = nav:FindPathAsync(start,goal,options)
                assert((route.status.Name=="Success")==expected, tostring(m.Mode).." "..route.status.Name)
            end
            check(false)
            m.Mode = modes.Ignored
            check(true)
            m.Mode = modes.Excluded
            check(false)
            m.Mode = modes.Ignored
            check(true)
            m.Parent = nil
            check(false)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_mesh_limits_use_surface_slope_even_across_the_ramp() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local ramp = Instance.new("Part", workspace)
            ramp.Anchored, ramp.Size = true, Vector3.new(40,1,40)
            ramp.CFrame = CFrame.Angles(0,0,math.rad(30))
            local cfg = Instance.new("NavigationMeshConfiguration")
            local options = {NavigationMeshConfiguration=cfg, AgentCanJump=false}
            local start = ramp.CFrame * Vector3.new(0,.5,-10)
            local goal = ramp.CFrame * Vector3.new(0,.5,10)
            local f = nav:CreatePathFollower(options)
            f:SetDestination(goal)
            for _,angle in {31,29,30,0,45} do
                cfg.AgentMaxSlopeAngle = angle
                local expected = angle >= 30
                local route = nav:FindPathAsync(start, goal, options)
                assert((route.status==Enum.PathStatus.Success)==expected, angle.." "..route.status.Name)
                f:Update(start)
                assert((f.Status.Name=="TraversingPath")==expected, angle.." "..f.Status.Name)
                assert((nav:ProjectToNavMesh(start,options)~=nil)==expected)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_transfers_across_opposite_half_cell_boundaries() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav=game:GetService("NavigationService")
            local function platform(z,depth)
                local p=Instance.new("Part",workspace)
                p.Anchored=true
                p.Size,p.Position=Vector3.new(8,2,depth),Vector3.new(0,-1,z)
                return function(x)
                    local a=Instance.new("Attachment",p)
                    a.Position=Vector3.new(x,1,0)
                    return a
                end
            end
            local function link(a,b,label)
                local l=Instance.new("PathfindingLink",workspace)
                l.Attachment0,l.Attachment1,l.Label=a,b,label
                l.IsBidirectional=true
            end
            local start,goal=platform(-32,8)(0),platform(32,8)(0)
            local raft=platform(1,1)
            link(start,raft(-1),"South")
            link(raft(1),goal,"North")
            local options={AgentRadius=2,AgentCanJump=false}
            for _,reverse in {false,true} do
                local a,b=start.WorldPosition,goal.WorldPosition
                if reverse then a,b=b,a end
                local result=nav:FindPathAsync(a,b,options)
                assert(result.status==Enum.PathStatus.Success,result.status.Name)
                local w=result.waypoints
                assert(#w==4 and w[1].label==(reverse and "North" or "South"))
                assert(math.abs(w[2].position.X-w[3].position.X)==2)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_link_transfers_honor_configured_step_height() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav=game:GetService("NavigationService")
            local function stop(x,y,width)
                local p=Instance.new("Part",workspace)
                p.Anchored=true
                p.Size,p.Position=Vector3.new(width,4,10),Vector3.new(x,y-2,0)
                local a=Instance.new("Attachment",p)
                a.Position=Vector3.yAxis*2
                return a
            end
            local function join(a,b,name)
                local l=Instance.new("PathfindingLink",workspace)
                l.Attachment0,l.Attachment1,l.Label=a,b,name
                l.IsBidirectional=false
            end
            local start,goal=stop(-32,0,8),stop(32,3,8)
            -- Neither landing contains an even X coordinate on the search grid.
            join(start,stop(.6,0,.8),"West")
            join(stop(1.4,3,.8),goal,"East")
            local cfg=Instance.new("NavigationMeshConfiguration")
            cfg.AgentRadius=2
            local options={NavigationMeshConfiguration=cfg,AgentCanJump=false}
            local function route()
                return nav:FindPathAsync(start.WorldPosition,goal.WorldPosition,options)
            end
            cfg.AgentMaxStepHeight=2
            assert(route().status==Enum.PathStatus.NoPath)
            cfg.AgentMaxStepHeight=3
            local result=route()
            assert(result.status==Enum.PathStatus.Success,result.status.Name)
            assert(result.waypoints[1].label=="West")
            assert(result.waypoints[#result.waypoints-1].label=="East")
            cfg.AgentMaxStepHeight=2
            assert(route().status==Enum.PathStatus.NoPath)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_configured_high_step_keeps_head_clearance() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function part(size, position)
                local p = Instance.new("Part", workspace)
                p.Anchored, p.Size, p.Position = true, size, position
            end
            part(Vector3.new(60,1,60), Vector3.new(0,-.5,0))
            part(Vector3.new(12,3,8), Vector3.new(0,1.5,0))
            local cfg = Instance.new("NavigationMeshConfiguration")
            local options = {NavigationMeshConfiguration=cfg, AgentCanJump=false}
            local start, goal = Vector3.new(0,0,15), Vector3.new(0,3,0)
            local function check(step, expected)
                cfg.AgentMaxStepHeight=step
                local route=nav:FindPathAsync(start,goal,options)
                assert((route.status==Enum.PathStatus.Success)==expected,step..":"..route.status.Name)
            end
            check(2,false)
            check(3,true)
            cfg.AgentHeight=4
            check(2,false)
            check(3,true)
            part(Vector3.new(60,1,60),Vector3.new(0,8,0))
            check(3,true)
            cfg.AgentHeight=5
            check(3,false)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_mesh_dimensions_and_step_height_drive_routes() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function part(size, position)
                local p = Instance.new("Part", workspace)
                p.Anchored, p.Size, p.Position = true, size, position
            end
            part(Vector3.new(60,1,60), Vector3.new(0,-.5,0))
            part(Vector3.new(12,2,7), Vector3.new(0,1,0))
            local cfg = Instance.new("NavigationMeshConfiguration")
            local options = {NavigationMeshConfiguration=cfg, AgentCanJump=false}
            local start, goal = Vector3.new(0,0,15), Vector3.new(0,2,0)
            local f = nav:CreatePathFollower(options)
            f:SetDestination(goal)
            local function expect(ok)
                local route = nav:FindPathAsync(start, goal, options)
                assert((route.status == Enum.PathStatus.Success) == ok, route.status.Name)
                f:Update(start)
                assert((f.Status.Name == "TraversingPath") == ok, f.Status.Name)
            end
            expect(true)
            cfg.AgentMaxStepHeight = 1
            expect(false)
            cfg.AgentMaxStepHeight = 2
            expect(true)
            part(Vector3.new(60,1,60), Vector3.new(0,8.5,0))
            cfg.AgentHeight = 7
            expect(false)
            cfg.AgentHeight = 5
            expect(true)
            assert(not pcall(function() nav:CreatePathFollower({NavigationMeshConfiguration=workspace}) end))
            cfg:Destroy()
            f:Update(start)
            assert(f.Status.Name == "Failed" and not f:GetNextPosition())
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_follower_clones_keep_settings_but_not_running_routes() {
        let (lua, _) = setup();
        lua.load(r#"
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,30)
            floor.Material = Enum.Material.Ice
            local model = Instance.new("Model", workspace)
            local cfg = Instance.new("NavigationMeshConfiguration", model)
            cfg.SupportedMaterials = "Ice"
            local generator = Instance.new("NavigationGenerator", model)
            generator:AddNavigationMeshConfiguration(cfg)
            local f = game:GetService("NavigationService"):CreatePathFollower({
                NavigationMeshConfiguration=cfg, AutoGenerateNavigation=false
            })
            f.Name, f.Parent = "Follower", model
            local a, b = Vector3.new(-20,.5,0), Vector3.new(20,.5,0)
            f:SetDestination(b)
            f:Update(a)
            assert(f.Status.Name == "TraversingPath")
            local copy = model:Clone()
            copy.Parent = workspace
            local other = copy.Follower
            assert(other.Status.Name=="Ready" and not other.AutoGenerateNavigation)
            assert(not other:GetNextPosition())
            other:Update(a)
            assert(other.Status.Name=="Ready")
            other:SetDestination(b)
            other:Update(a)
            assert(other.Status.Name=="TraversingPath")
            copy.NavigationMeshConfiguration.SupportedMaterials = "Grass"
            other:Update(a)
            assert(other.Status.Name=="Failed")
            f:Update(a)
            assert(f.Status.Name=="TraversingPath" and f:GetNextPosition())
            model:Destroy()
            copy.NavigationMeshConfiguration.SupportedMaterials = "Ice"
            other:Update(a)
            assert(other.Status.Name=="TraversingPath")
            copy:Destroy()
        "#).exec().unwrap();
        assert!(state(&lua).borrow().followers.is_empty());
    }

    #[test]
    fn navigation_generator_clones_remap_local_configs_and_keep_external_ones() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,40)
            local model = Instance.new("Model", workspace)
            local g = Instance.new("NavigationGenerator", model)
            local cfg = Instance.new("NavigationMeshConfiguration", model)
            local external = Instance.new("NavigationMeshConfiguration")
            g:AddNavigationMeshConfiguration(cfg)
            g:AddNavigationMeshConfiguration(external)
            local copy = model:Clone()
            local copiedCfg = copy.NavigationMeshConfiguration
            local function available(config)
                return nav:ProjectToNavMesh(Vector3.new(0,.5,0), {
                    NavigationMeshConfiguration=config, AutoGenerateNavigation=false
                }) ~= nil
            end
            assert(available(cfg) and available(external) and not available(copiedCfg))
            copy.Parent = workspace
            assert(available(copiedCfg))
            copy.NavigationGenerator:RemoveNavigationMeshConfiguration(external)
            assert(available(external))
            copy.NavigationGenerator:AddNavigationMeshConfiguration(external)
            model.Parent = nil
            assert(not available(cfg) and available(copiedCfg) and available(external))
            model:Destroy()
            assert(available(copiedCfg) and available(external))
            external:Destroy()
            assert(available(copiedCfg))
            copy:Destroy()
        "#).exec().unwrap();
        assert!(state(&lua).borrow().navigation_configs.is_empty());
    }

    #[test]
    fn navigation_manual_queries_require_coverage_including_projected_ground() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,30)
            local cfg = Instance.new("NavigationMeshConfiguration")
            local opts = {AutoGenerateNavigation=false, NavigationMeshConfiguration=cfg}
            local a,b = Vector3.new(-10,.5,0),Vector3.new(10,.5,0)
            local function check(ok)
                local path = nav:FindPathAsync(a,b,opts)
                assert((path.status.Name=="Success")==ok)
                assert((nav:ProjectToNavMesh(a,opts)~=nil)==ok)
                assert((nav:SnapToNavMesh(b,opts)~=nil)==ok)
            end
            check(false)
            local g = Instance.new("NavigationGenerator",floor)
            g.Radius = 15
            g:AddNavigationMeshConfiguration(cfg)
            check(true)
            g.Enabled = false
            check(false)
            g.Enabled = true
            g.Position = Vector3.new(0,20,0)
            check(false)
            local high = Vector3.new(0,20,0)
            assert(nav:ProjectToNavMesh(high,opts)==nil)
            opts.AutoGenerateNavigation = true
            assert(nav:ProjectToNavMesh(high,opts)~=nil)
            check(true)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_generators_cover_detours_but_not_small_gaps() {
        let (lua, _) = setup();
        lua.load(r#"
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,80)
            local cfg = Instance.new("NavigationMeshConfiguration")
            local function region(x,z)
                local g = Instance.new("NavigationGenerator", floor)
                g.Position, g.Radius = Vector3.new(x,.5,z), 10
                g:AddNavigationMeshConfiguration(cfg)
                return g
            end
            local left,right = region(-10.05,0),region(10.05,0)
            local f = game:GetService("NavigationService"):CreatePathFollower({
                AutoGenerateNavigation=false, NavigationMeshConfiguration=cfg,
                AgentCanJump=false, WaypointSpacing=math.huge
            })
            f:SetDestination(Vector3.new(15,.5,0))
            local function check(status)
                f:Update(Vector3.new(-15,.5,0))
                assert(f.Status.Name==status, f.Status.Name.." expected "..status)
            end
            check("Failed")
            local bridge = region(0,12)
            check("TraversingPath")
            assert(f:GetNextPosition().Z > 1)
            bridge.Enabled = false
            check("Failed")
            right.Position = Vector3.new(9,.5,0)
            check("TraversingPath")
            left:Destroy()
            check("Waiting")
            f.AutoGenerateNavigation = true
            check("TraversingPath")
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_rejects_foreign_configuration_with_matching_local_id() {
        let (lua, ctx) = setup();
        let (_other_lua, other) = setup();
        let config = world::create_instance(&lua, &ctx, "NavigationMeshConfiguration", None).unwrap();
        let foreign = world::create_instance(&lua, &other, "NavigationMeshConfiguration", None).unwrap();
        assert_eq!(world::instance_id(&config), world::instance_id(&foreign));
        lua.globals().set("cfg", config).unwrap();
        lua.globals().set("foreign", foreign).unwrap();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(80,1,20)
            local g = Instance.new("NavigationGenerator",floor)
            local options = {AutoGenerateNavigation=false, NavigationMeshConfiguration=cfg}
            local function covered()
                return nav:ProjectToNavMesh(Vector3.new(0,.5,0),options) ~= nil
            end
            assert(not covered())
            assert(not pcall(function() g:AddNavigationMeshConfiguration(foreign) end), "foreign add")
            assert(not covered())
            g:AddNavigationMeshConfiguration(cfg)
            assert(covered())
            assert(not pcall(function() g:RemoveNavigationMeshConfiguration(foreign) end), "foreign removal")
            assert(covered())
            options.NavigationMeshConfiguration = foreign
            assert(not pcall(covered))
            assert(not pcall(function() nav:CreatePathFollower(options) end))
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_followers_share_unchanged_generator_coverage() {
        let (lua, _ctx) = setup();
        lua.load(r#"
            floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,20)
            g = Instance.new("NavigationGenerator", floor)
            g.Radius = 25
            cfg = Instance.new("NavigationMeshConfiguration")
            g:AddNavigationMeshConfiguration(cfg)
            local nav = game:GetService("NavigationService")
            local followers = {}
            for i=1,12 do
                local f = nav:CreatePathFollower({NavigationMeshConfiguration=cfg,AutoGenerateNavigation=false})
                f:SetDestination(Vector3.new(10,.5,0))
                followers[i] = f
            end
            function stepAll(status)
                for _,f in followers do
                    f:Update(Vector3.new(-10,.5,0))
                    assert(f.Status.Name==status,f.Status.Name)
                end
            end
            stepAll("TraversingPath")
        "#).exec().unwrap();
        pathfinding::GENERATOR_READS.with(|n| n.set(0));
        lua.load("for i=1,10 do stepAll('TraversingPath') end").exec().unwrap();
        assert!(pathfinding::GENERATOR_READS.with(|n| n.get()) <= 1,
            "{} reads", pathfinding::GENERATOR_READS.with(|n| n.get()));
        lua.load(r#"
            g:RemoveNavigationMeshConfiguration(cfg)
            stepAll("Waiting")
            g:AddNavigationMeshConfiguration(cfg)
            stepAll("TraversingPath")
            floor.Position = Vector3.new(32,0,0)
            stepAll("Waiting")
            floor.Position = Vector3.zero
            stepAll("TraversingPath")
            g.Enabled = false
            stepAll("Waiting")
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_manual_follower_tracks_registered_generator_coverage() {
        let (lua, _) = setup();
        lua.load(r#"
            local floor = Instance.new("Part", workspace)
            floor.Anchored, floor.Size = true, Vector3.new(100,1,20)
            local g = Instance.new("NavigationGenerator", floor)
            local c = Instance.new("NavigationMeshConfiguration")
            local f = game:GetService("NavigationService"):CreatePathFollower({
                NavigationMeshConfiguration=c, AutoGenerateNavigation=false
            })
            f:SetDestination(Vector3.new(20,.5,0))
            local function check(expected)
                f:Update(Vector3.new(-10,.5,0))
                assert(f.Status.Name==expected, f.Status.Name.." expected "..expected)
                if expected=="Waiting" then assert(not f:GetNextPosition()) end
            end
            g:AddNavigationMeshConfiguration(Instance.new("NavigationMeshConfiguration"))
            check("Waiting")
            g:AddNavigationMeshConfiguration(c)
            check("TraversingPath")
            g.Radius = 15
            check("Waiting")
            g.Radius = 30
            check("TraversingPath")
            g.Enabled = false
            check("Waiting")
            g.Enabled = true
            g.Position = Vector3.new(100,0,0)
            check("Waiting")
            g.Position = Vector3.zero
            check("TraversingPath")
            g:RemoveNavigationMeshConfiguration(c)
            check("Waiting")
            g:AddNavigationMeshConfiguration(c)
            check("TraversingPath")
            g:Destroy()
            check("Waiting")
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_generators_track_parent_frames_and_own_their_configurations() {
        let (lua, _) = setup();
        lua.load(r#"
            local p = Instance.new("Part", workspace)
            p.Anchored = true
            p.CFrame = CFrame.new(10,20,30)*CFrame.Angles(0,math.pi/2,0)
            g = Instance.new("NavigationGenerator",p)
            h = Instance.new("NavigationGenerator")
            c = Instance.new("NavigationMeshConfiguration")
            assert(g.Enabled and g.Radius == 200 and g.GenerationScope == Enum.NavigationGenerationScope.All)
            assert(c.AgentHeight == 5 and c.AgentRadius == 1.5 and c.AgentMaxStepHeight == 2)
            assert(c.AgentMaxSlopeAngle == 45.5 and c.SupportedMaterials == "")
            g.Position = Vector3.new(2,3,4)
            assert((g.WorldPosition - p.CFrame * g.Position).Magnitude < .001)
            g.WorldCFrame = CFrame.new(4,5,6)*CFrame.Angles(.3,.2,.1)
            assert((g.WorldPosition - Vector3.new(4,5,6)).Magnitude < .001)
            local rotation = g.WorldCFrame.Rotation
            g.WorldPosition = Vector3.new(1,2,3)
            assert((g.WorldCFrame.LookVector - rotation.LookVector).Magnitude < .001)
            p.Position += Vector3.yAxis
            assert((g.WorldPosition - Vector3.new(1,3,3)).Magnitude < .001)
            g:AddNavigationMeshConfiguration(c)
            h:AddNavigationMeshConfiguration(c)
            g:RemoveNavigationMeshConfiguration(c)
            assert(not pcall(function() h:RemoveNavigationMeshConfiguration(p) end))
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().navigation_configs.len(), 1);
        lua.load("c:Destroy()").exec().unwrap();
        assert!(state(&lua).borrow().navigation_configs.is_empty());
    }

    #[test]
    fn navigation_follower_reuses_unchanged_traversal_permissions() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav=game:GetService("NavigationService")
            local floor=Instance.new("Part",workspace)
            floor.Anchored,floor.Size,floor.Position=true,Vector3.new(80,2,20),Vector3.new(0,-1,0)
            local f=nav:CreatePathFollower()
            local start=Vector3.new(-24,0,0)
            f:SetDestination(Vector3.new(24,0,0))
            f:SetAllowedTraversalTypes({"Walk","Jump"})
            f:Update(start)
            assert(f.Status.Name=="TraversingPath")
            for i=1,10 do
                f:SetAllowedTraversalTypes({"Jump","Walk","Walk"})
                f:Update(start)
            end
            f:AllowAllTraversalTypes()
            f:Update(start)
            f:AllowAllTraversalTypes()
            f:Update(start)
        "#).exec().unwrap();
        assert_eq!(state(&lua).borrow().route_builds, 2);
    }

    #[test]
    fn navigation_links_respect_direction_permissions_and_live_edits() {
        let (lua, _) = setup();
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local function stop(y)
                local part = Instance.new("Part", workspace)
                part.Anchored = true
                part.Size, part.Position = Vector3.new(20,2,20), Vector3.new(0,y-1,0)
                local a = Instance.new("Attachment", part)
                a.Position = Vector3.yAxis
                return a
            end
            local a,b = stop(0),stop(64)
            local link = Instance.new("NavigationLink", workspace)
            link.StartAttachment, link.EndAttachment = a,b
            link.TraversalType, link.Label, link.Bidirectional = "Elevator", "North", false
            local p,q = a.WorldPosition,b.WorldPosition
            local route = nav:FindPathAsync(p,q)
            assert(route.status == Enum.PathStatus.Success, route.status.Name)
            assert(route.waypoints[1].action == Enum.PathWaypointAction.Custom)
            assert(route.waypoints[1].label == "North")
            assert(nav:FindPathAsync(q,p).status == Enum.PathStatus.NoPath)
            local loaded = workspace.Follower
            assert(loaded.AutoGenerateNavigation and loaded.Status.Name == "Ready")
            local cloned = loaded:Clone()
            for _, f in ipairs({loaded, cloned}) do
                f:Update(p)
                assert(f.Status.Name == "Ready")
                f:SetDestination(q)
                f:Update(p)
                assert(f:EnterLink())
                f:Reset()
                assert(f.Status.Name == "Ready" and not f:GetNextPosition())
                f:Destroy()
                assert(not pcall(function() f:Reset() end))
                assert(not pcall(function() f:Update(p) end))
            end
            local allowed, blocked = nav:CreatePathFollower(), nav:CreatePathFollower()
            allowed:SetDestination(q)
            blocked:SetDestination(q)
            allowed:SetAllowedTraversalTypes({"Walk","Elevator"})
            blocked:SetAllowedTraversalTypes({"Walk","North"})
            allowed:Update(p)
            blocked:Update(p)
            assert(allowed:GetNextPosition() and blocked.Status.Name == "Failed")
            for _,bad in {{false},{"Walk",123},{[2]="Elevator"},{Walk=true},{""},{string.char(255)}} do
                assert(not pcall(function() allowed:SetAllowedTraversalTypes(bad) end))
                allowed:Update(p)
                assert(allowed:GetNextPosition(),"invalid permissions replaced a valid route")
            end
            link.TraversalType = "Cable"
            allowed:Update(p)
            assert(allowed.Status.Name == "Failed")
            allowed:AllowAllTraversalTypes()
            allowed:Update(p)
            assert(allowed:EnterLink())
            allowed:ExitLink()
            allowed:SetCosts({North=math.huge})
            allowed:Update(p)
            assert(allowed.Status.Name == "Failed")
            link.Bidirectional = true
            assert(nav:FindPathAsync(q,p).status == Enum.PathStatus.Success)
            link.EndAttachment = nil
            assert(nav:FindPathAsync(q,p).status == Enum.PathStatus.NoPath)
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_preserves_custom_links_at_the_start_of_a_route() {
        let (lua, _) = setup();
        lua.load(r#"
            local service = game:GetService("NavigationService")
            local function stop(y)
                local part = Instance.new("Part", workspace)
                part.Anchored = true
                part.Size, part.Position = Vector3.new(18,2,18), Vector3.new(0,y-1,0)
                local a = Instance.new("Attachment", part)
                a.Position = Vector3.yAxis
                return a
            end
            -- Keep the landing outside the lower floor's endpoint snap radius.
            local low, high = stop(0), stop(96)
            local link = Instance.new("PathfindingLink", workspace)
            link.Attachment0, link.Attachment1, link.Label = low, high, "Lift"
            local options = {AgentCanJump=false}
            local start, goal = low.WorldPosition, high.WorldPosition
            local route = service:FindPathAsync(start, goal, options)
            assert(route.status == Enum.PathStatus.Success and #route.waypoints == 2)
            local function check(w)
                assert(w.action == Enum.PathWaypointAction.Custom, tostring(w.action))
                assert(w.label == "Lift" and w.position == start)
            end
            check(route.waypoints[1])
            local follower = service:CreatePathFollower(options)
            follower:SetDestination(goal)
            follower:Update(start)
            assert(follower:EnterLink() and follower.Status.Name == "TraversingLink")
            follower:Update(start:Lerp(goal, 0.25))
            assert(follower.Status.Name == "TraversingLink", follower.Status.Name)
            check(follower:GetNextWaypoint())
            assert(follower.Status.Name == "TraversingLink")
            -- Force a fresh search near the upper floor. The active edge
            -- still begins below, even though the cursor has moved ahead.
            follower:SetCosts({Lift=2})
            follower:Update(start:Lerp(goal, 0.75))
            assert(follower.Status.Name == "TraversingLink")
            assert(follower:GetNextPosition() == goal)
            follower:ExitLink()
            assert(follower.Status.Name == "TraversingPath")
            assert(not follower:EnterLink())
            assert(follower:GetNextPosition() == goal)
            assert(follower:GetNextWaypoint().action == Enum.PathWaypointAction.Walk)
            follower:ExitLink()
            assert(follower.Status.Name == "Arrived")
            follower:SetDestination(goal)
            follower:Update(start)
            assert(follower:EnterLink())
            follower:Update(goal)
            follower:ExitLink()
            assert(follower.Status.Name == "Arrived")
            assert(not follower:GetNextPosition() and not follower:EnterLink())
            follower:SetDestination(goal)
            follower:Update(start)
            assert(follower:EnterLink())
            follower:Update(start:Lerp(goal, 0.75))
            follower:ExitLink()
            assert(not follower:EnterLink() and follower:GetNextPosition() == goal)
            assert(follower:GetNextWaypoint().position == goal)
            assert(follower.Status.Name == "Arrived")
            assert(follower:GetPreviousWaypoint().position == goal)
            assert(follower.Status.Name == "TraversingPath")
            high.Parent.Position += Vector3.xAxis * 100
            follower:Update(start)
            assert(follower.Status.Name == "Failed" and not follower:GetNextPosition())
            high.Parent.Position -= Vector3.xAxis * 100
            follower:Update(start)
            assert(follower.Status.Name == "TraversingPath")
            follower:Reset()
            follower:ExitLink()
            assert(follower.Status.Name == "Ready")
            follower:SetDestination(goal)
            follower:Update(start)
            assert(follower:EnterLink())
            link:Destroy()
            follower:Update(start:Lerp(goal, 0.75))
            follower:ExitLink()
            assert(follower.Status.Name == "Failed" and not follower:EnterLink())
        "#).exec().unwrap();
    }

    #[test]
    fn navigation_place_settings_plugin_and_tests_maintain_state() {
        let (lua, _) = setup();
        lua.load(r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 2, 100)
            floor.Position = Vector3.new(0, -1, 0)
            floor.Parent = workspace
            local navigation = game:GetService("NavigationService")
            assert(not pcall(Instance.new, "NavigationPathFollower"))
            local projected = navigation:ProjectToNavMesh(Vector3.new(-10, 5, 0))
            assert(projected and math.abs(projected.Y) < 0.01)
            local result = navigation:FindPathAsync(Vector3.new(-10, 2, 0), Vector3.new(-6, 2, 0), { WaypointSpacing = math.huge })
            assert(result.status == Enum.PathStatus.Success and #result.waypoints == 2)
            assert(result.waypoints[1].position and result.waypoints[1].action and result.waypoints[1].label ~= nil)
            local follower = navigation:CreatePathFollower({ AgentRadius = 2, AgentHeight = 5 })
            assert(follower:IsA("NavigationPathFollower"))
            follower:AllowAllTraversalTypes()
            follower:SetCosts({ Walk = 1.5, Jump = 2 })
            follower:SetDestination(Vector3.new(-6, 0, 0), 0.1)
            assert(follower.Status.Name == "Waiting")
            follower:Update(Vector3.new(-10, 2, 0))
            assert(follower.Status.Name == "TraversingPath", follower.Status.Name)
            assert(follower:GetNextPosition() ~= nil)
            local waypoint = follower:GetNextWaypoint()
            assert(type(waypoint) == "table" and waypoint.position and waypoint.action.Name == "Walk")
            assert(type(follower:GetPreviousWaypoint()) == "table")
            for _ = 1, 32 do if follower:GetNextWaypoint() == nil then break end end
            follower:Update(Vector3.new(-6, 0, 0))
            assert(follower.Status.Name == "Arrived", follower.Status.Name)
            local other = navigation:CreatePathFollower()
            other:SetDestination(Vector3.new(6, 0, 0))
            assert(other.Status.Name == "Waiting" and other:GetNextPosition() == nil)
            follower:Reset()
            assert(follower.Status.Name == "Ready")
            local places = game:GetService("PlaceSettings")
            places:SetEnableJumping(false)
            assert(places:GetEnableJumping() == false)
            places:SetEnableJumping(true)
            assert(places:GetEnableJumping() == true)
            places:SetHitAndTouchDetectionMode(Enum.AvatarSettingsHitAndTouchDetectionMode.UseHitbox)
            assert(places:GetHitAndTouchDetectionMode().Name == "UseHitbox")
            local plugin = game:GetService("Plugin")
            plugin:SetSettingAsync("answer", 42)
            assert(plugin:GetSettingAsync("answer") == 42)
            game:GetService("TestService"):RegisterRunner("suite", { name = "suite" })
            local id = game:GetService("TestDiscovery"):DeclareTest({ name = "alpha" })
            assert(id == "alpha" and game:GetService("TestDiscovery"):IsOpen())
            game:GetService("TestRunRequest"):ReportStarted(id)
            game:GetService("TestRunRequest"):ReportResult(id, { name = id, status = "Passed" })
            assert(#game:GetService("TestRunRequest"):GetTests() >= 1)
        "#).exec().unwrap();
    }

    #[test]
    fn model_checks_and_discovery_reject_other_world_handles() {
        let (lua, _ctx) = setup();
        let (_other_lua, other) = setup();
        lua.globals().set("foreign", world::instance(&lua, &other, "model").unwrap()).unwrap();
        lua.load(r#"
            local info = game:GetService("ModelInfoService")
            local discovery = game:GetService("TestDiscovery")
            local request = game:GetService("TestRunRequest")
            assert(#info:GetSlimEligibilityProblems(workspace.Model) > 0)
            local modelOK = pcall(function() info:GetSlimEligibilityProblems(foreign) end)
            local reportOK = pcall(function() discovery:ReportError(foreign,"wrong world") end)
            assert(not modelOK and not reportOK, tostring(modelOK).."/"..tostring(reportOK))
            assert(not pcall(function() discovery:ReportError(nil,"missing source") end))
            assert(not pcall(function() discovery:ReportError(workspace.Model,nil) end))
            assert(#request:GetTests() == 0)
            local id = discovery:ReportError(workspace.Model,"local")
            assert(type(id) == "string" and #request:GetTests() == 1)
            discovery:ReportError(workspace.Model,{})
            local reports = request:GetTests()
            assert(#reports == 2 and (reports[1].error == "{}" or reports[2].error == "{}"))
        "#).exec().unwrap();
    }

    #[test]
    fn test_suites_execute_callbacks_and_report_real_results() {
        let (lua, _) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        lua.load(r#"
            local service = game:GetService("TestService")
            local suite = service:RegisterSuite("suite", { TimeoutSec = 2, Tags = { "fast" } })
            assert(suite.SuiteName == "suite" and suite:GetTestTags()[1] == "fast")
            suite:RegisterTest("pass", function(case)
                case:Assert(true, "passes")
            end, { Tags = { "unit" } })
            suite:RegisterTest("failure", function(case)
                case:Assert(false, "expected failure")
            end)
            suite:RegisterTest("error", function()
                error("uncaught boom")
            end)
            suite:RegisterTest("yield", function(case)
                task.wait(0.01)
                case:Check(true, "resumed")
            end)
            suite:RegisterTest("timeout", function()
                task.wait(3)
            end, { TimeoutSec = 0.05 })
            local run = service:RunTestsAsync()
            assert(run.Total == 5 and run.Passed == 2 and run.Failed == 2 and run.TimedOut == 1, run.Summary)
            assert(run.Status == Enum.TestRunStatus.Fail)
            local results = run:GetTests()
            assert(#results == 5)
            local failure, yielded, timed
            for _, result in ipairs(results) do
                if result.TestName == "failure" then failure = result end
                if result.TestName == "yield" then yielded = result end
                if result.TestName == "timeout" then timed = result end
            end
            assert(failure.Status == Enum.TestCaseStatus.Fail)
            assert(#failure:GetFailures() == 1 and failure:GetFailures()[1].message == "expected failure")
            assert(yielded.Status == Enum.TestCaseStatus.Pass and yielded.PassedChecks == 1)
            assert(timed.Status == Enum.TestCaseStatus.TimedOut)
            local one = service:RunTestsAsync({ SuiteName = "suite", TestName = "pass" })
            assert(one.Total == 1 and one.Passed == 1 and one.Status == Enum.TestRunStatus.Pass)
        "#).exec().unwrap();
    }

    struct TestImageBackend;

    impl crate::animation_assets::AnimationBackend for TestImageBackend {
        fn load(&self, _: &str) -> Result<Json, crate::animation_assets::AssetError> {
            Err(crate::animation_assets::AssetError::LocalUnavailable)
        }

        fn platform_image_bytes(&self, reference: &str) -> Result<Vec<u8>, crate::animation_assets::AssetError> {
            assert_eq!(reference, "rbxassetid://7");
            Ok(base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap())
        }

        fn platform_audio_bytes(&self, reference: &str) -> Result<Vec<u8>, crate::animation_assets::AssetError> {
            assert_eq!(reference, "rbxassetid://8");
            Ok(b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08\0\0\0\0\x01\x03\x02\x01\x00OpusHead".to_vec())
        }

        fn platform_mesh_bytes(&self, reference: &str) -> Result<Vec<u8>, crate::animation_assets::AssetError> {
            assert_eq!(reference, "rbxassetid://9");
            Ok(b"version 1.00\n0\n0\n0\n".to_vec())
        }
    }

    struct TestPreviewBackend;

    impl crate::animation_assets::AnimationBackend for TestPreviewBackend {
        fn load(&self, _: &str) -> Result<Json, crate::animation_assets::AssetError> {
            Err(crate::animation_assets::AssetError::LocalUnavailable)
        }

        fn platform_mesh_bytes(&self, reference: &str) -> Result<Vec<u8>, crate::animation_assets::AssetError> {
            assert_eq!(reference, "rbxassetid://9");
            Ok(b"version 1.01\n1\n[0,0,0][0,0,1][0,0,0][1,0,0][0,0,1][1,0,0][0,1,0][0,0,1][0,1,1]".to_vec())
        }
    }

    #[test]
    fn wrap_preview_loads_meshes_off_the_vm_thread() {
        let (lua, world) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        let backend: std::sync::Arc<dyn crate::animation_assets::AnimationBackend> = std::sync::Arc::new(TestPreviewBackend);
        lua.set_app_data(backend);
        let bake = super::super::wrap_preview::tests::fixture();
        world::set_property(&lua, &world, "wrap", "HSRData", Json::String(String::from_utf8(bake).unwrap())).unwrap();
        lua.load(r#"
            wrap = game:GetService("WrapLayer")
            wrap.CageMeshId = "rbxassetid://9"
            wrap.ReferenceMeshId = "rbxassetid://9"
            token = wrap:BeginReferenceFaceBindingPreview()
            pending = wrap:PreviewReferenceFaceBindingBatch(token, { { VertexIndices = { 0 }, ReferenceFaceIndex = 0, Weight = 1 } })
            assert(pending == false)
        "#).exec().unwrap();
        let token = lua.load("return token").eval::<i32>().unwrap();
        for _ in 0..1000 {
            tick(&lua, &world).unwrap();
            if state(&lua).borrow().previews.get(&token).is_some_and(|preview| preview.loaded.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let app = state(&lua);
        let preview_state = app.borrow();
        let preview = preview_state.previews.get(&token).unwrap();
        let Some((cage, reference)) = &preview.loaded else {
            panic!("mesh load did not complete: {:?}", preview.load_error);
        };
        assert_eq!(cage.positions.len(), 9);
        assert_eq!(reference.indices.as_ref(), &[0, 1, 2]);
        drop(preview_state);
        assert!(lua.load("return wrap:PreviewReferenceFaceBindingBatch(token, { { VertexIndices = { 0 }, ReferenceFaceIndex = 0, Weight = 1 } })").eval::<bool>().unwrap());
        let app = state(&lua);
        let preview_state = app.borrow();
        let record = &preview_state.previews.get(&token).unwrap().bake.as_ref().unwrap().bindings[0];
        assert_eq!(&record[6..8], &[255, 0]);
        assert_eq!(record[9], 2);
        let deformed = preview_state.previews.get(&token).unwrap().deformed.as_ref().unwrap();
        assert_eq!(&deformed.positions[..3], &[0.0, 0.0, 0.0]);
        assert_eq!(&deformed.positions[3..6], &[1.0, 0.0, 0.0]);
        let uri = format!("rbxtemp://wrap-preview/{token}");
        assert_eq!(world::get_property(&world, "part", "MeshContent").unwrap().as_str(), Some(uri.as_str()));
        let asset = preview_asset(&lua, &Json::String(uri)).unwrap();
        assert_eq!(asset["positions"][0], json!(0.0));
        assert_eq!(asset["positions"][3], json!(1.0));
    }

    #[test]
    fn decal_upload_uses_real_png_bytes() {
        let (lua, world) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        let backend: std::sync::Arc<dyn crate::animation_assets::AnimationBackend> = std::sync::Arc::new(TestImageBackend);
        lua.set_app_data(backend);
        let (session, mock) = crate::allocation::tests::mock_session(vec![
            crate::allocation::tests::wire(200, None, false, r#"{"assetId":456}"#),
        ]);
        lua.set_app_data(std::sync::Arc::new(std::sync::Mutex::new(session)));
        lua.load(r#"
            resume_ok, resume_error = coroutine.resume(coroutine.create(function()
                result, upload_error = game:GetService("AssetService"):CreatePlatformContentAsync(
                    workspace.Decal,
                    Enum.AssetType.Image,
                    { CreatorType = Enum.AssetCreatorType.User, CreatorId = 42 }
                )
            end))
        "#).exec().unwrap();
        for _ in 0..1000 {
            tick(&lua, &world).unwrap();
            super::super::services::tick(&lua, &world).unwrap();
            super::super::host_io_bindings::pump(&lua).unwrap();
            super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
            if lua.load("return not resume_ok or result ~= nil or upload_error ~= nil").eval::<bool>().unwrap() { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        lua.load(r#"
            assert(resume_ok, resume_error)
            assert(result, upload_error or "decal upload did not resume before the test deadline")
            assert(result.Uri == "rbxassetid://456", result.Uri)
        "#).exec().unwrap();
        let (_, method, path, _, body) = crate::allocation::tests::captured_request(&mock, 0);
        assert_eq!(method, "POST");
        assert_eq!(path, "/assets/user-auth/v1/assets");
        let body = body.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("\"assetType\":\"Image\""));
        assert!(text.contains("Content-Type: image/png"));
        assert_eq!(text.matches("---------PublishServiceCreateAsset--\r\n").count(), 1);
        assert!(body.windows(8).any(|window| window == b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn platform_content_uploads_sound_and_special_mesh_real_bytes() {
        let (lua, world) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        let backend: std::sync::Arc<dyn crate::animation_assets::AnimationBackend> = std::sync::Arc::new(TestImageBackend);
        lua.set_app_data(backend);
        let (session, mock) = crate::allocation::tests::mock_session(vec![
            crate::allocation::tests::wire(200, None, false, r#"{"assetId":457}"#),
            crate::allocation::tests::wire(200, None, false, r#"{"assetId":458}"#),
        ]);
        lua.set_app_data(std::sync::Arc::new(std::sync::Mutex::new(session)));
        lua.load(r#"
            function start_upload(upload_index)
                result = nil
                upload_error = nil
                resume_ok, resume_error = coroutine.resume(coroutine.create(function()
                    if upload_index == 0 then
                        result, upload_error = game:GetService("AssetService"):CreatePlatformContentAsync(
                            workspace.Sound,
                            Enum.AssetType.Audio,
                            { CreatorType = Enum.AssetCreatorType.User, CreatorId = 42 }
                        )
                    else
                        result, upload_error = game:GetService("AssetService"):CreatePlatformContentAsync(
                            workspace.Part.SpecialMesh,
                            Enum.AssetType.Mesh,
                            { CreatorType = Enum.AssetCreatorType.User, CreatorId = 42 }
                        )
                    end
                end))
            end
        "#).exec().unwrap();
        for upload_index in 0..2 {
            lua.globals().set("upload_index", upload_index).unwrap();
            lua.load("start_upload(upload_index)").exec().unwrap();
            for _ in 0..1000 {
                tick(&lua, &world).unwrap();
                super::super::services::tick(&lua, &world).unwrap();
                super::super::host_io_bindings::pump(&lua).unwrap();
                super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
                if lua.load("return result ~= nil").eval::<bool>().unwrap() { break; }
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(lua.load("return resume_ok").eval::<bool>().unwrap());
            assert_eq!(lua.load("return upload_error").eval::<Option<String>>().unwrap(), None);
            assert_eq!(lua.load("return result.Uri").eval::<String>().unwrap(), format!("rbxassetid://{}", 457 + upload_index));
            let (_, method, path, _, body) = crate::allocation::tests::captured_request(&mock, upload_index as usize);
            assert_eq!(method, "POST");
            assert_eq!(path, "/assets/user-auth/v1/assets");
            let body = body.unwrap();
            let text = String::from_utf8_lossy(&body);
            if upload_index == 0 {
                let audio = b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\x05\x06\x07\x08\0\0\0\0\x01\x03\x02\x01\x00OpusHead";
                assert!(text.contains("\"assetType\":\"Audio\""));
                assert!(text.contains("Content-Type: audio/ogg"));
                assert!(body.windows(audio.len()).any(|window| window == audio));
            } else {
                let mesh = b"version 1.00\n0\n0\n0\n";
                assert!(text.contains("\"assetType\":\"Mesh\""));
                assert!(text.contains("Content-Type: model/x-file-mesh-data"));
                assert!(text.contains("\"DirectUploadMesh\":\"true\""));
                assert!(body.windows(mesh.len()).any(|window| window == mesh));
            }
        }
    }

    #[test]
    fn platform_content_serializes_uploads_and_returns_real_content() {
        let (lua, world) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        let (session, mock) = crate::allocation::tests::mock_session(vec![
            crate::allocation::tests::wire(200, None, false, r#"{"assetId":123}"#),
            crate::allocation::tests::wire(200, None, false, r#"{"assetId":123}"#),
        ]);
        lua.set_app_data(std::sync::Arc::new(std::sync::Mutex::new(session)));
        lua.load(r#"
            resume_ok, resume_error = coroutine.resume(coroutine.create(function()
                result, upload_error = game:GetService("AssetService"):CreatePlatformContentAsync(
                    workspace.Model,
                    Enum.AssetType.Model,
                    { CreatorType = Enum.AssetCreatorType.User, CreatorId = 42, IsPackage = true }
                )
            end))
        "#).exec().unwrap();
        let mut task_errors = Vec::new();
        for _ in 0..1000 {
            tick(&lua, &world).unwrap();
            super::super::services::tick(&lua, &world).unwrap();
            super::super::host_io_bindings::pump(&lua).unwrap();
            let report = super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
            task_errors.extend(report.errors);
            if lua.load("return result ~= nil").eval::<bool>().unwrap() { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(task_errors.is_empty(), "{task_errors:?}");
        assert!(lua.load("return resume_ok").eval::<bool>().unwrap());
        let error = lua.load("return upload_error").eval::<Option<String>>().unwrap();
        assert_eq!(error, None);
        assert_eq!(lua.load("return result.Uri").eval::<String>().unwrap(), "rbxassetid://123");
        let (host, method, path, headers, body) = crate::allocation::tests::captured_request(&mock, 0);
        assert_eq!(host, "apis.roblox.com");
        assert_eq!(method, "POST");
        assert_eq!(path, "/assets/user-auth/v1/assets");
        assert!(headers.iter().any(|(key, value)| key == "Content-Type" && value == "multipart/form-data; boundary=-------PublishServiceCreateAsset"));
        let body = body.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("\"assetType\":\"Model\""));
        assert!(text.contains("\"userId\":42"));
        assert!(text.contains("\"PublishAsPackage\":\"true\""));
        assert!(text.contains("<roblox!"));
        lua.load(r#"
            result = nil
            resume_ok, resume_error = coroutine.resume(coroutine.create(function()
                result, upload_error = game:GetService("AssetService"):CreatePlatformContentAsync(
                    workspace.Model,
                    Enum.AssetType.Model,
                    { CreatorType = Enum.AssetCreatorType.User, CreatorId = 42, UpdateTarget = "rbxassetid://123" }
                )
            end))
        "#).exec().unwrap();
        for _ in 0..1000 {
            tick(&lua, &world).unwrap();
            super::super::services::tick(&lua, &world).unwrap();
            super::super::host_io_bindings::pump(&lua).unwrap();
            super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
            if lua.load("return result ~= nil").eval::<bool>().unwrap() { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(lua.load("return result.Uri").eval::<String>().unwrap(), "rbxassetid://123");
        let (_, method, path, _, body) = crate::allocation::tests::captured_request(&mock, 1);
        assert_eq!(method, "PUT");
        assert_eq!(path, "/assets/user-auth/v1/assets/123");
        let body = body.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("\"assetId\":123"));
        assert!(text.contains("<roblox!"));
    }

    #[test]
    fn screenshot_capture_round_trip_writes_png_and_fires_events() {
        let (lua, world) = setup();
        let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
        super::super::scheduler::install(&lua, &scheduler).unwrap();
        lua.load(r#"
            local service = game:GetService("CaptureService")
            began, ended = 0, 0
            service.CaptureBegan:Connect(function(capture_type)
                assert(capture_type == Enum.CaptureType.Screenshot)
                began += 1
            end)
            service.CaptureEnded:Connect(function(capture_type)
                assert(capture_type == Enum.CaptureType.Screenshot)
                ended += 1
            end)
            service.CaptureSaved:Connect(function(info) saved = info end)
            service.UserCaptureSaved:Connect(function(content_id) user_content_id = content_id end)
            capture_id = service:SaveScreenshotCaptureWithId("renderer probe")
            assert(capture_id > 0)
        "#).exec().unwrap();
        let capture_id = lua.load("return capture_id").eval::<i64>().unwrap();
        let requests = take_screenshot_requests(&lua).unwrap();
        assert_eq!(requests, vec![json!({"id":capture_id})]);
        assert!(take_screenshot_requests(&lua).unwrap().is_empty());
        let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap();
        let result = complete_screenshot(&lua, &world, &json!({"id":capture_id,"data":STANDARD.encode(&png)})).unwrap();
        assert_eq!(result["contentId"], json!(format!("Screenshots/{capture_id}.png")));
        assert_eq!(result["additionalInfo"], json!("renderer probe"));
        for _ in 0..5 {
            super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
        }
        lua.load(r#"
            assert(began == 1 and ended == 1)
            assert(saved.contentId == "Screenshots/" .. capture_id .. ".png")
            assert(saved.filePath == saved.contentId and saved.type == Enum.CaptureType.Screenshot)
            assert(user_content_id == saved.contentId)
            local bytes = readfile(saved.filePath)
            assert(string.sub(bytes, 1, 8) == string.char(137, 80, 78, 71, 13, 10, 26, 10))
        "#).exec().unwrap();
        assert_eq!(lua.load("return #readfile(saved.filePath)").eval::<usize>().unwrap(), png.len());
        assert!(take_screenshot_requests(&lua).unwrap().is_empty());
        assert!(complete_screenshot(&lua, &world, &json!({"id":capture_id,"data":STANDARD.encode(&png)})).is_err());
        lua.load("failed_capture_id = game:GetService('CaptureService'):SaveScreenshotCaptureWithId()").exec().unwrap();
        let failed_id = lua.load("return failed_capture_id").eval::<i64>().unwrap();
        assert_eq!(take_screenshot_requests(&lua).unwrap(), vec![json!({"id":failed_id})]);
        let error = complete_screenshot(&lua, &world, &json!({"id":failed_id,"error":"renderer unavailable"})).unwrap_err();
        assert_eq!(error, "renderer unavailable");
        for _ in 0..5 {
            super::super::frame_phases::step(&lua, &world, &scheduler, Instant::now(), 0.01, Duration::from_millis(20)).unwrap();
        }
        assert_eq!(lua.load("return ended").eval::<i64>().unwrap(), 2);
        assert!(!lua.load(format!("return isfile('Screenshots/{failed_id}.png')")).eval::<bool>().unwrap());
    }

    #[test]
    fn export_and_preview_produce_real_data() {
        let (lua, _) = setup();
        lua.load(r#"
            local result = game:GetService("SerializationService"):ExportContentToBufferAsync({ workspace.Part }, Enum.ContentExportFormat.Gltf)
            assert(result.format == Enum.ContentExportFormat.Gltf)
            local text = buffer.tostring(result.buffer)
            assert(text:find('"asset"', 1, true) and text:find('"bufferViews"', 1, true))
            assert(text:find('"POSITION"', 1, true) and text:find("data:application/octet-stream;base64,", 1, true))
            assert(not pcall(function()
                return game:GetService("SerializationService"):ExportContentToBufferAsync({ workspace.Part }, Enum.ContentExportFormat.Obj)
            end))
            local wrap = game:GetService("WrapLayer")
            local token = wrap:BeginReferenceFaceBindingPreview()
            assert(token > 0)
            local preview_ok, preview_error = pcall(function()
                return wrap:PreviewReferenceFaceBindingBatch(token, { { VertexIndices = { 0 }, ReferenceFaceIndex = 0, Weight = 1 } })
            end)
            assert(not preview_ok and preview_error:find("publish-time skinning bake", 1, true), tostring(preview_error))
            assert(not pcall(function()
                return wrap:PreviewReferenceFaceBindingBatch(token, {})
            end))
            assert(not pcall(function()
                return wrap:PreviewReferenceFaceBindingBatch(token + 1, { { VertexIndices = { 0 }, ReferenceFaceIndex = 0, Weight = 1 } })
            end))
            assert(not pcall(function()
                return wrap:PreviewReferenceFaceBindingBatch(token, { { VertexIndices = { -1 }, ReferenceFaceIndex = 0, Weight = 1 } })
            end))
            wrap.CageMeshId = "rbxassetid://1"
            local changed_ok, changed_error = pcall(function()
                return wrap:PreviewReferenceFaceBindingBatch(token, { { VertexIndices = { 0 }, ReferenceFaceIndex = 0, Weight = 1 } })
            end)
            assert(not changed_ok and changed_error:find("meshes changed", 1, true), tostring(changed_error))
            assert(wrap:CancelReferenceFaceBindingPreview(token))
            assert(not wrap:CancelReferenceFaceBindingPreview(token))
        "#).exec().unwrap();
    }
}
