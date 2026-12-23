//! Health changes preserve their values across deferred root and Actor delivery.
use super::{
    property_events, signals,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
use std::collections::{HashMap, HashSet};
fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}
fn number(value: &Json) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}
fn known(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<f64> {
    world::get_property(ctx, id, key)
        .ok()
        .as_ref()
        .and_then(number)
        .ok_or_else(|| err(format!("{key} is not a known finite health value")))
}
fn reference(value: &Json) -> Option<String> {
    value
        .as_str()
        .or_else(|| value.get("$ref").and_then(Json::as_str))
        .map(str::to_owned)
}
fn death_allowed(
    ctx: &WorldRef,
    id: &str,
    parents: &HashMap<String, Option<String>>,
    classes: &HashMap<String, String>,
) -> bool {
    if world::get_property(ctx, id, "__HumanoidStateEnabled_15")
        .ok()
        .and_then(|v| v.as_bool())
        == Some(false)
    {
        return false;
    }
    let world = ctx.borrow();
    let mut cursor = parents
        .get(id)
        .cloned()
        .unwrap_or_else(|| world.nodes.live_parent(id));
    let mut seen = HashSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            break;
        }
        if classes
            .get(&id)
            .map(String::as_str)
            .or_else(|| world.nodes.class_name(&id))
            == Some("Workspace")
        {
            return true;
        }
        cursor = parents
            .get(&id)
            .cloned()
            .unwrap_or_else(|| world.nodes.live_parent(&id));
    }
    false
}
// Unchanged fields stay lazy: ordinary health updates need no collision reads.
#[derive(Default)]
struct CollisionSettings {
    single: Option<bool>,
    body: Option<bool>,
    r15: Option<bool>,
}

impl CollisionSettings {
    fn is_r15(rig: &Json) -> bool {
        rig.as_i64().or_else(|| rig["$enum"]["value"].as_i64()) == Some(1)
            || rig.as_str() == Some("R15")
    }

    fn resolve(&self, ctx: &WorldRef, id: &str) -> Option<bool> {
        let single = self.single.unwrap_or_else(||
            world::stored_property(ctx, id, "UsesAvatarCollider") == Some(Json::Bool(true)));
        let body = self.body.unwrap_or_else(||
            world::stored_property(ctx, id, "BodyPartsCollidableOnDeath") != Some(Json::Bool(false)));
        if !single && body {
            return None;
        }
        self.r15.unwrap_or_else(|| world::get_property(ctx, id, "RigType")
            .is_ok_and(|rig| Self::is_r15(&rig))).then_some(body)
    }
}

struct DeathCollision {
    character: String,
    body: bool,
}

impl DeathCollision {
    fn read(ctx: &WorldRef, id: &str) -> Option<Self> {
        let character = ctx.borrow().nodes.live_parent(id)?;
        let body = CollisionSettings::default().resolve(ctx, id)?;
        world::is_a(ctx, &character, "Model").then_some(Self { character, body })
    }

    fn decision(&self, ctx: &WorldRef, part: &str) -> Option<bool> {
        let w = ctx.borrow();
        if w.nodes.live_parent_str(part).as_deref() != Some(self.character.as_str()) {
            return None;
        }
        let name = w.nodes.header_name(part)?;
        world::R15_PARTS
            .contains(&name.as_ref())
            .then_some(self.body && name != "HumanoidRootPart")
    }

    fn targets(&self, ctx: &WorldRef) -> Vec<(String, bool)> {
        world::children(ctx, &self.character).into_iter().filter_map(|part| {
            let collide = self.decision(ctx, &part)?;
            world::is_a(ctx, &part, "BasePart").then_some((part, collide))
        }).collect()
    }

    fn apply(lua: &Lua, ctx: &WorldRef, targets: Vec<(String, bool)>) -> mlua::Result<()> {
        let mut changed = Vec::new();
        for (part, collide) in targets {
            if !ctx.borrow().nodes.is_live(&part)
                || world::get_property(ctx, &part, "CanCollide").ok() == Some(Json::Bool(collide))
            {
                continue;
            }
            world::set_engine_property(ctx, &part, "CanCollide", Json::Bool(collide), None)?;
            changed.push(part);
        }
        for part in changed {
            world::emit_property_changed_direct(lua, ctx, &part, "CanCollide")?;
        }
        Ok(())
    }
}

