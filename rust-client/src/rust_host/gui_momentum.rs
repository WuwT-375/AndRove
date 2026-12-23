//! Touch release momentum for local ScrollingFrames. Wheel and trackpad deltas
//! already include device momentum; they must not acquire a second glide.
use super::*;
use mlua::{Lua, MultiValue};

const MAX_GLIDES: usize = 12;
const DRAG: f64 = 7.5;
const STOP: f64 = 5.;

struct Glide {
    id: Rc<str>,
    velocity: [f64; 2],
}
#[derive(Default)]
pub(in crate::rust_host) struct State(Option<Box<Vec<Glide>>>);

impl State {
    pub(in crate::rust_host) fn remove(&mut self, id: &str) {
        if let Some(active) = self.0.as_mut() {
            active.retain(|g| &*g.id != id);
            if active.is_empty() {
                self.0 = None
            }
        }
    }
    fn add(&mut self, id: &str, velocity: [f64; 2]) {
        self.remove(id);
        if velocity == [0., 0.] {
            return;
        }
        let active = self.0.get_or_insert_with(Default::default);
        if active.len() >= MAX_GLIDES {
            active.remove(0);
        }
        active.push(Glide {
            id: id.into(),
            velocity,
        });
    }
    fn velocity(&self, id: &str) -> [f64; 2] {
        self.0
            .as_ref()
            .and_then(|active| active.iter().find(|g| &*g.id == id))
            .map_or([0., 0.], |g| g.velocity)
    }
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "ScrollingFrame",
        "GetScrollVelocity",
        |lua, ctx, id, _| {
            let [x, y] = ctx.borrow().scrolling.velocity(id);
            Ok(MultiValue::from_vec(vec![display_vector(lua, x, y)?]))
        },
    );
    world::register_method(
        ctx,
        "ScrollingFrame",
        "ResetScrollVelocity",
        |_, ctx, id, _| {
            ctx.borrow_mut().scrolling.remove(id);
            Ok(MultiValue::new())
        },
    );
}

// Resolve each axis to the closest visible scroller with space in that
// direction. A probe uses the exact same geometry as a drag but never writes.
pub(in crate::rust_host) fn release(
    ctx: &WorldRef,
    id: &str,
    mut velocity: [f64; 2],
) -> mlua::Result<()> {
    let mut current = Some(id.to_owned());
    for _ in 0..MAX_DEPTH {
        let Some(target) = current else { break };
        if class_is(ctx, &target, "ScrollingFrame") {
            let mut own = [0.; 2];
            if velocity != [0.; 2] {
                let probe = velocity.map(|v| if v.abs() >= STOP { v.signum() } else { 0. });
                let used = scroll_delta(ctx, &target, probe, false).map_err(err)?;
                for axis in 0..2 {
                    if probe[axis] * used[axis] > 1e-8 {
                        own[axis] = velocity[axis];
                        velocity[axis] = 0.;
                    }
                }
            }
            ctx.borrow_mut().scrolling.add(&target, own);
        }
        current = parent(ctx, &target);
        if current
            .as_deref()
            .is_some_and(|p| class_is(ctx, p, "ScreenGui"))
        {
            break;
        }
    }
    Ok(())
}

pub(in crate::rust_host) fn tick(lua: &Lua, ctx: &WorldRef, dt: f64) -> mlua::Result<()> {
    if !dt.is_finite() || dt <= 0. || ctx.borrow().scrolling.0.is_none() {
        return Ok(());
    }
    let Some(mut active) = ctx.borrow_mut().scrolling.0.take() else {
        return Ok(());
    };
    let mut changed: [Option<Rc<str>>; MAX_GLIDES] = Default::default();
    let mut count = 0;
    // Integrate the exponential analytically. dt is admitted simulation time,
    // so a reduced FPS setting changes frame count, not the travel distance.
    let decay = (-DRAG * dt).exp();
    active.retain_mut(|g| {
        if !is_visible(ctx, &g.id) {
            return false;
        }
        let delta = g.velocity.map(|v| {
            if v.abs() < STOP {
                return 0.;
            }
            let fraction = decay.max(STOP / v.abs());
            v * (1. - fraction) / DRAG
        });
        let Ok(used) = scroll_by(ctx, &g.id, delta) else {
            return false;
        };
        if used == [0., 0.] {
            return false;
        }
        changed[count] = Some(g.id.clone());
        count += 1;
        for i in 0..2 {
            let next = g.velocity[i] * decay;
            g.velocity[i] = if (delta[i] - used[i]).abs() > 1e-6 || next.abs() <= STOP {
                0.
            } else {
                next
            };
        }
        g.velocity != [0., 0.]
    });
    if !active.is_empty() {
        ctx.borrow_mut().scrolling.0 = Some(active);
    }
    // Publish velocity and release the world borrow before dispatching Lua
    // listeners (a listener may call ResetScrollVelocity).
    for id in changed.into_iter().flatten() {
        if ctx.borrow().nodes.is_live(&id) {
            world::emit_property_changed_direct(lua, ctx, &id, "CanvasPosition")?;
        }
    }
    if count > 0 {
        world::refresh_derived_properties(lua)?
    }
    Ok(())
}
