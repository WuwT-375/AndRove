//! Seats on a client. `Seat.Occupant` and `Humanoid.SeatPart` are not
//! replicated: the server seats a Humanoid (a touch of its character on the
//! seat, or `Seat:Sit`), creates the `SeatWeld` (a Weld in the seat, Part0 the
//! seat, Part1 the occupant's root) and fires `RemoteCreateSeatWeld` on the
//! seat to every client; leaving destroys the weld and fires
//! `RemoteDestroySeatWeld`. A Roblox client then sets Occupant and SeatPart
//! itself, and the occupant's Humanoid goes to (or leaves) Seated.
//!
//! The seat derives its occupant from the SeatWeld itself, as Roblox does
//! (checked on a server: a script-made Weld named SeatWeld in a seat sets
//! Occupant, SeatPart and Sit; setting its Part1 later seats; destroying it
//! clears Occupant; the Humanoid is the one of the welded part's character,
//! limb or root). So a seat occupied before this client joined (its weld
//! arrived with the world, no event) has its Occupant too.
use super::{humanoid_state, signals, world, world::WorldRef};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

const SEAT_WELD: &str = "SeatWeld";

fn reference(value: Option<Json>) -> Option<String> {
    value?.get("$ref")?.as_str().map(str::to_owned)
}

fn is_seat(ctx: &WorldRef, id: &str) -> bool {
    matches!(ctx.borrow().nodes.class_name(id), Some("Seat" | "VehicleSeat"))
}

/// The Humanoid of the character `part` belongs to (its model, or the
/// model above an accessory).
pub(super) fn humanoid_of(ctx: &WorldRef, part: &str, watched: &mut Vec<String>) -> Option<String> {
    watched.push(part.to_owned());
    let mut model = ctx.borrow().nodes.live_parent(part);
    for _ in 0..2 {
        let current = model?;
        watched.push(current.clone());
        if let Some(humanoid) = world::children(ctx, &current)
            .into_iter()
            .find(|child| world::is_a(ctx, child, "Humanoid"))
        {
            watched.push(humanoid.clone());
            return Some(humanoid);
        }
        model = ctx.borrow().nodes.live_parent(&current);
    }
    None
}

/// The Humanoid the seat's SeatWeld holds: the character of the weld's part
/// that is not the seat.
fn welded_humanoid(ctx: &WorldRef, seat: &str, watched: &mut Vec<String>) -> Option<(String, usize)> {
    let local = ctx.borrow().nodes.server_owned(seat) == Some(false);
    world::children(ctx, seat).into_iter().find_map(|child| {
        if ctx.borrow().nodes.server_owned(&child) != Some(!local) { return None; }
        if !world::is_a(ctx, &child, "Weld") || !ctx.borrow().nodes.name_matches(&child, SEAT_WELD) {
            return None;
        }
        let part0 = reference(world::get_property(ctx, &child, "Part0").ok());
        let part1 = reference(world::get_property(ctx, &child, "Part1").ok());
        let other = match (part0.as_deref(), part1) {
            (Some(p0), other) if p0 == seat => other,
            (Some(p0), Some(p1)) if p1 == seat => Some(p0.to_owned()),
            _ => None,
        }?;
        let weld_index = watched.len();
        watched.push(child);
        humanoid_of(ctx, &other, watched).filter(|id| !local || ctx.borrow().nodes.server_owned(id) == Some(false))
            .map(|id| (id, weld_index))
    })
}

fn local_humanoid(ctx: &WorldRef, humanoid: &str) -> bool {
    let player = ctx
        .borrow()
        .snapshot
        .get("local_player")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let Some(player) = player else { return false };
    let character = reference(world::get_property(ctx, &player, "Character").ok());
    character.is_some() && ctx.borrow().nodes.live_parent(humanoid) == character
}

/// Whether `humanoid` is the local player's character's.
pub(super) fn is_local_humanoid(ctx: &WorldRef, humanoid: &str) -> bool {
    local_humanoid(ctx, humanoid)
}

fn set(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Json) -> mlua::Result<()> {
    let before = world::get_property(ctx, id, key).ok();
    world::set_engine_property(ctx, id, key, value.clone(), None)?;
    if before.as_ref() != Some(&value) {
        world::emit_property_changed(lua, ctx, id, key)?;
    }
    Ok(())
}

// A board motor joins the board to the rider, unlike SeatWeld it does
// not put the humanoid into the seated state.
pub(super) fn boards(
    lua: &Lua, ctx: &WorldRef, root: &str, filter: Option<&std::collections::HashSet<String>>,
) -> mlua::Result<Vec<String>> {
    let mut equipped = Vec::new();
    if ctx.borrow().nodes.static_class_count(&["SkateboardPlatform"]) == 0 {
        return Ok(equipped);
    }
    // Sample membership before mount retirement can split the assembly.
    // Automatic steps have no filter and need no graph lookup.
    let graph = if filter.is_some_and(|parts| !parts.is_empty()) {
        Some(super::joint_graph::Graph::build(ctx, super::joint_graph::Scope::Rigid)?)
    } else {
        None
    };
    let connected = std::cell::OnceCell::new();
    let selected = |id: &str| {
        filter.is_none_or(|parts| parts.contains(id) || graph.as_ref().is_some_and(|graph| {
            graph.incident.contains_key(id) && connected.get_or_init(|| {
                graph.selected_rigid_parts(parts.iter().map(String::as_str))
            }).contains(id)
        }))
    };
    let detached = retire_mount(lua, ctx, root, &selected)?;
    let boards = ctx.borrow().nodes.class_ids("SkateboardPlatform");
    for board in boards {
        if detached.as_ref() != Some(&board) && (!selected(&board)
            || super::joint_graph::world_root(ctx, &board).as_deref() != Some(root)
        ) {
            continue;
        }
        let read = |id: &str, key| reference(world::get_property(ctx, id, key).ok());
        let rider = world::children(ctx, &board).into_iter().find_map(|motor| {
            if !world::is_a(ctx, &motor, "Motor6D")
                || world::get_property(ctx, &motor, "Enabled").ok() == Some(json!(false))
            {
                return None;
            }
            let a = read(&motor, "Part0")?;
            let b = read(&motor, "Part1")?;
            let part = if a == board { b } else if b == board { a } else { return None };
            if super::joint_graph::world_root(ctx, &part).as_deref() != Some(root) {
                return None;
            }
            humanoid_of(ctx, &part, &mut Vec::new())
        });
        let previous = read(&board, "ControllingHumanoid");
        let mut controller = read(&board, "Controller").filter(|id| ctx.borrow().nodes.is_live(id));
        if previous != rider || rider.is_some() != controller.is_some() {
            if let Some(old) = previous.filter(|id| ctx.borrow().nodes.is_live(id)) {
                // A scripted dismount must not be undone by the contact
                // left behind when the two assemblies separate.
                if local_humanoid(ctx, &old) && rider.is_none() {
                    with_seating(lua, ctx, |s| {
                        s.released_board = Some((board.clone(), old.clone()));
                        if s.board_mount.as_ref().is_some_and(|m| m.board == board) {
                            s.board_mount = None;
                        }
                    });
                }
                let args = MultiValue::from_vec(vec![world::instance(lua, ctx, &old)?]);
                for event in ["Unequipped", "unequipped"] {
                    signals::fire(lua, ctx, &board, event, args.clone())?;
                }
            }
            if let Some(old) = controller.take() {
                if world::is_a(ctx, &old, "SkateboardController")
                    && ctx.borrow().nodes.live_parent(&old).as_deref() == Some(&board)
                    && ctx.borrow().nodes.server_owned(&old) == Some(false)
                {
                    world::destroy_instance(lua, ctx, &old)?;
                }
            }
            if rider.is_some() {
                let c = world::create_internal_instance(lua, ctx, "SkateboardController", Some(&board))?;
                controller = world::instance_id(&c);
            }
            let link = |id: &Option<String>| id.as_ref().map_or(Json::Null, |id| json!({"$ref":id}));
            set(lua, ctx, &board, "Controller", link(&controller))?;
            set(lua, ctx, &board, "ControllingHumanoid", link(&rider))?;
            if let (Some(h), Some(c)) = (&rider, &controller) {
                let args = MultiValue::from_vec(vec![
                    world::instance(lua, ctx, h)?, world::instance(lua, ctx, c)?,
                ]);
                for event in ["Equipped", "equipped"] {
                    signals::fire(lua, ctx, &board, event, args.clone())?;
                }
            }
        }
        if let (Some(h), Some(c)) = (rider, controller) {
            equipped.push(board);
            if !local_humanoid(ctx, &h) { continue; }
            for (key, axis) in ["Throttle", "Steer"].into_iter().zip(super::input::skateboard_axes(lua)) {
                if world::get_property(ctx, &c, key)?.as_f64() != Some(axis) {
                    set(lua, ctx, &c, key, json!(axis))?;
                    let args = MultiValue::from_vec(vec![Value::String(lua.create_string(key)?)]);
                    signals::fire(lua, ctx, &c, "AxisChanged", args)?;
                }
            }
        }
    }
    Ok(equipped)
}

