//! Raw `rbx-rtcio` post-handshake transport: the channel/RUPP layer mapped
//! directly onto raw QUIC streams and datagrams.
//!
//! The real Roblox 0.751 client's default binding
//! (`RtcIoQuicClientConnection` → `QuicMultiplexedConnection`) runs the **same**
//! channel/RUPP protocol Rove already speaks over WebTransport, but with the
//! channels bound straight onto QUIC rather than tunnelled through an HTTP/3
//! extended-CONNECT (WebTransport) session. See
//! `~/artifacts/roblox-751-quic-tls-fingerprint.md`, "rbx-rtcio architecture":
//!
//! > The real client runs the SAME channel/RUPP layer over a
//! > `QuicMultiplexedConnection` (channels mapped directly onto QUIC
//! > streams+datagrams, no H3 extended-CONNECT), with ALPN `rbx-rtcio`.
//!
//! This module is the post-handshake half only. It is built **over an
//! already-connected [`quinn::Connection`]** — the caller owns endpoint setup
//! and the byte-identical handshake (the [`crate::tls`] `RbxClientConfig`
//! crypto on the shared `quinn` endpoint). Nothing here duplicates that.
//!
//! ## Mapping (reused verbatim from [`crate::channels`])
//!
//! * **Reliable channels** — one unidirectional QUIC stream per
//!   `(application, channel)` pair. The stream opens with the seven-byte
//!   [`reliable_header`] (`[6, 1, app, ch_be32]`); every subsequent message is
//!   length-prefixed with [`frame`] and reassembled with [`FrameDecoder`].
//! * **Unreliable channels** — QUIC datagrams carrying the
//!   [`encode_datagram`]/[`parse_datagram`] wire form (`wire_id`, `sequence`,
//!   total-length marker, payload). Their `wire_id` ↔ `(application, channel)`
//!   mapping is announced over the control channel with [`control_open`].
//! * **Control channel** — a reliable channel on the reserved id
//!   [`CONTROL_CHANNEL`]; capability negotiation and unreliable-channel
//!   announcements flow over it.
//!
//! ## AEAD seam (`EXPORTER-RBX-session-crypto`) — intentionally out of scope
//!
//! The second AEAD layer the real client wraps around channel **payloads**
//! (keys exported with labels `EXPORTER-RBX-session-crypto-c2s`/`-s2c`) is a
//! separate module's job. This module leaves a clean seam for it:
//! [`ChannelTransform`] is applied to every reliable/unreliable payload just
//! before framing on send and just after de-framing on receive. The default is
//! the identity transform, so with no transform installed the bytes on the wire
//! are exactly the clear channel protocol. The later crypto module supplies a
//! `seal` (client→server) and `open` (server→client) closure.

use crate::channels::{
    control_open, encode_datagram, frame, parse_datagram, parse_reliable_header, reliable_header,
    ChannelError, FrameDecoder, CONTROL_CHANNEL, MAX_FRAME,
};
use bytes::Bytes;
use quinn::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// Application id used for the control channel's reliable stream.
///
/// ASSUMPTION (not pinned by `channels.rs`): the control channel is a reliable
/// channel on application 0, channel [`CONTROL_CHANNEL`]. `channels.rs` defines
/// `CONTROL_CHANNEL` and the reliable-header layout but does not fix which
/// application byte carries it; 0 matches the "default application" convention
/// and is the one place a live capture would pin down. Override with
/// [`MultiplexConfig::control_application`] if a capture says otherwise.
pub const CONTROL_APPLICATION: u8 = 0;

/// How large a single incoming reliable frame may be, bounded like the
/// WebTransport path (`channels::MAX_FRAME`).
const RELIABLE_READ_CHUNK: usize = 2048;

/// Errors surfaced by the multiplexed connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultiplexError {
    /// A channel-protocol framing/encoding error (see [`ChannelError`]).
    Channel(ChannelError),
    /// Opening, writing, or finishing a reliable QUIC stream failed.
    Stream(&'static str),
    /// Sending or receiving a QUIC datagram failed.
    Datagram(&'static str),
    /// The underlying QUIC connection ended.
    Connection(&'static str),
    /// Capability negotiation over the control channel failed or was malformed.
    Capability(&'static str),
}

impl std::fmt::Display for MultiplexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MultiplexError::Channel(e) => write!(f, "channel framing error: {e}"),
            MultiplexError::Stream(e) => write!(f, "reliable stream error: {e}"),
            MultiplexError::Datagram(e) => write!(f, "datagram error: {e}"),
            MultiplexError::Connection(e) => write!(f, "connection error: {e}"),
            MultiplexError::Capability(e) => write!(f, "capability negotiation error: {e}"),
        }
    }
}

