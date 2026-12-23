//! Ordered attribute notifications without cloning instance property maps.
use super::world::{self, WorldRef};
use mlua::Lua;
use serde_json::{Map, Value as Json};
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(super) struct Receipt(HashMap<usize, Vec<(String, String)>>);
impl Receipt {
    pub(super) fn publish_all(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        if self.0.is_empty() { return Ok(()); }
        let mut indices: Vec<_> = self.0.keys().copied().collect();
        indices.sort_unstable();
        for index in indices {
            self.publish(lua, ctx, index)?;
        }
        Ok(())
    }

    pub(super) fn publish(&mut self, lua: &Lua, ctx: &WorldRef, index: usize) -> mlua::Result<()> {
        for (id, name) in self.0.remove(&index).unwrap_or_default() {
            world::fire_attribute_changed(lua, ctx, &id, &name)?;
        }
        Ok(())
    }
}

struct State {
    values: Map<String, Json>,
    known: bool,
}
impl State {
    fn observable(&self, name: &str) -> Option<&Json> {
        self.values
            .get(name)
            .or(if self.known { Some(&Json::Null) } else { None })
    }
    fn update(&mut self, name: &str, value: Option<&Json>) -> bool {
        let changed = !equal(self.observable(name), value);
        if let Some(value) = value {
            if value.is_null() && self.known {
                self.values.remove(name);
            } else {
                self.values.insert(name.to_owned(), value.clone());
            }
        } else {
            // An unavailable value is distinct from a known nil. Keep that
            // uncertainty rather than synthesizing a complete attribute map.
            self.values.remove(name);
            self.known = false;
        }
        changed
    }
    fn replace(&mut self, values: Map<String, Json>, known: bool) -> Vec<String> {
        let next = Self { values, known };
        let names: BTreeSet<_> = self
            .values
            .keys()
            .chain(next.values.keys())
            .cloned()
            .collect();
        let changed = names
            .into_iter()
            .filter(|name| !equal(self.observable(name), next.observable(name)))
            .collect();
        *self = next;
        changed
    }
}
fn equal(a: Option<&Json>, b: Option<&Json>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => super::property_events::property_equal("Value", a, b),
        (None, None) => true,
        _ => false,
    }
}
pub(super) fn relevant(action: &Json) -> bool {
    match action["kind"].as_str() {
        Some("attribute") => true,
        Some("set" | "set_property") => action.get("attribute_snapshot").is_some(),
        _ => false,
    }
}

/// Prepare before validation; publish only after the transaction commits.
/// Actor journals use top-level name/value, received updates attribute_update.
#[cfg(test)]
fn prepare(ctx: &WorldRef, actions: &[Json], previous: Option<u64>) -> Receipt {
    prepare_received(ctx, actions, previous, &Default::default())
}

pub(super) fn prepare_for_actor(
    lua: &Lua, ctx: &WorldRef, actions: &[Json],
    listened: &std::collections::HashSet<std::sync::Arc<str>>,
) -> Receipt {
    // An attribute edit can change live collection membership and install
    // new listeners during refresh, even on an initially unobserved part.
    if world::live_collections::has_active(lua, ctx) {
        return prepare_received(ctx, actions, None, &Default::default());
    }
    if listened.is_empty() { return Receipt::default(); }
    prepare_where(ctx, actions, None, &Default::default(), |id| listened.contains(id))
}

