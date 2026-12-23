//! Temporary stream interests shared by the local player and the receive owner.
//! The VM owns tickets. Neither the queue nor an abandoned call keeps Lua alive.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, Weak,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Prefetch {
    active: AtomicBool,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    queued: Vec<Entry>,
    closed: bool,
    next_send: Option<Instant>,
    next_check: Option<Instant>,
}
struct Entry {
    ticket: Weak<Ticket>,
    position: [f32; 3],
    radius: f64,
    enabled_at_request: bool,
    // A new caller with a later deadline can outlive a previous
    // request. Keep its actual wire expiry, not just a sent bit.
    sent: Coverage,
}
#[derive(Clone, Copy)]
enum Coverage {
    Pending,
    Through(Instant),
    Indefinite,
}
impl Coverage {
    fn pending(self, now: Instant) -> bool {
        match self {
            Self::Pending => true,
            Self::Through(end) => now >= end,
            Self::Indefinite => false,
        }
    }
}
pub(crate) struct Ticket {
    done: AtomicBool,
    deadline: Option<Instant>,
}
impl Ticket {
    pub(crate) fn done(&self, now: Instant) -> bool {
        self.done.load(Ordering::Acquire) || self.deadline.is_some_and(|d| now >= d)
    }
}

impl Prefetch {
    pub(crate) fn request(
        &self,
        position: [f32; 3],
        radius: f64,
        timeout: f64,
        enabled_at_request: bool,
        now: Instant,
    ) -> Option<Arc<Ticket>> {
        if !position.iter().all(|v| v.is_finite())
            || !timeout.is_finite()
            || timeout < 0.
            || !radius.is_finite()
        {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        if state.closed {
            return None;
        }
        state
            .queued
            .retain(|e| e.ticket.upgrade().is_some_and(|t| !t.done(now)));
        if state.queued.len() >= 32 {
            return None;
        }
        let deadline = if timeout > 0. {
            Some(now.checked_add(Duration::try_from_secs_f64(timeout).ok()?)?)
        } else {
            None
        };
        let ticket = Arc::new(Ticket {
            done: AtomicBool::new(false),
            deadline,
        });
        let sent = state
            .queued
            .iter()
            .find(|e| e.position == position && e.radius == radius)
            .map_or(Coverage::Pending, |e| e.sent);
        state.queued.push(Entry {
            position,
            radius,
            enabled_at_request,
            ticket: Arc::downgrade(&ticket),
            sent,
        });
        state.next_check = None;
        self.active.store(true, Ordering::Release);
        Some(ticket)
    }
    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn cancel_all(&self) {
        self.drain(false);
    }

    /// The VM can still run queued receipts after the receive owner stops.
    /// Do not let those callbacks enqueue work nobody can service.
    pub(crate) fn close(&self) {
        self.drain(true);
    }

    fn drain(&self, close: bool) {
        let Ok(mut state) = self.state.lock() else { return };
        state.closed |= close;
        for entry in state.queued.drain(..) {
            if let Some(ticket) = entry.ticket.upgrade() {
                ticket.done.store(true, Ordering::Release);
            }
        }
        state.next_check = None;
        self.active.store(false, Ordering::Release);
    }

    /// Apply a settings replacement without extending any caller's deadline
    /// or bypassing the receive owner's existing send interval.
    pub(crate) fn refresh_settings(&self, enabled: Option<bool>, radius: f64) {
        if enabled == Some(false) {
            return self.cancel_all();
        }
        let Ok(mut state) = self.state.lock() else { return };
        state.queued.retain_mut(|entry| {
            if entry.ticket.strong_count() == 0 { return false; }
            entry.enabled_at_request = enabled == Some(true);
            if entry.radius != radius {
                entry.radius = radius;
                entry.sent = Coverage::Pending;
            }
            true
        });
        state.next_check = None;
        self.active.store(!state.queued.is_empty(), Ordering::Release);
    }

    /// Only the existing region history decides arrival. No new region map
    /// and no per-frame work in games that never request temporary coverage.
    pub(crate) fn service(
        &self,
        now: Instant,
        has_regions: bool,
        low: bool,
        contains: impl Fn([f64; 3]) -> bool,
    ) -> Option<Vec<u8>> {
        if !self.active() {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        if !low && state.next_check.is_some_and(|n| n > now) {
            return None;
        }
        state.next_check = Some(now + Duration::from_millis(50));
        state.queued.retain(|e| {
            let Some(ticket) = e.ticket.upgrade() else {
                return false;
            };
            // The workspace can arrive before its first stream region. An
            // explicit true flag is sufficient in that short startup window.
            if low
                || !(has_regions || e.enabled_at_request)
                || ticket.done(now)
                || contains(e.position.map(f64::from))
            {
                ticket.done.store(true, Ordering::Release);
                return false;
            }
            true
        });
        if state.queued.is_empty() {
            self.active.store(false, Ordering::Release);
            return None;
        }
        if state.next_send.is_some_and(|n| n > now) {
            return None;
        }
        let entry = state.queued.iter().find(|e| e.sent.pending(now))?;
        let (position, radius) = (entry.position, entry.radius);
        // Choose the longest live request, independent of arrival order.
        let deadline = state
            .queued
            .iter()
            .filter(|e| e.position == position && e.radius == radius)
            .filter_map(|e| e.ticket.upgrade())
            .try_fold(now, |end, t| t.deadline.map(|d| end.max(d)));
        let timeout = deadline.map_or(0., |deadline| {
            deadline
                .saturating_duration_since(now)
                .as_secs_f32()
                .ceil()
                .clamp(1., 86400.)
        });
        let packet =
            rove_client_core::replication_out::stream_prefetch_request(position, radius, timeout)
                .ok()?;
        for e in &mut state.queued {
            if e.position == position && e.radius == radius {
                e.sent = if timeout == 0. {
                    Coverage::Indefinite
                } else {
                    Coverage::Through(now + Duration::from_secs_f32(timeout))
                };
            }
        }
        state.next_send = Some(now + Duration::from_millis(200));
        Some(packet)
    }
}
