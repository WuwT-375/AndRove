//! `EXPORTER-RBX-session-crypto`: the second AEAD layer the real 0.751 client
//! applies to channel payloads, above QUIC's own packet protection.
//!
//! Recipe (reverse-engineered from the 0.751 Mac client; see
//! `/home/rove/artifacts/rbx-rtcio-raw-spec.md`):
//!
//! * Two 32-byte keys are exported from the completed TLS 1.3 session via
//!   `SSL_export_keying_material` with the labels [`LABEL_C2S`] / [`LABEL_S2C`]
//!   and an empty context (CONFIRMED from `sub_102CE5C50`).
//! * The AEAD is **ChaCha20-Poly1305**, the 32-byte secret used whole as the
//!   key, one context per direction (HIGH confidence: 32 B is ChaCha's native
//!   key size, no room for an IV split, and the Stage-4 loopback PoC round-trips
//!   with these exact keys). The directions are cryptographically independent
//!   (different labels) — a key/nonce space is never shared across directions.
//! * The nonce is built from a per-direction monotonic message counter
//!   (MEDIUM-LOW confidence — the exact 96-bit construction and the AAD still
//!   need a one-capture dynamic confirmation, §1.4 of the spec). The most-likely
//!   scheme, implemented here as the default, is little-endian `u64(counter)` in
//!   bytes `[0:8]` with `[8:12] = 0` and an empty AAD. It is kept swappable via
//!   [`NonceScheme`] so a capture can flip it without touching the plumbing.
//!
//! NOTE (datagram path): a pure local counter stays in lock-step only while
//! messages are delivered in order (reliable channels). Unreliable datagrams can
//! reorder or drop, so once a capture confirms the scheme the datagram nonce may
//! need to derive from the on-wire sequence number instead of a local counter.
//! That refinement is deferred until the capture (it also needs `quic_mux` to
//! surface the sequence to the transform), and does not block landing this layer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::channels::ChannelError;
use crate::quic_mux::ChannelTransform;

/// Length of each exported session-crypto secret, in bytes.
pub const SESSION_KEY_LEN: usize = 32;
/// Exporter label for the client→server key (31 bytes, empty context).
pub const LABEL_C2S: &[u8] = b"EXPORTER-RBX-session-crypto-c2s";
/// Exporter label for the server→client key (31 bytes, empty context).
pub const LABEL_S2C: &[u8] = b"EXPORTER-RBX-session-crypto-s2c";

/// How the 96-bit ChaCha20-Poly1305 nonce is built from the per-direction
/// message counter. The exact scheme awaits a one-capture dynamic confirmation
/// (§1.4 of the spec); [`NonceScheme::CounterLe64`] is the most-likely default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonceScheme {
    /// `nonce = LE u64(counter)` in bytes `[0:8]`, bytes `[8:12] = 0`.
    CounterLe64,
    /// `nonce = BE u64(counter)` in bytes `[4:12]`, bytes `[0:4] = 0`.
    CounterBe64,
}

impl NonceScheme {
    fn nonce(self, counter: u64) -> [u8; 12] {
        let mut n = [0u8; 12];
        match self {
            NonceScheme::CounterLe64 => n[..8].copy_from_slice(&counter.to_le_bytes()),
            NonceScheme::CounterBe64 => n[4..].copy_from_slice(&counter.to_be_bytes()),
        }
        n
    }
}

/// One direction's AEAD state: a ChaCha20-Poly1305 context plus the monotonic
/// message counter that feeds the nonce. `Fn`-callable (counter is atomic) so it
/// can back the `quic_mux` [`ChannelTransform`] seal/open closures.
struct DirectionKey {
    aead: ChaCha20Poly1305,
    counter: AtomicU64,
    scheme: NonceScheme,
}

impl DirectionKey {
    fn new(key: &[u8; SESSION_KEY_LEN], scheme: NonceScheme) -> Self {
        Self {
            aead: ChaCha20Poly1305::new(Key::from_slice(key)),
            counter: AtomicU64::new(0),
            scheme,
        }
    }