fn get_death_collision(
    _lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let part = args
        .front()
        .and_then(|arg| world::instance_id_in(arg, ctx))
        .filter(|p| world::is_a(ctx, p, "BasePart"))
        .ok_or_else(|| err("Expected a BasePart"))?;
    let Some(Value::Boolean(fallback)) = args.get(1) else {
        return Err(err("Expected a boolean fallback"));
    };
    let value = DeathCollision::read(ctx, id)
        .and_then(|rule| rule.decision(ctx, &part))
        .unwrap_or(*fallback);
    Ok(MultiValue::from_vec(vec![Value::Boolean(value)]))
}

struct Death {
    collision: Vec<(String, bool)>,
    character: Option<String>,
    break_joints: bool,
    superseded_from: Option<i32>,
}

fn fire(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    health: f64,
    died: bool,
    local: bool,
    death: Option<Death>,
    created_later: &dyn Fn(&str) -> bool,
) -> mlua::Result<()> {
    if let Some(death) = death.filter(|_| ctx.borrow().nodes.is_live(id)) {
        // A later received state has already been committed. Report the
        // intermediate transition without overwriting that final state.
        if let Some(old) = death.superseded_from {
            super::humanoid_state::notify(lua, ctx, id, Some(old), 15)?;
        } else {
            let old = super::humanoid_state::observed(ctx, id)?.or(Some(8));
            if old != Some(15) {
                world::set_engine_property(ctx, id, "__HumanoidStateFeedback", json!(15), None)?;
                if local {
                    super::humanoid_state::emit(lua, ctx, id, old, 15)?;
                } else {
                    super::humanoid_state::notify(lua, ctx, id, old, 15)?;
                }
            }
        }
        let character = death.character.as_deref().filter(|p| ctx.borrow().nodes.is_live(p));
        DeathCollision::apply(lua, ctx, death.collision)?;
        // A local seat owns its weld, not the avatar rig. Release it after
        // entering Dead so standing up cannot trigger a Running transition.
        super::seats::local_release(lua, ctx, id, false, local)?;
        if let Some(model) = character.filter(|p| death.break_joints
            && world::is_a(ctx, p, "Model") && !world::is_a(ctx, p, "Workspace"))
        {
            super::joint_graph::break_attached_joints(lua, ctx, model, local, Some(created_later))?;
        }
    }
    signals::fire(
        lua,
        ctx,
        id,
        "HealthChanged",
        MultiValue::from_vec(vec![Value::Number(health)]),
    )?;
    if died {
        signals::fire(lua, ctx, id, "Died", MultiValue::new())?;
    }
    Ok(())
}
// Only inspect a previously connected neck. Initial construction (including
// incomplete streamed rigs) must never count as disconnection.
fn neck_owner(ctx: &WorldRef, joint: &str) -> Option<String> {
    let w = ctx.borrow();
    if !matches!(
        w.nodes.live_class_name(joint)?,
        "Motor6D" | "AnimationConstraint"
    ) {
        return None;
    }
    if !w.nodes.name_matches(joint, "Neck")
        || world::get_property(ctx, joint, "Enabled").ok() == Some(Json::Bool(false))
    {
        return None;
    }
    let [a, b] = super::joint_graph::pending_endpoints(&w, joint, "", &Json::Null)?;
    let (head, torso) = if w.nodes.name_matches(&a, "Head") {
        (a, b)
    } else {
        (b, a)
    };
    let model = w.nodes.live_parent(&head)?;
    if !w.nodes.name_matches(&head, "Head")
        || !matches!(
            w.nodes.header_name(&torso)?.as_ref(),
            "Torso" | "UpperTorso"
        )
        || w.nodes.live_parent_str(&torso).as_deref() != Some(model.as_str())
        || !world::is_inside(ctx, joint, &model)
    {
        return None;
    }
    let h = w.first_child_of_class(&model, "Humanoid")?;
    if w.nodes.server_owned(&h) != Some(false)
        && !super::client_replication::controls_humanoid(ctx, &h)
    {
        return None;
    }
    (known(ctx, &h, "Health").ok()? > 0.
        && world::get_property(ctx, &h, "RequiresNeck").ok() != Some(Json::Bool(false)))
    .then_some(h)
}

struct Rebuilding(String);

pub(super) fn is_rebuilding(lua: &Lua, h: &str) -> bool {
    lua.app_data_ref::<Rebuilding>().is_some_and(|scope| scope.0 == h)
}

