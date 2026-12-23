//! Optional in-process review queue for CaptureService. No installed host
//! means no queue and no transfers. An embedding app must independently obtain
//! consent and enforce experience eligibility, moderation and quotas. Only the
//! app can report an actual asset id. This module never publishes anything.
use super::{
    editable,
    world::{World, WorldRef},
};
use mlua::{AnyUserData, Function, Lua, Result, Table, Value};
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

const MAX_OPEN: usize = 4;
const MAX_HISTORY: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(300);

/// A saved in-game preview. A still has no duration and one frame at time 0.
pub struct Capture {
    pub duration: Option<f64>,
    pub frames: Vec<Frame>,
}
pub struct Frame {
    pub time: f64,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Published(u64),
    NeedPermission,
    Moderated,
    Ineligible,
    QuotaReached,
    Failed,
}
impl Outcome {
    fn status(self) -> (&'static str, u64) {
        match self {
            Self::Published(id @ 1..=9_007_199_254_740_991) => ("Success", id),
            Self::Published(_) | Self::Failed => ("UploadFailed", 0),
            Self::NeedPermission => ("NeedPermission", 0),
            Self::Moderated => ("CaptureModerated", 0),
            Self::Ineligible => ("IneligibleCapture", 0),
            Self::QuotaReached => ("UploadQuotaReached", 0),
        }
    }
}

use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
};
static NEXT: AtomicU64 = AtomicU64::new(1);

