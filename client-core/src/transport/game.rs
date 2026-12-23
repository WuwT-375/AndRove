//! One API over both post-handshake transport bindings.
//!
//! A live game session speaks the same channel protocol whether it rides the
//! HTTP/3 WebTransport session (the default/fallback) or the raw rbx-rtcio
//! `quic_mux` transport (the real 0.751 client's default). [`GameConnection`]
//! and its reliable sender/receiver dispatch to whichever binding was
//! established, so `live_session` is written once against this API.
//!
//! With the `rbx-rtcio` feature off, only the `Wt` arm exists and the behavior
//! is byte-for-byte the previous WebTransport-only path.

use super::delivery::{self, DatagramDelivery};
use super::session::{self, ReliableReceiver, ReliableSender, UnreliablePacket};
use super::TransportError;
use std::time::Duration;

#[cfg(feature = "rbx-rtcio")]
use rbx_transport::{quic_mux::ReliableChannelReader, QuicMultiplexedConnection};

/// Negotiated capability masks, unified across both bindings' own types so
/// `live_session` reads them one way (mirrors each binding's accessor set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NegotiatedCapabilities {
    client_offered: u64,
    server_advertised: u64,
    negotiated: u64,
}

impl NegotiatedCapabilities {
    fn new(client_offered: u64, server_advertised: u64, negotiated: u64) -> Self {
        Self { client_offered, server_advertised, negotiated }
    }
    pub const fn client_offered(self) -> u64 {
        self.client_offered
    }
    pub const fn server_advertised(self) -> u64 {
        self.server_advertised
    }
    pub const fn negotiated(self) -> u64 {
        self.negotiated
    }
}

/// An established game connection on either transport binding.
#[derive(Clone)]
pub enum GameConnection {
    /// HTTP/3 WebTransport session (ALPN `h3`).
    Wt(wtransport::Connection),
    /// Raw rbx-rtcio `quic_mux` transport (ALPN `rbx-rtcio`).
    #[cfg(feature = "rbx-rtcio")]
    Raw(QuicMultiplexedConnection),
}

impl GameConnection {
    /// The underlying QUIC connection (for stats / close-reason inspection).
    pub fn quic_connection(&self) -> &quinn::Connection {
        match self {
            Self::Wt(c) => c.quic_connection(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.quic_connection(),
        }
    }

    pub fn rtt(&self) -> Duration {
        match self {
            Self::Wt(c) => c.rtt(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.rtt(),
        }
    }

    /// Close the connection with an application error code. The two bindings use
    /// distinct `VarInt` types, so take a plain `u32` (all call sites use small
    /// codes) and build each binding's own.
    pub fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Self::Wt(c) => c.close(wtransport::VarInt::from_u32(code), reason),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.close(quinn::VarInt::from_u32(code), reason),
        }
    }

    /// Await the connection close and return bounded, non-secret close metadata
    /// (`kind`, optional numeric application code) for the session report.
    pub async fn closed(&self) -> (&'static str, Option<u64>) {
        match self {
            Self::Wt(c) => super::close_metadata(&c.closed().await),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => super::quinn_close_metadata(&c.closed().await),
        }
    }

    /// The negotiated capabilities (client offer, server advertisement, and
    /// their intersection), or `None` if the peer advertised none.
    pub fn capability_negotiation(&self) -> Option<NegotiatedCapabilities> {
        match self {
            Self::Wt(c) => c.capability_negotiation().map(|n| {
                NegotiatedCapabilities::new(n.client_offered(), n.server_advertised(), n.negotiated())
            }),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.capability_negotiation().map(|n| {
                NegotiatedCapabilities::new(n.client_offered(), n.server_advertised(), n.negotiated())
            }),
        }
    }

    /// Send one bounded, unfragmented application datagram.
    pub fn send_unreliable(
        &self,
        wire_id: u32,
        sequence: u64,
        payload: &[u8],
    ) -> Result<(), TransportError> {
        match self {
            Self::Wt(c) => session::send_unreliable(c, wire_id, sequence, payload),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c
                .send_unreliable(wire_id, sequence, payload)
                .map_err(|_| TransportError::DatagramFailure),
        }
    }

    /// Receive and parse the next application datagram.
    pub async fn receive_unreliable(&self) -> Result<UnreliablePacket, TransportError> {
        match self {
            Self::Wt(c) => session::receive_unreliable(c).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => {
                let p = c
                    .receive_unreliable()
                    .await
                    .map_err(|_| TransportError::DatagramFailure)?;
                Ok(UnreliablePacket {
                    wire_id: p.wire_id,
                    sequence: p.sequence,
                    total: p.total,
                    offset: p.offset,
                    complete: p.complete,
                    payload: p.payload,
                })
            }
        }
    }