// Only an engine-managed swap may temporarily detach a connected body part.
// Restore the previous scope even if the replacement fails.
pub(super) fn rebuilding<T>(
    lua: &Lua,
    h: &str,
    apply: impl FnOnce() -> mlua::Result<T>,
) -> mlua::Result<T> {
    let previous = lua.set_app_data(Rebuilding(h.to_owned()));
    let result = apply();
    lua.remove_app_data::<Rebuilding>();
    if let Some(old) = previous {
        lua.set_app_data(old);
    }
    result
}

pub(super) fn neck_before(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    hierarchy: bool,
) -> Option<(String, String)> {
    let w = ctx.borrow();
    let capture = |joint: &str| {
        let h = neck_owner(ctx, joint)?;
        if is_rebuilding(lua, &h) {
            return None;
        }
        Some((joint.to_owned(), h))
    };
    let class = w.nodes.live_class_name(id)?;
    if matches!(class, "Motor6D" | "AnimationConstraint") {
        return capture(id);
    }
    if !hierarchy {
        return None;
    }
    let nested_neck = |root: &str, h: &str| {
        world::world_descendants(&w, root).into_iter()
            .filter(|j| w.nodes.name_matches(j, "Neck"))
            .find_map(|j| capture(&j).filter(|(_, humanoid)| humanoid == h))
    };
    // A folder may carry either the joint itself or an endpoint socket.
    // Follow the endpoint to the first part, as the joint graph does,
    // even when non-attachment containers intervene.
    let container = matches!(class, "Folder" | "Model");
    let mut ancestors = world::live_attachment_path(&w, id).skip(1)
        .take_while(|p| !matches!(w.nodes.live_class_name(p), Some("Workspace" | "WorldModel")));
    let mut enclosing = None;
    let part = if container || matches!(class, "Attachment" | "Bone") {
        ancestors.find(|p| {
            if container && enclosing.is_none() && w.nodes.live_class_name(p) == Some("Model") {
                enclosing = w.first_child_of_class(p, "Humanoid");
            }
            world::is_a(ctx, p, "BasePart")
        })
    } else { Some(id) };
    let endpoint = part.filter(|p| matches!(w.nodes.header_name(p).as_deref(),
        Some("Head" | "Torso" | "UpperTorso")))
        .and_then(|p| w.nodes.live_parent_str(p))
        .and_then(|model| w.first_child_of_class(&model, "Humanoid").map(|h| (model, h)));
    let Some((model, h)) = endpoint else {
        if !container { return None; }
        let h = enclosing.or_else(|| ancestors
            .filter(|p| w.nodes.live_class_name(p) == Some("Model"))
            .find_map(|p| w.first_child_of_class(p, "Humanoid")))?;
        return nested_neck(id, &h);
    };
    // A neck may live on either endpoint, or directly on the character.
    if let Some(neck) = w
        .first_child_named(&model, "Neck")
        .and_then(|j| capture(&j))
    {
        return Some(neck);
    }
    for parent in ["Head", "Torso", "UpperTorso"]
        .into_iter()
        .filter_map(|name| w.first_child_named(&model, name))
    {
        if let Some(neck) = w
            .first_child_named(&parent, "Neck")
            .and_then(|j| capture(&j))
        {
            return Some(neck);
        }
    }
    // A sibling with the same name can hide the actual joint, which
    // may also be nested inside a folder rather than a direct child.
    nested_neck(&model, &h)
}

pub(super) fn check_neck(
    lua: &Lua,
    ctx: &WorldRef,
    owner: Option<(String, String)>,
) -> mlua::Result<()> {
    if let Some((joint, h)) = owner {
        if neck_owner(ctx, &joint).as_ref() != Some(&h) && ctx.borrow().nodes.is_live(&h) {
            request_death(lua, ctx, &h)?;
        }
    }
    Ok(())
}