impl std::error::Error for MultiplexError {}

impl From<ChannelError> for MultiplexError {
    fn from(error: ChannelError) -> Self {
        MultiplexError::Channel(error)
    }
}

/// Which direction an AEAD transform guards. The client seals what it sends
/// (c2s) and opens what it receives (s2c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Client → server (sealed with the `-c2s` exported key).
    ClientToServer,
    /// Server → client (opened with the `-s2c` exported key).
    ServerToClient,
}

type SealFn = Arc<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;
type OpenFn = Arc<dyn Fn(&[u8]) -> Result<Vec<u8>, ChannelError> + Send + Sync>;

/// The seam where the `EXPORTER-RBX-session-crypto` AEAD layer plugs in.
///
/// `seal` runs on every outgoing channel payload just before [`frame`]/
/// [`encode_datagram`]; `open` runs on every incoming payload just after it is
/// de-framed. Both default to the identity, leaving clear channel bytes on the
/// wire — so this module stays AEAD-agnostic and the crypto module can be
/// dropped in later without touching the stream/datagram plumbing here.
#[derive(Clone, Default)]
pub struct ChannelTransform {
    seal: Option<SealFn>,
    open: Option<OpenFn>,
}

impl ChannelTransform {
    /// The identity transform: payloads pass through unmodified.
    pub fn identity() -> Self {
        Self::default()
    }

    /// Install the AEAD hooks. `seal` encrypts a client→server payload; `open`
    /// decrypts a server→client payload (and may reject a forged one).
    pub fn new(seal: SealFn, open: OpenFn) -> Self {
        Self {
            seal: Some(seal),
            open: Some(open),
        }
    }

    fn apply_seal(&self, payload: &[u8]) -> Vec<u8> {
        match &self.seal {
            Some(seal) => seal(payload),
            None => payload.to_vec(),
        }
    }

    fn apply_open(&self, payload: &[u8]) -> Result<Vec<u8>, ChannelError> {
        match &self.open {
            Some(open) => open(payload),
            None => Ok(payload.to_vec()),
        }
    }
}

impl std::fmt::Debug for ChannelTransform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelTransform")
            .field("seal", &self.seal.is_some())
            .field("open", &self.open.is_some())
            .finish()
    }
}

/// Client/server capability masks exchanged during negotiation.
///
/// Mirrors the WebTransport path's negotiation (client offer ∩ server
/// advertisement) so this type can back `connection.capability_negotiation()`
/// one-for-one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityNegotiation {
    client_offered: u64,
    server_advertised: u64,
    negotiated: u64,
}

impl CapabilityNegotiation {
    /// Negotiate the common mask as the bitwise intersection of the offer and
    /// the advertisement.
    pub const fn new(client_offered: u64, server_advertised: u64) -> Self {
        Self {
            client_offered,
            server_advertised,
            negotiated: client_offered & server_advertised,
        }
    }

    /// The mask this client offered.
    pub const fn client_offered(self) -> u64 {
        self.client_offered
    }

    /// The mask the server advertised.
    pub const fn server_advertised(self) -> u64 {
        self.server_advertised
    }

    /// The common mask enabled for this connection.
    pub const fn negotiated(self) -> u64 {
        self.negotiated
    }
}

/// How to bring up the multiplexed connection.
#[derive(Clone, Debug)]
pub struct MultiplexConfig {
    /// The capability mask this client offers (same u64 the WebTransport path
    /// sends as the `x-rbx-capabilities` 16-hex-char header).
    pub capabilities: u64,
    /// Application byte for the control channel (see [`CONTROL_APPLICATION`]).
    pub control_application: u8,
    /// Per-frame size bound for incoming reliable channels.
    pub max_frame: usize,
    /// The AEAD seam (identity by default).
    pub transform: ChannelTransform,
}

