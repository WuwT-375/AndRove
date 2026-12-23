//! Local controller navigation uses the same PlayerGui layout pass as Select.
use super::*;
use crate::rust_host::{arg_cast, signals};
use mlua::{Lua, MultiValue, Result, Value};

pub(super) enum Group {
    Parent(String),
    Tuple(HashSet<String>),
}

impl Group {
    fn contains(&self, ctx: &WorldRef, id: &str) -> bool {
        match self {
            Group::Parent(parent) => id != parent && is_descendant(ctx, id, parent),
            Group::Tuple(members) => members.contains(id),
        }
    }
}

fn group_method(lua: &Lua, ctx: &WorldRef, args: MultiValue, method: &str) -> Result<MultiValue> {
    let name = arg_cast::check_string(lua, &args, 0, method)?
        .to_str()?
        .to_string();
    let get = |arg: &Value| {
        world::instance_id(arg)
            .filter(|id| world::instance_belongs_to(arg, ctx) && ctx.borrow().nodes.is_live(id))
            .ok_or_else(|| err(format!("{method} expects live GUI instances")))
    };
    let group = match method {
        "AddSelectionParent" => {
            let parent = get(args.get(1).unwrap_or(&Value::Nil))?;
            Some(Group::Parent(parent))
        }
        "AddSelectionTuple" => {
            let mut ids = HashSet::new();
            for arg in args.iter().skip(1) {
                let id = get(arg)?;
                if !world::is_a(ctx, &id, "GuiObject") {
                    return Err(err("AddSelectionTuple expects GuiObjects"));
                }
                ids.insert(id);
            }
            (!ids.is_empty()).then_some(Group::Tuple(ids))
        }
        _ => None,
    };
    // Validate the entire tuple first. Replacing a group must not leave
    // partially registered nodes when one argument is invalid.
    with_gui_selection_state(lua, ctx, |s| {
        s.groups.retain(|(old, _)| old != &name);
        if let Some(group) = group {
            s.groups.push((name, group));
        }
    });
    Ok(MultiValue::new())
}

/// World cleanup also runs for received removals and Actor forks. Do not
/// create a registry for worlds that have never used selection.
pub(in crate::rust_host) fn forget_selection(lua: &Lua, ctx: &WorldRef, id: &str) {
    let Some(states) = lua.app_data_ref::<GuiSelectionStates>() else {
        return;
    };
    let mut states = states.borrow_mut();
    let Some((_, s)) = states.get_mut(&(Rc::as_ptr(ctx) as usize)) else {
        return;
    };
    if s.selected_object.as_deref() == Some(id) {
        s.selected_object = None;
        s.confirm = None;
    }
    s.groups.retain_mut(|(_, group)| match group {
        Group::Parent(parent) => parent != id,
        Group::Tuple(ids) => {
            ids.remove(id);
            !ids.is_empty()
        }
    });
}