// Resolve before the solver collects assemblies: death can split a rig.
pub(super) fn request_death(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<bool> {
    if !death_allowed(ctx, id, &HashMap::new(), &HashMap::new())
        || !super::humanoid_state::evaluates(ctx, id)
    {
        return Ok(false);
    }
    set_humanoid_health(lua, ctx, id, "Health", Value::Number(0.))
}

fn set_humanoid_health(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if !world::is_a(ctx, id, "Humanoid") || !matches!(key, "Health" | "MaxHealth") {
        return Ok(false);
    }
    if !ctx.borrow().nodes.is_live(id) {
        return Err(err("health receiver is destroyed"));
    }
    let requested = match value {
        Value::Number(v) => v,
        Value::Integer(v) => v as f64,
        _ => return Err(err("health must be a number")),
    };
    if !requested.is_finite() {
        return Err(err("health must be finite"));
    }
    let old = world::get_property(ctx, id, "Health")?
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| err("Health is not a known finite health value"))?;
    let old_max = world::get_property(ctx, id, "MaxHealth")
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite());
    let max = if key == "MaxHealth" {
        requested.max(0.)
    } else {
        match old_max {
            Some(value) => value.max(0.),
            None if old <= 0. || requested <= old => old.max(0.),
            None => return Err(err("healing requires a known MaxHealth")),
        }
    };
    let next = if old <= 0. {
        0.
    } else if key == "Health" {
        requested.clamp(0., max)
    } else {
        old.min(max)
    };
    let max_changed = key == "MaxHealth" && old_max != Some(max);
    if max_changed {
        world::set_property(lua, ctx, id, "MaxHealth", json!(max))?;
        if next != old {
            // The following Health mutation carries the single resulting event
            // to peer VMs; do not report the pre-clamp health first.
            if let Some(row) = ctx
                .borrow_mut()
                .effects
                .get_mut("mutations")
                .and_then(Json::as_array_mut)
                .and_then(|rows| rows.last_mut())
            {
                row["_humanoid_health_silent"] = json!(true);
            }
        }
    }
    if next != old {
        world::set_property(lua, ctx, id, "Health", json!(next))?;
    }
    if next != old || max_changed {
        let dying = old > 0. && next <= 0.;
        let died = dying && death_allowed(ctx, id, &HashMap::new(), &HashMap::new());
        if dying {
            // State enablement is local engine state, not a property journal
            // row. Capture the event decision before a peer sees later settings.
            if let Some(row) = ctx
                .borrow_mut()
                .effects
                .get_mut("mutations")
                .and_then(Json::as_array_mut)
                .and_then(|rows| rows.last_mut())
            {
                row["_humanoid_died"] = json!(died);
            }
        }
        let death = (died && super::humanoid_state::evaluates(ctx, id)).then(|| Death {
            collision: DeathCollision::read(ctx, id).map(|rule| rule.targets(ctx)).unwrap_or_default(),
            character: ctx.borrow().nodes.live_parent(id),
            break_joints: world::stored_property(ctx, id, "BreakJointsOnDeath") != Some(Json::Bool(false)),
            superseded_from: None,
        });
        fire(lua, ctx, id, next, died, true, death, &|_| false)?;
    }
    Ok(true)
}

fn protected(ctx: &WorldRef, id: &str) -> bool {
    let world = ctx.borrow();
    let fields = world.nodes.class_ids("ForceField");
    if fields.is_empty() {
        return false;
    }
    let owner = world.nodes.live_parent(id);
    let mut parents = HashSet::new();
    let mut cursor = owner.as_deref().map(str::to_owned);
    while let Some(node) = cursor {
        if world.nodes.class_name(&node) == Some("Workspace") {
            break;
        }
        cursor = world.nodes.live_parent(&node);
        if !parents.insert(node) {
            break;
        }
    }
    // RootPart already resolves the character's named child. A second search
    // by name could select a different instance when names collide.
    let root = std::cell::OnceCell::new();
    fields.iter().any(|field| {
        let Some(parent) = world.nodes.live_parent_str(field) else { return false };
        owner.as_deref() == Some(parent.as_ref())
            || parents.contains(parent.as_ref())
            || root.get_or_init(|| {
                world::get_property(ctx, id, "RootPart").ok().as_ref().and_then(reference)
            }).as_deref() == Some(parent.as_ref())
    })
}
fn take_damage(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "Humanoid") || !ctx.borrow().nodes.is_live(id) {
        return Err(err("TakeDamage requires a live Humanoid"));
    }
    let amount = args.front().and_then(|v| match v {
        Value::Integer(v) => Some(*v as f64),
        Value::Number(v) => Some(*v),
        _ => None,
    });
    let amount = amount
        .filter(|v| v.is_finite())
        .filter(|_| args.len() == 1)
        .ok_or_else(|| err("TakeDamage expects one finite number"))?;
    if protected(ctx, id) {
        return Ok(MultiValue::new());
    }
    let health = known(ctx, id, "Health")?;
    if health <= 0. {
        return Ok(MultiValue::new());
    }
    let next = if amount >= 0. {
        (health - amount).max(0.)
    } else {
        let max = known(ctx, id, "MaxHealth")?.max(0.);
        if -amount >= max - health {
            max
        } else {
            health - amount
        }
    };
    set_humanoid_health(lua, ctx, id, "Health", Value::Number(next))?;
    Ok(MultiValue::new())
}
pub(super) fn install(ctx: &WorldRef) {
    for key in ["Health", "MaxHealth"] {
        world::register_keyed_setter(ctx, key, set_humanoid_health);
    }
    for key in ["HealthChanged", "Died"] {
        world::register_keyed_getter(ctx, key, |lua, ctx, id, key| {
            if world::is_a(ctx, id, "Humanoid") {
                Ok(Some(signals::signal(lua, ctx, id, key)?))
            } else {
                Ok(None)
            }
        });
    }
    world::register_method(ctx, "Humanoid", "TakeDamage", take_damage);
    world::register_method(ctx, "Humanoid", "GetCanCollideOnDeath", get_death_collision);
}
#[derive(Default)]
pub(super) struct Receipt(
    HashMap<usize, (String, f64, bool)>,
    HashMap<usize, Death>,
    // Last creation index per replacement joint, shared across deaths.
    HashMap<String, usize>,
);
impl Receipt {
    fn cancel_collision(&mut self, id: &str) {
        for death in self.1.values_mut() {
            death.collision.retain(|(part, _)| part != id);
        }
    }