impl Default for MultiplexConfig {
    fn default() -> Self {
        Self {
            capabilities: 0,
            control_application: CONTROL_APPLICATION,
            max_frame: MAX_FRAME,
            transform: ChannelTransform::identity(),
        }
    }
}

/// An owned, complete reliable message received from one channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReliableMessage {
    pub application: u8,
    pub channel: u32,
    pub payload: Vec<u8>,
}

/// An owned, parsed application datagram (fragment metadata preserved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreliablePacket {
    pub wire_id: u32,
    pub sequence: u64,
    pub total: u64,
    pub offset: u64,
    pub complete: bool,
    pub payload: Vec<u8>,
}

struct Inner {
    connection: Connection,
    /// One outgoing reliable stream per `(application, channel)`. Shared across
    /// clones, like the WebTransport `ReliableSender`.
    senders: Mutex<HashMap<(u8, u32), SendStream>>,
    transform: ChannelTransform,
    max_frame: usize,
    control_application: u8,
    capabilities: Option<CapabilityNegotiation>,
}

/// The raw-QUIC equivalent of a WebTransport session: the channel/RUPP layer
/// bound onto one [`quinn::Connection`].
///
/// Cheap to [`Clone`] — all state is shared behind an [`Arc`], matching
/// `wtransport::Connection`'s clone semantics so this type can stand in for it.
#[derive(Clone)]
pub struct QuicMultiplexedConnection {
    inner: Arc<Inner>,
}

impl QuicMultiplexedConnection {
    /// Bring up the multiplexed connection on an already-handshaked
    /// [`quinn::Connection`]: open the control channel and negotiate
    /// capabilities over it.
    ///
    /// ASSUMPTION — capability negotiation wire form. `channels.rs` does not
    /// specify how the capability masks cross the control channel, only the
    /// masks themselves (the WebTransport path carries them as the
    /// `x-rbx-capabilities` 16-hex-char — i.e. 8-byte big-endian u64 — header).
    /// This maps that one-to-one onto the control channel: the client writes
    /// one framed message holding its 8-byte big-endian offer, then accepts the
    /// server's control stream and reads one framed 8-byte advertisement; the
    /// negotiated mask is their intersection (as in `CapabilityNegotiation`,
    /// matching `wtransport`). The framing primitives are real; only this
    /// control-message layout is the assumption a live capture would pin down.
    pub async fn connect(
        connection: Connection,
        config: MultiplexConfig,
    ) -> Result<Self, MultiplexError> {
        // Open the control channel and send our capability offer.
        let header = reliable_header(config.control_application, CONTROL_CHANNEL)?;
        let mut control = connection
            .open_uni()
            .await
            .map_err(|_| MultiplexError::Stream("control stream open failed"))?;
        control
            .write_all(&header)
            .await
            .map_err(|_| MultiplexError::Stream("control header write failed"))?;
        let offer = frame(&encode_capability_frame(config.capabilities))?;
        control
            .write_all(&offer)
            .await
            .map_err(|_| MultiplexError::Stream("capability offer write failed"))?;

        // Accept the server's control stream and read its advertisement.
        let server_advertised = read_capability_advertisement(
            &connection,
            config.control_application,
            config.max_frame,
        )
        .await?;
        let negotiated = CapabilityNegotiation::new(config.capabilities, server_advertised);

        let mut senders = HashMap::new();
        senders.insert((config.control_application, CONTROL_CHANNEL), control);

        Ok(Self {
            inner: Arc::new(Inner {
                connection,
                senders: Mutex::new(senders),
                transform: config.transform,
                max_frame: config.max_frame,
                control_application: config.control_application,
                capabilities: Some(negotiated),
            }),
        })
    }

