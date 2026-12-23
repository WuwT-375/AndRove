//! StyleQuery state is sparse: no per-GuiObject watchers. Selectors and
//! IsActive share the same evaluator, including the exclusive upper edges.
use super::{error, property_name, world, Lua, MultiValue, Value, WorldRef};
use crate::rust_host::{enums, gui, signals, values};
use mlua::Result;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Default)]
pub(super) struct State {
    preferred: u8,
    conditions: Option<Box<HashMap<String, Vec<Condition>>>>,
}

impl State {
    fn get(&self, id: &str) -> &[Condition] {
        self.conditions
            .as_ref()
            .and_then(|m| m.get(id))
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        !self.get(id).is_empty()
    }

    pub(super) fn copy(&mut self, from: &str, to: &str) {
        if let Some(map) = self.conditions.as_mut() {
            if let Some(values) = map.get(from).cloned() {
                map.insert(to.into(), values);
            }
        }
    }

    pub(super) fn remove(&mut self, id: &str) {
        if let Some(map) = self.conditions.as_mut() {
            map.remove(id);
            if map.is_empty() {
                self.conditions = None
            }
        }
    }
}

// An explicit typed list keeps a query bounded to seven scalar/pair values.
// No retained Lua tables or arbitrary user-supplied keys.
#[derive(Clone, Copy, PartialEq)]
enum Condition {
    MinSize([f64; 2]),
    MaxSize([f64; 2]),
    AspectRatioRange([f64; 2]),
    PreferredInput(i32),
    PreferredTextSize(i32),
    ViewportDisplaySize(i32),
    ReducedMotionEnabled(bool),
}
impl Condition {
    fn name(&self) -> &'static str {
        match self {
            Self::MinSize(_) => "MinSize",
            Self::MaxSize(_) => "MaxSize",
            Self::AspectRatioRange(_) => "AspectRatioRange",
            Self::PreferredInput(_) => "PreferredInput",
            Self::PreferredTextSize(_) => "PreferredTextSize",
            Self::ViewportDisplaySize(_) => "ViewportDisplaySize",
            Self::ReducedMotionEnabled(_) => "ReducedMotionEnabled",
        }
    }
    fn parse(lua: &Lua, key: &str, v: &Value) -> Option<Self> {
        let pair = |tag: &str| -> Option<[f64; 2]> {
            let Value::UserData(_) = v else {
                return None;
            };
            let x = values::to_json(lua, v).ok()?;
            let data = x.get(tag)?.as_array()?;
            Some([data.first()?.as_f64()?, data.get(1)?.as_f64()?])
        };
        let item = |kind: &str| {
            let Value::UserData(item) = v else {
                return None;
            };
            if !enums::enum_item_matches(item, kind).ok()? {
                return None;
            }
            enums::enum_item_value(item).ok()
        };
        Some(match key {
            "MinSize" => Self::MinSize(pair("$vector2")?),
            "MaxSize" => Self::MaxSize(pair("$vector2")?),
            "AspectRatioRange" => Self::AspectRatioRange(pair("$number_range")?),
            "PreferredInput" => Self::PreferredInput(item(key)?),
            "PreferredTextSize" => Self::PreferredTextSize(item(key)?),
            "ViewportDisplaySize" => Self::ViewportDisplaySize(item("DisplaySize")?),
            "ReducedMotionEnabled" => Self::ReducedMotionEnabled(match v {
                Value::Boolean(b) => *b,
                _ => return None,
            }),
            _ => return None,
        })
    }

    fn value(&self, lua: &Lua) -> Result<Value> {
        let item = |kind, v| -> Result<Value> {
            Ok(enums::enum_item_by_value(lua, kind, v)?.map_or(Value::Nil, Value::UserData))
        };
        match *self {
            Self::MinSize(pair) | Self::MaxSize(pair) => {
                values::from_json(lua, &json!({"$vector2":pair}))
            }
            Self::AspectRatioRange(pair) => values::from_json(lua, &json!({"$number_range":pair})),
            Self::PreferredInput(v) => item("PreferredInput", v),
            Self::PreferredTextSize(v) => item("PreferredTextSize", v),
            Self::ViewportDisplaySize(v) => item("DisplaySize", v),
            Self::ReducedMotionEnabled(b) => Ok(Value::Boolean(b)),
        }
    }
}

pub(in crate::rust_host) fn preferred(ctx: &WorldRef, mode: &str) {
    let value = match mode {
        "Gamepad" => 1,
        "Touch" => 2,
        "MicroGamepad" => 3,
        _ => 0,
    };
    let mut w = ctx.borrow_mut();
    if w.styling.query.preferred != value {
        w.styling.query.preferred = value;
        w.styling.touch();
    }
}

