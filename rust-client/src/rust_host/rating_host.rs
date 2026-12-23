//! Optional, single-flight experience rating prompt. Only the embedding
//! application can confirm an outcome; no vote is submitted by this API.
use mlua::{Function, Lua, Result};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Dismissed,
    NotAllowed,
    Failed,
}

struct Pending {
    deadline: Instant,
    outcome: Option<Outcome>,
}
type Handle = Weak<Mutex<Pending>>;

pub struct Request(Handle);

impl Request {
    /// Report the host's actual result. Abandoned or expired prompts fail.
    pub fn complete(self, result: Outcome) -> bool {
        self.resolve(result)
    }

    fn resolve(&self, result: Outcome) -> bool {
        let Some(handle) = self.0.upgrade() else {
            return false;
        };
        let Ok(mut pending) = handle.lock() else {
            return false;
        };
        if pending.outcome.is_some() || Instant::now() >= pending.deadline {
            return false;
        }
        pending.outcome = Some(result);
        true
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.resolve(Outcome::Failed);
    }
}

#[derive(Default)]
struct Host {
    active: Handle,
    queued: Option<Request>,
}

impl Drop for Host {
    fn drop(&mut self) {
        drop(Request(self.active.clone()));
    }
}

pub(crate) fn configure(lua: &Lua, enabled: bool) {
    lua.remove_app_data::<Host>();
    if enabled {
        lua.set_app_data(Host::default());
    }
}

pub(crate) fn take(lua: &Lua) -> Option<Request> {
    let request = lua.app_data_mut::<Host>()?.queued.take()?;
    let handle = request.0.upgrade()?;
    let open = handle
        .lock()
        .is_ok_and(|p| p.outcome.is_none() && Instant::now() < p.deadline);
    open.then_some(request)
}

pub(super) fn binding(lua: &Lua) -> Result<Function> {
    lua.create_function(|lua, ()| {
        let Some(mut host) = lua.app_data_mut::<Host>() else {
            return Ok(None);
        };
        if let Some(active) = host.active.upgrade() {
            if active
                .lock()
                .is_ok_and(|p| p.outcome.is_none() && Instant::now() < p.deadline)
            {
                return Ok(None);
            }
        }
        let handle = Arc::new(Mutex::new(Pending {
            deadline: Instant::now() + Duration::from_secs(120),
            outcome: None,
        }));
        host.active = Arc::downgrade(&handle);
        host.queued = Some(Request(host.active.clone()));
        drop(host);
        lua.create_function(move |_, ()| {
            let Ok(p) = handle.lock() else {
                return Ok(Some("Failed"));
            };
            Ok(match p.outcome {
                Some(Outcome::Completed) => Some("Completed"),
                Some(Outcome::Dismissed) => Some("Dismissed"),
                Some(Outcome::NotAllowed) => Some("NotAllowed"),
                Some(Outcome::Failed) => Some("Failed"),
                None if Instant::now() >= p.deadline => Some("Failed"),
                None => None,
            })
        })
        .map(Some)
    })
}
