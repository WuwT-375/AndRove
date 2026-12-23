//! Roblox Immediate signal delivery, chosen by the replicated
//! `Workspace.SignalBehavior`.
//!
//! A real 0.751 client (RE: `sub_104246AFC`, checked live in Pizza Place and
//! Jailbreak) treats `Default` and `Immediate` as Immediate: a handler runs,
//! in its own thread, before the line after the `part.Name = ...`,
//! `event:Fire()` or `x.Parent = folder` that fired it, and a thread in
//! `:Wait()` resumes there too. `Deferred` keeps every delivery for the next
//! resumption point (what Rove always did). `AncestryDeferred` is kept fully
//! deferred: which signals the client still runs at once in that mode is not
//! known yet.
//!
//! Fire sites keep queueing (`signals::fire` never runs Lua: many of them
//! hold `RefCell` borrows of playback, physics or world state, and a handler
//! that runs inside them re-borrows that state and panics). A delivery that
//! should be immediate is also noted here, and the queue is run at the safe
//! point after the Lua API call that caused it returns: in the binding, after
//! every Rust borrow of that call is gone and right before control goes back
//! to the calling Lua thread. Only the outermost API call on the stack runs
//! the queue; a call made by Lua that Rust code called from inside another API
//! call leaves its deliveries to that outer call, so a Rust frame that is still
//! running never has a handler run under it. Each handler that runs from the
//! queue starts a fresh outermost level, so what it fires runs inside it, before
//! the next handler of the outer fire (Roblox's nested order).
//!
//! Engine-originated fires (replication, physics, input, frame phases) happen
//! outside any API call and stay where they were: queued, and run by the
//! scheduler step that follows that engine step. Fires in a desynchronized
//! (parallel) context, ConnectParallel handlers, and a RemoteEvent's held
//! events reaching its first connection stay deferred.
use mlua::{Lua, Thread};
use serde_json::Value as Json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::world::WorldRef;

/// `Enum.SignalBehavior` as the client reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignalBehavior {
    Default,
    Immediate,
    Deferred,
    AncestryDeferred,
}

impl SignalBehavior {
    fn from_json(value: &Json) -> Option<Self> {
        let number = |value: i64| match value {
            0 => Some(Self::Default),
            1 => Some(Self::Immediate),
            2 => Some(Self::Deferred),
            3 => Some(Self::AncestryDeferred),
            _ => None,
        };
        let name = |text: &str| match text {
            "Default" => Some(Self::Default),
            "Immediate" => Some(Self::Immediate),
            "Deferred" => Some(Self::Deferred),
            "AncestryDeferred" => Some(Self::AncestryDeferred),
            _ => None,
        };
        match value {
            Json::Number(n) => number(n.as_i64()?),
            Json::String(text) => name(text.strip_prefix("Enum.SignalBehavior.").unwrap_or(text)),
            Json::Object(map) => {
                let inner = map.get("$enum")?;
                if let Some(value) = inner.get("value").and_then(Json::as_i64) {
                    return number(value);
                }
                inner.get("name").and_then(Json::as_str).and_then(name)
            }
            _ => None,
        }
    }

    fn immediate(self) -> bool {
        matches!(self, Self::Default | Self::Immediate)
    }
}

#[derive(Default)]
pub(crate) struct State {
    /// API calls on the stack since the last outermost level.
    depth: Cell<u32>,
    /// Threads to run at the safe point, oldest first.
    pending: RefCell<Vec<Thread>>,
    /// While set, fires stay deferred (a RemoteEvent's held events).
    deferred_only: Cell<u32>,
    /// Handlers started from the queue that have not yet yielded or ended.
    nesting: Cell<u32>,
    /// When the outermost drain on the stack began, and how many handlers it
    /// (with every drain nested in it) has started.
    burst_started: Cell<Option<std::time::Instant>>,
    burst_runs: Cell<u32>,
}

pub(crate) type StateRef = Rc<State>;