#[derive(Clone, Copy)]
struct Settings {
    input: i32,
    text: i32,
    display: i32,
    reduced: bool,
}
impl Settings {
    fn from(w: &world::World) -> Self {
        let get = |name: &str| {
            world::get_property_from_world(w, w.services.get("GuiService")?, name).ok()
        };
        let number = |name| {
            get(name)
                .and_then(|v| v["$enum"]["value"].as_i64().or_else(|| v.as_i64()))
                .unwrap_or(1) as i32
        };
        Self {
            input: w.styling.query.preferred.into(),
            text: number("PreferredTextSize"),
            display: number("ViewportDisplaySize"),
            reduced: get("ReducedMotionEnabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }
    }
    fn built_in(self, name: &str) -> bool {
        match name {
            "ReducedMotionEnabledFalse" => !self.reduced,
            "ReducedMotionEnabledTrue" => self.reduced,
            "PreferredInputKeyboardAndMouse" => self.input == 0,
            "PreferredInputGamepad" => self.input == 1,
            "PreferredInputTouch" => self.input == 2,
            "PreferredTextSizeMedium" => self.text == 1,
            "PreferredTextSizeLarge" => self.text == 2,
            "PreferredTextSizeLarger" => self.text == 3,
            "PreferredTextSizeLargest" => self.text == 4,
            "ViewportDisplaySizeSmall" => self.display == 0,
            "ViewportDisplaySizeMedium" => self.display == 1,
            "ViewportDisplaySizeLarge" => self.display == 2,
            _ => false,
        }
    }
}

fn active(ctx: &WorldRef, w: &world::World, id: &str, settings: Settings) -> bool {
    let conditions = w.styling.query.get(id);
    if conditions.is_empty() {
        return false;
    }
    let Some(parent) = w.nodes.live_parent_str(id) else {
        return false;
    };
    if !w.nodes.is_live(&parent) {
        return false;
    }
    let mut dimensions = None;
    conditions.iter().all(|condition| match *condition {
        Condition::PreferredInput(n) => settings.input == n,
        Condition::PreferredTextSize(n) => settings.text == n,
        Condition::ViewportDisplaySize(n) => settings.display == n,
        Condition::ReducedMotionEnabled(on) => settings.reduced == on,
        _ => {
            let Some([x, y]) = *dimensions.get_or_insert_with(|| gui::query_size(ctx, &parent))
            else {
                return false;
            };
            match *condition {
                Condition::MinSize([a, b]) => x >= a && y >= b,
                Condition::MaxSize([a, b]) => x < a && y < b,
                Condition::AspectRatioRange([a, b]) => y > 0. && x / y >= a && x / y < b,
                _ => unreachable!(),
            }
        }
    })
}

fn is_active(ctx: &WorldRef, id: &str) -> bool {
    let w = ctx.borrow();
    active(ctx, &w, id, Settings::from(&w))
}

// Per-cascade memo: a container may be referenced by hundreds of rules
// and descendants. Layout is resolved once per distinct query in a pass.
#[derive(Default)]
pub(super) struct Matches {
    settings: std::cell::OnceCell<Settings>,
    active: RefCell<HashMap<String, bool>>,
}

impl Matches {
    pub(super) fn test(&self, ctx: &WorldRef, w: &world::World, parent: &str, name: &str) -> bool {
        let settings = *self.settings.get_or_init(|| Settings::from(w));
        if settings.built_in(name) {
            return true;
        }
        if w.styling.query.conditions.is_none() {
            return false;
        }
        w.children_of(parent).iter().any(|child| {
            if w.nodes.class_name(child) != Some("StyleQuery") || !w.nodes.name_matches(child, name)
            {
                return false;
            }
            *self
                .active
                .borrow_mut()
                .entry(child.clone())
                .or_insert_with(|| active(ctx, w, child, settings))
        })
    }
}

fn put(lua: &Lua, ctx: &WorldRef, id: &str, mut next: Vec<Condition>) -> Result<MultiValue> {
    next.sort_unstable_by_key(Condition::name);
    {
        let mut world = ctx.borrow_mut();
        let store = &mut world.styling;
        if store.query.get(id) == next {
            return Ok(MultiValue::new());
        }
        if next.is_empty() {
            store.query.remove(id)
        } else {
            store
                .query
                .conditions
                .get_or_insert_with(Default::default)
                .insert(id.into(), next);
        }
        store.touch();
    }
    refresh(lua)?;
    super::events::refresh(lua)?;
    Ok(MultiValue::new())
}

fn set_one(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let name = property_name(lua, args.front())?;
    let Some(v) = args.get(1) else {
        return Err(error("Argument 2 missing or nil"));
    };
    let new = Condition::parse(lua, &name, v);
    if new.is_none() && !v.is_nil() {
        return Ok(MultiValue::new());
    }
    let mut values = ctx.borrow().styling.query.get(id).to_vec();
    values.retain(|entry| entry.name() != name);
    values.extend(new);
    put(lua, ctx, id, values)
}

fn set_all(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::Table(table)) = args.front() else {
        return Err(error("Expected table argument"));
    };
    let mut values = Vec::new();
    for name in [
        "MinSize",
        "MaxSize",
        "AspectRatioRange",
        "PreferredInput",
        "PreferredTextSize",
        "ViewportDisplaySize",
        "ReducedMotionEnabled",
    ] {
        if let Some(c) = Condition::parse(lua, name, &table.raw_get::<Value>(name)?) {
            values.push(c)
        }
    }
    put(lua, ctx, id, values)
}

fn get_one(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let name = property_name(lua, args.front())?;
    let result = ctx
        .borrow()
        .styling
        .query
        .get(id)
        .iter()
        .find(|v| v.name() == name)
        .copied();
    Ok(MultiValue::from_vec(vec![match result {
        Some(v) => v.value(lua)?,
        None => Value::Nil,
    }]))
}

fn get_all(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    let table = lua.create_table()?;
    for c in ctx.borrow().styling.query.get(id) {
        table.raw_set(c.name(), c.value(lua)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(table)]))
}