/// For use on the host thread or a worker. Dropping the request without
/// completing it reports a failure; late results cannot revive an expired job.
pub struct Request {
    pub capture: Capture,
    reply: Sender<Outcome>,
}
impl Request {
    pub fn complete(self, result: Outcome) -> bool {
        self.reply.send(result).is_ok()
    }
}
struct Preview {
    duration: Option<f64>,
    frames: Vec<(f64, editable::Object)>,
}
impl Preview {
    fn retain(raw: Value) -> Result<Self> {
        match raw {
            Value::UserData(frame) => Ok(Self {
                duration: None,
                frames: vec![(0., editable::retain_frame(&frame)?)],
            }),
            Value::Table(clip) => {
                let mut frames = Vec::new();
                let raw: Table = clip.raw_get("Frames")?;
                if !(1..=121).contains(&raw.raw_len()) {
                    return Err(mlua::Error::runtime("Invalid clip"));
                }
                for i in 1..=raw.raw_len() {
                    let row: Table = raw.raw_get(i)?;
                    frames.push((
                        row.raw_get("Time")?,
                        editable::retain_frame(&row.raw_get::<AnyUserData>("Captured")?)?,
                    ));
                }
                Ok(Self {
                    duration: Some(clip.raw_get("TimeLength")?),
                    frames,
                })
            }
            _ => Err(mlua::Error::runtime("Invalid capture")),
        }
    }
    fn capture(self) -> Result<Capture> {
        let frames = self
            .frames
            .into_iter()
            .map(|(time, frame)| {
                let (width, height, rgba) = editable::copy_frame(&frame)?;
                Ok(Frame {
                    time,
                    width,
                    height,
                    rgba,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Capture {
            duration: self.duration,
            frames,
        })
    }
}

enum Stage {
    Queued(Preview),
    InReview(Receiver<Outcome>),
    Done(Outcome),
}
struct Job {
    handle: String,
    deadline: Instant,
    stage: Stage,
}
struct Queue {
    world: Weak<RefCell<World>>,
    jobs: VecDeque<Job>,
}
impl Queue {
    fn refresh(&mut self) -> bool {
        let permitted = self
            .world
            .upgrade()
            .is_some_and(|w| w.borrow().snapshot["client_api"]["localGalleryAccess"] == true);
        let now = Instant::now();
        for job in &mut self.jobs {
            if matches!(job.stage, Stage::Done(_)) {
                continue;
            }
            let result = if !permitted {
                Outcome::NeedPermission
            } else if now >= job.deadline {
                Outcome::Failed
            } else if let Stage::InReview(reply) = &job.stage {
                match reply.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => Outcome::Failed,
                }
            } else {
                continue;
            };
            job.stage = Stage::Done(result);
        }
        permitted
    }
}
/// Opt in on a particular world. Replacing or disabling the host cancels
/// all outstanding reviews. A separate gallery grant is still required.
pub fn enable(lua: &Lua, world: &WorldRef) {
    lua.set_app_data(Queue {
        world: Rc::downgrade(world),
        jobs: VecDeque::new(),
    });
}
pub fn disable(lua: &Lua) {
    lua.remove_app_data::<Queue>();
}

/// Call from the embedding app's update loop. Only copies preview pixels
/// when a host accepts a request, and releases the retained frames on take.
pub fn take(lua: &Lua) -> Result<Option<Request>> {
    let Some(mut queue) = lua.app_data_mut::<Queue>() else {
        return Ok(None);
    };
    if !queue.refresh() {
        return Ok(None);
    }
    let Some(job) = queue
        .jobs
        .iter_mut()
        .find(|j| matches!(j.stage, Stage::Queued(_)))
    else {
        return Ok(None);
    };
    let Stage::Queued(data) = std::mem::replace(&mut job.stage, Stage::Done(Outcome::Failed))
    else {
        unreachable!()
    };
    let capture = data.capture()?;
    let (reply, result) = mpsc::channel();
    job.stage = Stage::InReview(result);
    Ok(Some(Request { capture, reply }))
}
pub(super) fn binding(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = Rc::downgrade(ctx);
    lua.create_function(move |lua, raw: Value| {
        let poll = matches!(raw, Value::String(_));
        let unavailable = if poll {
            "UploadFailed"
        } else {
            "IneligibleCapture"
        };
        let Some(mut queue) = lua.app_data_mut::<Queue>() else {
            return Ok((unavailable, None, 0));
        };
        if !queue.world.ptr_eq(&weak) {
            return Ok((unavailable, None, 0));
        }
        if !queue.refresh() {
            return Ok(("NeedPermission", None, 0));
        }
        if let Value::String(key) = raw {
            let (status, id) = match queue
                .jobs
                .iter()
                .find(|j| j.handle.as_bytes() == &*key.as_bytes())
                .map(|j| &j.stage)
            {
                Some(Stage::Done(result)) => result.status(),
                Some(_) => ("UploadPending", 0),
                None => ("UploadFailed", 0),
            };
            return Ok((status, None, id));
        }
        if queue
            .jobs
            .iter()
            .filter(|j| !matches!(j.stage, Stage::Done(_)))
            .count()
            >= MAX_OPEN
        {
            return Ok(("UploadQuotaReached", None, 0));
        }
        if queue.jobs.len() >= MAX_HISTORY {
            if let Some(idx) = queue
                .jobs
                .iter()
                .position(|j| matches!(j.stage, Stage::Done(_)))
            {
                queue.jobs.remove(idx);
            }
        }
        let preview = Preview::retain(raw)?;
        let handle = format!("preview:{}", NEXT.fetch_add(1, Ordering::Relaxed));
        queue.jobs.push_back(Job {
            handle: handle.clone(),
            deadline: Instant::now() + TIMEOUT,
            stage: Stage::Queued(preview),
        });
        Ok(("Success", Some(handle), 0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_deadline_expires_even_if_the_host_keeps_its_request() -> Result<()> {
        let (lua, w) = crate::rust_host::editable_tests::setup()?;
        w.borrow_mut().snapshot["client_api"] = serde_json::json!({"localGalleryAccess":true});
        enable(&lua, &w);
        let (sender, receiver) = mpsc::channel();
        let mut queue = lua.app_data_mut::<Queue>().unwrap();
        queue.jobs.push_back(Job {
            handle: "a".into(),
            deadline: Instant::now(),
            stage: Stage::InReview(receiver),
        });
        assert!(queue.refresh());
        assert!(matches!(queue.jobs[0].stage, Stage::Done(Outcome::Failed)));
        assert!(sender.send(Outcome::Published(1)).is_err());
        Ok(())
    }
}