pub(crate) fn install(lua: &Lua) {
    if lua.app_data_ref::<StateRef>().is_none() {
        lua.set_app_data::<StateRef>(Rc::new(State::default()));
    }
}

fn state(lua: &Lua) -> Option<StateRef> {
    lua.app_data_ref::<StateRef>().map(|state| state.clone())
}

/// The replicated `Workspace.SignalBehavior` of `ctx`. A workspace that holds
/// no value (a test world, a place file without it) reads as Deferred, what
/// Rove did before; a real server always sends it.
pub(crate) fn signal_behavior(ctx: &WorldRef) -> SignalBehavior {
    let Ok(world) = ctx.try_borrow() else {
        return SignalBehavior::Deferred;
    };
    let Some(workspace) = world.services.get("Workspace") else {
        return SignalBehavior::Deferred;
    };
    super::world::get_property_from_world(&world, workspace, "SignalBehavior")
        .ok()
        .and_then(|value| SignalBehavior::from_json(&value))
        .unwrap_or(SignalBehavior::Deferred)
}

/// Whether a delivery of `ctx`'s event `key` fired now should run at the
/// coming safe point. False outside an API call (engine fires stay queued for
/// the scheduler step) and in a desynchronized context.
pub(crate) fn wants_immediate(lua: &Lua, ctx: &WorldRef, _key: &str) -> bool {
    let Some(state) = state(lua) else { return false };
    if state.depth.get() == 0 || state.deferred_only.get() != 0 {
        return false;
    }
    if super::scheduler::is_parallel(lua) {
        return false;
    }
    signal_behavior(ctx).immediate()
}

/// Note a queued handler or resumed waiter to run at the coming safe point.
pub(crate) fn push(lua: &Lua, thread: Thread) {
    if let Some(state) = state(lua) {
        state.pending.borrow_mut().push(thread);
    }
}

/// Run `f` with every fire it makes left deferred.
pub(crate) fn deferred_scope<R>(lua: &Lua, f: impl FnOnce() -> R) -> R {
    let Some(state) = state(lua) else { return f() };
    state.deferred_only.set(state.deferred_only.get() + 1);
    struct Restore(StateRef);
    impl Drop for Restore {
        fn drop(&mut self) {
            self.0.deferred_only.set(self.0.deferred_only.get().saturating_sub(1));
        }
    }
    let _restore = Restore(state);
    f()
}

/// A Lua API call: run `f`, then (as the outermost call) start the handlers
/// it fired, each up to its first yield, before returning to Lua. Call it
/// only from a binding that Lua calls directly, with `f` holding every borrow
/// the call makes, so none is alive when handlers run.
pub(crate) fn api_call<R>(lua: &Lua, f: impl FnOnce() -> mlua::Result<R>) -> mlua::Result<R> {
    let Some(state) = state(lua) else { return f() };
    let outer = state.depth.get();
    let mark = state.pending.borrow().len();
    state.depth.set(outer + 1);
    struct Restore(StateRef, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            self.0.depth.set(self.1);
        }
    }
    let restore = Restore(state.clone(), outer);
    let result = f();
    drop(restore);
    if outer == 0 {
        drain_from(lua, &state, mark);
    }
    result
}

/// Handlers nested inside handlers (each one level of native stack: about
/// 26 KB in a debug build). Past this, or when the thread's native stack runs
/// low, the remaining deliveries keep their place in the ready queue and run
/// at the next resumption instead of overflowing the stack. The re-entrancy
/// limit (80, `scheduler::MAX_REENTRY_DEPTH`) still applies to them.
const MAX_NESTED: u32 = 64;
/// Where the thread's stack bounds are unknown (Windows), nest less.
const MAX_NESTED_UNKNOWN_STACK: u32 = 16;
/// Native stack kept free below a nested handler.
const STACK_RESERVE: usize = 640 * 1024;

