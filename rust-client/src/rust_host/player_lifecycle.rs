//! Player events derived from committed world changes. State is per VM and
//! contains only player IDs/references, never another copy of the world.
use super::{
    enums, signals, values,
    world::{self, Node, World, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::Value as Json;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[derive(Clone, Default)]
struct Player {
    parent: Option<String>,
    character: Option<String>,
    announced: Option<String>,
    // A retained reference after removal isn't a first-time pending spawn.
    // Ignore late completion events until the model resolves again.
    retired: bool,
    appearance_loaded: bool,
}

const APPEARANCE_FLAGS: [&str; 2] = ["InternalCharacterAppearanceLoaded", "AppearanceDidLoad"];

pub(super) fn appearance_loaded(lua: &Lua, ctx: &WorldRef, id: &str) -> bool {
    let registry = state(lua, ctx);
    let players = registry.borrow();
    players.players.get(id).is_some_and(|p| {
        p.appearance_loaded && p.announced.as_deref().is_some_and(|char| ctx.borrow().nodes.is_live(char))
    })
}

#[derive(Default)]
struct State {
    players: HashMap<String, Player>,
    // Only explicit events paired with a derived event in this receipt.
    consumed: HashSet<u64>,
}
type StateRef = Rc<RefCell<State>>;
#[derive(Default)]
struct States(HashMap<usize, (Weak<RefCell<World>>, StateRef)>);

fn reference(value: &Json) -> Option<String> {
    reference_str(value).map(str::to_owned)
}
fn reference_str(value: &Json) -> Option<&str> {
    value
        .get("$ref")
        .and_then(Json::as_str)
        .or_else(|| value.as_str())
}
fn character(node: &Node) -> Option<String> {
    world::node_property(node, "Character")
        .as_ref()
        .and_then(reference)
}
fn model(ctx: &WorldRef, id: &str) -> bool {
    world::is_a(ctx, id, "Model") && ctx.borrow().nodes.get(id).is_some_and(|n| !n.destroyed)
}
fn state(lua: &Lua, ctx: &WorldRef) -> StateRef {
    let key = Rc::as_ptr(ctx) as usize;
    if let Some(states) = lua.app_data_ref::<States>() {
        if let Some((owner, state)) = states.0.get(&key) {
            if owner.upgrade().is_some_and(|owner| Rc::ptr_eq(&owner, ctx)) {
                return state.clone();
            }
        }
    }
    let players = {
        let world = ctx.borrow();
        world
            .nodes
            .ids()
            .filter(|id| world.nodes.class_name(id) == Some("Player"))
            .filter_map(|id| {
                world.nodes.get(id).filter(|n| !n.destroyed).map(|node| {
                    let character = character(node);
                    let announced = character.as_ref().filter(|id| model(ctx, id)).cloned()
                        .or_else(|| if character.is_none() {
                            visible_rig(&world, id)
                        } else { None });
                    (
                        id.to_owned(),
                        Player {
                            parent: node.parent.clone(),
                            retired: false,
                            appearance_loaded: character.is_some() && APPEARANCE_FLAGS.iter()
                                .find_map(|key| world::node_property(node, key)?.as_bool()).unwrap_or(false),
                            character,
                            announced,
                        },
                    )
                })
            })
            .collect()
    };
    let result = Rc::new(RefCell::new(State {
        players,
        consumed: HashSet::new(),
    }));
    if lua.app_data_ref::<States>().is_none() {
        lua.set_app_data(States::default());
    }
    let mut states = lua.app_data_mut::<States>().unwrap();
    states.0.retain(|_, (owner, _)| owner.strong_count() > 0);
    states.0.insert(key, (Rc::downgrade(ctx), result.clone()));
    result
}

pub(super) fn install(lua: &Lua, ctx: &WorldRef) {
    state(lua, ctx);
}

struct Event {
    source: String,
    name: &'static str,
    target: Option<String>,
    explicit_args: Option<Vec<Json>>,
}
impl Event {
    fn new(source: &str, name: &'static str, target: Option<String>) -> Self {
        Self {
            source: source.into(),
            name,
            target,
            explicit_args: None,
        }
    }
    fn publish(self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        if self.name == "property:Character" {
            super::input::update_vehicle(lua, ctx)?;
            return world::emit_property_changed_direct(lua, ctx, &self.source, "Character");
        }
        if !signals::has_receivers(lua, ctx, &self.source, self.name)? {
            return Ok(());
        }
        let mut args = MultiValue::new();
        if let Some(explicit) = self.explicit_args {
            for value in explicit {
                args.push_back(values::from_json(lua, &value)?);
            }
            if self.name == "PlayerRemoving" && args.len() == 1 {
                args.push_back(Value::UserData(enums::enum_item(
                    lua,
                    "PlayerExitReason",
                    "Unknown",
                )?));
            }
        } else {
            let Some(target) = self.target else {
                return Ok(());
            };
            let value = world::instance(lua, ctx, &target)?;
            // A streamed reference is not an Instance until its record arrives.
            if matches!(value, Value::Nil) {
                return Ok(());
            }
            args.push_back(value);
            if self.name == "PlayerRemoving" {
                args.push_back(Value::UserData(enums::enum_item(
                    lua,
                    "PlayerExitReason",
                    "Unknown",
                )?));
            }
        }
        signals::fire(lua, ctx, &self.source, self.name, args)
    }
}

fn membership(
    id: &str,
    player: &mut Player,
    new: Option<String>,
    services: [Option<&str>; 2],
    events: &mut Vec<Event>,
) {
    if player.parent == new {
        return;
    }
    // A receipt can replace the service while moving players between
    // containers. Route each event to the parent at that transition.
    if let Some(old) = player.parent.as_deref().filter(|p| services.contains(&Some(*p))) {
        events.push(Event::new(old, "PlayerRemoving", Some(id.into())));
    }
    if let Some(next) = new.as_deref().filter(|p| services.contains(&Some(*p))) {
        events.push(Event::new(next, "PlayerAdded", Some(id.into())));
    }
    player.parent = new;
}

fn change_character(
    id: &str,
    player: &mut Player,
    new: Option<String>,
    available: bool,
    events: &mut Vec<Event>,
) {
    if player.character == new && !(new.is_none() && player.announced.is_some()) {
        return;
    }
    // A matching Workspace model can be visible before its explicit
    // reference arrives. Confirming that same rig isn't a second spawn.
    if available && player.announced == new {
        player.character = new;
        return;
    }
    if player.announced.is_some() || available {
        events.push(Event::new(id, "property:Character", None));
    }
    if let Some(old) = player.announced.take() {
        events.push(Event::new(id, "CharacterRemoving", Some(old)));
    }
    player.character = new;
    player.retired = false;
    player.appearance_loaded = false;
    if available {
        player.announced = player.character.clone();
        events.push(Event::new(id, "CharacterAdded", player.character.clone()));
    }
}

// Retain the wire reference: a later create can satisfy it without a
// second Player.Character update. Only retire previously announced models.
fn retire_characters(
    players: &mut HashMap<String, Player>,
    removed: impl Fn(&str) -> bool,
    events: &mut Vec<Event>,
) {
    let mut affected: Vec<_> = players.iter_mut()
        // Name matches need the final child index: another sibling may
        // replace this one without an intermediate nil Character.
        .filter(|(_, p)| p.character.is_some() && p.announced.as_deref().is_some_and(&removed))
        .collect();
    affected.sort_unstable_by_key(|(id, _)| *id);
    for (id, player) in affected {
        player.retired = true;
        player.appearance_loaded = false;
        events.push(Event::new(id, "property:Character", None));
        events.push(Event::new(id, "CharacterRemoving", player.announced.take()));
    }
}

pub(super) fn local_destroy(
    lua: &Lua,
    ctx: &WorldRef,
    selected: &HashSet<String>,
) -> mlua::Result<()> {
    let mut events = Vec::new();
    retire_characters(
        &mut state(lua, ctx).borrow_mut().players,
        |id| selected.contains(id),
        &mut events,
    );
    for event in events {
        event.publish(lua, ctx)?;
    }
    Ok(())
}

fn resolve(players: &mut HashMap<String, Player>, id: &str, events: &mut Vec<Event>) {
    let mut ids = players
        .iter()
        .filter(|(_, p)| p.character.as_deref() == Some(id) && p.announced.is_none())
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    for player_id in ids {
        let player = players.get_mut(&player_id).unwrap();
        player.announced = Some(id.into());
        player.retired = false;
        events.push(Event::new(&player_id, "property:Character", None));
        events.push(Event::new(&player_id, "CharacterAdded", Some(id.into())));
    }
}

/// A narrow event plan prepared against the old world. Nothing is published or
/// retained if validation of the actual world transaction subsequently fails.
pub(super) struct Receipt {
    state: StateRef,
    next: Option<HashMap<String, Player>>,
    events: HashMap<usize, Vec<Event>>,
    consumed: HashSet<u64>,
    refresh_at: Option<usize>,
    previous: Option<u64>,
}

fn visible_rig(world: &World, id: &str) -> Option<String> {
    let value = world::get_property_from_world(world, id, "Character").ok()?;
    let rig = reference_str(&value)?;
    (world.nodes.is_live(rig) && world.nodes.class_name(rig) == Some("Model"))
        .then(|| rig.to_owned())
}

fn named_events(world: &World, players: &mut HashMap<String, Player>) -> Vec<Event> {
    let mut changed = Vec::new();
    for (id, player) in players {
        if player.character.is_some() { continue; }
        let next = visible_rig(world, id);
        if player.announced == next { continue; }
        let old = std::mem::replace(&mut player.announced, next.clone());
        player.appearance_loaded = false;
        player.retired = false;
        changed.push((id, old, next));
    }
    changed.sort_unstable_by_key(|(id, _, _)| *id);
    let mut events = Vec::new();
    for (id, old, next) in changed {
        events.push(Event::new(id, "property:Character", None));
        if old.is_some() {
            events.push(Event::new(id, "CharacterRemoving", old));
        }
        if next.is_some() {
            events.push(Event::new(id, "CharacterAdded", next));
        }
    }
    events
}

pub(super) fn local_named(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let events = named_events(&ctx.borrow(), &mut state(lua, ctx).borrow_mut().players);
    for event in events {
        event.publish(lua, ctx)?;
    }
    Ok(())
}

impl Receipt {
    pub(super) fn commit(&mut self, ctx: &WorldRef, actions: &[Json]) {
        let mut state = self.state.borrow_mut();
        if let Some(next) = self.next.take() {
            state.players = next;
        }
        state.consumed = std::mem::take(&mut self.consumed);
        let Some(at) = self.refresh_at else { return };
        // Resolve against the committed child index, including projected
        // names and parents. Explicit null suppresses the fallback getter.
        for event in named_events(&ctx.borrow(), &mut state.players) {
            if let Some(target) = &event.target {
                if let Some(row) = actions.iter().find(|row| row["kind"] == "event"
                    && row["sequence"].as_u64().is_some_and(|seq| {
                        self.previous.is_none_or(|prev| seq > prev) && !state.consumed.contains(&seq)
                    })
                    && row["id"] == event.source && row["name"] == event.name
                    && reference_str(&row["arguments"][0]) == Some(target.as_str())) {
                    if let Some(seq) = row["sequence"].as_u64() {
                        state.consumed.insert(seq);
                    }
                }
            }
            self.events.entry(at).or_default().push(event);
        }
    }
    pub(super) fn publish(&mut self, lua: &Lua, ctx: &WorldRef, index: usize) -> mlua::Result<()> {
        for event in self.events.remove(&index).unwrap_or_default() {
            event.publish(lua, ctx)?;
        }
        Ok(())
    }
}

fn field<'a>(action: &'a Json, key: &str) -> Option<&'a Json> {
    if action
        .get("property")
        .or_else(|| action.get("key"))
        .and_then(Json::as_str)
        == Some(key)
    {
        action.get("value")
    } else {
        action.get("fields").and_then(|fields| fields.get(key))
    }
}
fn inside(
    ctx: &WorldRef,
    parents: &HashMap<String, Option<String>>,
    id: &str,
    roots: &HashSet<&str>,
) -> bool {
    // Called for every player and character on every removal: one world borrow, and a
    // depth bound instead of a visited set (a cycle just runs out the bound).
    // Borrowed steps: this walk used to copy every ancestor's id.
    let world = ctx.borrow();
    let mut current: std::borrow::Cow<'_, str> = std::borrow::Cow::Borrowed(id);
    for _ in 0..4096 {
        if roots.contains(current.as_ref()) {
            return true;
        }
        let next = match parents.get(current.as_ref()) {
            Some(parent) => parent.as_deref().map(std::borrow::Cow::Borrowed),
            None => world.nodes.parent_str(&current).flatten(),
        };
        match next {
            Some(next) => current = next,
            None => return false,
        }
    }
    false
}

