//! User interaction is local to a display, not an Instance attribute. Keep
//! only the primary contact and hovered id. Clones and Actor forks start idle.
use super::*;
use crate::rust_host::signals;
use mlua::{Lua, MultiValue, Value};

#[derive(Default)]
pub(in crate::rust_host) struct Pointer(Option<Box<Contact>>);
#[derive(Default)]
struct Contact {
    hover: Option<String>,
    press: Option<String>,
}
impl Pointer {
    pub(in crate::rust_host) fn forget(&mut self, id: &str) {
        if let Some(c) = self.0.as_mut() {
            if c.hover.as_deref() == Some(id) {
                c.hover = None;
            }
            if c.press.as_deref() == Some(id) {
                c.press = None;
            }
            if c.hover.is_none() && c.press.is_none() {
                self.0 = None;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
#[repr(i64)]
pub(in crate::rust_host) enum State {
    Idle = 0,
    Hover = 1,
    Press = 2,
    NonInteractable = 3,
}
impl State {
    pub(in crate::rust_host) fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Hover => "Hover",
            Self::Press => "Press",
            Self::NonInteractable => "NonInteractable",
        }
    }
}

pub(in crate::rust_host) fn state(w: &world::World, id: &str) -> State {
    if !read_prop_parsed(w, id, "Interactable", Json::as_bool).unwrap_or(true) {
        return State::NonInteractable;
    }
    if let Some(c) = w.pointer.0.as_ref() {
        if c.press.as_deref() == Some(id) {
            return State::Press;
        }
        if c.hover.as_deref() == Some(id) {
            return State::Hover;
        }
    }
    State::Idle
}

fn changed(lua: &Lua, ctx: &WorldRef, id: &str, previous: State) -> mlua::Result<()> {
    if ctx.borrow().nodes.is_live(id) && state(&ctx.borrow(), id) != previous {
        ctx.borrow_mut().styling.touch();
        world::emit_property_changed(lua, ctx, id, "GuiState")?;
    }
    Ok(())
}

pub(in crate::rust_host) fn press(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    down: bool,
) -> mlua::Result<()> {
    let previous = state(&ctx.borrow(), id);
    {
        let mut w = ctx.borrow_mut();
        if down {
            w.pointer.0.get_or_insert_with(Default::default).press = Some(id.into());
        } else if let Some(contact) = w.pointer.0.as_mut() {
            if contact.press.as_deref() == Some(id) {
                contact.press = None;
            }
        }
    }
    changed(lua, ctx, id, previous)
}

// Entering another element implies leaving the old one. A delayed leave
// must never clear the new hover. A press wins over hover until release.
pub(in crate::rust_host) fn hover(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    enter: bool,
    x: f64,
    y: f64,
) -> mlua::Result<()> {
    let old = ctx
        .borrow()
        .pointer
        .0
        .as_ref()
        .and_then(|c| c.hover.clone());
    if enter == (old.as_deref() == Some(id)) {
        return Ok(());
    }
    if enter && (!world::is_a(ctx, id, "GuiObject") || !is_visible(ctx, id)) {
        return Err(err("GUI hover target is unavailable"));
    }
    if let Some(old) = old {
        let previous = state(&ctx.borrow(), &old);
        if let Some(c) = ctx.borrow_mut().pointer.0.as_mut() {
            c.hover = None
        }
        changed(lua, ctx, &old, previous)?;
        if ctx.borrow().nodes.is_live(&old) {
            signals::fire(
                lua,
                ctx,
                &old,
                "MouseLeave",
                MultiValue::from_vec(vec![Value::Number(x), Value::Number(y)]),
            )?;
        }
    }
    if enter && is_visible(ctx, id) {
        let previous = state(&ctx.borrow(), id);
        ctx.borrow_mut()
            .pointer
            .0
            .get_or_insert_with(Default::default)
            .hover = Some(id.into());
        changed(lua, ctx, id, previous)?;
        signals::fire(
            lua,
            ctx,
            id,
            "MouseEnter",
            MultiValue::from_vec(vec![Value::Number(x), Value::Number(y)]),
        )?;
    }
    Ok(())
}
