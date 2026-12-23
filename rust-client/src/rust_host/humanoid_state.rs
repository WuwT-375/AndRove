//! Typed Humanoid observations and ordered received state transitions.
use super::{
    movement, property_events, signals,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::Value as Json;
use std::collections::HashMap;
fn err(text: &str) -> mlua::Error {
    mlua::Error::RuntimeError(text.into())
}
pub(super) fn decode(value: &Json) -> mlua::Result<i32> {
    let body = value.get("$enum");
    let number = body
        .map_or(value, |v| &v["value"])
        .as_f64()
        .filter(|v| v.is_finite() && v.fract() == 0. && (0.0..=18.0).contains(v))
        .ok_or_else(|| err("invalid HumanoidStateType value"))? as i32;
    let name = movement::HUMANOID_STATES
        .iter()
        .find(|(_, v)| *v == number)
        .map(|(name, _)| *name)
        .ok_or_else(|| err("invalid HumanoidStateType value"))?;
    if let Some(body) = body {
        if body.get("type").is_some_and(|t| t != "HumanoidStateType")
            || body.get("name").is_some_and(|n| n != name)
        {
            return Err(err("HumanoidStateType enum metadata mismatch"));
        }
    }
    Ok(number)
}
/// A seat weld and a direct Sit write use the same state gate. A weld
/// removal may lag behind a jump, so only leave Seated if still in it.
pub(super) fn sit_transition(lua: &Lua, ctx: &WorldRef, id: &str, sitting: bool, from_weld: bool) -> mlua::Result<()> {
    let old = observed(ctx, id)?.unwrap_or(8);
    let (next, enabled) = if sitting {
        (13, "__HumanoidStateEnabled_13")
    } else {
        (8, "__HumanoidStateEnabled_8")
    };
    if old == next || old == 15 || (from_weld && !sitting && old != 13)
        || ctx.borrow().nodes.peek(id).and_then(|n| n.local_overrides.get(enabled))
            .and_then(Json::as_bool) == Some(false)
    {
        return Ok(());
    }
    world::set_engine_property(ctx, id, "__HumanoidStateFeedback", Json::from(next), None)?;
    emit(lua, ctx, id, Some(old), next)
}

pub(super) fn observed(ctx: &WorldRef, id: &str) -> mlua::Result<Option<i32>> {
    if let Some(node) = ctx.borrow().nodes.peek(id) {
        if let Some(value) = node.local_overrides.get("__HumanoidStateFeedback") {
            return decode(value).map(Some);
        }
        // There is no constructor property for this internal observation.
        // Keep an absent state absent instead of walking every default and
        // allocating an unavailable-property error each simulation step.
        if node.class_name == "Humanoid" && !node.server_owned && node.projected.is_none() {
            return node.local_overrides.get("HumanoidStateType")
                .or_else(|| node.properties.get("HumanoidStateType"))
                .map(decode)
                .transpose();
        }
    }
    world::get_property(ctx, id, "HumanoidStateType")
        .ok()
        .map(|v| decode(&v))
        .transpose()
}
// Keep raw physics observations distinct from the state visible to scripts.
// A strict partial snapshot has no known starting state.
pub(super) fn visible(ctx: &WorldRef, id: &str) -> mlua::Result<Option<i32>> {
    Ok(observed(ctx, id)?.or_else(|| {
        let w = ctx.borrow();
        (w.tolerate_unknown_sets || w.nodes.server_owned(id) == Some(false)
            || world::received_creation_complete(ctx, id)).then_some(8)
    }))
}

fn active_event(value: i32) -> Option<&'static str> {
    match value {
        0 => Some("FallingDown"),
        1 => Some("Ragdoll"),
        2 => Some("GettingUp"),
        3 => Some("Jumping"),
        5 => Some("FreeFalling"),
        11 => Some("Strafing"),
        14 => Some("PlatformStanding"),
        _ => None,
    }
}
pub(super) fn evaluates(ctx: &WorldRef, id: &str) -> bool {
    world::stored_property(ctx, id, "EvaluateStateMachine") != Some(Json::Bool(false))
}

pub(super) fn emit(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<i32>,
    next: i32,
) -> mlua::Result<()> {
    if old != Some(next) && evaluates(ctx, id) {
        super::client_replication::state(ctx, id, next);
    }
    notify(lua, ctx, id, old, next)
}