pub(super) fn prepare(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    previous: Option<u64>,
    shared: Option<&crate::engine_world_view::SharedProjectedWorldView>,
    early: &world::EarlyFields,
    incoming_service: Option<&str>,
) -> Receipt {
    let state = state(lua, ctx);
    let mut receipt = Receipt {
        state: state.clone(),
        next: None,
        events: HashMap::new(),
        consumed: HashSet::new(),
        refresh_at: None,
        previous,
    };
    let fresh = |row: &Json| {
        previous.is_none_or(|previous| row["sequence"].as_u64().unwrap_or(0) > previous)
    };
    let pending = state
        .borrow()
        .players
        .values()
        .any(|p| p.character.is_some() && p.announced.is_none());
    // Movement-only receipts must not copy the player registry or scan the world.
    let mut interested = false;
    for (index, a) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
        interested |= match a["kind"].as_str() {
            Some("create") => {
                let class = a["node"]["class_name"].as_str();
                if matches!(class, Some("Model" | "Player" | "Workspace")) {
                    receipt.refresh_at = Some(index);
                }
                pending || class == Some("Player")
            }
            Some("remove" | "destroy") => {
                receipt.refresh_at = Some(index);
                true
            }
            Some("event") => a["name"] == "CharacterAppearanceLoaded",
            Some("set" | "set_property") => {
                let parent = field(a, "Parent").is_some();
                let id = a["id"].as_str();
                if (parent || field(a, "Name").is_some())
                    && id.is_some_and(|id| matches!(ctx.borrow().nodes.class_name(id), Some("Model" | "Player")))
                {
                    receipt.refresh_at = Some(index);
                }
                (parent || field(a, "Character").is_some()
                    || APPEARANCE_FLAGS.iter().any(|key| field(a, key).is_some()))
                    && id.is_some_and(|id| state.borrow().players.contains_key(id))
            }
            _ => false,
        };
    }
    if !interested {
        return receipt;
    }
    let mut players = state.borrow().players.clone();
    let previous_service = ctx.borrow().services.get("Players").cloned();
    let services = [previous_service.as_deref(), incoming_service];
    let mut parents = HashMap::new();
    // The shared record is the *final* state of this receipt. Only inherit
    // fields that a later action cannot have supplied or replaced.
    let mut later_writes = HashMap::new();
    if shared.is_some() && actions.iter().any(|a| {
        fresh(a) && a["kind"] == "create" && a["node"]["class_name"] == "Player"
    }) {
        for (index, action) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
            match action["kind"].as_str() {
                Some("create") => {
                    if let Some(id) = action["node"]["id"].as_str() {
                        if action["node"]["class_name"] == "Player" || later_writes.contains_key(id) {
                            later_writes.insert(id, [index; 3]);
                        }
                    }
                }
                Some("set" | "set_property") => {
                    let Some(id) = action["id"].as_str() else { continue };
                    if let Some(writes) = later_writes.get_mut(id) {
                        for (slot, key) in writes.iter_mut().zip(std::iter::once("Character").chain(APPEARANCE_FLAGS)) {
                            if field(action, key).is_some() {
                                *slot = index;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let create_field = |index: usize, a: &Json, key: &str| {
        let node = &a["node"];
        if let Some(value) = node["properties"].get(key) {
            return Some(value.clone());
        }
        let id = node["id"].as_str()?;
        let slot = match key {
            "Character" => 0,
            "InternalCharacterAppearanceLoaded" => 1,
            _ => 2,
        };
        let safe = later_writes.get(id).is_none_or(|writes| writes[slot] <= index);
        if let Some(projected) = shared.filter(|_| safe).and_then(|view| view.lookup_node(id)) {
            if projected.has_property(key) {
                return projected.property(key).ok().flatten();
            }
        }
        early.players.get(&index)?.get(key).cloned()
    };
    let create_character = |index: usize, action: &Json| {
        create_field(index, action, "Character").as_ref().and_then(reference)
    };
    let mut available = HashMap::new();
    for id in players
        .values()
        .filter_map(|p| p.character.as_ref().or(p.announced.as_ref()))
        .cloned()
        .chain(
            actions
                .iter()
                .filter_map(|a| field(a, "Character").and_then(reference)),
        )
        .chain(
            actions
                .iter()
                .enumerate()
                .filter(|(_, a)| fresh(a) && a["kind"] == "create" && a["node"]["class_name"] == "Player")
                .filter_map(|(i, a)| create_character(i, a)),
        )
    {
        available
            .entry(id.clone())
            .or_insert_with(|| model(ctx, &id));
    }
    for (index, action) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
        let mut events = Vec::new();
        let id = action["id"]
            .as_str()
            .or_else(|| action["node"]["id"].as_str())
            .unwrap_or_default();
        match action["kind"].as_str() {
            Some("create") => {
                let class = action["node"]["class_name"].as_str().unwrap_or_default();
                let parent = world::ref_id(&action["node"]["parent"])
                    .or_else(|| early.parents.get(&index).cloned());
                parents.insert(id.to_owned(), parent.clone());
                if available.contains_key(id) {
                    let is_model = world::class_chain(class).iter().any(|base| base == "Model");
                    available.insert(id.to_owned(), is_model);
                    if is_model {
                        resolve(&mut players, id, &mut events);
                    }
                }
                if class == "Player" {
                    let player = players.entry(id.into()).or_default();
                    membership(id, player, parent, services, &mut events);
                    let character = create_character(index, action);
                    let present = character
                        .as_ref()
                        .is_some_and(|id| available.get(id) == Some(&true));
                    change_character(id, player, character, present, &mut events);
                    if let Some(loaded) = APPEARANCE_FLAGS.iter().find_map(|key| {
                        create_field(index, action, key)?.as_bool()
                    }) {
                        player.appearance_loaded = loaded && player.character.is_some();
                    }
                } else if let Some(mut player) = players.remove(id) {
                    membership(id, &mut player, None, services, &mut events);
                }
            }
            Some("set" | "set_property") => {
                if let Some(parent) = field(action, "Parent") {
                    parents.insert(id.to_owned(), reference(parent));
                }
                if let Some(player) = players.get_mut(id) {
                    if let Some(parent) = field(action, "Parent") {
                        membership(
                            id,
                            player,
                            reference(parent),
                            services,
                            &mut events,
                        );
                    }
                    if let Some(value) = field(action, "Character") {
                        let character = reference(value);
                        let present = character
                            .as_ref()
                            .is_some_and(|id| available.get(id) == Some(&true));
                        change_character(id, player, character, present, &mut events);
                    }
                    if let Some(loaded) = APPEARANCE_FLAGS.iter().find_map(|key| field(action, key)?.as_bool()) {
                        player.appearance_loaded = loaded && player.character.is_some();
                    }
                }
            }
            Some("event") if action["name"] == "CharacterAppearanceLoaded" => {
                if let Some(player) = players.get_mut(id) {
                    // Like the replicated flags, completion can precede the
                    // streamed model. appearance_loaded still requires it live.
                    if !player.retired && player.character.is_some()
                        && reference(&action["arguments"][0]) == player.character
                    {
                        player.appearance_loaded = true;
                    }
                }
            }
            Some("remove" | "destroy") => {
                // The world transaction gives a single id precedence over ids.
                let roots = if let Some(root) = action["id"].as_str() {
                    HashSet::from([root])
                } else {
                    action["ids"].as_array().into_iter().flatten().filter_map(Json::as_str).collect()
                };
                let mut lost_model = false;
                for (id, present) in &mut available {
                    if *present && inside(ctx, &parents, id, &roots) {
                        *present = false;
                        lost_model = true;
                    }
                }
                if lost_model {
                    retire_characters(&mut players, |id| available.get(id) == Some(&false), &mut events);
                }
                let mut removed = players
                    .keys()
                    .filter(|id| inside(ctx, &parents, id, &roots))
                    .cloned()
                    .collect::<Vec<_>>();
                removed.sort();
                for id in removed {
                    let mut player = players.remove(&id).unwrap();
                    membership(&id, &mut player, None, services, &mut events);
                }
            }
            _ => {}
        }
        if !events.is_empty() {
            receipt.events.insert(index, events);
        }
    }
    // A reflected lifecycle signal may accompany its state change. Use its
    // genuine arguments (including a supplied exit reason), but deliver once.
    // Index only reflected lifecycle events; reverse traversal lets pop()
    // pair repeated transitions in receipt order without copying argument lists.
    if !receipt.events.is_empty() {
        let mut reflected: HashMap<(&str, &str, &str), Vec<&Json>> = HashMap::new();
        for row in actions.iter().rev().filter(|a| a["kind"] == "event" && fresh(a)) {
            let Some(name @ ("PlayerAdded" | "PlayerRemoving" | "CharacterAdded" | "CharacterRemoving"))
                = row["name"].as_str() else { continue };
            let Some(source) = row["id"].as_str() else { continue };
            let Some(target) = row["arguments"].as_array().and_then(|args| args.first()).and_then(reference_str)
                else { continue };
            reflected.entry((source, name, target)).or_insert_with(Vec::new).push(row);
        }
        if !reflected.is_empty() {
            let mut ordered = receipt.events.iter_mut().collect::<Vec<_>>();
            ordered.sort_unstable_by_key(|(index, _)| **index);
            for (_, events) in ordered {
                for event in events {
                    let Some(target) = event.target.as_deref() else { continue };
                    let key = (event.source.as_str(), event.name, target);
                    let Some(rows) = reflected.get_mut(&key) else { continue };
                    while let Some(row) = rows.pop() {
                        if receipt.consumed.insert(row["sequence"].as_u64().unwrap_or(0)) {
                            event.explicit_args = row["arguments"].as_array().cloned();
                            break;
                        }
                    }
                }
            }
        }
    }
    receipt.next = Some(players);
    receipt
}

pub(super) fn consumes_event(
    lua: &Lua,
    ctx: &WorldRef,
    sequence: u64,
    id: &str,
    name: &str,
    args: &[Json],
) -> bool {
    // CharacterAppearanceLoaded is server-only. The receipt has already
    // recorded the state for HasAppearanceLoaded; never relay it to clients.
    if name == "CharacterAppearanceLoaded" && ctx.borrow().nodes.class_name(id) == Some("Player") {
        return true;
    }
    if !matches!(
        name,
        "CharacterAdded" | "CharacterRemoving" | "PlayerAdded" | "PlayerRemoving"
    ) {
        return false;
    }
    let state = state(lua, ctx);
    let mut state = state.borrow_mut();
    if state.consumed.remove(&sequence) {
        return true;
    }
    // Unpaired reflected spawns can only announce the current live model.
    // A superseded or still-streaming reference must not wake a waiter.
    name == "CharacterAdded"
        && state.players.get(id).is_some_and(|player| {
            player.announced.is_none() || args.first().and_then(reference) != player.announced
        })
}

pub(super) fn is_character(ctx: &WorldRef, id: &str, key: &str) -> bool {
    key == "Character" && ctx.borrow().nodes.class_name(id) == Some("Player")
}

pub(super) fn local_character(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<&Json>,
    new: &Json,
) -> mlua::Result<()> {
    let state = state(lua, ctx);
    let mut events = Vec::new();
    {
        let mut state = state.borrow_mut();
        let player = state.players.entry(id.into()).or_insert_with(|| {
            let character = old.and_then(reference);
            Player {
                parent: ctx.borrow().nodes.parent(id).flatten(),
                announced: character.as_ref().filter(|id| model(ctx, id)).cloned(),
                retired: false,
                appearance_loaded: false,
                character,
            }
        });
        let character = reference(new);
        let available = character.as_ref().is_some_and(|id| model(ctx, id));
        change_character(id, player, character, available, &mut events);
    }
    for event in events {
        event.publish(lua, ctx)?;
    }
    Ok(())
}

pub(super) fn local_parent(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<String>,
    new: Option<String>,
) -> mlua::Result<()> {
    let touches_workspace = {
        let world = ctx.borrow();
        world.nodes.class_name(id) == Some("Model")
            && [old.as_deref(), new.as_deref()].into_iter().flatten()
                .any(|parent| world.nodes.class_name(parent) == Some("Workspace"))
    };
    if touches_workspace {
        return local_named(lua, ctx);
    }
    if ctx.borrow().nodes.class_name(id) != Some("Player") {
        return Ok(());
    }
    let state = state(lua, ctx);
    let service = ctx.borrow().services.get("Players").cloned();
    let mut events = Vec::new();
    {
        let mut state = state.borrow_mut();
        let player = state.players.entry(id.into()).or_insert_with(|| Player {
            parent: old,
            ..Player::default()
        });
        membership(id, player, new, [service.as_deref(), None], &mut events);
    }
    for event in events {
        event.publish(lua, ctx)?;
    }
    Ok(())
}

pub(super) fn forget(lua: &Lua, ctx: &WorldRef, id: &str) {
    state(lua, ctx).borrow_mut().players.remove(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use serde_json::json;

    #[test]
    fn named_spawn_pairs_only_with_fresh_reflection() {
        let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game"},
            {"id":"rig","class_name":"Model","name":"Other","parent":"ws"}
        ]});
        let actions = json!([
            {"kind":"event","sequence":1,"id":"p","name":"CharacterAdded","arguments":[{"$ref":"rig"}]},
            {"kind":"set","sequence":2,"id":"rig","fields":{"Name":"Tester"}},
            {"kind":"event","sequence":3,"id":"p","name":"CharacterAdded","arguments":[{"$ref":"rig"}]}
        ]);
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        let rows = actions.as_array().unwrap();
        let mut receipt = prepare(&lua, &ctx, rows, Some(1), None, &world::EarlyFields::default(), None);
        let mut committed = snapshot;
        committed["nodes"][3]["name"] = json!("Tester");
        *ctx.borrow_mut() = World::from_snapshot(&committed, None).unwrap();
        receipt.commit(&ctx, rows);
        assert_eq!(receipt.state.borrow().consumed, HashSet::from([3]));
        assert_eq!(receipt.events[&1][1].name, "CharacterAdded");
    }

    #[test]
    fn repeated_player_removals_pair_with_distinct_exit_reasons_in_order() {
        let snapshot = json!({"version":1,"sequence":1,"services":{"Players":"players"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"p","class_name":"Player","name":"P","parent":"players"}
        ]});
        let actions = json!([
            {"kind":"event","sequence":1,"id":"players","name":"PlayerRemoving","arguments":["p","stale"]},
            {"kind":"set","sequence":2,"id":"p","fields":{"Parent":null}},
            {"kind":"event","sequence":3,"id":"players","name":"PlayerRemoving","arguments":[{"$ref":"p"},"first"]},
            {"kind":"set","sequence":4,"id":"p","fields":{"Parent":{"$ref":"players"}}},
            {"kind":"set","sequence":5,"id":"p","fields":{"Parent":null}},
            {"kind":"event","sequence":6,"id":"players","name":"PlayerRemoving","arguments":["p","second"]}
        ]);
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let receipt = prepare(&lua, &ctx, actions.as_array().unwrap(), Some(1), None,
            &world::EarlyFields::default(), None);
        assert_eq!(receipt.consumed, HashSet::from([3, 6]));
        assert_eq!(receipt.events[&1][0].explicit_args.as_ref().unwrap()[1], "first");
        assert_eq!(receipt.events[&4][0].explicit_args.as_ref().unwrap()[1], "second");
    }

    #[test]
    fn projected_spawn_keeps_character_and_appearance_at_their_actual_sequence() {
        let snapshot = json!({"version":1,"sequence":0,"services":{"Players":"players"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"avatar","class_name":"Model","name":"Avatar","parent":"game"}
        ]});
        let delta = json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"create","sequence":1,"node":{"id":"p","class_name":"Player","name":"P","parent":"players","properties":{}}},
            {"kind":"set","sequence":2,"id":"p","fields":{"AppearanceDidLoad":true}},
            {"kind":"set","sequence":3,"id":"p","fields":{"Character":{"$ref":"avatar"}}}
        ]});
        let schema = Schema {
            version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
            events: vec![], strings: vec![], names: vec![], lr_types: vec![],
            parent_property_id: 0, decoded_bytes: 0,
        };
        let mut store = WorldStore::from_snapshot(&snapshot).unwrap();
        store.apply_delta(&delta).unwrap();
        let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
        let view = SharedWorldView::projected(store.view(), projection);
        for shared in [None, Some(&view)] {
            let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
            let lua = Lua::new();
            let receipt = prepare(&lua, &ctx, delta["actions"].as_array().unwrap(), Some(0), shared,
                &world::EarlyFields::default(), None);
            let names = |index| receipt.events.get(&index).into_iter().flatten()
                .map(|e| e.name).collect::<Vec<_>>();
            assert_eq!(names(0), ["PlayerAdded"]);
            assert_eq!(names(2), ["property:Character", "CharacterAdded"]);
            assert!(!receipt.next.as_ref().unwrap()["p"].appearance_loaded);
        }
    }
}