/// Compare final snapshot values only for surviving listeners. A single-key
/// listener must not force materialization of a projected instance's full map.
pub(super) fn supplement_snapshot(
    lua: &Lua, ctx: &WorldRef, actor: &world::World, root: &world::World,
    listened: &std::collections::HashSet<std::sync::Arc<str>>,
    receipt: &mut Receipt, rows: &[Json],
) {
    let mut changes = Vec::new();
    // Use the last emitted value, not just the key's presence. A partial
    // journal can stop at B while the committed snapshot went A -> B -> A.
    let mut last = HashMap::<(&str, &str), usize>::new();
    for (&index, events) in &receipt.0 {
        for (id, key) in events {
            last.entry((id, key)).and_modify(|i| *i = (*i).max(index)).or_insert(index);
        }
    }
    for id in listened {
        if actor.nodes.same_entry(id, &root.nodes) { continue; }
        let Some(class) = actor.nodes.live_class_name(id) else { continue };
        if root.nodes.live_class_name(id) != Some(class) { continue; }
        let all = super::signals::attribute_interest(lua, ctx, id, |key| {
            let read = |w: &world::World| w.nodes.attribute(id, key)
                .or_else(|| (w.nodes.attributes_known(id) == Some(true)).then_some(Json::Null));
            if !last.contains_key(&(id.as_ref(), key)) && !equal(read(actor).as_ref(), read(root).as_ref()) {
                changes.push((id.to_string(), key.to_owned()));
            }
        });
        if all && (actor.nodes.may_have_attributes_or_tags(id) || root.nodes.may_have_attributes_or_tags(id)) {
            actor.nodes.with_node(id, |before| {
                root.nodes.with_node(id, |after| {
                    let names: BTreeSet<_> = before.attributes.keys().chain(after.attributes.keys()).collect();
                    for name in names {
                        if last.contains_key(&(id.as_ref(), name.as_str())) { continue; }
                        let old = before.attributes.get(name).or(before.attributes_known.then_some(&Json::Null));
                        let new = after.attributes.get(name).or(after.attributes_known.then_some(&Json::Null));
                        if !equal(old, new) {
                            changes.push((id.to_string(), name.to_string()));
                        }
                    }
                });
            });
        }
    }
    for ((id, key), index) in last {
        let Some(class) = actor.nodes.live_class_name(id) else { continue };
        if root.nodes.live_class_name(id) != Some(class) { continue; }
        let row = &rows[index];
        let reported = if row["kind"] != "attribute" {
            let snapshot = &row["attribute_snapshot"];
            snapshot["attributes"].get(key).or((snapshot["attributes_known"] == true).then_some(&Json::Null))
        } else if let Some(update) = row.get("attribute_update") {
            update.get("value").filter(|_| update["known"] == true)
        } else {
            row.get("value")
        };
        let final_value = root.nodes.attribute(id, key)
            .or_else(|| (root.nodes.attributes_known(id) == Some(true)).then_some(Json::Null));
        if !equal(reported, final_value.as_ref()) {
            changes.push((id.to_owned(), key.to_owned()));
        }
    }
    if !changes.is_empty() {
        changes.sort_unstable();
        receipt.0.insert(rows.len(), changes);
    }
}

pub(super) fn prepare_received(ctx: &WorldRef, actions: &[Json], previous: Option<u64>,
    hierarchy: &super::hierarchy_events::Receipt) -> Receipt {
    prepare_where(ctx, actions, previous, hierarchy, |_| true)
}