/// One synchronous burst of Immediate deliveries (an outermost drain and all
/// the drains nested in it) runs at most this long, or this many handlers.
/// Past either, what is left keeps its place in the ready queue and runs from
/// the next resumption on, as in a Deferred place. Without it a fan-out (two
/// handlers that each re-fire their event) is a 2^64 tree walked inside one
/// Lua call: no script timeout reaches the thread that fired it, and the
/// deferred leaves pile up until mlua runs out of reference slots and panics
/// ("out of auxiliary stack space").
const BURST_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
const BURST_RUNS: u32 = 100_000;

fn drain_from(lua: &Lua, state: &State, mark: usize) {
    // The common case (nothing fired, or a Deferred place): one borrow.
    if state.pending.borrow().len() <= mark {
        return;
    }
    let outermost = state.nesting.get() == 0;
    if outermost {
        state.burst_started.set(Some(std::time::Instant::now()));
        state.burst_runs.set(0);
    }
    struct EndBurst<'a>(&'a State, bool);
    impl Drop for EndBurst<'_> {
        fn drop(&mut self) {
            if self.1 {
                self.0.burst_started.set(None);
            }
        }
    }
    let _end = EndBurst(state, outermost);
    loop {
        let next = {
            let mut pending = state.pending.borrow_mut();
            (pending.len() > mark).then(|| pending.remove(mark))
        };
        let Some(thread) = next else { break };
        if !room_to_nest(state.nesting.get()) || burst_spent(state) {
            // Leave these to the scheduler: they are queued already.
            state.pending.borrow_mut().truncate(mark);
            break;
        }
        state.nesting.set(state.nesting.get() + 1);
        state.burst_runs.set(state.burst_runs.get().saturating_add(1));
        // Already run by a scheduler step (or cancelled, or disconnected:
        // the scheduler checks its gate): nothing to do.
        super::scheduler::run_now(lua, &thread);
        state.nesting.set(state.nesting.get().saturating_sub(1));
    }
}

fn burst_spent(state: &State) -> bool {
    state.burst_runs.get() >= BURST_RUNS
        || state.burst_started.get().is_some_and(|started| started.elapsed() >= BURST_LIMIT)
}

fn room_to_nest(nesting: u32) -> bool {
    match stack_remaining() {
        Some(remaining) => nesting < MAX_NESTED && remaining > STACK_RESERVE,
        None => nesting < MAX_NESTED_UNKNOWN_STACK,
    }
}

/// Bytes of native stack left below the current frame on this thread.
fn stack_remaining() -> Option<usize> {
    let marker = 0u8;
    let here = std::hint::black_box(&marker) as *const u8 as usize;
    let low = stack_low()?;
    here.checked_sub(low)
}

thread_local! {
    static STACK_LOW: Cell<Option<Option<usize>>> = const { Cell::new(None) };
}

/// The lowest address of this thread's stack, once per thread.
fn stack_low() -> Option<usize> {
    STACK_LOW.with(|cached| {
        if let Some(low) = cached.get() {
            return low;
        }
        let low = query_stack_low();
        cached.set(Some(low));
        low
    })
}

#[cfg(target_os = "linux")]
fn query_stack_low() -> Option<usize> {
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return None;
        }
        let mut address: *mut libc::c_void = std::ptr::null_mut();
        let mut size: libc::size_t = 0;
        let result = libc::pthread_attr_getstack(&attr, &mut address, &mut size);
        libc::pthread_attr_destroy(&mut attr);
        if result != 0 || address.is_null() || size == 0 {
            return None;
        }
        // The guard page(s) sit at the bottom of this range.
        Some(address as usize + 64 * 1024)
    }
}

#[cfg(target_os = "macos")]
fn query_stack_low() -> Option<usize> {
    unsafe {
        let thread = libc::pthread_self();
        let top = libc::pthread_get_stackaddr_np(thread) as usize;
        let size = libc::pthread_get_stacksize_np(thread);
        if top == 0 || size == 0 {
            return None;
        }
        Some(top.saturating_sub(size) + 64 * 1024)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn query_stack_low() -> Option<usize> {
    None
}

#[cfg(test)]
pub(crate) fn pending_len(lua: &Lua) -> usize {
    state(lua).map_or(0, |state| state.pending.borrow().len())
}