    pub(super) fn enters_dead(&self, index: usize) -> bool {
        self.1.contains_key(&index)
    }

    pub(super) fn supersede_death(&mut self, index: usize, old: i32) {
        if let Some(death) = self.1.get_mut(&index) {
            death.superseded_from = Some(old);
        }
    }

    pub(super) fn publish(&mut self, lua: &Lua, ctx: &WorldRef, index: usize) -> mlua::Result<()> {
        if let Some((id, health, died)) = self.0.remove(&index) {
            let death = self.1.remove(&index);
            fire(lua, ctx, &id, health, died, false, death, &|joint| {
                self.2.get(joint).is_some_and(|created| *created > index)
            })?;
        }
        Ok(())
    }
}
#[derive(Default)]
struct Health {
    collision: CollisionSettings,
    break_joints: Option<bool>,
    evaluates: bool,
    value: Option<f64>,
    // Received public Health takes precedence over Health_XML, unlike a
    // local override which an incoming update clears.
    public: Option<Json>,
    max: Option<f64>,
}
pub(super) fn prepare(ctx: &WorldRef, actions: &[Json], previous: Option<u64>,
    early: &world::EarlyFields, hierarchy: &super::hierarchy_events::Receipt) -> Receipt {
    let fresh = |a: &Json| previous.is_none_or(|seq| a["sequence"].as_u64().unwrap_or(0) > seq);
    let mut receipt = Receipt::default();
    if !actions.iter().any(|a| {
        fresh(a)
            && property_events::relevant(a)
            && (a["fields"].get("Health").is_some()
                || a["fields"].get("Health_XML").is_some()
                || a["fields"].get("MaxHealth").is_some()
                || matches!(
                    a.get("property")
                        .or_else(|| a.get("key"))
                        .and_then(Json::as_str),
                    Some("Health" | "Health_XML" | "MaxHealth")
                ))
    }) {
        return receipt;
    }
    let mut state = HashMap::<String, Health>::new();
    let mut parents = HashMap::new();
    let mut names = HashMap::new();
    let mut classes = HashMap::new();
    for (index, a) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
        if a["kind"] == "create" {
            let n = &a["node"];
            if let (Some(id), Some(class)) = (n["id"].as_str(), n["class_name"].as_str()) {
                receipt.cancel_collision(id);
                // Joint cleanup runs against the committed graph. A joint
                // created later belongs to the rebuilt rig, even if its ID
                // was reused. Subsequent deaths can still break it.
                if !receipt.1.is_empty() && (class == "AnimationConstraint"
                    || super::joint_graph::breakable_joint_class(class))
                {
                    receipt.2.insert(id.to_owned(), index);
                }
                names.insert(id, n["name"].as_str().or_else(|| n["properties"]["Name"].as_str()).unwrap_or(class));
                classes.insert(id.to_owned(), class.to_owned());
                parents.insert(id.to_owned(), reference(&n["parent"]).or_else(|| early.parents.get(&index).cloned()));
                state.remove(id);
                if class == "Humanoid" {
                    let field = |key: &str| n["properties"].get(key)
                        .or_else(|| early.humanoids.get(&index)?.get(key));
                    // A complete creation omits constructor defaults. Mirror
                    // the world reader without treating an implicit Health
                    // as a public override of later Health_XML updates.
                    let initial = |key: &str, value: Option<&Json>| match value {
                        Some(value) => number(value),
                        None if n["received_creation_complete"] == true =>
                            world::instance_new_default(class, key).as_ref().and_then(number),
                        None => None,
                    };
                    state.insert(
                        id.to_owned(),
                        Health {
                            collision: CollisionSettings {
                                single: Some(field("UsesAvatarCollider") == Some(&Json::Bool(true))),
                                body: Some(field("BodyPartsCollidableOnDeath") != Some(&Json::Bool(false))),
                                r15: Some(field("RigType").is_some_and(CollisionSettings::is_r15)),
                            },
                            break_joints: Some(field("BreakJointsOnDeath") != Some(&Json::Bool(false))),
                            evaluates: field("EvaluateStateMachine") != Some(&Json::Bool(false)),
                            value: initial("Health", field("Health").or_else(|| field("Health_XML"))),
                            public: field("Health").cloned(),
                            max: initial("MaxHealth", field("MaxHealth")),
                        },
                    );
                }
            }
            continue;
        }
        if matches!(a["kind"].as_str(), Some("remove" | "destroy")) {
            for id in a["id"].as_str().into_iter()
                .chain(a["ids"].as_array().into_iter().flatten().filter_map(Json::as_str))
                .chain(hierarchy.removed(index))
            {
                receipt.cancel_collision(id);
                parents.insert(id.to_owned(), None);
                classes.insert(id.to_owned(), String::new());
                state.remove(id);
            }
            continue;
        }
        let Some(id) = a["id"].as_str() else { continue };
        if !property_events::relevant(a) {
            continue;
        }
        let fields = property_events::fields(a);
        if let Some(name) = fields.get("Name").and_then(|v| v.as_str()) {
            names.insert(id, name);
        }
        if fields.contains_key("CanCollide") {
            receipt.cancel_collision(id);
        }
        if let Some(parent) = fields.get("Parent") {
            parents.insert(id.to_owned(), reference(parent));
        }
        let local = previous.is_none() && a["sequence"].as_u64().is_none();
        let health_changed = fields.contains_key("Health")
            || (!local && fields.contains_key("Health_XML"));
        let evaluation = fields.get("EvaluateStateMachine").and_then(|v| v.as_bool());
        let breaks = fields.get("BreakJointsOnDeath").and_then(|v| v.as_bool());
        if !health_changed && !fields.contains_key("MaxHealth") && evaluation.is_none() && breaks.is_none()
            && !fields.contains_key("UsesAvatarCollider") && !fields.contains_key("BodyPartsCollidableOnDeath")
            && !fields.contains_key("RigType")
        {
            continue;
        }
        if !classes.get(id).map_or_else(
            || ctx.borrow().nodes.is_live(id) && world::is_a(ctx, id, "Humanoid"),
            |class| class == "Humanoid",
        ) {
            continue;
        }
        let h = state.entry(id.to_owned()).or_insert_with(|| Health {
            collision: CollisionSettings::default(),
            break_joints: None,
            evaluates: super::humanoid_state::evaluates(ctx, id),
            value: known(ctx, id, "Health").ok(),
            public: world::stored_parts(&ctx.borrow(), id, "Health").1,
            max: known(ctx, id, "MaxHealth").ok(),
        });
        if let Some(single) = fields.get("UsesAvatarCollider") {
            h.collision.single = Some(single.as_bool() == Some(true));
        }
        if let Some(body) = fields.get("BodyPartsCollidableOnDeath") {
            h.collision.body = Some(body.as_bool() != Some(false));
        }
        if let Some(rig) = fields.get("RigType") {
            h.collision.r15 = Some(CollisionSettings::is_r15(rig));
        }
        if breaks.is_some() {
            h.break_joints = breaks;
        }
        if let Some(enabled) = evaluation {
            h.evaluates = enabled;
        }
        let old = h.value;
        let old_max = h.max;
        if let Some(value) = fields.get("MaxHealth") {
            h.max = number(value);
        }
        if let Some(value) = fields.get("Health") {
            h.value = number(value);
            if !local {
                h.public = Some((*value).clone());
            }
        } else if !local {
            if let Some(value) = fields.get("Health_XML") {
                h.value = number(h.public.as_ref().unwrap_or(value));
            }
        }
        let Some(next) = h.value else { continue };
        let max_changed = fields.contains_key("MaxHealth")
            && h.max != old_max
            && !(local && a["_humanoid_health_silent"] == true);
        let increasing_above_max = old
            .zip(h.max)
            .is_some_and(|(old, max)| old >= max && next > old);
        if (health_changed && old != Some(next) && !increasing_above_max)
            || max_changed
        {
            let died = old.is_some_and(|old| old > 0.)
                && next <= 0.
                && (if local {
                    a["_humanoid_died"].as_bool()
                } else {
                    None
                })
                .unwrap_or_else(|| death_allowed(ctx, id, &parents, &classes));
            if died && h.evaluates {
                let character = parents.get(id).cloned().unwrap_or_else(|| ctx.borrow().nodes.live_parent(id));
                // Dispatch runs after the entire batch commits. Snapshot the
                // parts now, including earlier creations, renames and moves.
                let mut collision = Vec::new();
                if let (Some(model), Some(body)) = (character.as_deref(), h.collision.resolve(ctx, id)) {
                    let w = ctx.borrow();
                    let class_of = |key: &str| classes.get(key).map(String::as_str)
                        .or_else(|| w.nodes.live_class_name(key));
                    if class_of(model).is_some_and(|c| world::class_is_a_pub(c, "Model")) {
                        let mut parts = world::world_children(&w, model);
                        parts.retain(|p| !parents.contains_key(p));
                        parts.extend(parents.iter().filter(|(_, parent)| parent.as_deref() == Some(model))
                            .map(|(id, _)| id.clone()));
                        for part in parts {
                            let original = w.nodes.header_name(&part);
                            let Some(name) = names.get(part.as_str()).copied().or(original.as_deref()) else { continue };
                            if world::R15_PARTS.contains(&name)
                                && class_of(&part).is_some_and(|c| world::class_is_a_pub(c, "BasePart"))
                            {
                                collision.push((part, body && name != "HumanoidRootPart"));
                            }
                        }
                    }
                }
                receipt.1.insert(index, Death {
                    collision,
                    character,
                    break_joints: h.break_joints.unwrap_or_else(||
                        world::stored_property(ctx, id, "BreakJointsOnDeath") != Some(Json::Bool(false))),
                    superseded_from: None,
                });
            }
            receipt.0.insert(index, (id.to_owned(), next, died));
        }
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::{cell::RefCell, rc::Rc};
    #[test]
    fn complete_creation_health_events_match_split_receipts() {
        let actions = [
            json!({"kind":"create","sequence":1,"node":{"id":"hum","class_name":"Humanoid",
                "name":"Humanoid","parent":"ws","received_creation_complete":true}}),
            json!({"kind":"set","sequence":2,"id":"hum","fields":{"Health_XML":100,"MaxHealth":100}}),
            json!({"kind":"set","sequence":3,"id":"hum","fields":{"MaxHealth":150}}),
            json!({"kind":"set","sequence":4,"id":"hum","fields":{"Health_XML":0}}),
        ];
        for split in [1, 0] {
            let mut w = world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
                {"id":"ws","class_name":"Workspace","name":"Workspace"}
            ]}), None).unwrap();
            if split == 1 {
                w.apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":&actions[..1]}), None).unwrap();
            }
            let ctx = Rc::new(RefCell::new(w));
            let events = prepare(&ctx, &actions, Some(split), &Default::default(), &Default::default());
            assert_eq!(events.0, HashMap::from([
                (2, ("hum".into(), 100., false)), (3, ("hum".into(), 0., true))
            ]), "split={split}");
            let death = prepare(&ctx, &[actions[0].clone(), actions[3].clone()], Some(split),
                &Default::default(), &Default::default());
            assert_eq!(death.0, HashMap::from([(1, ("hum".into(), 0., true))]), "split={split}");
            if split == 0 {
                let mut partial = actions[0].clone();
                partial["node"]["received_creation_complete"] = json!(false);
                let unknown = prepare(&ctx, &[partial, actions[3].clone()], Some(0),
                    &Default::default(), &Default::default());
                assert_eq!(unknown.0, HashMap::from([(1, ("hum".into(), 0., false))]));
            }
        }
    }

    #[test]
    fn received_health_uses_precreation_values_and_parent() {
        let rows = [
            json!({"kind":"set","sequence":1,"id":"hum","fields":{"Health_XML":75,"MaxHealth":100,"Parent":"ws","EvaluateStateMachine":false}}),
            json!({"kind":"create","sequence":2,"node":{"id":"hum","class_name":"Humanoid"}}),
            json!({"kind":"set","sequence":3,"id":"hum","fields":{"Health_XML":75,"MaxHealth":100}}),
            json!({"kind":"set","sequence":4,"id":"hum","fields":{"Health_XML":0}})
        ];
        for split in 0..=2 {
            let mut w = world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
                {"id":"ws","class_name":"Workspace","name":"Workspace"}
            ]}), None).unwrap();
            w.tolerate_unknown_sets = true;
            if split > 0 {
                w.apply_delta(&json!({"version":1,"delta":true,"sequence":split,"actions":&rows[..split]}), None).unwrap();
            }
            let ctx = Rc::new(RefCell::new(w));
            let mut early = world::EarlyFields::default();
            let previous = Some(split as u64);
            let hierarchy = super::super::hierarchy_events::prepare_received(
                &Lua::new(), &ctx, &rows, previous, &mut early).unwrap();
            let result = prepare(&ctx, &rows, previous, &early, &hierarchy);
            assert_eq!(result.0, HashMap::from([(3, ("hum".into(), 0., true))]), "split {split}");
            assert!(!result.enters_dead(3), "split {split}");
        }
    }

    #[test]
    fn damage_uses_the_resolved_root_and_current_forcefield_parent() {
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&json!({
            "version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
            ]
        }), None).unwrap()));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            local folder = Instance.new("Folder", workspace)
            local model = Instance.new("Model", folder)
            local h = Instance.new("Humanoid", model)
            local blocker = Instance.new("Folder", model)
            blocker.Name = "HumanoidRootPart"
            local part = Instance.new("Part", model)
            part.Name = blocker.Name
            local field = Instance.new("ForceField", part)
            local function damage(expected)
                h:TakeDamage(10)
                assert(h.Health == expected, tostring(h.Health))
            end
            assert(h.RootPart == nil)
            damage(90)
            blocker:Destroy()
            assert(h.RootPart == part)
            damage(90)
            field.Parent = workspace
            damage(80)
            field.Parent = folder
            damage(80)
            field.Parent = model
            damage(80)
            field:Destroy()
            damage(70)
        "#).exec().unwrap();
    }

    #[test]
    fn health_and_forcefield_checks_do_not_materialize_unrelated_world_records() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game"}),
            json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
            json!({"id":"char","class_name":"Model","name":"Character","parent":"ws"}),
            json!({"id":"hum","class_name":"Humanoid","name":"Humanoid","parent":"char","properties":{"Health":100,"MaxHealth":100}}),
            json!({"id":"shield","class_name":"ForceField","name":"ForceField","parent":"char"}),
        ];
        for i in 0..1000 {
            nodes.push(
                json!({"id":format!("p{i}"),"class_name":"Part","name":"Part","parent":"ws"}),
            );
        }
        let store =
            WorldStore::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes})).unwrap();
        let schema = Schema {
            version: 3,
            flags: 0,
            enums: vec![],
            classes: vec![],
            properties: vec![],
            events: vec![],
            strings: vec![],
            names: vec![],
            lr_types: vec![],
            parent_property_id: 0,
            decoded_bytes: 0,
        };
        let view = SharedWorldView::projected(
            store.view(),
            ProjectionContext::new(&schema, HashMap::new()).unwrap(),
        );
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view))
                .unwrap(),
        ));
        let before = ctx.borrow().nodes.materialized_count();
        let irrelevant = prepare(
            &ctx,
            &[json!({"kind":"set","id":"p0","sequence":1,"fields":{"Transparency":0.5}})],
            Some(0), &Default::default(), &Default::default(),
        );
        assert!(irrelevant.0.is_empty());
        assert_eq!(ctx.borrow().nodes.materialized_count(), before);
        let health = prepare(
            &ctx,
            &[json!({"kind":"set","id":"hum","sequence":1,"fields":{"Health":0}})],
            Some(0), &Default::default(), &Default::default(),
        );
        assert_eq!(health.0.get(&0), Some(&("hum".into(), 0., true)));
        // Property reads use a temporary Node, so even the touched record
        // stays a lazy entry.
        assert_eq!(ctx.borrow().nodes.materialized_count(), before);
        assert!(protected(&ctx, "hum"));
        assert_eq!(ctx.borrow().nodes.materialized_count(), before);
    }
}