fn prepare_where(ctx: &WorldRef, actions: &[Json], previous: Option<u64>,
    hierarchy: &super::hierarchy_events::Receipt, observe: impl Fn(&str) -> bool) -> Receipt {
    let fresh = |a: &Json| previous.is_none_or(|seq| a["sequence"].as_u64().unwrap_or(0) > seq);
    let mut receipt = Receipt::default();
    // A replacement snapshot must also compare keys absent from the new
    // map. For ordinary deltas only the named keys can generate events.
    let mut touched = HashMap::<&str, Option<BTreeSet<&str>>>::new();
    for action in actions.iter().filter(|a| fresh(a) && relevant(a)) {
        let Some(id) = action["id"].as_str() else { continue };
        if !observe(id) { continue; }
        let keys = touched.entry(id).or_insert_with(|| Some(BTreeSet::new()));
        if action["kind"] != "attribute" {
            *keys = None;
        } else if let Some(keys) = keys {
            if let Some(name) = action.get("attribute_update").unwrap_or(action)["name"].as_str() {
                keys.insert(name);
            }
        }
    }
    if touched.is_empty() { return receipt; }
    let world = ctx.borrow();
    let mut states = HashMap::<&str, State>::new();
    let queue_early = previous.is_some() && world.tolerate_unknown_sets;
    let mut pending = HashMap::<&str, HashMap<&str, &Json>>::new();
    let mut snapshots = HashMap::<&str, &Json>::new();
    let mut consumed = std::collections::HashSet::new();
    for (index, action) in actions.iter().enumerate().filter(|(_, a)| fresh(a)) {
        if queue_early && matches!(action["kind"].as_str(), Some("remove" | "destroy")) {
            for id in action["id"].as_str().into_iter()
                .chain(action["ids"].as_array().into_iter().flatten().filter_map(Json::as_str))
                .chain(hierarchy.removed(index))
                .filter(|id| touched.contains_key(id))
            {
                pending.remove(id);
                snapshots.remove(id);
                states.remove(id);
                consumed.insert(id);
            }
            continue;
        }
        if action["kind"] == "create" {
            if let Some(id) = action["node"]["id"]
                .as_str()
                .filter(|id| touched.contains_key(id))
            {
                let flag = action["node"]["attributes_known"].as_bool();
                let default_attrs = action["node"]["attributes_origin"] == "constructor_default";
                let mut known = flag.unwrap_or(false);
                let names = touched[id].as_ref();
                let mut values = Map::new();
                if let Some(attrs) = action["node"]["attributes"].as_object() {
                    if let Some(names) = names {
                        for &name in names {
                            if let Some(value) = attrs.get(name) {
                                values.insert(name.to_owned(), value.clone());
                            }
                        }
                    } else {
                        values = attrs.clone();
                    }
                }
                if queue_early {
                    let first = consumed.insert(id);
                    let snapshot = snapshots.remove(id);
                    let mut updates = pending.remove(id).unwrap_or_default();
                    if !known || default_attrs {
                        let saved = first && snapshot.is_none();
                        let snapshot = snapshot.or_else(|| saved.then(|| world.queued_attribute_map(id)).flatten());
                        if saved {
                            if let Some(names) = names {
                                for &name in names {
                                    if let Some(update) = world.queued_attribute(id, name) {
                                        updates.entry(name).or_insert(update);
                                    }
                                }
                            } else {
                                for (name, update) in world.queued_attributes(id) {
                                    updates.entry(name).or_insert(update);
                                }
                            }
                        }
                        if let Some(names) = names {
                            // Only these keys can fire, but an unavailable edit to
                            // any other key can make the entire baseline partial.
                            let attrs = action["node"]["attributes"].as_object();
                            known = world::early_attributes_known(flag, default_attrs, snapshot);
                            if known {
                                let unavailable = |key: &str, edit: &Json| edit["known"] != true
                                    && !attrs.is_some_and(|map| map.contains_key(key));
                                known = !updates.iter().any(|(key, edit)| unavailable(key, edit))
                                    && !(saved && world.queued_attributes(id).any(|(key, edit)|
                                        !updates.contains_key(key) && unavailable(key, edit)));
                            }
                            for &key in names {
                                if values.contains_key(key) { continue; }
                                let value = match updates.get(key) {
                                    Some(edit) if edit["known"] == true => edit.get("value"),
                                    Some(_) => None,
                                    None => snapshot.and_then(|s| s["attributes"].get(key)),
                                };
                                if let Some(value) = value {
                                    values.insert(key.to_owned(), value.clone());
                                }
                            }
                        } else {
                            known = world::merge_early_attributes(&mut values, flag, default_attrs, snapshot, updates.into_iter());
                        }
                    }
                }
                states.insert(id, State { values, known });
            }
            continue;
        }
        if !relevant(action) {
            continue;
        }
        let Some(id) = action["id"].as_str() else {
            continue;
        };
        if !touched.contains_key(id) { continue; }
        if !states.contains_key(id) {
            let Some(known) = world.nodes.attributes_known(id).filter(|_| !queue_early ||
                (!consumed.contains(id) && world.nodes.is_live(id))) else {
                if queue_early && action["kind"] == "attribute" {
                    let update = &action["attribute_update"];
                    if let Some(name) = update["name"].as_str() {
                        pending.entry(id).or_default().insert(name, update);
                    }
                } else if queue_early {
                    if let Some(snapshot) = action.get("attribute_snapshot") {
                        pending.remove(id);
                        snapshots.insert(id, snapshot);
                    }
                }
                continue;
            };
            let values = if let Some(names) = touched.get(id).and_then(Option::as_ref) {
                names.iter().filter_map(|&name| {
                    world.nodes.attribute(id, name).map(|v| (name.to_owned(), v))
                }).collect()
            } else {
                world.nodes.with_node(id, |node| node.attributes.to_map()).unwrap_or_default()
            };
            states.insert(id, State { values, known });
        }
        let state = states.get_mut(id).unwrap();
        let mut names = Vec::new();
        match action["kind"].as_str() {
            Some("attribute") => {
                let (name, value) = if let Some(update) = action.get("attribute_update") {
                    (
                        update["name"].as_str(),
                        if update["known"].as_bool().unwrap_or(false) {
                            update.get("value")
                        } else {
                            None
                        },
                    )
                } else {
                    (action["name"].as_str(), action.get("value"))
                };
                if let Some(name) = name {
                    if state.update(name, value) {
                        names.push(name.to_owned());
                    }
                }
            }
            Some("set" | "set_property") => {
                let snapshot = &action["attribute_snapshot"];
                if let (Some(values), Some(known)) = (
                    snapshot["attributes"].as_object(),
                    snapshot["attributes_known"].as_bool(),
                ) {
                    names = state.replace(values.clone(), known);
                }
            }
            _ => {}
        }
        if !names.is_empty() {
            receipt.0.insert(
                index,
                names
                    .into_iter()
                    .map(|name| (id.to_owned(), name))
                    .collect(),
            );
        }
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::world::World;
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};
    #[test]
    fn snapshots_and_deltas_compare_public_attribute_values() {
        let mut state = State { values: Map::new(), known: true };
        assert!(state.update("pose", Some(&json!({"$cframe":{"position":[1,0,0],"rotation_id":2}}))));
        assert!(state.update("v", Some(&json!({"$vector3":[1.00000001,0,0]}))));
        assert!(state.update("n", Some(&json!(1.00000001))));
        let snapshot = json!({
            "pose":{"$cframe":{"position":[1,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "v":{"$vector3":[1,0,0]}, "n":1
        });
        assert_eq!(state.replace(snapshot.as_object().unwrap().clone(), true), ["n"]);
        assert!(!state.update("pose", Some(&json!({"$cframe":{"position":[1,0,0],"rotation":2}}))));
        assert!(state.update("pose", Some(&Json::Null)));
        assert!(!state.update("pose", Some(&Json::Null)));
    }

    #[test]
    fn attribute_planning_keeps_single_key_updates_lazy() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game"}),
            json!({"id":"folder","class_name":"Folder","name":"folder"}),
        ];
        for i in 0..1000 {
            nodes.push(
                json!({"id":format!("p{i}"),"class_name":"Part","name":"part","parent":"folder"}),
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
            World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view))
                .unwrap(),
        ));
        let before = ctx.borrow().nodes.materialized_count();
        let movement = prepare(
            &ctx,
            &[json!({"kind":"set","sequence":1,"id":"p0","fields":{"Position":[1,2,3]}})],
            Some(0),
        );
        assert!(movement.0.is_empty());
        assert_eq!(ctx.borrow().nodes.materialized_count(), before);
        let attributes = prepare(
            &ctx,
            &[
                json!({"kind":"attribute","sequence":1,"id":"p0","attribute_update":{"name":"Score","known":true,"value":1}}),
            ],
            Some(0),
        );
        assert_eq!(
            attributes.0[&0],
            vec![("p0".to_owned(), "Score".to_owned())]
        );
        assert_eq!(ctx.borrow().nodes.materialized_count(), before);
    }

    #[test]
    fn later_value_overrides_an_unavailable_key_before_creation() {
        for via_create in [false, true] {
            let mut world = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), None).unwrap();
            world.tolerate_unknown_sets = true;
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":2,"actions":[
                {"kind":"set","sequence":1,"id":"late","attribute_snapshot":{"attributes_known":true,"attributes":{"A":1}}},
                {"kind":"attribute","sequence":2,"id":"late","attribute_update":{"name":"A","known":false}}
            ]}), None).unwrap();
            let mut rows = vec![];
            if !via_create {
                rows.push(json!({"kind":"attribute","sequence":3,"id":"late","attribute_update":{"name":"A","known":true,"value":2}}));
            }
            let attrs = if via_create { json!({"A":2}) } else { json!({}) };
            rows.push(json!({"kind":"create","sequence":4,"node":{"id":"late","class_name":"Folder","attributes":attrs}}));
            rows.push(json!({"kind":"attribute","sequence":5,"id":"late","attribute_update":{"name":"B","known":true,"value":null}}));
            let ctx = Rc::new(RefCell::new(world));
            assert!(prepare(&ctx, &rows, Some(2)).0.is_empty());
            ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":rows}), None).unwrap();
            assert_eq!(ctx.borrow().nodes.attributes_known("late"), Some(true));
            assert_eq!(ctx.borrow().nodes.attribute("late", "A"), Some(json!(2)));
        }
    }

    #[test]
    fn unrelated_unknown_edit_changes_missing_key_observability_across_batches() {
        let actions = json!([
            {"kind":"set","sequence":1,"id":"late","attribute_snapshot":{"attributes_known":true,"attributes":{"A":1}}},
            {"kind":"attribute","sequence":2,"id":"late","attribute_update":{"name":"A","known":false}},
            {"kind":"create","sequence":3,"node":{"id":"late","class_name":"Folder"}},
            {"kind":"attribute","sequence":4,"id":"late","attribute_update":{"name":"B","known":true,"value":null}},
            {"kind":"attribute","sequence":5,"id":"late","attribute_update":{"name":"B","known":true,"value":null}}
        ]);
        let rows = actions.as_array().unwrap();
        for split in 0..=3 {
            let mut world = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), None).unwrap();
            world.tolerate_unknown_sets = true;
            if split > 0 {
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":split,"actions":&rows[..split]}), None).unwrap();
            }
            let ctx = Rc::new(RefCell::new(world));
            let receipt = prepare(&ctx, rows, Some(split as u64));
            assert_eq!(receipt.0, HashMap::from([(3, vec![("late".into(), "B".into())])]), "split {split}");
        }
    }

    #[test]
    fn early_attribute_map_survives_rollback_but_not_removal() {
        let mut world = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), None).unwrap();
        world.tolerate_unknown_sets = true;
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":[
            {"kind":"set","sequence":1,"id":"late","attribute_snapshot":{"attributes_known":true,"attributes":{"A":42}}}
        ]}), None).unwrap();
        assert!(world.apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"create","sequence":2,"node":{"id":"late","class_name":"Folder"}},
            {"kind":"invalid","sequence":3}
        ]}), None).is_err());
        assert_eq!(world.queued_attribute_map("late").unwrap()["attributes"]["A"], 42);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"remove","sequence":2,"ids":["late"]},
            {"kind":"create","sequence":3,"node":{"id":"late","class_name":"Folder"}}
        ]}), None).unwrap();
        assert!(world.queued_attribute_map("late").is_none());
        assert_eq!(world.nodes.attributes_known("late"), Some(false));
        assert!(world.nodes.attribute("late", "A").is_none());
    }

    #[test]
    fn early_snapshot_replaces_prior_keys_and_precedes_later_edits() {
        for split in [0, 1, 2, 3] {
            let mut world = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), None).unwrap();
            world.tolerate_unknown_sets = true;
            let actions = json!([
                {"kind":"attribute","sequence":1,"id":"late","attribute_update":{"name":"Old","known":true,"value":1}},
                {"kind":"set_property","sequence":2,"id":"late","attribute_snapshot":{"attributes_known":true,
                    "attributes":{"Score":7,"Label":"initial","Override":1}}},
                {"kind":"attribute","sequence":3,"id":"late","attribute_update":{"name":"Score","known":true,"value":8}},
                {"kind":"create","sequence":4,"node":{"id":"late","class_name":"Folder","attributes":{"Override":2}}},
                {"kind":"attribute","sequence":5,"id":"late","attribute_update":{"name":"Label","known":true,"value":"initial"}},
                {"kind":"attribute","sequence":6,"id":"late","attribute_update":{"name":"Old","known":true,"value":null}},
                {"kind":"attribute","sequence":7,"id":"late","attribute_update":{"name":"Score","known":true,"value":9}}
            ]);
            let rows = actions.as_array().unwrap();
            if split > 0 {
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":split,"actions":&rows[..split]}), None).unwrap();
            }
            let ctx = Rc::new(RefCell::new(world));
            let receipt = prepare(&ctx, rows, Some(split as u64));
            assert_eq!(receipt.0, HashMap::from([(6, vec![("late".into(), "Score".into())])]));
            ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":&rows[..4]}), None).unwrap();
            let w = ctx.borrow();
            assert_eq!(w.nodes.attributes_known("late"), Some(true));
            assert_eq!(w.nodes.with_node("late", |n| n.attributes.to_map()).unwrap(),
                json!({"Score":8,"Label":"initial","Override":2}).as_object().unwrap().clone());
        }
    }

    #[test]
    fn early_attribute_values_are_the_baseline_not_changes() {
        for split in [false, true] {
            let mut world = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), None).unwrap();
            world.tolerate_unknown_sets = true;
            let updates = json!([
                {"kind":"attribute","sequence":1,"id":"late","attribute_update":{"name":"Score","known":true,"value":7}},
                {"kind":"attribute","sequence":2,"id":"late","attribute_update":{"name":"Label","known":true,"value":"old"}}
            ]);
            if split {
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":2,"actions":updates}), None).unwrap();
            }
            let ctx = Rc::new(RefCell::new(world));
            let mut actions = updates.as_array().unwrap().clone();
            actions.extend([
                json!({"kind":"create","sequence":3,"node":{"id":"late","class_name":"Folder"}}),
                json!({"kind":"attribute","sequence":4,"id":"late","attribute_update":{"name":"Score","known":true,"value":7}}),
                json!({"kind":"attribute","sequence":5,"id":"late","attribute_update":{"name":"Score","known":true,"value":8}}),
                json!({"kind":"set","sequence":6,"id":"late","attribute_snapshot":{"attributes_known":true,"attributes":{"Score":8}}}),
            ]);
            let previous = Some(if split { 2 } else { 0 });
            let single = prepare(&ctx, &actions[..5], previous);
            assert_eq!(single.0, HashMap::from([(4, vec![("late".into(), "Score".into())])]));
            let receipt = prepare(&ctx, &actions, previous);
            assert_eq!(receipt.0, HashMap::from([
                (4, vec![("late".into(), "Score".into())]),
                (5, vec![("late".into(), "Label".into())]),
            ]));
        }
    }

    #[test]
    fn replacement_after_single_key_update_reports_untouched_removals_in_order() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({
            "version":1,"sequence":0,"nodes":[{"id":"p","name":"P","class_name":"Folder",
                "attributes_known":true,"attributes":{"Z":1,"A":2,"Score":3}}]
        }), None).unwrap()));
        let actions = [
            json!({"kind":"attribute","id":"p","sequence":1,
                "attribute_update":{"name":"Score","known":true,"value":4}}),
            json!({"kind":"set","id":"p","sequence":2,
                "attribute_snapshot":{"attributes_known":true,"attributes":{"Score":4}}}),
            json!({"kind":"attribute","id":"p","sequence":3,
                "attribute_update":{"name":"Score","known":true,"value":4}}),
        ];
        let receipt = prepare(&ctx, &actions, Some(0));
        assert_eq!(receipt.0[&0], [("p".into(), "Score".into())]);
        assert_eq!(receipt.0[&1], [("p".into(), "A".into()), ("p".into(), "Z".into())]);
        assert!(!receipt.0.contains_key(&2));
    }

    #[test]
    fn known_attribute_clears_free_capacity_and_unknown_clears_keep_nil() {
        let mut w = World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
            {"id":"p","name":"P","class_name":"Folder","attributes_known":true,"attributes":{"x":1}},
            {"id":"q","name":"Q","class_name":"Folder","attributes_known":false,"attributes":{"x":1}}
        ]}), None).unwrap();
        w.apply_delta(&json!({"version":1,"delta":true,"sequence":2,"actions":[
            {"kind":"attribute","sequence":1,"id":"p","attribute_update":{"name":"x","known":true,"value":null}},
            {"kind":"attribute","sequence":2,"id":"q","attribute_update":{"name":"x","known":true,"value":null}}
        ]}), None).unwrap();
        assert!(w.nodes["p"].attributes.is_empty());
        assert_eq!(w.nodes["q"].attributes.get("x"), Some(&Json::Null));
    }
}
