//! Material catalog queries over the current world, without retaining a second catalog.
use super::{
    enums,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
#[path = "material_service_fields.rs"]
pub(super) mod fields;
const MAX_VARIANTS: usize = 4096;
const MAX_ANCESTORS: usize = 1024;
fn error(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}
fn receiver(ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    if !world::is_a(ctx, id, "MaterialService") || !ctx.borrow().nodes.is_live(id) {
        return Err(error("material method requires a live MaterialService"));
    }
    Ok(())
}
fn material(value: &Value) -> mlua::Result<i64> {
    let Value::UserData(item) = value else {
        return Err(error("expected Enum.Material"));
    };
    if !enums::enum_item_matches(item, "Material")? {
        return Err(error("expected Enum.Material"));
    }
    Ok(enums::enum_item_value(item)? as i64)
}
fn name(value: &Value) -> mlua::Result<String> {
    let Value::String(s) = value else {
        return Err(error("material variant name must be a string"));
    };
    if s.as_bytes().len() > 65_536 {
        return Err(error("material variant name exceeds the byte limit"));
    }
    Ok(s.to_str()?.to_string())
}
/// The base override name for `material`. Roblox (checked): each of the 40
/// overridable materials defaults to its own name (`GetBaseMaterialOverride(Plastic)`
/// is "Plastic"), and a name no variant has leaves the built-in material. The server
/// does not send these fields (Crossroads' MaterialService arrives with none), so a
/// field Rove has no value for is that default, received service or not.
pub(crate) fn override_name(ctx: &WorldRef, id: &str, material: i64) -> mlua::Result<String> {
    receiver(ctx, id)?;
    let key = fields::override_field(material)
        .ok_or_else(|| error("base material overrides are unavailable for this material"))?;
    match world::get_property(ctx, id, key) {
        Ok(Json::String(name)) => Ok(name),
        Ok(Json::Null) | Err(_) => Ok(fields::override_default(key).to_owned()),
        Ok(_) => Err(error("received material override name must be a string")),
    }
}
fn descendant(ctx: &WorldRef, id: &str, service: &str) -> mlua::Result<bool> {
    let w = ctx.borrow();
    let mut cursor = w.nodes.live_parent(id);
    for _ in 0..MAX_ANCESTORS {
        let Some(parent) = cursor else {
            return Ok(false);
        };
        if parent == service {
            return Ok(true);
        }
        cursor = w.nodes.live_parent(&parent);
    }
    Err(error("material variant ancestry exceeds the query limit"))
}
/// The MaterialVariant entries of a world's receipt order, kept between queries
/// (every part with a MaterialVariant name asks while its mass is computed, and
/// walking the whole order each time cost up to a tenth of a busy client's frame).
struct VariantOrder {
    uid: u64,
    order_epoch: u64,
    scanned: usize,
    /// Every MaterialVariant-class id when `ids` was built, sorted.
    class_ids: Vec<String>,
    /// The node map's `tracked_version` when `class_ids` was last confirmed.
    tracked_version: u64,
    /// `header_order()[..scanned]` filtered to MaterialVariant ids, in order.
    ids: Vec<std::sync::Arc<str>>,
}
thread_local! {
    static VARIANT_ORDER: std::cell::RefCell<Option<VariantOrder>> = const { std::cell::RefCell::new(None) };
}
/// `visit` gets `w.header_order()` filtered to the ids whose class is
/// MaterialVariant (liveness is left to the caller). The order only grows
/// within one `order_epoch`, so with an unchanged MaterialVariant class set the
/// earlier filtered prefix still holds and only the appended part is read.
fn variants_in_order<R>(w: &world::World, visit: impl FnOnce(&[std::sync::Arc<str>]) -> R) -> R {
    VARIANT_ORDER.with(|cell| {
        let mut slot = cell.borrow_mut();
        let len = w.order_len();
        let same_order = slot
            .as_ref()
            .is_some_and(|c| c.uid == w.uid && c.order_epoch == w.order_epoch && c.scanned <= len);
        let class_unchanged = same_order
            && slot.as_ref().is_some_and(|c| {
                c.tracked_version == w.nodes.tracked_version()
                    && w.nodes.class_count(&["MaterialVariant"]) == c.class_ids.len()
            });
        if !class_unchanged {
            let mut class_ids = w.nodes.class_ids_unordered(&["MaterialVariant"]);
            class_ids.sort_unstable();
            let tracked_version = w.nodes.tracked_version();
            match slot.as_mut() {
                Some(c) if same_order && c.class_ids == class_ids => c.tracked_version = tracked_version,
                _ => {
                    *slot = Some(VariantOrder {
                        uid: w.uid,
                        order_epoch: w.order_epoch,
                        scanned: 0,
                        class_ids,
                        tracked_version,
                        ids: Vec::new(),
                    })
                }
            }
        }
        let cache = slot.as_mut().expect("variant order");
        if cache.scanned < len {
            if !cache.class_ids.is_empty() {
                cache.ids.extend(
                    w.header_order_shared_from(cache.scanned)
                        .filter(|id| w.nodes.class_name(id) == Some("MaterialVariant"))
                        .cloned(),
                );
            }
            cache.scanned = len;
        }
        visit(&cache.ids)
    })
}
pub(crate) fn find_variant(
    ctx: &WorldRef,
    service: &str,
    material: i64,
    name: &str,
) -> mlua::Result<Option<String>> {
    receiver(ctx, service)?;
    let ids = {
        let w = ctx.borrow();
        // Headers are enough to reject unrelated world objects. Only candidate
        // variants acquire property wrappers, in the existing received order.
        variants_in_order(&w, |order| {
            order
                .iter()
                .filter(|id| w.nodes.is_live(id))
                .take(MAX_VARIANTS + 1)
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
        })
    };
    if ids.len() > MAX_VARIANTS {
        return Err(error("material variant query limit exceeded"));
    }
    for id in ids {
        if !ctx.borrow().nodes.get(&id).is_some_and(|n| n.name == name)
            || !descendant(ctx, &id, service)?
        {
            continue;
        }
        let base = world::get_property(ctx, &id, "BaseMaterial")?;
        let value = base
            .get("$enum")
            .filter(|e| e["type"] == "Material")
            .and_then(|e| e["value"].as_i64())
            .ok_or_else(|| error("variant BaseMaterial is unavailable"))?;
        if value == material {
            return Ok(Some(id));
        }
    }
    Ok(None)
}
fn get_override(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if args.len() != 1 {
        return Err(error("GetBaseMaterialOverride expects one material"));
    }
    let value = override_name(ctx, id, material(&args[0])?)?;
    Ok(MultiValue::from_vec(vec![Value::String(
        lua.create_string(value)?,
    )]))
}
fn set_override(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    receiver(ctx, id)?;
    if args.len() != 2 {
        return Err(error("SetBaseMaterialOverride expects a material and name"));
    }
    let material = material(&args[0])?;
    let key = fields::override_field(material)
        .ok_or_else(|| error("base material overrides are unavailable for this material"))?;
    let value = name(&args[1])?;
    // Use ordinary mutations so other Actor VMs and subsequent receipts see
    // exactly the same state. No VM-only override map is needed.
    write_override(lua, ctx, id, key, &value)?;
    Ok(MultiValue::new())
}
fn write_override(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: &str) -> mlua::Result<()> {
    receiver(ctx, id)?;
    if !fields::OVERRIDE_FIELDS.contains(&key) || value.len() > 65_536 {
        return Err(error("invalid material override mutation"));
    }
    let cursor = ctx
        .borrow()
        .effects
        .get("mutations")
        .and_then(Json::as_array)
        .map_or(0, Vec::len);
    world::set_property(lua, ctx, id, key, json!(value))?;
    if let Some(rows) = ctx
        .borrow_mut()
        .effects
        .get_mut("mutations")
        .and_then(Json::as_array_mut)
    {
        for row in rows
            .iter_mut()
            .skip(cursor)
            .filter(|r| r["kind"] == "set" && r["id"] == id && r["property"] == key)
        {
            row["_material_override"] = json!(true);
        }
    }
    Ok(())
}
/// Replay only method-produced, validated override rows. Ordinary script writes
/// still go through the non-scriptable property guard and normal revision fences.
pub(crate) fn replay_override(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    row: &Json,
) -> mlua::Result<bool> {
    if row["_material_override"] != true {
        return Ok(false);
    }
    let value = row["value"]
        .as_str()
        .ok_or_else(|| error("material override name must be a string"))?;
    write_override(lua, ctx, id, key, value)?;
    Ok(true)
}
fn get_variant(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if args.len() != 2 {
        return Err(error("GetMaterialVariant expects a material and name"));
    }
    let found = find_variant(ctx, id, material(&args[0])?, &name(&args[1])?)?;
    Ok(MultiValue::from_vec(vec![match found {
        Some(id) => world::instance(lua, ctx, &id)?,
        None => Value::Nil,
    }]))
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "MaterialService", "GetMaterialVariant", get_variant);
    world::register_method(
        ctx,
        "MaterialService",
        "GetBaseMaterialOverride",
        get_override,
    );
    world::register_method(
        ctx,
        "MaterialService",
        "SetBaseMaterialOverride",
        set_override,
    );
    for &key in fields::OVERRIDE_FIELDS {
        world::register_keyed_getter(ctx, key, |_, ctx, id, _| {
            if world::is_a(ctx, id, "MaterialService") {
                return Err(error(
                    "material override fields are not scriptable; use GetBaseMaterialOverride",
                ));
            }
            Ok(None)
        });
        world::register_keyed_setter(ctx, key, |_, ctx, id, _, _| {
            if world::is_a(ctx, id, "MaterialService") {
                return Err(error(
                    "material override fields are not scriptable; use SetBaseMaterialOverride",
                ));
            }
            Ok(false)
        });
    }
    world::register_keyed_setter(ctx, "BaseMaterial", |lua, ctx, id, key, value| {
        if !world::is_a(ctx, id, "MaterialVariant") {
            return Ok(false);
        }
        material(&value)?;
        world::set_property(lua, ctx, id, key, super::values::to_json(lua, &value)?)?;
        Ok(true)
    });
}