    /// Seal one payload, consuming the next counter value. Returns
    /// `ciphertext || 16-byte Poly1305 tag`.
    fn seal(&self, plaintext: &[u8]) -> Vec<u8> {
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let nonce = self.scheme.nonce(counter);
        self.aead
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plaintext, aad: b"" })
            // ChaCha20-Poly1305 seal is infallible for in-bounds message lengths.
            .expect("session-crypto seal")
    }

    /// Open one payload, consuming the next counter value. Rejects a forged or
    /// out-of-order payload (tag mismatch).
    fn open(&self, ciphertext: &[u8]) -> Result<Vec<u8>, ChannelError> {
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let nonce = self.scheme.nonce(counter);
        self.aead
            .decrypt(Nonce::from_slice(&nonce), Payload { msg: ciphertext, aad: b"" })
            .map_err(|_| ChannelError("session-crypto open failed"))
    }
}

/// Build the [`ChannelTransform`] that encrypts client→server payloads with the
/// `c2s` key and decrypts server→client payloads with the `s2c` key, each with
/// its own per-direction counter.
pub fn channel_transform(
    c2s: &[u8; SESSION_KEY_LEN],
    s2c: &[u8; SESSION_KEY_LEN],
    scheme: NonceScheme,
) -> ChannelTransform {
    let send = Arc::new(DirectionKey::new(c2s, scheme));
    let recv = Arc::new(DirectionKey::new(s2c, scheme));
    let seal = {
        let send = send.clone();
        Arc::new(move |payload: &[u8]| send.seal(payload)) as _
    };
    let open = {
        let recv = recv.clone();
        Arc::new(move |payload: &[u8]| recv.open(payload)) as _
    };
    ChannelTransform::new(seal, open)
}

/// Build the transform with the default ([`NonceScheme::CounterLe64`]) scheme.
pub fn channel_transform_default(
    c2s: &[u8; SESSION_KEY_LEN],
    s2c: &[u8; SESSION_KEY_LEN],
) -> ChannelTransform {
    channel_transform(c2s, s2c, NonceScheme::CounterLe64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG_LEN: usize = 16;

    #[test]
    fn roundtrip_counter_le64() {
        let key = [0x5au8; SESSION_KEY_LEN];
        let tx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        let rx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        for i in 0..5u8 {
            let msg = vec![i; 8 + i as usize];
            let ct = tx.seal(&msg);
            assert_ne!(ct[..msg.len()], msg[..], "ciphertext equals plaintext");
            assert_eq!(ct.len(), msg.len() + TAG_LEN, "missing poly1305 tag");
            let pt = rx.open(&ct).unwrap();
            assert_eq!(pt, msg, "counter {i} did not round-trip");
        }
    }

    #[test]
    fn roundtrip_counter_be64() {
        let key = [0x11u8; SESSION_KEY_LEN];
        let tx = DirectionKey::new(&key, NonceScheme::CounterBe64);
        let rx = DirectionKey::new(&key, NonceScheme::CounterBe64);
        let msg = b"replication frame".to_vec();
        let ct = tx.seal(&msg);
        assert_eq!(rx.open(&ct).unwrap(), msg);
    }

    #[test]
    fn open_rejects_tamper() {
        let key = [3u8; SESSION_KEY_LEN];
        let tx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        let rx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        let mut ct = tx.seal(b"authentic");
        ct[0] ^= 0x01;
        assert!(rx.open(&ct).is_err(), "tampered ciphertext must not open");
    }

    #[test]
    fn open_rejects_out_of_order() {
        // The receiver's counter advances, so skipping a message desyncs the
        // nonce and the tag check fails — exactly the ordered-channel guarantee.
        let key = [9u8; SESSION_KEY_LEN];
        let tx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        let rx = DirectionKey::new(&key, NonceScheme::CounterLe64);
        let first = tx.seal(b"one");
        let second = tx.seal(b"two");
        // Deliver the second first: rx is at counter 0, but `second` was sealed
        // at counter 1, so it must not authenticate.
        assert!(rx.open(&second).is_err());
        // And the first (sealed at 0) now fails too — rx has moved to counter 1.
        assert!(rx.open(&first).is_err());
    }

    #[test]
    fn directions_are_independent() {
        let c2s = [1u8; SESSION_KEY_LEN];
        let s2c = [2u8; SESSION_KEY_LEN];
        // Sealed with c2s; a receiver keyed on s2c (the wrong direction) must
        // reject it.
        let tx = DirectionKey::new(&c2s, NonceScheme::CounterLe64);
        let wrong = DirectionKey::new(&s2c, NonceScheme::CounterLe64);
        let ct = tx.seal(b"c2s only");
        assert!(wrong.open(&ct).is_err());
    }

    #[test]
    fn nonce_layout() {
        assert_eq!(
            NonceScheme::CounterLe64.nonce(1),
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            NonceScheme::CounterBe64.nonce(1),
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
        );
    }
}