    /// Wrap an already-connected (and, if desired, already-negotiated) QUIC
    /// connection without performing any control-channel I/O. Useful when the
    /// caller negotiated capabilities elsewhere, and for tests.
    pub fn from_parts(
        connection: Connection,
        capabilities: Option<CapabilityNegotiation>,
        config: MultiplexConfig,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                connection,
                senders: Mutex::new(HashMap::new()),
                transform: config.transform,
                max_frame: config.max_frame,
                control_application: config.control_application,
                capabilities,
            }),
        }
    }

    /// The negotiated capability masks, if negotiation ran.
    pub fn capability_negotiation(&self) -> Option<CapabilityNegotiation> {
        self.inner.capabilities
    }

    /// The underlying QUIC connection (for `stats()`, `close_reason()`, …).
    pub fn quic_connection(&self) -> &Connection {
        &self.inner.connection
    }

    /// Current smoothed round-trip estimate.
    pub fn rtt(&self) -> Duration {
        self.inner.connection.rtt()
    }

    /// Close the connection with an application error code and reason.
    pub fn close(&self, code: VarInt, reason: &[u8]) {
        self.inner.connection.close(code, reason);
    }

    /// Await connection shutdown, yielding the reason it ended.
    pub async fn closed(&self) -> ConnectionError {
        self.inner.connection.closed().await
    }

    // --- Reliable channels -------------------------------------------------

    /// Open and announce a reliable channel without sending a message, by
    /// opening a unidirectional QUIC stream and writing its channel header.
    /// Idempotent per `(application, channel)`.
    pub async fn open_reliable(&self, application: u8, channel: u32) -> Result<(), MultiplexError> {
        let mut senders = self.inner.senders.lock().await;
        self.ensure_channel(&mut senders, application, channel)
            .await?;
        Ok(())
    }

    /// Send one length-framed message on a reliable channel, opening and
    /// announcing the channel on first use. The payload is sealed by the
    /// [`ChannelTransform`] before framing.
    pub async fn send_reliable(
        &self,
        application: u8,
        channel: u32,
        payload: &[u8],
    ) -> Result<(), MultiplexError> {
        let sealed = self.inner.transform.apply_seal(payload);
        let message = frame(&sealed)?;
        let mut senders = self.inner.senders.lock().await;
        let stream = self
            .ensure_channel(&mut senders, application, channel)
            .await?;
        stream
            .write_all(&message)
            .await
            .map_err(|_| MultiplexError::Stream("reliable message write failed"))?;
        Ok(())
    }

    /// Return the outgoing stream for a reliable channel, opening it and writing
    /// its channel header on first use.
    ///
    /// Uses `contains_key` + `insert` rather than the `Entry` API deliberately:
    /// a vacant entry would have to hold its mutable borrow of the map across
    /// the `.await` of `open_uni()`/`write_all()`, which the borrow checker
    /// forbids. This matches the WebTransport path's `ReliableSender`.
    #[allow(clippy::map_entry)]
    async fn ensure_channel<'a>(
        &self,
        senders: &'a mut HashMap<(u8, u32), SendStream>,
        application: u8,
        channel: u32,
    ) -> Result<&'a mut SendStream, MultiplexError> {
        let header = reliable_header(application, channel)?;
        if !senders.contains_key(&(application, channel)) {
            let mut stream = self
                .inner
                .connection
                .open_uni()
                .await
                .map_err(|_| MultiplexError::Stream("reliable stream open failed"))?;
            stream
                .write_all(&header)
                .await
                .map_err(|_| MultiplexError::Stream("reliable header write failed"))?;
            senders.insert((application, channel), stream);
        }
        Ok(senders
            .get_mut(&(application, channel))
            .expect("channel inserted above"))
    }

    /// Finish (gracefully close) a reliable channel's outgoing stream.
    pub async fn finish_reliable(
        &self,
        application: u8,
        channel: u32,
    ) -> Result<(), MultiplexError> {
        let mut senders = self.inner.senders.lock().await;
        if let Some(mut stream) = senders.remove(&(application, channel)) {
            stream
                .finish()
                .map_err(|_| MultiplexError::Stream("reliable stream finish failed"))?;
        }
        Ok(())
    }

    /// Accept the next peer-initiated reliable channel: accept a unidirectional
    /// QUIC stream, validate its channel header, and return a reader that
    /// yields de-framed, [`ChannelTransform`]-opened messages.
    pub async fn accept_reliable(&self) -> Result<ReliableChannelReader, MultiplexError> {
        let mut stream = self
            .inner
            .connection
            .accept_uni()
            .await
            .map_err(|_| MultiplexError::Stream("reliable stream accept failed"))?;
        let mut header = [0u8; 7];
        stream
            .read_exact(&mut header)
            .await
            .map_err(|_| MultiplexError::Stream("reliable header read failed"))?;
        let (application, channel) = parse_reliable_header(&header)?;
        Ok(ReliableChannelReader {
            application,
            channel,
            stream,
            decoder: FrameDecoder::new(self.inner.max_frame),
            pending: VecDeque::new(),
            transform: self.inner.transform.clone(),
            ended: false,
        })
    }

    // --- Unreliable channels ----------------------------------------------

    /// Announce an unreliable channel's `wire_id` ↔ `(application, channel)`
    /// mapping over the control channel (the [`control_open`] message).
    pub async fn announce_unreliable(
        &self,
        application: u8,
        channel: u8,
        wire_id: u32,
    ) -> Result<(), MultiplexError> {
        let message = control_open(application, channel, wire_id)?;
        // control_open bodies are routing metadata, not application payloads, so
        // they are sent clear (not through the AEAD seam), exactly as framed.
        self.send_control_frame(&message).await
    }

    /// Send one bounded, unfragmented application datagram. The payload is
    /// sealed by the [`ChannelTransform`]; the datagram header (wire_id,
    /// sequence) stays clear so the peer can route before opening.
    pub fn send_unreliable(
        &self,
        wire_id: u32,
        sequence: u64,
        payload: &[u8],
    ) -> Result<(), MultiplexError> {
        let sealed = self.inner.transform.apply_seal(payload);
        let datagram = encode_datagram(wire_id, sequence, &sealed)?;
        self.inner
            .connection
            .send_datagram(Bytes::from(datagram))
            .map_err(|_| MultiplexError::Datagram("datagram send failed"))
    }

    /// Receive and parse the next application datagram, opening its payload
    /// through the [`ChannelTransform`]. Fragment metadata is preserved; this
    /// does not pretend a fragment is a complete message.
    pub async fn receive_unreliable(&self) -> Result<UnreliablePacket, MultiplexError> {
        let datagram = self
            .inner
            .connection
            .read_datagram()
            .await
            .map_err(|_| MultiplexError::Datagram("datagram receive failed"))?;
        let packet = parse_datagram(&datagram)?;
        let payload = self.inner.transform.apply_open(packet.payload)?;
        Ok(UnreliablePacket {
            wire_id: packet.wire_id,
            sequence: packet.sequence,
            total: packet.total,
            offset: packet.offset,
            complete: packet.complete,
            payload,
        })
    }

    /// Write one already-encoded framed message on the control channel,
    /// reusing (or opening) its reliable stream.
    async fn send_control_frame(&self, body: &[u8]) -> Result<(), MultiplexError> {
        let application = self.inner.control_application;
        let message = frame(body)?;
        let mut senders = self.inner.senders.lock().await;
        let stream = self
            .ensure_channel(&mut senders, application, CONTROL_CHANNEL)
            .await?;
        stream
            .write_all(&message)
            .await
            .map_err(|_| MultiplexError::Stream("control message write failed"))
    }
}