pub(super) fn notify(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<i32>,
    next: i32,
) -> mlua::Result<()> {
    let Some(old) = old.filter(|old| *old != next) else {
        return Ok(());
    };
    signals::fire(
        lua,
        ctx,
        id,
        "StateChanged",
        MultiValue::from_vec(vec![
            movement::state_item(lua, old)?,
            movement::state_item(lua, next)?,
        ]),
    )?;
    // Seated(active, seatPart) carries the seat as its second argument
    // while sitting, nil when getting up.
    if old == 13 || next == 13 {
        let seat = world::get_property(ctx, id, "SeatPart")
            .ok()
            .filter(|_| next == 13)
            .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned))
            .map(|seat| world::instance(lua, ctx, &seat))
            .transpose()?
            .unwrap_or(Value::Nil);
        signals::fire(
            lua,
            ctx,
            id,
            "Seated",
            MultiValue::from_vec(vec![Value::Boolean(next == 13), seat]),
        )?;
    }
    for (state, active) in [(old, false), (next, true)] {
        if let Some(event) = active_event(state) {
            signals::fire(
                lua,
                ctx,
                id,
                event,
                MultiValue::from_vec(vec![Value::Boolean(active)]),
            )?;
        }
    }
    Ok(())
}
#[derive(Default)]
pub(super) struct Receipt(HashMap<usize, (String, Option<i32>, i32)>);
impl Receipt {
    pub(super) fn publish(&mut self, lua: &Lua, ctx: &WorldRef, index: usize) -> mlua::Result<()> {
        if let Some((id, old, next)) = self.0.remove(&index) {
            emit(lua, ctx, &id, old, next)?;
        }
        Ok(())
    }
}
pub(super) fn prepare(
    ctx: &WorldRef,
    actions: &[Json],
    previous: Option<u64>,
    early: &world::EarlyFields,
    hierarchy: &super::hierarchy_events::Receipt,
    health: &mut super::humanoid_health::Receipt,
) -> mlua::Result<Receipt> {
    let fresh = |a: &Json| previous.is_none_or(|s| a["sequence"].as_u64().unwrap_or(0) > s);
    let mut receipt = Receipt::default();
    if !actions.iter().any(|a| {
        fresh(a)
            && property_events::relevant(a)
            && (a["fields"].get("HumanoidStateType").is_some()
                || a.get("property")
                    .or_else(|| a.get("key"))
                    .and_then(Json::as_str)
                    == Some("HumanoidStateType"))
    }) {
        return Ok(receipt);
    }
    let mut states = HashMap::<String, Option<i32>>::new();
    let mut pending_deaths = HashMap::new();
    let mut created = HashMap::<&str, &str>::new();
    for (index, a) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
        if matches!(a["kind"].as_str(), Some("remove" | "destroy")) {
            for id in a["id"].as_str().into_iter()
                .chain(a["ids"].as_array().into_iter().flatten().filter_map(Json::as_str))
                .chain(hierarchy.removed(index))
            {
                created.insert(id, "");
                pending_deaths.remove(id);
                states.remove(id);
            }
            continue;
        }
        if a["kind"] == "create" {
            let node = &a["node"];
            if let (Some(id), Some(class)) = (node["id"].as_str(), node["class_name"].as_str()) {
                created.insert(id, class);
                pending_deaths.remove(id);
                states.remove(id);
                if class == "Humanoid" {
                    states.insert(
                        id.into(),
                        node["properties"]
                            .get("HumanoidStateType")
                            .or_else(|| early.humanoids.get(&index)?.get("HumanoidStateType"))
                            .map(decode)
                            .transpose()?
                            .or_else(|| (node["received_creation_complete"] == true
                                || ctx.borrow().tolerate_unknown_sets).then_some(8)),
                    );
                }
            }
            continue;
        }
        if !property_events::relevant(a) {
            continue;
        }
        let Some(id) = a["id"].as_str() else { continue };
        if !created.get(id).map_or_else(
            || ctx.borrow().nodes.is_live(id) && world::is_a(ctx, id, "Humanoid"),
            |class| *class == "Humanoid",
        ) {
            continue;
        }
        let fields = property_events::fields(a);
        // Health reaches zero before Died is delivered. Include this edge
        // when computing the predecessor of the next server state.
        if health.enters_dead(index) {
            let old = match states.insert(id.into(), Some(15)) {
                Some(state) => state,
                None => visible(ctx, id)?,
            };
            if let Some((prior, before)) = pending_deaths.insert(id, (index, old.unwrap_or(8))) {
                health.supersede_death(prior, before);
            }
        }
        let Some(value) = fields.get("HumanoidStateType") else {
            continue;
        };
        if let Some((death, old)) = pending_deaths.remove(id) {
            health.supersede_death(death, old);
        }
        let next = decode(value)?;
        if !states.contains_key(id) {
            states.insert(id.into(), visible(ctx, id)?);
        }
        let old = states.insert(id.into(), Some(next)).flatten();
        if old.is_some_and(|old| old != next) {
            receipt.0.insert(index, (id.into(), old, next));
        }
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn first_jump_uses_the_same_running_default_as_get_state() {
        use std::{cell::RefCell, rc::Rc};
        for (complete, permissive) in [(true, false), (false, false), (false, true)] {
            let rows = [
                json!({"kind":"create","sequence":1,"node":{"id":"hum","class_name":"Humanoid",
                    "parent":"ws","received_creation_complete":complete}}),
                json!({"kind":"set","sequence":2,"id":"hum","fields":{"HumanoidStateType":3}}),
                json!({"kind":"set","sequence":3,"id":"hum","fields":{"HumanoidStateType":5}}),
            ];
            for split in [0, 1] {
                let mut w = world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
                    {"id":"ws","class_name":"Workspace","name":"Workspace"}
                ]}), None).unwrap();
                w.tolerate_unknown_sets = permissive;
                if split == 1 {
                    w.apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":&rows[..1]}), None).unwrap();
                }
                let ctx = Rc::new(RefCell::new(w));
                let receipt = prepare(&ctx, &rows, Some(split), &Default::default(), &Default::default(), &mut Default::default()).unwrap();
                let mut expected = HashMap::from([(2, ("hum".into(), Some(3), 5))]);
                if complete || permissive {
                    expected.insert(1, ("hum".into(), Some(8), 3));
                }
                assert_eq!(receipt.0, expected, "complete={complete} permissive={permissive} split={split}");
            }
        }
    }

    #[test]
    fn first_received_transition_uses_queued_state_unless_create_overrides_it() {
        use std::{cell::RefCell, rc::Rc};
        for explicit in [false, true] {
            let props = if explicit { json!({"HumanoidStateType":3}) } else { json!({}) };
            let rows = [
                json!({"kind":"set","sequence":1,"id":"hum","fields":{"HumanoidStateType":8}}),
                json!({"kind":"create","sequence":2,"node":{"id":"hum","class_name":"Humanoid","parent":"ws","properties":props}}),
                json!({"kind":"set","sequence":3,"id":"hum","fields":{"HumanoidStateType":5}}),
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
                let result = prepare(&ctx, &rows, previous, &early, &hierarchy, &mut Default::default()).unwrap();
                let old = if explicit { 3 } else { 8 };
                assert_eq!(result.0, HashMap::from([(2, ("hum".into(), Some(old), 5))]), "split {split}");
            }
        }
    }

    #[test]
    fn all_state_items_use_the_common_enum_codec_and_lookup() {
        let lua = Lua::new();
        super::super::enums::install(&lua).unwrap();
        for (name, value) in movement::HUMANOID_STATES {
            let wire = json!({"$enum":{"type":"HumanoidStateType","name":name,"value":value}});
            assert_eq!(decode(&json!(value)).unwrap(), value);
            assert_eq!(decode(&wire).unwrap(), value);
            let item = movement::state_item(&lua, value).unwrap();
            assert_eq!(super::super::values::to_json(&lua, &item).unwrap(), wire);
            let decoded = super::super::values::from_json(&lua, &wire).unwrap();
            lua.globals().set("decoded", decoded).unwrap();
            lua.globals().set("expected", item).unwrap();
            assert!(lua
                .load("return rawequal(decoded,expected)")
                .eval::<bool>()
                .unwrap());
        }
        lua.load(
            r#"
            local e=Enum.HumanoidStateType
            local found=false
            for _,entry in ipairs(Enum:GetEnums()) do if entry==e then found=true end end
            assert(found and #e:GetEnumItems()==17)
            for _,item in ipairs(e:GetEnumItems()) do
                assert(e:FromName(item.Name)==item and e:FromValue(item.Value)==item)
            end
        "#,
        )
        .exec()
        .unwrap();
    }
    #[test]
    fn invalid_states_cannot_wrap_or_impersonate_another_enum() {
        for value in [
            json!(-1),
            json!(9),
            json!(17),
            json!(19),
            json!(8.5),
            json!(4294967304u64),
            json!(i64::MAX),
            json!("8"),
            Json::Null,
            json!({"$enum":{"type":"Material","name":"Running","value":8}}),
            json!({"$enum":{"type":"HumanoidStateType","name":"Jumping","value":8}}),
        ] {
            assert!(decode(&value).is_err(), "must reject {value}");
        }
    }
}