pub(super) fn install(ctx: &WorldRef) {
    for (name, f) in [
        ("GetCondition", get_one as world::Method),
        ("GetConditions", get_all),
        ("SetCondition", set_one),
        ("SetConditions", set_all),
    ] {
        world::register_method(ctx, "StyleQuery", name, f);
    }
    world::register_class_keyed_getter(ctx, "StyleQuery", "IsActive", |_, ctx, id, _| {
        Ok(Some(Value::Boolean(is_active(ctx, id))))
    });
    world::register_setter(ctx, "IsActive", |_, ctx, id, _| {
        if world::is_a(ctx, id, "StyleQuery") {
            Err(error("IsActive is read only"))
        } else {
            Ok(false)
        }
    });
}

// Keep baseline values only for queries whose change signals are observed.
// Notify after releasing all borrows: a handler can edit a condition itself.
type Key = (usize, String);
struct Watch {
    world: Weak<RefCell<world::World>>,
    last: bool,
}
#[derive(Default)]
struct Listeners(Rc<RefCell<HashMap<Key, Watch>>>);

pub(in crate::rust_host) fn watch(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> Result<()> {
    if !matches!(key, "property:IsActive" | "Changed") || !world::is_a(ctx, id, "StyleQuery") {
        return Ok(());
    }
    refresh(lua)?;
    let last = is_active(ctx, id);
    if lua.app_data_ref::<Listeners>().is_none() {
        lua.set_app_data(Listeners::default());
    }
    let state = lua.app_data_ref::<Listeners>().unwrap().0.clone();
    let mut listeners = state.borrow_mut();
    let key = (Rc::as_ptr(ctx) as usize, id.to_owned());
    if listeners.len() >= 4096 && !listeners.contains_key(&key) {
        return Err(error("observed StyleQuery limit exceeded"));
    }
    listeners.entry(key).or_insert_with(|| Watch {
        world: Rc::downgrade(ctx),
        last,
    });
    Ok(())
}

pub(in crate::rust_host) fn refresh(lua: &Lua) -> Result<()> {
    let Some(state) = lua.app_data_ref::<Listeners>().map(|v| v.0.clone()) else {
        return Ok(());
    };
    let Ok(mut listeners) = state.try_borrow_mut() else {
        return Ok(());
    };
    let mut notifications = Vec::new();
    let mut result = Ok(());
    listeners.retain(|(_, id), watch| {
        let Some(ctx) = watch.world.upgrade() else {
            return false;
        };
        if !ctx.borrow().nodes.is_live(id) {
            return false;
        }
        let interested =
            signals::has_receivers(lua, &ctx, id, "property:IsActive").and_then(|has| {
                if has {
                    Ok(true)
                } else {
                    signals::has_receivers(lua, &ctx, id, "Changed")
                }
            });
        match interested {
            Ok(false) => return false,
            Err(e) => {
                result = Err(e);
                return true;
            }
            _ => {}
        }
        let next = is_active(&ctx, id);
        if next != watch.last {
            watch.last = next;
            notifications.push((ctx, id.clone()));
        }
        true
    });
    drop(listeners);
    result?;
    for (ctx, id) in notifications {
        world::emit_property_changed_direct(lua, &ctx, &id, "IsActive")?;
    }
    Ok(())
}
