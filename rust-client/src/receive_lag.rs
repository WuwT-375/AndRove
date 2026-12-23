//! How far behind the server the client's handling of received data is, for the
//! session telemetry (`receive_lag_ms`, `vm_queue_lag_ms`). A script's remote
//! round trip (a game's "real ping") is the transport RTT plus these waits:
//! a received message waits for the world owner (network -> decoded update),
//! then the update waits in the VM mailbox until a drain applies it. The
//! transport RTT the app shows stays low while these grow, so they are reported
//! separately. Each value is the largest wait seen since the last report.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ORIGIN: Mutex<Option<Instant>> = Mutex::new(None);
static WORKER_MAX_MS: AtomicU64 = AtomicU64::new(0);
static VM_MAX_MS: AtomicU64 = AtomicU64::new(0);

/// The session's ping-clock origin (`PingClock::new`), so the world owner can
/// age a message from its `received_clock_word`.
pub(crate) fn set_origin(origin: Instant) {
    if let Ok(mut slot) = ORIGIN.lock() {
        *slot = Some(origin);
    }
}

/// How long ago (ms) a message read at `received_word` (milliseconds since
/// the origin) was received; None without an origin or for a word from before
/// it (tests use small made-up words).
pub(crate) fn age_ms(received_word: u32) -> Option<u64> {
    let origin = ORIGIN.lock().ok().and_then(|slot| *slot)?;
    let now = origin.elapsed().as_millis() as u32;
    let age = now.wrapping_sub(received_word);
    (age < 3_600_000).then_some(u64::from(age))
}

/// A received message reached the world owner; returns its age (`age_ms`).
pub(crate) fn note_worker_word(received_word: u32) -> Option<u64> {
    let age = age_ms(received_word)?;
    WORKER_MAX_MS.fetch_max(age, Ordering::Relaxed);
    Some(age)
}

/// An update left the VM mailbox after waiting `waited`.
pub(crate) fn note_vm_wait(waited: Duration) {
    VM_MAX_MS.fetch_max(waited.as_millis() as u64, Ordering::Relaxed);
}

/// (world owner wait, VM mailbox wait) in ms, the largest since the last call.
pub(crate) fn take() -> (u64, u64) {
    (WORKER_MAX_MS.swap(0, Ordering::Relaxed), VM_MAX_MS.swap(0, Ordering::Relaxed))
}

static PHYSICS_US: AtomicU64 = AtomicU64::new(0);
static MESSAGE_US: AtomicU64 = AtomicU64::new(0);
static HELD_US: AtomicU64 = AtomicU64::new(0);
pub(crate) fn note_worker_physics(spent: Duration) {
    PHYSICS_US.fetch_add(spent.as_micros() as u64, Ordering::Relaxed);
}
pub(crate) fn note_worker_message(spent: Duration) {
    MESSAGE_US.fetch_add(spent.as_micros() as u64, Ordering::Relaxed);
}
pub(crate) fn note_worker_held(spent: Duration) {
    HELD_US.fetch_add(spent.as_micros() as u64, Ordering::Relaxed);
}
/// The world owner's wall time since the last call, in ms: physics ticks,
/// received messages, and waits for a full VM mailbox.
pub(crate) fn take_worker() -> serde_json::Value {
    serde_json::json!({
        "physics": PHYSICS_US.swap(0, Ordering::Relaxed) / 1000,
        "messages": MESSAGE_US.swap(0, Ordering::Relaxed) / 1000,
        "held": HELD_US.swap(0, Ordering::Relaxed) / 1000,
    })
}