    /// Bounded, non-secret close metadata already observed on the QUIC
    /// connection (before requesting a local shutdown), or `None` if still open.
    pub fn current_close_metadata(&self) -> Option<(&'static str, Option<u64>)> {
        super::quinn_current_close_metadata(self.quic_connection())
    }

    /// Send a delivery-tracked datagram (for physics step reconciliation). On
    /// the WebTransport binding this uses the H3 datagram framing the server
    /// acks against. The raw `quic_mux` binding has no H3 layer, so it falls
    /// back to a plain untracked datagram (ack-based reconciliation is a
    /// WebTransport-only optimization; replication itself does not depend on it).
    pub fn send_tracked(
        &self,
        delivery: &DatagramDelivery,
        wire: u32,
        sequence: u64,
        payload: &[u8],
        step: u32,
    ) -> Result<(), &'static str> {
        match self {
            Self::Wt(c) => delivery::send_tracked(c, delivery, wire, sequence, payload, step),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => {
                // Raw QUIC datagram: the on-wire bytes are the Roblox packet
                // itself, so register that exact packet (the outgoing observer's
                // `sent` callback sees the same bytes) and send it on the quinn
                // connection. Mirrors the WebTransport arm, which must additionally
                // H3-wrap the on-wire form.
                let packet = crate::channels::encode_datagram(wire, sequence, payload)
                    .map_err(|_| "delivery-framing-invalid")?;
                delivery.register(packet.clone(), step)?;
                c.quic_connection()
                    .send_datagram(bytes::Bytes::from(packet))
                    .map_err(|_| "delivery-submission-failed")
            }
        }
    }

    /// A sender for this connection's outgoing reliable channels.
    pub fn reliable_sender(&self) -> GameReliableSender {
        match self {
            Self::Wt(c) => GameReliableSender::Wt(ReliableSender::new(c)),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => GameReliableSender::Raw(c.clone()),
        }
    }

    /// Accept the next peer-initiated reliable channel.
    pub async fn accept_reliable(&self) -> Result<GameReliableReceiver, TransportError> {
        match self {
            Self::Wt(c) => Ok(GameReliableReceiver::Wt(ReliableReceiver::accept(c).await?)),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => Ok(GameReliableReceiver::Raw(
                c.accept_reliable()
                    .await
                    .map_err(|_| TransportError::StreamFailure)?,
            )),
        }
    }
}

/// Outgoing reliable channels, over whichever binding is live.
pub enum GameReliableSender {
    Wt(ReliableSender),
    #[cfg(feature = "rbx-rtcio")]
    Raw(QuicMultiplexedConnection),
}

impl GameReliableSender {
    /// Announce a channel without sending an application message.
    pub async fn open(&self, application: u8, channel: u32) -> Result<(), TransportError> {
        match self {
            Self::Wt(s) => s.open(application, channel).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c
                .open_reliable(application, channel)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }

    /// Send one length-framed message, opening the channel on first use.
    pub async fn send(
        &self,
        application: u8,
        channel: u32,
        payload: &[u8],
    ) -> Result<(), TransportError> {
        match self {
            Self::Wt(s) => s.send(application, channel, payload).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c
                .send_reliable(application, channel, payload)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }

    /// Construct a time-sensitive message after the stream-open/writer waits.
    /// `None` suppresses the write; `Ok(true)` means it was written.
    pub async fn send_generated<P: AsRef<[u8]>>(
        &self,
        application: u8,
        channel: u32,
        make_payload: impl FnOnce() -> Option<P>,
    ) -> Result<bool, TransportError> {
        match self {
            Self::Wt(s) => s.send_generated(application, channel, make_payload).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => match make_payload() {
                Some(payload) => {
                    c.send_reliable(application, channel, payload.as_ref())
                        .await
                        .map_err(|_| TransportError::StreamFailure)?;
                    Ok(true)
                }
                None => Ok(false),
            },
        }
    }

    /// Finish a channel stream after its final message.
    pub async fn finish(&self, application: u8, channel: u32) -> Result<(), TransportError> {
        match self {
            Self::Wt(s) => s.finish(application, channel).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c
                .finish_reliable(application, channel)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }
}

/// An accepted incoming reliable channel, over whichever binding is live.
pub enum GameReliableReceiver {
    Wt(ReliableReceiver),
    #[cfg(feature = "rbx-rtcio")]
    Raw(ReliableChannelReader),
}

impl GameReliableReceiver {
    pub fn application(&self) -> u8 {
        match self {
            Self::Wt(r) => r.application(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(r) => r.application(),
        }
    }

    pub fn channel(&self) -> u32 {
        match self {
            Self::Wt(r) => r.channel(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(r) => r.channel(),
        }
    }

    /// The next complete message. `None` means the channel ended cleanly.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        match self {
            Self::Wt(r) => r.next().await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(r) => Ok(r
                .next()
                .await
                .map_err(|_| TransportError::StreamFailure)?
                .map(|m| m.payload)),
        }
    }
}