/// Resolve explicit physical data for an authored part. Missing received
/// configuration remains unknown; an absent local service has no overrides.
pub(crate) fn local_physical(
    ctx: &WorldRef,
    material: i64,
    variant: &str,
) -> mlua::Result<Option<Json>> {
    catalog_physical(ctx, material, variant, false)
}

/// Resolve a received part only from known configuration. Unlike an authored
/// world, a partially received catalog cannot prove that a named variant is
/// absent. None means a known fallback to built-in properties, not unknown data.
pub(crate) fn received_physical(
    ctx: &WorldRef,
    material: i64,
    variant: &str,
) -> mlua::Result<Option<Json>> {
    catalog_physical(ctx, material, variant, true)
}

fn catalog_physical(
    ctx: &WorldRef,
    material: i64,
    variant: &str,
    received: bool,
) -> mlua::Result<Option<Json>> {
    let service = {
        let w = ctx.borrow();
        w.services
            .get("MaterialService")
            .filter(|id| w.nodes.is_live(id))
            .cloned()
            .or_else(|| {
                w.nodes
                    .first_live_of_class("MaterialService")
                    .map(|n| n.id.clone())
            })
    };
    let Some(service) = service else {
        return if !received && variant.is_empty() {
            Ok(None)
        } else {
            Err(error("material variant catalog is unavailable"))
        };
    };
    receiver(ctx, &service)?;
    let complete = ctx.borrow().snapshot["initial_replication_complete"] == true;
    if !variant.is_empty() {
        if let Some(id) = find_variant(ctx, &service, material, variant)? {
            let value = world::get_property(ctx, &id, "CustomPhysicalProperties")?;
            if !value.is_null() {
                return Ok(Some(value));
            }
        } else if received && !complete {
            return Err(error("named material variant has not been received"));
        }
    }
    if fields::override_field(material).is_none() {
        return Ok(None);
    }
    let base = override_name(ctx, &service, material)?;
    if base.is_empty() {
        return Ok(None);
    }
    // The default name (the material's own) is no override: a missing variant
    // of that name is the built-in material, not one still to arrive.
    let default = fields::override_default(fields::override_field(material).unwrap());
    if let Some(id) = find_variant(ctx, &service, material, &base)? {
        let value = world::get_property(ctx, &id, "CustomPhysicalProperties")?;
        if !value.is_null() {
            return Ok(Some(value));
        }
    } else if received && !complete && base != default {
        return Err(error("base material variant has not been received"));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::{cell::RefCell, collections::HashMap, rc::Rc};
    fn node(id: &str, parent: &str) -> Json {
        json!({"id":id,"class_name":"MaterialVariant","name":"Dense","parent":parent,"properties":{
            "BaseMaterial":{"$enum":{"type":"Material","value":512}},"CustomPhysicalProperties":{"$physical_properties":[2,0.5,0.25,1,1,0]}
        }})
    }
    #[test]
    fn shared_material_queries_do_not_materialize_unrelated_world_properties() {
        let mut nodes = vec![
            json!({"id":"service","class_name":"MaterialService","name":"MaterialService","properties":{"WoodName":"Dense"}}),
            json!({"id":"folder","class_name":"Folder","name":"Pack","parent":"service"}),
            node("variant", "folder"),
        ];
        for i in 0..1000 {
            nodes.push(json!({"id":format!("untouched{i}"),"class_name":"Part","name":"Part"}));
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
        assert_eq!(
            find_variant(&ctx, "service", 512, "Dense")
                .unwrap()
                .as_deref(),
            Some("variant")
        );
        assert_eq!(override_name(&ctx, "service", 512).unwrap(), "Dense");
        assert_eq!(
            local_physical(&ctx, 512, "").unwrap().unwrap()["$physical_properties"][0],
            json!(2)
        );
        let w = ctx.borrow();
        for i in 0..1000 {
            assert!(w.nodes.peek(&format!("untouched{i}")).is_none());
        }
        assert!(w.nodes.peek("folder").is_none());
        assert!(w.effects.get("mutations").is_none());
    }
    #[test]
    fn duplicate_variants_use_received_order_and_ignore_other_materials() {
        let mut wrong = node("wrong", "service");
        wrong["properties"]["BaseMaterial"]["$enum"]["value"] = json!(816);
        let nodes = vec![
            json!({"id":"service","class_name":"MaterialService","name":"MaterialService"}),
            wrong,
            node("first", "service"),
            node("second", "service"),
        ];
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes}), None)
                .unwrap(),
        ));
        assert_eq!(
            find_variant(&ctx, "service", 512, "Dense")
                .unwrap()
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            find_variant(&ctx, "service", 816, "Dense")
                .unwrap()
                .as_deref(),
            Some("wrong")
        );
    }
    #[test]
    fn variant_lookups_follow_variants_received_and_removed_between_queries() {
        let mut wrong = node("wrong", "service");
        wrong["properties"]["BaseMaterial"]["$enum"]["value"] = json!(816);
        let nodes = vec![
            json!({"id":"service","class_name":"MaterialService","name":"MaterialService"}),
            json!({"id":"part","class_name":"Part","name":"Part"}),
            wrong,
        ];
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes}), None)
                .unwrap(),
        ));
        let dense = |material| find_variant(&ctx, "service", material, "Dense").unwrap();
        assert_eq!(dense(512), None);
        assert_eq!(dense(816).as_deref(), Some("wrong"));
        let mut sequence = 0;
        let mut apply = |mut action: Json| {
            sequence += 1;
            action["sequence"] = json!(sequence);
            ctx.borrow_mut()
                .apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[action]}), None)
                .unwrap();
        };
        // Received after the first queries: found without a full rescan's help.
        apply(json!({"kind":"create","id":"late","node":node("late", "service")}));
        assert_eq!(dense(512).as_deref(), Some("late"));
        // An unrelated object arriving changes nothing.
        apply(json!({"kind":"create","id":"p2","node":{"id":"p2","class_name":"Part","name":"P"}}));
        assert_eq!(dense(512).as_deref(), Some("late"));
        apply(json!({"kind":"create","id":"later","node":node("later", "service")}));
        assert_eq!(dense(512).as_deref(), Some("late"));
        apply(json!({"kind":"remove","id":"late"}));
        assert_eq!(dense(512).as_deref(), Some("later"));
        apply(json!({"kind":"remove","id":"wrong"}));
        assert_eq!(dense(816), None);
        // The same query against a different world is not answered from this one's order.
        let other = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService"},
                    node("first", "service")
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert_eq!(find_variant(&other, "service", 512, "Dense").unwrap().as_deref(), Some("first"));
        assert_eq!(dense(512).as_deref(), Some("later"));
    }
    #[test]
    fn oversized_catalog_is_rejected_without_mutations() {
        let mut nodes =
            vec![json!({"id":"service","class_name":"MaterialService","name":"MaterialService"})];
        for i in 0..=MAX_VARIANTS {
            nodes.push(node(&format!("v{i}"), "service"));
        }
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes}), None)
                .unwrap(),
        ));
        assert!(find_variant(&ctx, "service", 512, "Dense")
            .unwrap_err()
            .to_string()
            .contains("query limit"));
        assert!(ctx.borrow().effects.get("mutations").is_none());
    }
    #[test]
    fn override_replay_rejects_unrelated_fields_types_and_receivers() {
        let lua = Lua::new();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService"},
                    {"id":"part","class_name":"Part","name":"Part"}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert!(
            !replay_override(&lua, &ctx, "service", "WoodName", &json!({"value":"Dense"})).unwrap()
        );
        assert!(replay_override(
            &lua,
            &ctx,
            "service",
            "Name",
            &json!({"_material_override":true,"value":"Dense"})
        )
        .is_err());
        assert!(replay_override(
            &lua,
            &ctx,
            "part",
            "WoodName",
            &json!({"_material_override":true,"value":"Dense"})
        )
        .is_err());
        assert!(replay_override(
            &lua,
            &ctx,
            "service",
            "WoodName",
            &json!({"_material_override":true,"value":9})
        )
        .is_err());
        assert!(ctx.borrow().effects.get("mutations").is_none());
    }
    #[test]
    fn omitted_override_uses_material_name_and_malformed_values_are_rejected() {
        let incomplete = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"services":{"MaterialService":"service"},"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService"}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert_eq!(received_physical(&incomplete, 256, "").unwrap(), None);
        assert_eq!(override_name(&incomplete, "service", 256).unwrap(), "Plastic");

        let complete_node = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"services":{"MaterialService":"service"},"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService","received_creation_complete":true}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert_eq!(received_physical(&complete_node, 256, "").unwrap(), None);
        assert_eq!(override_name(&complete_node, "service", 256).unwrap(), "Plastic");

        let complete_world = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"initial_replication_complete":true,"services":{"MaterialService":"service"},"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService"}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert_eq!(received_physical(&complete_world, 256, "").unwrap(), None);
        assert_eq!(override_name(&complete_world, "service", 256).unwrap(), "Plastic");

        let synthesized = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"initial_replication_complete":true,"services":{"MaterialService":"service"},"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService","server_owned":false}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert_eq!(received_physical(&synthesized, 256, "").unwrap(), None);
        assert_eq!(override_name(&synthesized, "service", 256).unwrap(), "Plastic");

        let non_string = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({"version":1,"sequence":0,"initial_replication_complete":true,"services":{"MaterialService":"service"},"nodes":[
                    {"id":"service","class_name":"MaterialService","name":"MaterialService","received_creation_complete":true,"properties":{"PlasticName":42}}
                ]}),
                None,
            )
            .unwrap(),
        ));
        assert!(received_physical(&non_string, 256, "").is_err());
        assert!(override_name(&non_string, "service", 256).is_err());
    }
}

pub(super) fn named_variant(ctx: &WorldRef, material: i64, name: &str) -> mlua::Result<Option<String>> {
    let service = {
        let w = ctx.borrow();
        w.services
            .get("MaterialService")
            .filter(|id| w.nodes.is_live(id))
            .cloned()
            .or_else(|| {
                w.nodes
                    .first_live_of_class("MaterialService")
                    .map(|n| n.id.clone())
            })
    };
    let Some(service) = service else {
        return Ok(None);
    };
    find_variant(ctx, &service, material, name)
}

pub(super) fn named_custom(ctx: &WorldRef, material: i64, name: &str) -> mlua::Result<bool> {
    let Some(id) = named_variant(ctx, material, name)? else {
        return Ok(false);
    };
    Ok(!world::get_property(ctx, &id, "CustomPhysicalProperties")?.is_null())
}
