//! When a physics body stops being sent, as a Roblox client's assemblies go
//! to sleep.
//!
//! Measured on a real client (Sober, observer place, 8 Dec 2026) through the
//! server's ReceiveAge, which only changes when a packet for the part
//! arrives:
//! - an owned part that never moves is sent three times after the client gets
//!   it (about 0.2 s) and then never again;
//! - a part a script writes once is sent three times (the new pose and two
//!   more) and then never again; written every frame, it is sent at every
//!   send;
//! - the character stops being sent a few sends after it stops moving, and an
//!   idle character sends nothing.
//!
//! Each send opportunity (PHYSICS_SEND_HZ) asks [`SendSleep::due`] with the
//! body's pose at that moment.

/// Sends after the last change, the change itself included.
pub(crate) const SENDS_AFTER_CHANGE: u8 = 3;
const POSITION_EPSILON: f64 = 1e-3;
const ROTATION_EPSILON: f64 = 1e-4;
const VELOCITY_EPSILON: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    pub position: [f64; 3],
    pub rotation: [f64; 9],
    pub linear: [f64; 3],
    pub angular: [f64; 3],
}

#[derive(Default, Debug)]
pub(crate) struct SendSleep {
    last: Option<Pose>,
    left: u8,
}

impl SendSleep {
    /// Whether the body goes out at this send opportunity. `woken` is a
    /// script's write since the last opportunity (it wakes the body even when
    /// it put the same pose back).
    pub fn due(&mut self, pose: Pose, woken: bool) -> bool {
        let moving = |v: &[f64; 3]| v.iter().map(|c| c * c).sum::<f64>().sqrt() > VELOCITY_EPSILON;
        let changed = woken
            || moving(&pose.linear)
            || moving(&pose.angular)
            || self.last.is_none_or(|last| {
                last.position.iter().zip(&pose.position).any(|(a, b)| (a - b).abs() > POSITION_EPSILON)
                    || last.rotation.iter().zip(&pose.rotation).any(|(a, b)| (a - b).abs() > ROTATION_EPSILON)
            });
        self.last = Some(pose);
        if changed {
            self.left = SENDS_AFTER_CHANGE;
        }
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        true
    }
}

/// Physics sends per second, for owned parts and the character: Roblox's
/// DFIntS2PhysicsSenderRate, 15 in the PC, Mac and Android client settings
/// (clientsettingscdn, 8 Dec 2026). A real client (Sober, observer place)
/// moving a part every frame, or walking, updated the server's view every
/// 4-6 server frames.
pub(crate) const PHYSICS_SEND_HZ: f64 = 15.;

/// Send opportunities at PHYSICS_SEND_HZ on a fixed grid: the first comes at
/// once, the next ones every interval after it, so 60 ticks a second send
/// every fourth tick (a deadline counted from each send would land just
/// after the fourth tick and send every fifth, 12 a second). A tick that
/// comes later than a whole interval restarts the grid instead of bunching
/// the missed sends together.
#[derive(Default, Debug)]
pub(crate) struct SendRate {
    next: Option<f64>,
}

impl SendRate {
    pub fn ready(&mut self, now: f64) -> bool {
        const INTERVAL: f64 = 1. / PHYSICS_SEND_HZ;
        // Tick clocks jitter by a fraction of a millisecond.
        const SLACK: f64 = 1e-3;
        let next = match self.next {
            Some(next) if now < next - SLACK => return false,
            Some(next) if now - next < INTERVAL => next + INTERVAL,
            _ => now + INTERVAL,
        };
        self.next = Some(next);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: f64) -> Pose {
        Pose { position: [0., y, 0.], rotation: [1., 0., 0., 0., 1., 0., 0., 0., 1.], linear: [0.; 3], angular: [0.; 3] }
    }

    #[test]
    fn sixty_ticks_a_second_send_fifteen_times_a_second() {
        let mut rate = SendRate::default();
        let sent: Vec<usize> = (0..600).filter(|i| rate.ready(*i as f64 / 60.)).collect();
        assert_eq!(sent.len(), 150);
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 4));
        // Jittered ticks still average fifteen.
        let mut rate = SendRate::default();
        let sent = (0..600).filter(|i| rate.ready(*i as f64 / 60. + if i % 3 == 0 { 0.004 } else { -0.002 })).count();
        assert!((148..=151).contains(&sent), "{sent}");
        // At a real client's 36 fps it is every 2 or 3 frames.
        let mut rate = SendRate::default();
        let sent: Vec<usize> = (0..360).filter(|i| rate.ready(*i as f64 / 36.)).collect();
        assert!(sent.windows(2).all(|w| (2..=3).contains(&(w[1] - w[0]))));
    }

    #[test]
    fn a_still_body_is_sent_three_times_then_sleeps() {
        let mut s = SendSleep::default();
        let sent: Vec<bool> = (0..8).map(|_| s.due(at(5.), false)).collect();
        assert_eq!(sent, [true, true, true, false, false, false, false, false]);
    }

    #[test]
    fn a_move_or_a_write_wakes_it_for_three_more_sends() {
        let mut s = SendSleep::default();
        for _ in 0..5 {
            s.due(at(5.), false);
        }
        assert!(s.due(at(7.), false));
        assert!(s.due(at(7.), false));
        assert!(s.due(at(7.), false));
        assert!(!s.due(at(7.), false));
        // The same pose written again still wakes it.
        assert!(s.due(at(7.), true));
        // A drift below a thousandth of a stud does not.
        for _ in 0..2 {
            s.due(at(7.), false);
        }
        assert!(!s.due(at(7.0005), false));
    }

    #[test]
    fn a_moving_body_is_sent_every_time() {
        let mut s = SendSleep::default();
        let mut pose = at(5.);
        pose.linear = [0., 0., 16.];
        assert!((0..30).all(|_| s.due(pose, false)));
    }
}