/// Incoming reliable messages from one accepted channel stream. The per-message
/// [`ChannelTransform`] `open` runs as each complete frame is produced.
pub struct ReliableChannelReader {
    application: u8,
    channel: u32,
    stream: RecvStream,
    decoder: FrameDecoder,
    pending: VecDeque<Vec<u8>>,
    transform: ChannelTransform,
    ended: bool,
}

impl ReliableChannelReader {
    pub fn application(&self) -> u8 {
        self.application
    }

    pub fn channel(&self) -> u32 {
        self.channel
    }

    /// Return the next complete, opened message. `Ok(None)` means the stream
    /// ended cleanly; an EOF inside a partial frame is reported as malformed.
    pub async fn next(&mut self) -> Result<Option<ReliableMessage>, MultiplexError> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(Some(self.finish_message(message)?));
        }
        if self.ended {
            return Ok(None);
        }

        let mut scratch = [0u8; RELIABLE_READ_CHUNK];
        loop {
            match self
                .stream
                .read(&mut scratch)
                .await
                .map_err(|_| MultiplexError::Stream("reliable stream read failed"))?
            {
                Some(0) => continue,
                Some(count) => {
                    self.pending.extend(self.decoder.feed(&scratch[..count])?);
                    if let Some(message) = self.pending.pop_front() {
                        return Ok(Some(self.finish_message(message)?));
                    }
                }
                None => {
                    self.decoder.finish()?;
                    self.ended = true;
                    return Ok(None);
                }
            }
        }
    }

    fn finish_message(&self, framed_payload: Vec<u8>) -> Result<ReliableMessage, MultiplexError> {
        let payload = self.transform.apply_open(&framed_payload)?;
        Ok(ReliableMessage {
            application: self.application,
            channel: self.channel,
            payload,
        })
    }
}