struct SeatWatch {
    targets: Vec<String>,
    // A successful humanoid_of ends the path with the rider. Keep it
    // available even after the seat is destroyed or its ID is reused.
    weld_index: Option<usize>,
}

#[derive(Default)]
struct WeldLinks {
    by_seat: HashMap<String, SeatWatch>,
    by_target: HashMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct SeatLinks(HashMap<usize, WeldLinks>);

fn update_links(lua: &Lua, ctx: &WorldRef, seat: &str, watched: Vec<String>, weld_index: Option<usize>) {
    let key = std::rc::Rc::as_ptr(ctx) as usize;
    if watched.is_empty() && !lua.app_data_ref::<SeatLinks>()
        .is_some_and(|all| all.0.get(&key).is_some_and(|links| links.by_seat.contains_key(seat))) {
        return;
    }
    let mut all = lua.remove_app_data::<SeatLinks>().unwrap_or_default();
    let links = all.0.entry(key).or_default();
    if let Some(old) = links.by_seat.remove(seat) {
        for id in old.targets {
            if let Some(set) = links.by_target.get_mut(&id) {
                set.remove(seat);
                if set.is_empty() { links.by_target.remove(&id); }
            }
        }
    }
    if !watched.is_empty() {
        for id in &watched {
            links.by_target.entry(id.clone()).or_default().insert(seat.to_owned());
        }
        links.by_seat.insert(seat.to_owned(), SeatWatch { targets: watched, weld_index });
    }
    if links.by_seat.is_empty() { all.0.remove(&key); }
    lua.set_app_data(all);
}

fn recorded_occupant(lua: &Lua, ctx: &WorldRef, seat: &str) -> Option<String> {
    let key = std::rc::Rc::as_ptr(ctx) as usize;
    let all = lua.app_data_ref::<SeatLinks>()?;
    let watch = all.0.get(&key)?.by_seat.get(seat)?;
    watch.targets.last().filter(|_| watch.weld_index.is_some()).cloned()
}

// Use the resolved link rather than searching by name: more than one
// SeatWeld can be present while a script is building a new joint.
pub(super) fn local_release(lua: &Lua, ctx: &WorldRef, id: &str, disabled: bool, journal: bool) -> mlua::Result<()> {
    let weld = {
        let Some(all) = lua.app_data_ref::<SeatLinks>() else { return Ok(()) };
        let Some(links) = all.0.get(&(std::rc::Rc::as_ptr(ctx) as usize)) else { return Ok(()) };
        let seat = if disabled {
            id.to_owned()
        } else {
            if !links.by_target.contains_key(id) { return Ok(()); }
            let Some(seat) = reference(world::get_property(ctx, id, "SeatPart").ok()) else { return Ok(()) };
            seat
        };
        let Some(watch) = links.by_seat.get(&seat) else { return Ok(()) };
        let Some(index) = watch.weld_index else { return Ok(()) };
        if !disabled && watch.targets.last().map(String::as_str) != Some(id) { return Ok(()); }
        let weld = &watch.targets[index];
        let w = ctx.borrow();
        if w.nodes.server_owned(&seat) != Some(false) || w.nodes.server_owned(weld) != Some(false)
            || w.nodes.live_parent_str(weld).as_deref() != Some(seat.as_str()) {
            return Ok(());
        }
        weld.clone()
    };
    world::destroy_with_journal(lua, ctx, &weld, journal)
}

/// `RemoteCreateSeatWeld` / `RemoteDestroySeatWeld` received on `seat`: the
/// occupant follows the seat's SeatWeld (a create whose weld has not arrived
/// yet seats when the weld does).
pub(super) fn receive(lua: &Lua, ctx: &WorldRef, seat: &str, _created: bool) -> mlua::Result<()> {
    sync(lua, ctx, seat)
}

/// Make Occupant, SeatPart and the occupant's Seated follow the seat's
/// current SeatWeld.
pub(super) fn sync(lua: &Lua, ctx: &WorldRef, seat: &str) -> mlua::Result<()> {
    if let Some(humanoid) = release_changed(lua, ctx, seat)? {
        enter(lua, ctx, seat, &humanoid)?;
    }
    Ok(())
}

// Return the incoming rider only for a changed assignment. During a swap,
// leave() needs the rider's old SeatPart until both seats have released.
fn release_changed(lua: &Lua, ctx: &WorldRef, seat: &str) -> mlua::Result<Option<String>> {
    let live = matches!(ctx.borrow().nodes.live_class_name(seat), Some("Seat" | "VehicleSeat"));
    let current = if live {
        reference(world::get_property(ctx, seat, "Occupant").ok())
    } else {
        None
    };
    let previous = recorded_occupant(lua, ctx, seat).or_else(|| current.clone());
    let mut watched = Vec::new();
    let (occupant, weld_index) = if live { welded_humanoid(ctx, seat, &mut watched) } else { None }.unzip();
    update_links(lua, ctx, seat, watched, weld_index);
    if previous == occupant {
        if let Some(rider) = occupant.as_deref() {
            // A new Humanoid can have the same ID without its predecessor's SeatPart.
            if reference(world::get_property(ctx, rider, "SeatPart").ok()).as_deref() != Some(seat) {
                return Ok(occupant);
            }
            if current != occupant {
                set(lua, ctx, seat, "Occupant", json!({"$ref": rider}))?;
            }
        }
        return Ok(None);
    } else if let Some(old) = previous.as_deref() {
        leave(lua, ctx, seat, old)?;
    }
    if occupant.is_none() {
        if live { set(lua, ctx, seat, "Occupant", Json::Null)?; }
    }
    Ok(occupant)
}

fn enter(lua: &Lua, ctx: &WorldRef, seat: &str, humanoid: &str) -> mlua::Result<()> {
    set(lua, ctx, seat, "Occupant", json!({"$ref": humanoid}))?;
    set(lua, ctx, humanoid, "SeatPart", json!({"$ref": seat}))?;
    let player = local_humanoid(ctx, humanoid);
    if player || ctx.borrow().nodes.server_owned(humanoid) == Some(false) {
        if player {
            if ctx.borrow().nodes.class_name(seat) == Some("VehicleSeat") {
                super::input::vehicle_enter(lua, ctx, seat, humanoid)?;
            }
            super::movement::set_sit(lua, ctx, humanoid, true)?;
        } else {
            set(lua, ctx, humanoid, "Sit", Json::Bool(true))?;
        }
        humanoid_state::sit_transition(lua, ctx, humanoid, true, true)?;
    } else {
        let seat_value = world::instance(lua, ctx, seat)?;
        signals::fire(lua, ctx, humanoid, "Seated", MultiValue::from_vec(vec![Value::Boolean(true), seat_value]))?;
    }
    Ok(())
}

fn leave(lua: &Lua, ctx: &WorldRef, seat: &str, humanoid: &str) -> mlua::Result<()> {
    super::input::vehicle_leave(lua, ctx, seat, humanoid)?;
    if !ctx.borrow().nodes.is_live(humanoid) {
        return Ok(());
    }
    let player = local_humanoid(ctx, humanoid);
    if player {
        with_seating(lua, ctx, |s| {
            if s.left.len() >= 256 {
                s.left.retain(|_, at| at.elapsed() < RESEAT_DELAY);
            }
            s.left.insert(seat.to_owned(), Instant::now());
        });
    }
    if reference(world::get_property(ctx, humanoid, "SeatPart").ok()).as_deref() == Some(seat) {
        set(lua, ctx, humanoid, "SeatPart", Json::Null)?;
        if player || ctx.borrow().nodes.server_owned(humanoid) == Some(false) {
            if player {
                super::movement::end_sit(lua, ctx, humanoid)?;
            } else {
                set(lua, ctx, humanoid, "Sit", Json::Bool(false))?;
            }
            humanoid_state::sit_transition(lua, ctx, humanoid, false, true)?;
        } else {
            signals::fire(lua, ctx, humanoid, "Seated", MultiValue::from_vec(vec![Value::Boolean(false), Value::Nil]))?;
        }
    }
    Ok(())
}

/// The local character's seat contacts and requests (main VM only).
#[derive(Default)]
struct LocalSeating {
    board_mount: Option<Mount>,
    released_board: Option<(String, String)>,
    world: u64,
    touching: BTreeSet<String>,
    /// When this client last asked each seat to seat it (Roblox: once per 2 s).
    asked: HashMap<String, Instant>,
    /// When the local Humanoid last left each seat (Roblox: 3 s before it
    /// seats the same Humanoid again on a touch).
    left: HashMap<String, Instant>,
    /// The seat this client asked to let it go (once per occupancy).
    leaving: Option<String>,
}

const ASK_INTERVAL: Duration = Duration::from_secs(2);
const RESEAT_DELAY: Duration = Duration::from_secs(3);
const SEATED: i32 = 13;
const DEAD: i32 = 15;

pub(super) struct Mount {
    pub board: String,
    pub motor: String,
    pub part: String,
    pub rider: String,
    pub root: String,
}

pub(super) fn board_mount(lua: &Lua, ctx: &WorldRef, mount: Mount) {
    with_seating(lua, ctx, |s| s.board_mount = Some(mount));
}

fn retire_mount(
    lua: &Lua, ctx: &WorldRef, root: &str, selected: &impl Fn(&str) -> bool,
) -> mlua::Result<Option<String>> {
    let stale = {
        let Some(state) = lua.app_data_ref::<LocalSeating>() else { return Ok(None) };
        let Some(m) = state.board_mount.as_ref() else { return Ok(None) };
        if state.world != ctx.borrow().uid || m.root != root
            || (!selected(&m.board) && !selected(&m.part))
        {
            return Ok(None);
        }
        let w = ctx.borrow();
        let valid = w.nodes.is_live(&m.rider) && w.nodes.is_live(&m.part)
            && w.nodes.live_parent(&m.motor).as_ref() == Some(&m.board)
            && flag(ctx, &m.motor, "Enabled") != Some(false)
            && reference(world::get_property(ctx, &m.motor, "Part0").ok()).as_ref() == Some(&m.board)
            && reference(world::get_property(ctx, &m.motor, "Part1").ok()).as_ref() == Some(&m.part)
            && w.nodes.live_parent(&m.part) == w.nodes.live_parent(&m.rider)
            && local_humanoid(ctx, &m.rider)
            && super::joint_graph::world_root(ctx, &m.board).as_deref() == Some(root)
            && super::joint_graph::world_root(ctx, &m.part).as_deref() == Some(root)
            && flag(ctx, &m.rider, "Sit") != Some(true)
            && world::get_property(ctx, &m.rider, "Health").ok().and_then(|v| v.as_f64()).is_none_or(|n| n > 0.)
            && humanoid_state::observed(ctx, &m.rider)? != Some(DEAD);
        if valid { return Ok(None); }
        m.board.clone()
    };
    release_board(lua, ctx)?;
    Ok(Some(stale))
}

pub(super) fn release_board(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let Some(Mount { board, motor, part, rider, .. }) = with_seating(lua, ctx, |s| s.board_mount.take()) else {
        return Ok(());
    };
    if ctx.borrow().nodes.live_parent(&motor).as_ref() == Some(&board)
        && ctx.borrow().nodes.server_owned(&motor) == Some(false)
        && reference(world::get_property(ctx, &motor, "Part0").ok()).as_ref() == Some(&board)
        && (reference(world::get_property(ctx, &motor, "Part1").ok()).as_ref() == Some(&part)
            || (!ctx.borrow().nodes.is_live(&part) && reference(world::get_property(ctx, &motor, "Part1").ok()).is_none()))
    {
        with_seating(lua, ctx, |s| s.released_board = Some((board, rider)));
        world::destroy_instance(lua, ctx, &motor)?;
    }
    Ok(())
}

pub(super) fn released_board(lua: &Lua, ctx: &WorldRef, touching: impl FnOnce(&str, &str) -> bool) -> Option<(String, String)> {
    with_seating(lua, ctx, |s| {
        if s.released_board.as_ref().is_some_and(|(id, h)| !touching(id, h)) {
            s.released_board = None;
        }
        s.released_board.clone()
    })
}

fn with_seating<R>(lua: &Lua, ctx: &WorldRef, f: impl FnOnce(&mut LocalSeating) -> R) -> R {
    let key = ctx.borrow().uid;
    let mut seating = lua
        .remove_app_data::<LocalSeating>()
        .filter(|s| s.world == key)
        .unwrap_or_else(|| LocalSeating { world: key, ..Default::default() });
    let result = f(&mut seating);
    lua.set_app_data(seating);
    result
}

fn has_seat_weld(ctx: &WorldRef, seat: &str) -> bool {
    world::children(ctx, seat).into_iter().any(|child| {
        world::is_a(ctx, &child, "Weld") && ctx.borrow().nodes.name_matches(&child, SEAT_WELD)
    })
}

fn flag(ctx: &WorldRef, id: &str, key: &str) -> Option<bool> {
    world::get_property(ctx, id, key).ok().and_then(|v| v.as_bool())
}

/// A seat the local character just began touching, as a Roblox client's
/// Seat hears it (its local Touched): when the seat is enabled and free, the
/// Humanoid is alive, not sitting, may sit (Seated enabled) and did not just
/// leave this seat, the client fires `RemoteCreateSeatWeld(humanoid)` to the
/// server, at most once per 2 s per seat; the server makes the SeatWeld.
/// (RobloxPlayer: the Seat's touch handler and its client branch, which fires
/// the event only for the local player's own character.)
fn touched(lua: &Lua, ctx: &WorldRef, seat: &str, humanoid: &str) -> mlua::Result<bool> {
    let class = match ctx.borrow().nodes.class_name(seat) {
        Some(class @ ("Seat" | "VehicleSeat")) => class.to_owned(),
        _ => return Ok(false),
    };
    if !ctx.borrow().nodes.is_live(seat)
        || !ctx.borrow().nodes.is_live(humanoid)
        || !local_humanoid(ctx, humanoid)
        || flag(ctx, seat, "Disabled") == Some(true)
        || has_seat_weld(ctx, seat)
        || flag(ctx, humanoid, "Sit") == Some(true)
        || flag(ctx, humanoid, &format!("__HumanoidStateEnabled_{SEATED}")) == Some(false)
        || humanoid_state::observed(ctx, humanoid)? == Some(DEAD)
    {
        return Ok(false);
    }
    let now = Instant::now();
    let allowed = with_seating(lua, ctx, |s| {
        let recent = |at: Option<&Instant>, gap| at.is_some_and(|at| now.duration_since(*at) < gap);
        if recent(s.left.get(seat), RESEAT_DELAY) || recent(s.asked.get(seat), ASK_INTERVAL) {
            return false;
        }
        if s.asked.len() >= 256 {
            s.asked.retain(|_, at| now.duration_since(*at) < ASK_INTERVAL);
        }
        s.asked.insert(seat.to_owned(), now);
        true
    });
    if !allowed {
        return Ok(false);
    }
    let value = world::instance(lua, ctx, humanoid)?;
    send(lua, ctx, seat, &class, "RemoteCreateSeatWeld", vec![value]);
    Ok(true)
}

/// The local Humanoid's seating, once a physics frame: seats it began
/// touching ask the server to seat it, and a seated Humanoid told to jump
/// asks its seat to let it go (`RemoteDestroySeatWeld`; the server destroys
/// the SeatWeld, which stands it up).
pub(super) fn local_feedback(lua: &Lua, ctx: &WorldRef, humanoid: &str, contacts: Option<&Json>) -> mlua::Result<()> {
    let current: BTreeSet<String> = contacts
        .and_then(Json::as_array)
        .map(|rows| rows.iter().take(64).filter_map(Json::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let began: Vec<String> = with_seating(lua, ctx, |s| {
        let began = current.difference(&s.touching).cloned().collect();
        s.touching = current.clone();
        began
    });
    for seat in began {
        touched(lua, ctx, &seat, humanoid)?;
    }
    let seat = reference(world::get_property(ctx, humanoid, "SeatPart").ok());
    let occupied = seat.as_ref().filter(|seat| {
        ctx.borrow().nodes.is_live(seat)
            && reference(world::get_property(ctx, seat, "Occupant").ok()).as_deref() == Some(humanoid)
    });
    let Some(seat) = occupied else {
        with_seating(lua, ctx, |s| s.leaving = None);
        return Ok(());
    };
    if flag(ctx, humanoid, "Jump") != Some(true)
        || with_seating(lua, ctx, |s| s.leaving.as_deref() == Some(seat.as_str()))
    {
        return Ok(());
    }
    let class = ctx.borrow().nodes.class_name(seat).unwrap_or_default().to_owned();
    with_seating(lua, ctx, |s| s.leaving = Some(seat.clone()));
    // The jump ends the sit on the client (Sit replicates; the server's
    // weld removal does not clear it), then the seat lets go of it.
    super::movement::end_sit(lua, ctx, humanoid)?;
    send(lua, ctx, seat, &class, "RemoteDestroySeatWeld", Vec::new());
    Ok(())
}

/// Queue a seat's event for the server; a refusal (no signature from this
/// server, a full queue) is a diagnostic, never a reason to stop the frame.
fn send(lua: &Lua, ctx: &WorldRef, seat: &str, class: &str, event: &str, args: Vec<Value>) {
    if let Err(error) = super::reflected_signals::queue_typed(lua, ctx, seat, class, event, args) {
        super::remotes::record_remote_diagnostic(lua, &format!("{class}.{event}: {error}"));
    }
}

/// Every seat of a world the session starts with follows its SeatWeld (a
/// seat occupied before the snapshot was taken).
pub(super) fn sync_all(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let mut seats = ctx.borrow().nodes.class_ids_unordered(&["Seat", "VehicleSeat"]);
    seats.sort();
    for seat in seats {
        if ctx.borrow().nodes.is_live(&seat) {
            sync(lua, ctx, &seat)?;
        }
    }
    Ok(())
}

fn action_id(action: &Json) -> Option<&str> {
    action["id"].as_str().or_else(|| action["node"]["id"].as_str())
}

/// Whether a set action changes one of `keys`.
fn sets_any(action: &Json, keys: &[&str]) -> bool {
    if let Some(key) = action.get("property").or_else(|| action.get("key")).and_then(Json::as_str) {
        if keys.contains(&key) { return true; }
    }
    action["fields"].as_object().is_some_and(|fields| keys.iter().any(|key| fields.contains_key(*key)))
}

fn weld_seat(ctx: &WorldRef, weld: &str) -> Option<String> {
    let parent = {
        let world = ctx.borrow();
        if !matches!(world.nodes.class_name(weld), Some("Weld")) {
            return None;
        }
        world.nodes.live_parent(weld)?
    };
    is_seat(ctx, &parent).then_some(parent)
}

// A script-created weld may only assign a locally constructed seat.
pub(super) fn local_edit(lua: &Lua, ctx: &WorldRef, id: &str, old: Option<&str>) -> mlua::Result<()> {
    let mut seats = Vec::new();
    {
        let w = ctx.borrow();
        let class = w.nodes.live_class_name(id);
        if class != Some("Weld") && lua.app_data_ref::<SeatLinks>().is_none() { return Ok(()); }
        if w.nodes.server_owned(id) != Some(false) { return Ok(()); }
        if class == Some("Weld") {
            let current = w.nodes.live_parent_str(id);
            for parent in old.into_iter().chain(current.as_deref()) {
                if w.nodes.server_owned(parent) == Some(false) && is_seat(ctx, parent) {
                    seats.push(parent.to_owned());
                }
            }
        }
        let key = std::rc::Rc::as_ptr(ctx) as usize;
        if let Some(all) = lua.app_data_ref::<SeatLinks>() {
            if let Some(links) = all.0.get(&key) {
                seats.extend(links.by_target.get(id).into_iter().flatten().cloned());
                if class == Some("Humanoid") {
                    if let Some(parent) = w.nodes.live_parent_str(id) {
                        seats.extend(links.by_target.get(parent.as_ref()).into_iter().flatten().cloned());
                    }
                }
            }
        }
    }
    sync_changed(lua, ctx, seats)
}

pub(super) fn before_destroy(lua: &Lua, ctx: &WorldRef, ids: &[String]) -> Vec<String> {
    let key = std::rc::Rc::as_ptr(ctx) as usize;
    let Some(all) = lua.app_data_ref::<SeatLinks>() else { return Vec::new() };
    let Some(links) = all.0.get(&key) else { return Vec::new() };
    let mut seats = Vec::new();
    for id in ids {
        if links.by_seat.contains_key(id) { seats.push(id.clone()); }
        seats.extend(links.by_target.get(id).into_iter().flatten().cloned());
    }
    seats
}

/// Before a received delta applies: the seats whose SeatWeld it may move or
/// remove (their old parent is gone afterwards).
pub(super) fn prepare(lua: &Lua, ctx: &WorldRef, actions: &[Json], previous: u64,
    hierarchy: &super::hierarchy_events::Receipt) -> Vec<String> {
    let mut seats = Vec::new();
    let key = std::rc::Rc::as_ptr(ctx) as usize;
    let all = lua.app_data_ref::<SeatLinks>();
    let links = all.as_ref().and_then(|all| all.0.get(&key));
    for (index, action) in actions.iter().enumerate() {
        if action["sequence"].as_u64().unwrap_or(0) <= previous {
            continue;
        }
        match action["kind"].as_str() {
            Some("remove" | "destroy") => {
                if let Some(links) = links {
                    for id in hierarchy.removed(index) {
                        seats.extend(links.by_target.get(id).into_iter().flatten().cloned());
                        if links.by_seat.contains_key(id) { seats.push(id.to_owned()); }
                    }
                }
                let ids = action["ids"].as_array().into_iter().flatten().filter_map(Json::as_str);
                for id in action["id"].as_str().into_iter().chain(ids) {
                    seats.extend(weld_seat(ctx, id));
                }
            }
            Some("set" | "set_property") if sets_any(action, &["Parent"]) => {
                seats.extend(action_id(action).and_then(|id| weld_seat(ctx, id)));
            }
            _ => {}
        }
    }
    seats
}

/// After a received delta applied: seats whose SeatWeld arrived, moved, left
/// or was re-pointed, and occupied seats that are gone, follow their weld.
pub(super) fn after_delta(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    previous: u64,
    mut seats: Vec<String>,
) -> mlua::Result<()> {
    let key = std::rc::Rc::as_ptr(ctx) as usize;
    let all = lua.app_data_ref::<SeatLinks>();
    let links = all.as_ref().and_then(|all| all.0.get(&key));
    for action in actions {
        if action["sequence"].as_u64().unwrap_or(0) <= previous {
            continue;
        }
        let kind = action["kind"].as_str();
        if let Some(links) = links {
            if kind == Some("create") || (matches!(kind, Some("set" | "set_property")) && sets_any(action, &["Parent"])) {
                if let Some(id) = action_id(action) {
                    seats.extend(links.by_target.get(id).into_iter().flatten().cloned());
                    let w = ctx.borrow();
                    if w.nodes.live_class_name(id) == Some("Humanoid") {
                        if let Some(parent) = w.nodes.live_parent_str(id) {
                            seats.extend(links.by_target.get(parent.as_ref()).into_iter().flatten().cloned());
                        }
                    }
                }
            }
        }
        match kind {
            Some("create") => {
                if matches!(action["node"]["class_name"].as_str(), Some("Seat" | "VehicleSeat")) {
                    seats.extend(action_id(action).map(str::to_owned));
                } else if action["node"]["class_name"].as_str() == Some("Weld") {
                    seats.extend(action_id(action).and_then(|id| weld_seat(ctx, id)));
                }
            }
            Some("set" | "set_property") if sets_any(action, &["Parent", "Part0", "Part1", "Name"]) => {
                seats.extend(action_id(action).and_then(|id| weld_seat(ctx, id)));
            }
            _ => {}
        }
    }
    drop(all);
    sync_changed(lua, ctx, seats)
}

pub(super) fn sync_changed(lua: &Lua, ctx: &WorldRef, mut seats: Vec<String>) -> mlua::Result<()> {
    if seats.is_empty() {
        return Ok(());
    }
    seats.sort();
    seats.dedup();
    if seats.len() == 1 { return sync(lua, ctx, &seats[0]); }
    let mut incoming = Vec::new();
    for seat in seats {
        if let Some(humanoid) = release_changed(lua, ctx, &seat)? {
            incoming.push((seat, humanoid));
        }
    }
    for (seat, humanoid) in incoming {
        enter(lua, ctx, &seat, &humanoid)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{cframe, enums, numeric, scheduler, signals as sig, world as w, world::World};
    use mlua::Lua;
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    fn runtime() -> (Lua, w::WorldRef) {
        let snapshot = json!({
            "version": 1, "sequence": 1, "local_player": "lp",
            "services": {"Workspace": "ws", "Players": "players"},
            "nodes": [
                {"id": "game", "class_name": "DataModel", "name": "game"},
                {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game"},
                {"id": "players", "class_name": "Players", "name": "Players", "parent": "game"},
                {"id": "lp", "class_name": "Player", "name": "Me", "parent": "players", "properties": {"Character": {"$ref": "char"}}},
                {"id": "char", "class_name": "Model", "name": "Me", "parent": "ws"},
                {"id": "hum", "class_name": "Humanoid", "name": "Humanoid", "parent": "char", "properties": {"Sit": true}},
                {"id": "root", "class_name": "Part", "name": "HumanoidRootPart", "parent": "char"},
                {"id": "car", "class_name": "Model", "name": "Car", "parent": "ws"},
                {"id": "seat", "class_name": "VehicleSeat", "name": "VehicleSeat", "parent": "car", "properties": {"Disabled": false}},
                {"id": "weld", "class_name": "Weld", "name": "SeatWeld", "parent": "seat", "properties": {
                    "Part0": {"$ref": "seat"}, "Part1": {"$ref": "root"}, "Enabled": true}}
            ]
        });
        let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        scheduler::install(&lua, &Rc::new(RefCell::new(scheduler::Scheduler::new()))).unwrap();
        sig::install(&lua, &world).unwrap();
        w::install(&lua, &world).unwrap();
        numeric::install(&lua).unwrap();
        enums::install(&lua).unwrap();
        cframe::install(&lua).unwrap();
        super::super::movement::install(&lua, &world).unwrap();
        (lua, world)
    }

    #[test]
    fn seat_weld_occupancy_is_independent_of_disabled_humanoid_transitions() {
        for disabled in ["Seated", "Running"] {
            let (lua, world) = runtime();
            w::set_engine_property(&world, "hum", "__HumanoidStateFeedback", json!(8), None).unwrap();
            lua.globals().set("disabled", disabled).unwrap();
            lua.load("h=workspace.Me.Humanoid; h:SetStateEnabled(Enum.HumanoidStateType[disabled], false)").exec().unwrap();
            super::sync(&lua, &world, "seat").unwrap();
            lua.load(r#"
                assert(h.SeatPart == workspace.Car.VehicleSeat and h.SeatPart.Occupant == h)
                assert((h:GetState().Name == "Seated") == (disabled ~= "Seated"))
            "#).exec().unwrap();
            w::set_engine_property(&world, "weld", "Parent", json!(null), None).unwrap();
            super::sync(&lua, &world, "seat").unwrap();
            lua.load(r#"
                assert(not h.Sit and not h.SeatPart and not workspace.Car.VehicleSeat.Occupant)
                assert(h:GetState().Name ~= disabled)
            "#).exec().unwrap();
        }
    }

    #[test]
    fn the_server_seat_weld_sets_occupant_seat_part_and_seated_then_leaving_clears_them() {
        let (lua, world) = runtime();
        lua.load(r#"
            local hum = workspace.Me.Humanoid
            local seat = workspace.Car.VehicleSeat
            _G.events = {}
            hum.Seated:Connect(function(active, part) table.insert(_G.events, ("Seated %s %s"):format(tostring(active), tostring(part))) end)
            hum.StateChanged:Connect(function(old, new) table.insert(_G.events, ("State %s %s"):format(old.Name, new.Name)) end)
            seat:GetPropertyChangedSignal("Occupant"):Connect(function() table.insert(_G.events, "Occupant " .. tostring(seat.Occupant)) end)
        "#).exec().unwrap();
        super::receive(&lua, &world, "seat", true).unwrap();
        let seated: (String, String, String) = lua.load(r#"
            local hum = workspace.Me.Humanoid
            return tostring(workspace.Car.VehicleSeat.Occupant), tostring(hum.SeatPart), hum:GetState().Name
        "#).eval().unwrap();
        assert_eq!(seated, ("Humanoid".into(), "VehicleSeat".into(), "Seated".into()));
        // The server destroys the weld, then fires RemoteDestroySeatWeld.
        w::set_engine_property(&world, "weld", "Parent", json!(null), None).unwrap();
        super::receive(&lua, &world, "seat", false).unwrap();
        let left: (bool, bool, String, String) = lua.load(r#"
            local hum = workspace.Me.Humanoid
            return workspace.Car.VehicleSeat.Occupant == nil, hum.SeatPart == nil, hum:GetState().Name, table.concat(_G.events, "|")
        "#).eval().unwrap();
        assert!(left.0 && left.1, "{left:?}");
        assert_eq!(left.2, "Running");
        // Without its weld the Humanoid is no longer sitting (a game that
        // ejects a player by destroying the weld), so it does not sit back
        // down in mid-air; the client sends Sit false.
        let sit: bool = lua.load("return workspace.Me.Humanoid.Sit").eval().unwrap();
        assert!(!sit);
        let sent = world.borrow().effects.get("remote_server_events").cloned().unwrap_or_default();
        assert!(sent.as_array().is_some_and(|rows| rows.iter().any(|r| r["property"] == "Sit" && r["value"] == false)), "{sent}");
    }

    fn live_world(seat_weld: bool) -> (Lua, w::WorldRef) {
        let mut nodes = vec![
            json!({"id": "game", "class_name": "DataModel", "name": "game"}),
            json!({"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game"}),
            json!({"id": "players", "class_name": "Players", "name": "Players", "parent": "game"}),
            json!({"id": "lp", "class_name": "Player", "name": "Me", "parent": "players", "properties": {"Character": {"$ref": "char"}}}),
            json!({"id": "char", "class_name": "Model", "name": "Me", "parent": "ws"}),
            json!({"id": "hum", "class_name": "Humanoid", "name": "Humanoid", "parent": "char", "properties": {"Sit": false, "Jump": false}}),
            json!({"id": "root", "class_name": "Part", "name": "HumanoidRootPart", "parent": "char"}),
            json!({"id": "dad", "class_name": "Model", "name": "Dad", "parent": "ws"}),
            json!({"id": "dadhum", "class_name": "Humanoid", "name": "Humanoid", "parent": "dad", "properties": {"Sit": true}}),
            json!({"id": "dadroot", "class_name": "Part", "name": "HumanoidRootPart", "parent": "dad"}),
            json!({"id": "chair", "class_name": "Seat", "name": "Seat", "parent": "ws", "properties": {"Disabled": false, "Occupant": null}}),
            json!({"id": "bench", "class_name": "Seat", "name": "Bench", "parent": "ws", "properties": {"Disabled": true, "Occupant": null}}),
        ];
        if seat_weld {
            // The dad sat down before this client joined: his SeatWeld is
            // part of the world, no RemoteCreateSeatWeld comes.
            nodes.push(json!({"id": "dadweld", "class_name": "Weld", "name": "SeatWeld", "parent": "chair", "properties": {
                "Part0": {"$ref": "chair"}, "Part1": {"$ref": "dadroot"}, "Enabled": true}}));
        }
        let snapshot = json!({
            "version": 1, "sequence": 1, "local_player": "lp",
            "services": {"Workspace": "ws", "Players": "players"},
            "class_event_signatures": {"Seat": {"RemoteCreateSeatWeld": [28], "RemoteDestroySeatWeld": []}},
            "nodes": nodes,
        });
        let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        scheduler::install(&lua, &Rc::new(RefCell::new(scheduler::Scheduler::new()))).unwrap();
        crate::rust_host::install_bindings(&lua, &world).unwrap();
        (lua, world)
    }

    fn sent(world: &w::WorldRef) -> Vec<(String, String, serde_json::Value)> {
        world.borrow_mut().effects.remove("remote_server_events")
            .and_then(|rows| rows.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.get("event").is_some())
            .map(|row| (row["node"].as_str().unwrap().to_owned(), row["event"].as_str().unwrap().to_owned(), row["arguments"].clone()))
            .collect()
    }

    fn delta(lua: &Lua, world: &w::WorldRef, sequence: u64, actions: serde_json::Value) {
        w::apply_delta_with_lua(lua, world, &json!({"version": 1, "delta": true, "sequence": sequence, "actions": actions}), None).unwrap();
    }

    #[test]
    fn a_seat_weld_present_at_join_sets_the_occupant_and_its_removal_clears_it() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        let occupant: (String, String) = lua.load("return tostring(workspace.Seat.Occupant and workspace.Seat.Occupant.Parent), tostring(workspace.Dad.Humanoid.SeatPart)").eval().unwrap();
        assert_eq!(occupant, ("Dad".into(), "Seat".into()));
        // The server destroys the weld (the dad stood up): no event needed.
        delta(&lua, &world, 2, json!([{"kind": "destroy", "sequence": 2, "id": "dadweld"}]));
        let after: (bool, bool) = lua.load(r#"
            return workspace.Seat.Occupant == nil, workspace.Dad.Humanoid.SeatPart == nil
        "#).eval().unwrap();
        assert_eq!(after, (true, true));
    }

    #[test]
    fn a_seat_removed_with_its_occupant_lets_the_occupant_go() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 2, json!([{"kind": "destroy", "sequence": 2, "id": "chair"}]));
        assert!(lua.load("return workspace.Dad.Humanoid.SeatPart == nil").eval::<bool>().unwrap());
    }

    #[test]
    fn local_release_does_not_destroy_a_received_weld() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        lua.load(r#"
            local seat=workspace.Seat
            local rider=workspace.Dad.Humanoid
            local weld=seat.SeatWeld
            seat.Disabled=true
            rider.Sit=false
            assert(weld.Parent==seat and seat.Occupant==rider and rider.SeatPart==seat)
        "#).exec().unwrap();
    }

    #[test]
    fn replacing_a_seated_humanoid_restores_the_back_reference() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 3, json!([
            {"kind":"destroy","sequence":2,"id":"dadhum"},
            {"kind":"create","sequence":3,"node":{"id":"dadhum","class_name":"Humanoid",
                "name":"Replacement","parent":"dad","properties":{"Sit":true}}}
        ]));
        lua.load(r#"
            local h = workspace.Dad.Replacement
            assert(workspace.Seat.Occupant == h)
            assert(h.SeatPart == workspace.Seat, "missing SeatPart on replacement")
        "#).exec().unwrap();
    }

    #[test]
    fn replacing_a_seat_without_its_weld_releases_the_old_rider() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 3, json!([
            {"kind":"destroy","sequence":2,"id":"chair"},
            {"kind":"create","sequence":3,"node":{"id":"chair","class_name":"VehicleSeat",
                "name":"Replacement","parent":"ws","properties":{"Occupant":null}}}
        ]));
        lua.load(r#"
            assert(not workspace.Replacement.Occupant)
            assert(not workspace.Dad.Humanoid.SeatPart, "rider still references replacement")
        "#).exec().unwrap();
        assert!(super::recorded_occupant(&lua, &world, "chair").is_none());
    }

    #[test]
    fn seat_swap_releases_both_riders_before_reseating() {
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 2, json!([{"kind":"create","sequence":2,"node":{
            "id":"myweld","class_name":"Weld","name":"SeatWeld","parent":"bench",
            "properties":{"Part0":{"$ref":"bench"},"Part1":{"$ref":"root"}}
        }}]));
        let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let pump = || {
            let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        };
        pump();
        lua.load(r#"
            events = {}
            for _, model in {workspace.Dad, workspace.Me} do
                local name = model.Name
                model.Humanoid.Seated:Connect(function(active, part)
                    table.insert(events, name .. ":" .. (active and part.Name or "off"))
                end)
            end
        "#).exec().unwrap();
        delta(&lua, &world, 4, json!([
            {"kind":"set","sequence":3,"id":"dadweld","property":"Part1","value":{"$ref":"root"}},
            {"kind":"set","sequence":4,"id":"myweld","property":"Part1","value":{"$ref":"dadroot"}}
        ]));
        pump();
        lua.load(r#"
            local me, dad = workspace.Me.Humanoid, workspace.Dad.Humanoid
            assert(me.SeatPart == workspace.Seat and workspace.Seat.Occupant == me)
            assert(dad.SeatPart == workspace.Bench and workspace.Bench.Occupant == dad)
            assert(me.Sit and me:GetState().Name == "Seated")
        "#).exec().unwrap();
        let events = lua.load("return table.concat(events, ',')").eval::<String>().unwrap();
        assert_eq!(events, "Me:off,Dad:off,Dad:Bench,Me:Seat");
        lua.load("events = {}").exec().unwrap();
        delta(&lua, &world, 6, json!([
            {"kind":"set","sequence":5,"id":"myweld","property":"Part1","value":{"$ref":"root"}},
            {"kind":"set","sequence":6,"id":"dadweld","property":"Part1","value":{"$ref":"dadroot"}}
        ]));
        pump();
        let events = lua.load("return table.concat(events, ',')").eval::<String>().unwrap();
        assert_eq!(events, "Dad:off,Me:off,Me:Bench,Dad:Seat");
        lua.load("assert(workspace.Me.Humanoid.Sit and workspace.Me.Humanoid.SeatPart == workspace.Bench)").exec().unwrap();
    }

    #[test]
    fn occupancy_follows_late_rider_and_detached_root_without_weld_edits() {
        let (lua, world) = live_world(false);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 2, json!([{"kind":"create","sequence":2,"node":{
            "id":"link","class_name":"Weld","name":"SeatWeld","parent":"chair",
            "properties":{"Part0":{"$ref":"chair"},"Part1":{"$ref":"lateroot"}}
        }}]));
        delta(&lua, &world, 3, json!([{"kind":"create","sequence":3,"node":{
            "id":"lateroot","class_name":"Part","parent":"dad"
        }}]));
        lua.load("assert(workspace.Seat.Occupant == workspace.Dad.Humanoid)").exec().unwrap();
        delta(&lua, &world, 4, json!([{"kind":"set","sequence":4,"id":"lateroot","property":"Parent","value":null}]));
        lua.load("assert(not workspace.Seat.Occupant and not workspace.Dad.Humanoid.SeatPart)").exec().unwrap();
        delta(&lua, &world, 5, json!([{"kind":"set","sequence":5,"id":"lateroot","property":"Parent","value":"dad"}]));
        lua.load("assert(workspace.Dad.Humanoid.SeatPart == workspace.Seat)").exec().unwrap();
        delta(&lua, &world, 6, json!([{"kind":"destroy","sequence":6,"id":"dadhum"}]));
        lua.load("assert(not workspace.Seat.Occupant)").exec().unwrap();
        delta(&lua, &world, 7, json!([{"kind":"create","sequence":7,"node":{
            "id":"newhum","name":"Humanoid","class_name":"Humanoid","parent":"dad"
        }}]));
        lua.load("assert(workspace.Seat.Occupant == workspace.Dad.Humanoid)").exec().unwrap();
        delta(&lua, &world, 8, json!([{"kind":"destroy","sequence":8,"id":"link"}]));
        lua.load("assert(not workspace.Seat.Occupant and not workspace.Dad.Humanoid.SeatPart)").exec().unwrap();
        assert!(lua.app_data_ref::<super::SeatLinks>().unwrap().0.is_empty());
    }

    #[test]
    fn a_seat_weld_received_later_seats_like_roblox() {
        // A SeatWeld whose Part1 arrives later seats then (Roblox server: a
        // script-made SeatWeld seats; setting its Part1 afterwards seats).
        let (lua, world) = live_world(false);
        super::sync_all(&lua, &world).unwrap();
        delta(&lua, &world, 2, json!([{"kind": "create", "sequence": 2, "node": {"id": "w2", "class_name": "Weld", "name": "SeatWeld", "parent": "chair",
            "properties": {"Part0": {"$ref": "chair"}, "Enabled": true}}}]));
        assert!(lua.load("return workspace.Seat.Occupant == nil").eval::<bool>().unwrap());
        delta(&lua, &world, 3, json!([{"kind": "set", "sequence": 3, "id": "w2", "property": "Part1", "value": {"$ref": "dadroot"}}]));
        let occupant: String = lua.load("return workspace.Seat.Occupant.Parent.Name").eval().unwrap();
        assert_eq!(occupant, "Dad");
    }

    #[test]
    fn touching_a_free_seat_asks_the_server_to_seat_the_local_humanoid_once() {
        let (lua, world) = live_world(false);
        let contacts = json!(["chair", "bench"]);
        super::local_feedback(&lua, &world, "hum", Some(&contacts)).unwrap();
        // Only the enabled seat; the Humanoid itself is the argument.
        assert_eq!(sent(&world), vec![("chair".into(), "RemoteCreateSeatWeld".into(), json!([{"$ref": "hum"}]))]);
        // Still touching: no new touch, nothing sent.
        super::local_feedback(&lua, &world, "hum", Some(&contacts)).unwrap();
        // Touching again within 2 s: the seat waits.
        super::local_feedback(&lua, &world, "hum", None).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&contacts)).unwrap();
        assert!(sent(&world).is_empty());
        // A seat with a SeatWeld is taken; a sitting or dead Humanoid asks nothing.
        let (lua, world) = live_world(true);
        super::sync_all(&lua, &world).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert!(sent(&world).is_empty());
        let (lua, world) = live_world(false);
        w::set_engine_property(&world, "hum", "Sit", json!(true), None).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert!(sent(&world).is_empty());
        let (lua, world) = live_world(false);
        w::set_engine_property(&world, "hum", "__HumanoidStateEnabled_13", json!(false), None).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert!(sent(&world).is_empty());
    }

    #[test]
    fn the_server_seat_weld_seats_the_local_humanoid_and_a_jump_asks_to_leave() {
        let (lua, world) = live_world(false);
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert_eq!(sent(&world).len(), 1);
        // The server seats us: SeatWeld (Part1 our root) and Sit.
        delta(&lua, &world, 3, json!([
            {"kind": "create", "sequence": 2, "node": {"id": "w3", "class_name": "Weld", "name": "SeatWeld", "parent": "chair",
                "properties": {"Part0": {"$ref": "chair"}, "Part1": {"$ref": "root"}, "Enabled": true}}},
            {"kind": "set", "sequence": 3, "id": "hum", "property": "Sit", "value": true}]));
        let seated: (String, String) = lua.load("local h = workspace.Me.Humanoid return h:GetState().Name, tostring(h.SeatPart)").eval().unwrap();
        assert_eq!(seated, ("Seated".into(), "Seat".into()));
        // Jump while seated: Sit ends on the client and the seat is asked to let go, once.
        lua.load("workspace.Me.Humanoid.Jump = true").exec().unwrap();
        let _ = world.borrow_mut().effects.remove("mutations");
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert_eq!(sent(&world), vec![("chair".into(), "RemoteDestroySeatWeld".into(), json!([]))]);
        assert_eq!(w::get_property(&world, "hum", "Sit").unwrap(), json!(false));
        // The server destroys the weld: the Humanoid stands up.
        delta(&lua, &world, 4, json!([{"kind": "destroy", "sequence": 4, "id": "w3"}]));
        let stood: (String, bool) = lua.load("local h = workspace.Me.Humanoid return h:GetState().Name, h.SeatPart == nil").eval().unwrap();
        assert_eq!(stood, ("Running".into(), true));
        // Touching the seat right after leaving it does not seat again (3 s).
        super::local_feedback(&lua, &world, "hum", None).unwrap();
        super::local_feedback(&lua, &world, "hum", Some(&json!(["chair"]))).unwrap();
        assert!(sent(&world).is_empty());
    }
}