fn get_enabled(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<Option<Value>> {
    Ok(gui_service_is_live(ctx, id)
        .then(|| Value::Boolean(with_gui_selection_state(lua, ctx, |s| s.navigation_enabled))))
}

fn set_enabled(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> Result<bool> {
    if !class_is(ctx, id, "GuiService") {
        return Ok(false);
    }
    let Value::Boolean(enabled) = value else {
        return Err(err("GuiNavigationEnabled must be a boolean"));
    };
    let changed = with_gui_selection_state(lua, ctx, |s| {
        if !enabled {
            s.confirm = None;
        }
        std::mem::replace(&mut s.navigation_enabled, enabled) != enabled
    });
    if changed && lua.app_data_ref::<signals::SignalHubRef>().is_some() {
        world::emit_property_changed_direct(lua, ctx, id, "GuiNavigationEnabled")?;
    }
    Ok(true)
}

pub(in crate::rust_host) fn install_selection(ctx: &WorldRef) {
    if ctx
        .borrow()
        .methods
        .get(&("GuiService", "Select"))
        .is_some()
    {
        return;
    }
    world::register_getter(ctx, "GuiNavigationEnabled", get_enabled);
    world::register_setter(ctx, "GuiNavigationEnabled", set_enabled);
    world::register_getter(ctx, "AutoSelectGuiEnabled", get_gui_service_auto_select);
    world::register_setter(ctx, "AutoSelectGuiEnabled", set_gui_service_auto_select);
    world::register_getter(ctx, "SelectedObject", get_gui_service_selected_object);
    world::register_setter(ctx, "SelectedObject", set_gui_service_selected_object);
    world::register_method(ctx, "GuiService", "Select", gui_service_select);
    for method in [
        "AddSelectionParent",
        "AddSelectionTuple",
        "RemoveSelectionGroup",
    ] {
        world::register_method_closure(ctx, "GuiService", method, move |lua, ctx, _, args| {
            group_method(lua, ctx, args, method)
        });
    }
}

pub(super) fn selectable(ctx: &WorldRef, hit: &GuiHit, rect: Box2, viewport: [f64; 4]) -> bool {
    let [x, y, w, h] = viewport;
    let [l, t, r, b] = hit.clip.rect.unwrap_or([x, y, x + w, y + h]);
    let visible = [l.max(x), t.max(y), r.min(x + w), b.min(y + h)];
    let id = hit.id.as_ref();
    let default = matches!(
        ctx.borrow().nodes.class_name(id),
        Some("ImageButton" | "TextButton" | "TextBox" | "ScrollingFrame")
    );
    rect.w > 0.
        && rect.h > 0.
        && overlaps_clip(rect, Some(visible))
        && read_bool(ctx, id, "Selectable", default)
        && interactable(ctx, id)
}

fn move_focus(
    ctx: &WorldRef,
    root: String,
    selected: &str,
    groups: &[(String, Group)],
    direction: &str,
) -> Option<Arc<str>> {
    let display = DisplayInfo::from_world(&ctx.borrow());
    let viewport = display.inset_area(0).ok()?;
    let (axis, sign) = match direction {
        "Left" => (0, -1.),
        "Right" => (0, 1.),
        "Up" => (1, -1.),
        _ => (1, 1.),
    };
    let explicit = world::ref_id(&prop(
        ctx,
        selected,
        &format!("NextSelection{direction}"),
        Json::Null,
    ));
    let group = groups
        .iter()
        .rev()
        .find(|(_, g)| g.contains(ctx, selected))
        .map(|(_, g)| g);
    let behavior = format!("SelectionBehavior{direction}");
    let mut ancestors = Vec::new();
    let mut cursor = ctx.borrow().nodes.live_parent(selected);
    for _ in 0..MAX_DEPTH {
        let Some(parent) = cursor else {
            break;
        };
        if read_bool(ctx, &parent, "SelectionGroup", false) {
            ancestors.push((parent.clone(), read_enum(ctx, &parent, &behavior, 0) == 1));
        }
        if parent == root {
            break;
        }
        cursor = ctx.borrow().nodes.live_parent(&parent);
    }
    with_layout_scratch(|scratch| {
        collect_layers(ctx, &[root], display, None, scratch);
        let center = |b: Box2| [b.x + b.w * 0.5, b.y + b.h * 0.5];
        let origin = center(scratch.boxes.get(selected)?.screen());
        let mut best = None;
        let mut rank = (usize::MAX, f64::INFINITY, f64::INFINITY);
        'hits: for hit in &scratch.hits {
            let id = hit.id.as_ref();
            if id == selected || group.is_some_and(|g| !g.contains(ctx, id)) {
                continue;
            }
            let rect = scratch.boxes[id].screen();
            if !selectable(ctx, hit, rect, viewport) {
                continue;
            }
            let mut outside = 0;
            for (parent, stop) in &ancestors {
                if is_descendant(ctx, id, parent) {
                    break;
                }
                if *stop {
                    continue 'hits;
                }
                outside += 1;
            }
            if explicit.as_deref() == Some(id) {
                return Some(hit.id.clone());
            }
            let target = center(rect);
            let ahead = sign * (target[axis] - origin[axis]);
            if ahead <= 0. {
                continue;
            }
            let cross = (target[1 - axis] - origin[1 - axis]).abs();
            let score = (
                outside,
                ahead * ahead + 4. * cross * cross,
                read_f64(ctx, id, "SelectionOrder", 0.),
            );
            if score < rank {
                rank = score;
                best = Some(hit.id.clone());
            }
        }
        best
    })
}

pub(in crate::rust_host) fn navigate_gamepad(
    lua: &Lua,
    ctx: &WorldRef,
    pad: u8,
    key: &str,
    phase: &str,
    input: &str,
) -> Result<()> {
    let Some(service) = ctx.borrow().services.get("GuiService").cloned() else {
        return Ok(());
    };
    let (enabled, auto, selected) = with_gui_selection_state(lua, ctx, |s| {
        (
            s.navigation_enabled,
            s.auto_select_gui_enabled,
            s.selected_object
                .clone()
                .filter(|id| ctx.borrow().nodes.is_live(id)),
        )
    });
    if !enabled {
        return Ok(());
    }
    if key == "ButtonA" {
        let Some(id) = selected else {
            return Ok(());
        };
        let activate = with_gui_selection_state(lua, ctx, |s| match phase {
            "Begin" => {
                s.confirm = Some((pad, id.clone()));
                false
            }
            "End" | "Cancel" if s.confirm.as_ref().is_some_and(|(p, _)| *p == pad) => s
                .confirm
                .take()
                .is_some_and(|(_, old)| old == id && phase == "End"),
            _ => false,
        });
        if activate
            && world::is_a(ctx, &id, "GuiButton")
            && button_active(ctx, &id)
            && interactable(ctx, &id)
            && is_visible(ctx, &id)
        {
            signals::fire(
                lua,
                ctx,
                &id,
                "Activated",
                MultiValue::from_vec(vec![world::instance(lua, ctx, input)?, Value::Integer(1)]),
            )?;
        }
        return Ok(());
    }
    if phase != "Begin" {
        return Ok(());
    }
    let Some(player) = local_player(ctx) else {
        return Ok(());
    };
    let Some(root) = world::children(ctx, &player)
        .into_iter()
        .find(|n| class_is(ctx, n, "PlayerGui"))
    else {
        return Ok(());
    };
    if matches!(key, "ButtonSelect" | "BackSlash") && auto {
        if selected.is_some() {
            set_gui_service_selected_object(lua, ctx, &service, Value::Nil)?;
        } else {
            gui_service_select(
                lua,
                ctx,
                &service,
                MultiValue::from_vec(vec![world::instance(lua, ctx, &root)?]),
            )?;
        }
        return Ok(());
    }
    let Some(selected) = selected else {
        return Ok(());
    };
    let direction = match key {
        "DPadLeft" | "Left" => "Left",
        "DPadRight" | "Right" => "Right",
        "DPadUp" | "Up" => "Up",
        "DPadDown" | "Down" => "Down",
        _ => return Ok(()),
    };
    let target = with_gui_selection_state(lua, ctx, |s| {
        move_focus(ctx, root, &selected, &s.groups, direction)
    });
    if let Some(target) = target {
        set_gui_service_selected_object(lua, ctx, &service, world::instance(lua, ctx, &target)?)?;
    }
    Ok(())
}