/// Encode a capability mask as the 8-byte big-endian form the WebTransport path
/// sends as its 16-hex-char `x-rbx-capabilities` header.
fn encode_capability_frame(mask: u64) -> Vec<u8> {
    mask.to_be_bytes().to_vec()
}

/// Decode an 8-byte big-endian capability mask.
fn decode_capability_frame(bytes: &[u8]) -> Result<u64, MultiplexError> {
    let array: [u8; 8] = bytes
        .try_into()
        .map_err(|_| MultiplexError::Capability("capability frame is not 8 bytes"))?;
    Ok(u64::from_be_bytes(array))
}

/// Accept the server's control stream and read its single capability
/// advertisement frame.
async fn read_capability_advertisement(
    connection: &Connection,
    control_application: u8,
    max_frame: usize,
) -> Result<u64, MultiplexError> {
    let mut stream = connection
        .accept_uni()
        .await
        .map_err(|_| MultiplexError::Capability("server control stream accept failed"))?;
    let mut header = [0u8; 7];
    stream
        .read_exact(&mut header)
        .await
        .map_err(|_| MultiplexError::Capability("server control header read failed"))?;
    let (application, channel) = parse_reliable_header(&header)?;
    if application != control_application || channel != CONTROL_CHANNEL {
        return Err(MultiplexError::Capability(
            "server's first stream was not the control channel",
        ));
    }
    let mut decoder = FrameDecoder::new(max_frame);
    let mut scratch = [0u8; RELIABLE_READ_CHUNK];
    loop {
        match stream
            .read(&mut scratch)
            .await
            .map_err(|_| MultiplexError::Capability("server control read failed"))?
        {
            Some(0) => continue,
            Some(count) => {
                if let Some(message) = decoder.feed(&scratch[..count])?.into_iter().next() {
                    return decode_capability_frame(&message);
                }
            }
            None => {
                return Err(MultiplexError::Capability(
                    "server control stream ended before advertisement",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact bytes a sender writes when opening a reliable channel and
    /// sending its first message: the 7-byte header then one length-prefixed
    /// (optionally sealed) frame. This is the stream<->channel mapping.
    fn encode_reliable_open_and_send(
        application: u8,
        channel: u32,
        payload: &[u8],
        transform: &ChannelTransform,
    ) -> Vec<u8> {
        let mut out = reliable_header(application, channel).unwrap().to_vec();
        out.extend_from_slice(&frame(&transform.apply_seal(payload)).unwrap());
        out
    }

    #[test]
    fn reliable_stream_bytes_map_back_to_channel_and_payload() {
        let transform = ChannelTransform::identity();
        let wire = encode_reliable_open_and_send(4, 0x1020_3040, b"hello", &transform);

        // A receiver peels the 7-byte header, then de-frames the remainder.
        let (application, channel) = parse_reliable_header(&wire).unwrap();
        assert_eq!((application, channel), (4, 0x1020_3040));
        let mut decoder = FrameDecoder::new(MAX_FRAME);
        let messages = decoder.feed(&wire[7..]).unwrap();
        assert_eq!(messages, vec![b"hello".to_vec()]);
        decoder.finish().unwrap();
    }

    #[test]
    fn reliable_mapping_survives_every_byte_split() {
        // Two messages on one channel; feed the post-header bytes one byte at a
        // time to exercise the incremental decoder the reader relies on.
        let transform = ChannelTransform::identity();
        let mut wire = reliable_header(2, 7).unwrap().to_vec();
        wire.extend_from_slice(&frame(b"ab").unwrap());
        wire.extend_from_slice(&frame(b"cde").unwrap());

        let (application, channel) = parse_reliable_header(&wire).unwrap();
        assert_eq!((application, channel), (2, 7));
        let body = &wire[7..];
        for split in 0..=body.len() {
            let mut decoder = FrameDecoder::new(MAX_FRAME);
            let mut got = decoder.feed(&body[..split]).unwrap();
            got.extend(decoder.feed(&body[split..]).unwrap());
            decoder.finish().unwrap();
            assert_eq!(got, vec![b"ab".to_vec(), b"cde".to_vec()]);
        }
        let _ = transform;
    }

    #[test]
    fn transform_seals_on_send_and_opens_on_receive() {
        // A trivial reversible transform stands in for the AEAD seam, proving
        // payloads are transformed before framing and restored after de-framing.
        let seal: SealFn = Arc::new(|p: &[u8]| p.iter().map(|b| b ^ 0x5a).collect());
        let open: OpenFn = Arc::new(|p: &[u8]| Ok(p.iter().map(|b| b ^ 0x5a).collect()));
        let transform = ChannelTransform::new(seal, open);

        let wire = encode_reliable_open_and_send(3, 9, b"secret", &transform);
        // On the wire the framed payload is the sealed (obfuscated) form.
        let mut decoder = FrameDecoder::new(MAX_FRAME);
        let framed = decoder.feed(&wire[7..]).unwrap();
        assert_eq!(framed.len(), 1);
        assert_ne!(framed[0], b"secret");
        // Opening restores the clear payload.
        assert_eq!(transform.apply_open(&framed[0]).unwrap(), b"secret");
    }

    #[test]
    fn unreliable_datagram_round_trips_through_the_codec() {
        let transform = ChannelTransform::identity();
        // Send path: seal then encode_datagram.
        let sealed = transform.apply_seal(b"state-update");
        let datagram = encode_datagram(7, 42, &sealed).unwrap();
        // Receive path: parse_datagram then open.
        let packet = parse_datagram(&datagram).unwrap();
        assert_eq!((packet.wire_id, packet.sequence), (7, 42));
        assert!(packet.complete);
        let payload = transform.apply_open(packet.payload).unwrap();
        assert_eq!(payload, b"state-update");
    }

    #[test]
    fn unreliable_datagram_round_trips_with_a_transform() {
        let seal: SealFn = Arc::new(|p: &[u8]| {
            let mut v = p.to_vec();
            v.reverse();
            v
        });
        let open: OpenFn = Arc::new(|p: &[u8]| {
            let mut v = p.to_vec();
            v.reverse();
            Ok(v)
        });
        let transform = ChannelTransform::new(seal, open);

        let sealed = transform.apply_seal(b"abcd");
        let datagram = encode_datagram(11, 1, &sealed).unwrap();
        let packet = parse_datagram(&datagram).unwrap();
        // Wire payload is the sealed (reversed) form, not the clear bytes.
        assert_eq!(packet.payload, b"dcba");
        assert_eq!(transform.apply_open(packet.payload).unwrap(), b"abcd");
    }

    #[test]
    fn capability_frame_round_trips_and_bounds_length() {
        for mask in [0u64, 0x10_0000, 0x1_0000_0010_0000, u64::MAX] {
            let framed = encode_capability_frame(mask);
            assert_eq!(framed.len(), 8);
            assert_eq!(decode_capability_frame(&framed).unwrap(), mask);
        }
        assert_eq!(
            decode_capability_frame(&[0, 0, 0]),
            Err(MultiplexError::Capability("capability frame is not 8 bytes"))
        );
    }

    #[test]
    fn capability_negotiation_is_the_intersection() {
        let caps = CapabilityNegotiation::new(0b1011, 0b1101);
        assert_eq!(caps.client_offered(), 0b1011);
        assert_eq!(caps.server_advertised(), 0b1101);
        assert_eq!(caps.negotiated(), 0b1001);
    }

    #[test]
    fn control_open_announcement_round_trips_through_the_control_frame() {
        // announce_unreliable frames a control_open body; a receiver on the
        // control channel de-frames it and parses the mapping back.
        let body = control_open(4, 6, 7).unwrap();
        let framed = frame(&body).unwrap();
        let mut decoder = FrameDecoder::new(MAX_FRAME);
        let messages = decoder.feed(&framed).unwrap();
        assert_eq!(messages, vec![body.to_vec()]);
        let (application, channel, wire_id) =
            crate::channels::parse_control_open(&messages[0]).unwrap();
        assert_eq!((application, channel, wire_id), (4, 6, 7));
    }
}
