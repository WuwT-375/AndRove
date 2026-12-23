//! TextChatService chat the way the Roblox client (0.749) does it.
//!
//! Sending: `TextChannel:SendAsync(text, metadata)` makes a TextChatMessage
//! with Status Sending, a MessageId of `<UserId>-{GUID}`, the local player's
//! TextSource and the channel, runs the OnIncomingMessage callbacks, fires
//! `TextChatService.SendingMessage`, fires the hidden
//! `TextChatService.ClientToServerMessageReplicateSignalV4(text, metadata,
//! messageId, textSource, textChannel, verified, isEscapedFlagEnabled,
//! presetId, presetChatVersion)` to the server and resumes the caller with
//! the message (read from the client: TextChannel::sendAsync hands its resume
//! callback to the send path, which calls it right after firing the event).
//!
//! Receiving: the server answers every client (the sender too) with
//! `ServerToClientMessageReplicateSignalV2(data)`, a dictionary with text,
//! translation, prefixText, metadata, messageId, textSource, textChannel,
//! timestamp, status (and moderation fields). Each one becomes a new
//! TextChatMessage that goes through the OnIncomingMessage callbacks and
//! fires TextChannel.MessageReceived and TextChatService.MessageReceived.
//!
//! Rove refuses locally (never sending) what the server would refuse: more
//! than 200 characters (MessageTooLong), more than 10 messages in 30 seconds
//! (Floodchecked; the server's DFIntTextChatServiceMaxMessagesPerExpiryTime /
//! MessageRateLimitExpiryTime) and a channel this player can't send in
//! (InvalidTextChannelPermissions).
use super::{
    callback_members, reflected_signals, signals, source_helpers, values,
    world::{self, WorldRef},
};
use mlua::{Function, Lua, MultiValue, Value};
use serde_json::{json, Map, Value as Json};
use std::{
    cell::RefCell,
    io::Write,
    path::{Path, PathBuf},
    collections::{HashMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Roblox's chat limit (the chat bar and the server's MessageTooLong).
pub const MAX_MESSAGE_CHARS: usize = 200;
/// DFIntTextChatServiceMaxMessagesPerExpiryTime (10) per
/// DFIntTextChatServiceMessageRateLimitExpiryTime (30 s), 5 Dec 2026.
pub const RATE_MESSAGES: usize = 10;
pub const RATE_WINDOW: Duration = Duration::from_secs(30);
const LOG_LIMIT: usize = 200;
const FIELD_LIMIT: usize = 4096;

/// The send events, newest first: the client fires V4 when
/// DFFlagEnableClientToServerMessageReplicateSignalV4 is on (it is, 5 Dec
/// 2026), else V3. Rove takes the newest one the server's schema has.
const SEND_EVENTS: &[&str] = &[
    "ClientToServerMessageReplicateSignalV4",
    "ClientToServerMessageReplicateSignalV3",
    "ClientToServerMessageReplicateSignalV2",
];
/// The server's chat events a client handles.
pub const RECEIVE_EVENTS: &[&str] = &[
    "ServerToClientMessageReplicateSignalV2",
    "ServerToClientMessageReplicateSignal",
];

/// `isEscapedFlagEnabled` is DFFlagTextChatEscapePostFilterClient2, a place
/// filter: on only in these places (clientsettingscdn, 5 Dec 2026).
const ESCAPE_POST_FILTER_PLACES: &[i64] = &[
    97907604952329,
    100416697650493,
    140020255467604,
    81527297895754,
    97053926302352,
    72888887992401,
    114188702067756,
    122546802658972,
];

pub const STATUS_UNKNOWN: i64 = 1;
pub const STATUS_SUCCESS: i64 = 2;
pub const STATUS_SENDING: i64 = 3;
pub const STATUS_FLOODCHECKED: i64 = 5;
pub const STATUS_NO_PERMISSION: i64 = 7;
pub const STATUS_TOO_LONG: i64 = 8;

pub fn status_name(status: i64) -> &'static str {
    match status {
        1 => "Unknown",
        2 => "Success",
        3 => "Sending",
        4 => "TextFilterFailed",
        5 => "Floodchecked",
        6 => "InvalidPrivacySettings",
        7 => "InvalidTextChannelPermissions",
        8 => "MessageTooLong",
        9 => "ModerationTimeout",
        _ => "Unknown",
    }
}

#[derive(Default)]
struct ChatState {
    muted: std::collections::HashSet<i64>,
    bubbles: VecDeque<Bubble>,
    log: VecDeque<Json>,
    sent: VecDeque<Instant>,
    /// Lines in each history file this client appended to (counted once).
    history_lines: HashMap<PathBuf, usize>,
}
#[derive(Default)]
struct ChatStates(RefCell<HashMap<usize, ChatState>>);

fn states(lua: &Lua) -> Rc<ChatStates> {
    if lua.app_data_ref::<Rc<ChatStates>>().is_none() {
        lua.set_app_data(Rc::new(ChatStates::default()));
    }
    lua.app_data_ref::<Rc<ChatStates>>().unwrap().clone()
}
fn wk(ctx: &WorldRef) -> usize {
    Rc::as_ptr(ctx) as usize
}

fn error(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `{XXXXXXXX-XXXX-4XXX-XXXX-XXXXXXXXXXXX}`, as the client's GUID helper
/// (CFUUIDCreateString wrapped in braces) makes them.
fn new_guid() -> mlua::Result<String> {
    let mut bytes = [0u8; 16];
    rove_client_core::entropy::fill(&mut bytes)
        .map_err(|_| error("could not read host entropy"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(38);
    out.push('{');
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push_str(&format!("{byte:02X}"));
    }
    out.push('}');
    Ok(out)
}

/// The client's message id: `std::to_string(userId) + "-" + GUID`.
pub fn message_id(user_id: i64, guid: &str) -> String {
    format!("{user_id}-{guid}")
}

fn service_id(ctx: &WorldRef) -> Option<String> {
    ctx.borrow().services.get("TextChatService").cloned()
}

fn class_of(ctx: &WorldRef, id: &str) -> Option<String> {
    let world = ctx.borrow();
    world
        .nodes
        .is_live(id)
        .then(|| world.nodes.class_name(id).map(ToOwned::to_owned))
        .flatten()
}

fn descends_from_service(ctx: &WorldRef, id: &str) -> bool {
    let Some(service) = service_id(ctx) else {
        return false;
    };
    let world = ctx.borrow();
    let mut current = world.nodes.get(id).and_then(|n| n.parent.clone());
    let mut remaining = 4096;
    while let Some(parent) = current {
        if parent == service {
            return true;
        }
        remaining -= 1;
        if remaining == 0 {
            return false;
        }
        current = world.nodes.get(&parent).and_then(|n| n.parent.clone());
    }
    false
}

fn json_i64(value: &Json) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().filter(|n| n.fract() == 0.0).map(|n| n as i64))
        .or_else(|| value.get("$int64").and_then(json_i64))
}

fn local_user_id(ctx: &WorldRef) -> Option<i64> {
    let player = ctx.borrow().snapshot["local_player"].as_str()?.to_owned();
    world::get_property(ctx, &player, "UserId")
        .ok()
        .as_ref()
        .and_then(json_i64)
}

/// A TextSource's user: TextSource.UserId is not replicated; the server sends
/// the hidden UserIdReplicated, which UserId reads on the client.
pub fn source_user_id(ctx: &WorldRef, source: &str) -> Option<i64> {
    world::stored_property(ctx, source, "UserIdReplicated")
        .as_ref()
        .and_then(json_i64)
}

fn local_text_source(ctx: &WorldRef, channel: &str) -> Option<String> {
    let user = local_user_id(ctx)?;
    world::children(ctx, channel).into_iter().find(|child| {
        class_of(ctx, child).as_deref() == Some("TextSource") && source_user_id(ctx, child) == Some(user)
    })
}

fn node_name(ctx: &WorldRef, id: &str) -> String {
    ctx.borrow()
        .nodes
        .get(id)
        .map(|n| n.name.clone())
        .unwrap_or_default()
}

fn display_name(ctx: &WorldRef, user: i64) -> Option<String> {
    let players = ctx.borrow().services.get("Players").cloned()?;
    world::children(ctx, &players).into_iter().find_map(|player| {
        let id = world::get_property(ctx, &player, "UserId").ok();
        (id.as_ref().and_then(json_i64) == Some(user))
            .then(|| world::get_property(ctx, &player, "DisplayName").ok())
            .flatten()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
    })
}

/// One received or sent message, as plain fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub text: String,
    pub translation: String,
    pub prefix_text: String,
    pub metadata: String,
    pub message_id: String,
    pub text_source: Option<String>,
    pub text_channel: Option<String>,
    pub timestamp_ms: i64,
    pub status: i64,
}

impl ChatMessage {
    fn properties(&self) -> Map<String, Json> {
        let mut props = Map::new();
        props.insert("Text".into(), json!(self.text));
        props.insert("Translation".into(), json!(self.translation));
        props.insert("PrefixText".into(), json!(self.prefix_text));
        props.insert("Metadata".into(), json!(self.metadata));
        props.insert("MessageId".into(), json!(self.message_id));
        props.insert("Status".into(), json!({"$chat_status": self.status}));
        props.insert("Timestamp".into(), json!({"$datetime": self.timestamp_ms}));
        props.insert(
            "TextSource".into(),
            self.text_source.as_ref().map_or(Json::Null, |id| json!({"$ref": id})),
        );
        props.insert(
            "TextChannel".into(),
            self.text_channel.as_ref().map_or(Json::Null, |id| json!({"$ref": id})),
        );
        props
    }
}

// ---------- decoding the server's events ----------

fn wire_string(value: &Json) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.to_owned());
    }
    let hex = value.get("$bytes_hex")?.as_str()?;
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn wire_ref(value: &Json) -> Option<String> {
    value.get("$ref").and_then(Json::as_str).map(ToOwned::to_owned)
}

fn wire_status(value: &Json) -> Option<i64> {
    json_i64(value).or_else(|| value.get("$enum").and_then(|e| e.get("value")).and_then(json_i64))
}

/// Roblox's timestamp as Unix milliseconds: a DateTime, or an int64 count of
/// seconds, milliseconds or microseconds (told apart by size).
fn wire_timestamp(value: &Json) -> Option<i64> {
    if let Some(ms) = value.get("$datetime").and_then(json_i64) {
        return Some(ms);
    }
    if let Some(us) = value.get("$datetime_us").and_then(json_i64) {
        return Some(us / 1000);
    }
    let n = json_i64(value)?;
    Some(match n.unsigned_abs() {
        0..=99_999_999_999 => n.saturating_mul(1000),
        100_000_000_000..=99_999_999_999_999 => n,
        _ => n / 1000,
    })
}

/// The dictionary as key/value pairs. A reflected event's Dictionary arrives
/// as an array of `[key, value]` pairs (seen live, 5 Dec 2026); a remote's is
/// wrapped in `$remote_map`; a plain object is accepted too.
fn dictionary(value: &Json) -> Option<Vec<(String, Json)>> {
    if let Some(entries) = value.get("$remote_map").and_then(Json::as_array).or_else(|| value.as_array()) {
        return entries
            .iter()
            .map(|pair| {
                let pair = pair.as_array().filter(|p| p.len() == 2)?;
                Some((wire_string(&pair[0])?, pair[1].clone()))
            })
            .collect();
    }
    value
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Read one of the server's chat events (its arguments as the session
/// decoded them). Unknown dictionary keys are ignored.
pub fn decode_incoming(event: &str, args: &[Json]) -> Result<ChatMessage, &'static str> {
    let mut message = ChatMessage {
        text: String::new(),
        translation: String::new(),
        prefix_text: String::new(),
        metadata: String::new(),
        message_id: String::new(),
        text_source: None,
        text_channel: None,
        timestamp_ms: now_ms(),
        status: STATUS_SUCCESS,
    };
    let limit = |s: String| -> Result<String, &'static str> {
        if s.len() > FIELD_LIMIT || s.contains('\0') {
            Err("chat field exceeds limit")
        } else {
            Ok(s)
        }
    };
    match event {
        "ServerToClientMessageReplicateSignalV2" => {
            let data = args
                .first()
                .and_then(dictionary)
                .ok_or("chat data must be a dictionary")?;
            for (key, value) in data {
                match key.as_str() {
                    "text" => message.text = limit(wire_string(&value).ok_or("chat text must be a string")?)?,
                    "translation" => message.translation = limit(wire_string(&value).unwrap_or_default())?,
                    "prefixText" => message.prefix_text = limit(wire_string(&value).unwrap_or_default())?,
                    "metadata" => message.metadata = limit(wire_string(&value).unwrap_or_default())?,
                    "messageId" => message.message_id = limit(wire_string(&value).unwrap_or_default())?,
                    "textSource" => message.text_source = wire_ref(&value),
                    "textChannel" => message.text_channel = wire_ref(&value),
                    "timestamp" => {
                        if let Some(ts) = wire_timestamp(&value) {
                            message.timestamp_ms = ts
                        }
                    }
                    "status" => message.status = wire_status(&value).ok_or("chat status is invalid")?,
                    _ => {}
                }
            }
        }
        "ServerToClientMessageReplicateSignal" => {
            if args.len() != 8 {
                return Err("chat event has the wrong argument count");
            }
            message.text = limit(wire_string(&args[0]).ok_or("chat text must be a string")?)?;
            message.prefix_text = limit(wire_string(&args[1]).unwrap_or_default())?;
            message.metadata = limit(wire_string(&args[2]).unwrap_or_default())?;
            message.message_id = limit(wire_string(&args[3]).unwrap_or_default())?;
            message.text_source = wire_ref(&args[4]);
            message.text_channel = wire_ref(&args[5]);
            if let Some(ts) = wire_timestamp(&args[6]) {
                message.timestamp_ms = ts;
            }
            message.status = wire_status(&args[7]).ok_or("chat status is invalid")?;
        }
        _ => return Err("not a chat event"),
    }
    if !(1..=9).contains(&message.status) {
        return Err("chat status is invalid");
    }
    Ok(message)
}

// ---------- the chat log ----------

fn record(lua: &Lua, ctx: &WorldRef, kind: &str, message: &ChatMessage) {
    let user = message.text_source.as_deref().and_then(|s| source_user_id(ctx, s));
    let entry = json!({
        "kind": kind,
        "time": message.timestamp_ms as f64 / 1000.0,
        "channel": message.text_channel.as_deref().map(|c| node_name(ctx, c)).unwrap_or_default(),
        "from": message.text_source.as_deref().map(|s| node_name(ctx, s)),
        "display_name": user.and_then(|u| display_name(ctx, u)),
        "user_id": user,
        "text": message.text,
        "prefix": message.prefix_text,
        "status": status_name(message.status),
        "message_id": message.message_id,
    });
    record_entry(lua, ctx, entry);
}

fn record_entry(lua: &Lua, ctx: &WorldRef, mut entry: Json) {
    let place = current_place(ctx);
    entry["place_id"] = json!(place);
    entry["job_id"] = ctx.borrow().snapshot.get("job_id").cloned().unwrap_or(Json::Null);
    let all = states(lua);
    let mut all = all.0.borrow_mut();
    let state = all.entry(wk(ctx)).or_default();
    if let (Some(root), Some(user), Some(place)) = (history_root(), local_user_id(ctx), place) {
        let path = history_path(&root, user, place);
        let lines = match state.history_lines.get(&path) {
            Some(n) => *n,
            None => count_lines(&path),
        };
        // A full disk or an unwritable folder costs the history, never the session.
        let lines = match append_line(&path, &entry) {
            Ok(()) if lines + 1 > HISTORY_TRIM_AT => trim_history(&path, HISTORY_KEEP).unwrap_or(lines + 1),
            Ok(()) => lines + 1,
            Err(_) => lines,
        };
        state.history_lines.insert(path, lines);
    }
    if state.log.len() >= LOG_LIMIT {
        state.log.pop_front();
    }
    state.log.push_back(entry);
}

trait LastN {
    fn split_off_last(self, n: usize) -> Self;
}
impl LastN for Vec<Json> {
    fn split_off_last(mut self, n: usize) -> Self {
        let skip = self.len().saturating_sub(n);
        self.split_off(skip)
    }
}

// ---------- the history kept on disk ----------
//
// The app gives each client a chat folder in its profile
// (ROVE_CHAT_HISTORY_DIR; on rove-web, the visitor's own profile). Every
// message a client sees or sends is one JSON line in
// `<folder>/<account user id>/<place id>.jsonl`, so the history outlasts
// leaving, rejoining and new joins, per account and place; each line names
// its server (job_id). A file keeps its last HISTORY_KEEP messages.

/// Messages kept per account and place.
pub const HISTORY_KEEP: usize = 2000;
/// A file is trimmed back to HISTORY_KEEP once it passes this many lines.
const HISTORY_TRIM_AT: usize = 2400;
const HISTORY_FILE_LIMIT: u64 = 16 * 1024 * 1024;

#[cfg(test)]
thread_local!(static TEST_PLACE: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) });

/// The place this client is in (0 or unknown in a sandbox).
fn current_place(ctx: &WorldRef) -> Option<i64> {
    #[cfg(test)]
    if let Some(place) = TEST_PLACE.with(|c| c.get()) {
        return Some(place);
    }
    ctx.borrow().snapshot.get("session_place")?.get("PlaceId")?.as_i64().filter(|p| *p > 0)
}

fn history_root() -> Option<PathBuf> {
    std::env::var_os("ROVE_CHAT_HISTORY_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

pub fn history_path(root: &Path, user: i64, place: i64) -> PathBuf {
    root.join(user.to_string()).join(format!("{place}.jsonl"))
}

fn count_lines(path: &Path) -> usize {
    std::fs::read(path).map_or(0, |bytes| bytes.iter().filter(|b| **b == b'\n').count())
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn append_line(path: &Path, entry: &Json) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // One write per line, so two clients of one account never interleave.
    options.open(path)?.write_all(&line)
}

/// Keep the last `keep` lines (written to a new file, then renamed over).
pub fn trim_history(path: &Path, keep: usize) -> std::io::Result<usize> {
    let text = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    let kept = &lines[lines.len().saturating_sub(keep)..];
    let tmp = path.with_extension("jsonl.tmp");
    let mut body = kept.join("\n");
    body.push('\n');
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)?;
    Ok(kept.len())
}

/// Messages from the history files: one place, or every place of the
/// account, at or after `since` (Unix seconds), the last `limit`, oldest first.
pub fn read_history(root: &Path, user: i64, place: Option<i64>, since: Option<f64>, limit: usize) -> Vec<Json> {
    let files: Vec<PathBuf> = match place {
        Some(place) => vec![history_path(root, user, place)],
        None => std::fs::read_dir(root.join(user.to_string()))
            .map(|dir| {
                dir.filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let mut entries: Vec<Json> = Vec::new();
    for file in files {
        if std::fs::metadata(&file).map_or(true, |m| m.len() > HISTORY_FILE_LIMIT) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        entries.extend(
            text.lines()
                .filter_map(|line| serde_json::from_str::<Json>(line).ok())
                .filter(|e| e.is_object())
                .filter(|e| since.is_none_or(|since| e["time"].as_f64().is_some_and(|t| t >= since))),
        );
    }
    entries.sort_by(|a, b| {
        let (a, b) = (a["time"].as_f64().unwrap_or(0.0), b["time"].as_f64().unwrap_or(0.0));
        a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
    });
    let skip = entries.len().saturating_sub(limit);
    entries.split_off(skip)
}

/// The legacy chat's `DefaultChatSystemChatEvents.OnMessageDoneFiltering`
/// (games still on the Lua chat system): messageData is a table with
/// FromSpeaker, Message, SpeakerUserId, OriginalChannel, MessageType, ID.
pub fn record_legacy(lua: &Lua, ctx: &WorldRef, remote: &str, args: &Json) {
    if node_name(ctx, remote) != "OnMessageDoneFiltering" {
        return;
    }
    let parent = ctx.borrow().nodes.get(remote).and_then(|n| n.parent.clone());
    if parent.as_deref().map(|p| node_name(ctx, p)).as_deref() != Some("DefaultChatSystemChatEvents") {
        return;
    }
    let Some(data) = args.as_array().and_then(|a| a.first()).and_then(dictionary) else {
        return;
    };
    let field = |name: &str| data.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let speaker = field("SpeakerUserId").as_ref().and_then(json_i64);
    if speaker.is_some_and(|user| muted(lua, ctx, user)) { return; }
    let text = field("Message").as_ref().and_then(wire_string).unwrap_or_default();
    let entry = json!({
        "kind": "legacy",
        "time": now_ms() as f64 / 1000.0,
        "channel": field("OriginalChannel").as_ref().and_then(wire_string).unwrap_or_default(),
        "from": field("FromSpeaker").as_ref().and_then(wire_string),
        "display_name": Json::Null,
        "user_id": speaker,
        "text": text.chars().take(FIELD_LIMIT).collect::<String>(),
        "prefix": "",
        "status": "Success",
        "message_id": field("ID").map(|v| json_i64(&v).map(|n| n.to_string()).or_else(|| wire_string(&v)).unwrap_or_default()),
    });
    record_entry(lua, ctx, entry);
}

/// The recent chat this client saw, oldest first (at most `limit`).
pub fn chat_log(lua: &Lua, ctx: &WorldRef, limit: usize) -> Vec<Json> {
    let all = states(lua);
    let all = all.0.borrow();
    all.get(&wk(ctx))
        .map(|state| {
            let skip = state.log.len().saturating_sub(limit);
            state.log.iter().skip(skip).cloned().collect()
        })
        .unwrap_or_default()
}

// ---------- engine behaviour ----------

// Decorate only the local message instance. The original text remains the
// input for outgoing requests and the record of what the server delivered.
fn apply_message_properties(ctx: &WorldRef, message: &Value, result: &Value) -> mlua::Result<()> {
    let Some(style) = world::instance_id_in(result, ctx) else { return Ok(()) };
    if !world::is_a(ctx, &style, "TextChatMessageProperties") {
        return Ok(());
    }
    let Some(id) = world::instance_id_in(message, ctx) else { return Ok(()) };
    for key in ["Text", "PrefixText", "Translation"] {
        if let Some(value) = world::stored_property(ctx, &style, key) {
            if value.as_str().is_some_and(|s| !s.is_empty()) {
                world::set_engine_property(ctx, &id, key, value, None)?;
            }
        }
    }
    if let Some(kind) = class_of(ctx, &style) {
        if matches!(kind.as_str(), "ChatWindowMessageProperties" | "BubbleChatMessageProperties") {
            world::set_engine_property(ctx, &id, &kind, json!({"$ref": style}), None)?;
        }
    }
    Ok(())
}

/// OnIncomingMessage: TextChatService's callback, then the channel's. Errors
/// are reported the way the client words them and don't stop delivery.
fn run_incoming_callbacks(lua: &Lua, ctx: &WorldRef, channel: Option<&str>, message: &Value) -> mlua::Result<()> {
    let mut owners = Vec::new();
    if let Some(service) = service_id(ctx) {
        owners.push((service, "TextChatService"));
    }
    if let Some(channel) = channel {
        owners.push((channel.to_owned(), "TextChannel"));
    }
    for (owner, label) in owners {
        if let Value::Function(callback) = callback_members::assigned(lua, &owner, "OnIncomingMessage")? {
            match callback.call::<Value>(message.clone()) {
                Ok(result) => apply_message_properties(ctx, message, &result)?,
                Err(e) => source_helpers::engine_warning(
                    lua,
                    ctx,
                    &format!("Error occurred while calling {label}.OnIncomingMessage: {e}"),
                )?,
            }
        }
    }
    Ok(())
}

fn display_style(
    lua: &Lua, ctx: &WorldRef, service: &str, message: &Value,
    adornee: Option<Value>, callback: Function,
) -> mlua::Result<()> {
    let (name, config, style) = if adornee.is_some() {
        ("OnBubbleAdded", "BubbleChatConfiguration", "BubbleChatMessageProperties")
    } else {
        ("OnChatWindowAdded", "ChatWindowConfiguration", "ChatWindowMessageProperties")
    };
    let settings = ctx.borrow().first_child_of_class(service, config);
    if let Some(settings) = settings {
        if world::stored_property(ctx, &settings, "Enabled") == Some(Json::Bool(false)) {
            return Ok(());
        }
    }
    let result = match adornee {
        Some(target) => callback.call::<Value>((message.clone(), target)),
        None => callback.call::<Value>(message.clone()),
    };
    match result {
        Ok(value) => {
            if let Some(id) = world::instance_id_in(&value, ctx) {
                if world::is_a(ctx, &id, style) {
                    apply_message_properties(ctx, message, &value)?;
                }
            }
        }
        Err(e) => source_helpers::engine_warning(
            lua, ctx, &format!("Error occurred while calling TextChatService.{name}: {e}"),
        )?,
    }
    Ok(())
}

struct Bubble {
    target: String,
    expires: Instant,
    label: Json,
    corner: Option<Json>,
    bounds: std::cell::OnceCell<[f64; 2]>,
}

// Shape only visible bubbles. Moving the camera changes their position,
// not the line breaks or the size of their text.
fn bubble_bounds(label: &Json) -> [f64; 2] {
    let text = label["contentText"].as_str().or_else(|| label["text"].as_str()).unwrap_or("");
    let size = label["textSize"].as_f64().unwrap_or(16.);
    let mut request = json!({"request_id":1,"kind":"bounds","text":text,
        "font":label["fontFace"],"size":size,"width":296,"line_height":1});
    if let Some(runs) = label.get("richRuns") {
        request["runs"] = runs.clone();
    }
    let bounds = serde_json::to_vec(&request).ok()
        .and_then(|raw| crate::engine_text_measure::measure(&raw).ok());
    let [width, height] = bounds.unwrap_or_else(|| {
        // A runtime without local fonts still needs to respect hard breaks.
        let mut width = 0_f64;
        let mut lines = 0.;
        for line in text.split('\n') {
            let advance = line.chars().count() as f64 * size * 0.6;
            width = width.max(advance);
            lines += (advance / 296.).ceil().max(1.);
        }
        [width, lines * size * 1.25]
    });
    [(width.ceil() + 24.).clamp(36., 320.), height.ceil().max(size) + 12.]
}

fn bubble_config(ctx: &WorldRef, service: &str) -> Option<String> {
    ctx.borrow().first_child_of_class(service, "BubbleChatConfiguration")
}

fn queue_bubble(lua: &Lua, ctx: &WorldRef, service: &str, target: &Value, text: &str, message: Option<&Value>) {
    let Some(target) = world::instance_id_in(target, ctx) else { return };
    if !world::is_a(ctx, &target, "BasePart") && !world::is_a(ctx, &target, "Model") { return; }
    let config = bubble_config(ctx, service);
    let setting = |key| config.as_ref().and_then(|id| world::stored_property(ctx, id, key));
    if setting("Enabled") == Some(json!(false)) { return; }
    let limit = setting("MaxBubbles").and_then(|v| v.as_f64()).unwrap_or(3.).clamp(0., 16.) as usize;
    let duration = setting("BubbleDuration").and_then(|v| v.as_f64()).unwrap_or(15.).clamp(0., 3600.);
    if limit == 0 || duration <= 0. { return; }
    let id = message.and_then(|m| world::instance_id_in(m, ctx));
    let style = id.as_ref().and_then(|id| world::stored_property(ctx, id, "BubbleChatMessageProperties"))
        .and_then(|v| wire_ref(&v));
    let field = |key| style.as_ref().and_then(|id| world::stored_property(ctx, id, key))
        .or_else(|| setting(key)).or_else(|| world::instance_new_default("BubbleChatMessageProperties", key));
    let decorated = id.as_ref().and_then(|id| world::stored_property(ctx, id, "Text"));
    let text: String = decorated.as_ref().and_then(Json::as_str).unwrap_or(text).chars().take(512).collect();
    if text.is_empty() { return; }
    let now = Instant::now();
    let data = states(lua);
    let mut states = data.0.borrow_mut();
    let bubbles = &mut states.entry(wk(ctx)).or_default().bubbles;
    bubbles.retain(|b| b.expires > now);
    while bubbles.len() >= 64 { bubbles.pop_front(); }
    let mut remove = bubbles.iter().filter(|b| b.target == target).count().saturating_sub(limit - 1);
    bubbles.retain(|b| {
        if remove == 0 || b.target != target { return true; }
        remove -= 1;
        false
    });
    let size = field("TextSize").and_then(|v| v.as_f64()).unwrap_or(16.).clamp(1., 96.);
    let font = field("FontFace").unwrap_or(Json::Null);
    let corner = style.iter().chain(config.iter()).find_map(|parent| {
        let id = ctx.borrow().first_child_of_class(parent, "UICorner")?;
        world::get_property(ctx, &id, "CornerRadius").ok()
    });
    let mut label = json!({"class":"TextLabel","name":"ChatBubble","interactive":false,"pointerTarget":"",
        "text":text,"textWrapped":true,"textSize":size,"textColor":field("TextColor3"),
        "fontFace":super::gui::measure_font(&font["$font"]),
        "background":field("BackgroundColor3"),"backgroundTransparency":field("BackgroundTransparency"),
        "textTransparency":0,"cornerRadius":10,"z":0});
    if text.contains(['<', '&']) {
        if let Some((plain, runs)) = super::gui::parse_rich_text(&text) {
            label["contentText"] = json!(plain);
            label["richRuns"] = runs;
        }
    }
    bubbles.push_back(Bubble {
        target, label, corner, bounds: Default::default(),
        expires: now + Duration::from_secs_f64(duration),
    });
}

pub(super) fn render_bubbles(lua: &Lua, ctx: &WorldRef, frame: &mut Json) {
    let Some(data) = lua.app_data_ref::<Rc<ChatStates>>().map(|s| s.clone()) else { return };
    let mut states = data.0.borrow_mut();
    let Some(state) = states.get_mut(&wk(ctx)) else { return };
    let now = Instant::now();
    state.bubbles.retain(|b| b.expires > now && ctx.borrow().nodes.is_live(&b.target));
    if state.bubbles.is_empty() { return; }
    let Some(workspace) = ctx.borrow().services.get("Workspace").cloned() else { return };
    let Some(project) = super::camera::overlay_projection(lua, ctx) else { return };
    let Some(gui) = frame["gui"].as_array_mut() else { return };
    let config = service_id(ctx).and_then(|id| bubble_config(ctx, &id));
    let setting = |key| config.as_ref().and_then(|id| world::stored_property(ctx, id, key));
    if setting("Enabled") == Some(json!(false)) { return; }
    let number = |key, default| setting(key).and_then(|v| v.as_f64()).unwrap_or(default);
    let max_distance = number("MaxDistance", 100.);
    let minimize = number("MinimizeDistance", 40.);
    let offset = number("VerticalStudsOffset", 0.);
    let spacing = number("BubblesSpacing", 6.);
    let name = setting("AdorneeName");
    let name = name.as_ref().and_then(Json::as_str).unwrap_or("HumanoidRootPart");
    let mut stacks = HashMap::new();
    let mut labels = Vec::new();
    for b in state.bubbles.iter().rev() {
        if !world::is_inside(ctx, &b.target, &workspace) { continue; }
        let part = if world::is_a(ctx, &b.target, "Model") {
            ctx.borrow().first_child_named(&b.target, name)
        } else { None };
        let anchor = part.as_deref().unwrap_or(&b.target);
        if !world::is_a(ctx, anchor, "BasePart") { continue; }
        let Ok(position) = world::get_property(ctx, anchor, "Position") else { continue };
        let Some(v) = position.get("$vector3") else { continue };
        let (Some(x), Some(y), Some(z)) = (v[0].as_f64(), v[1].as_f64(), v[2].as_f64()) else { continue };
        let half = world::get_property(ctx, anchor, "Size").ok()
            .and_then(|s| s["$vector3"][1].as_f64()).unwrap_or(1.) * 0.5;
        let Some(([cx, cy], distance)) = project([x, y + half + offset, z]) else { continue };
        if distance > max_distance { continue; }
        let height = stacks.entry(&b.target).or_insert(0.);
        if distance > minimize && *height > 0. { continue; }
        let mut label = b.label.clone();
        let [w, h] = if distance > minimize {
            label["text"] = json!("…");
            if let Some(fields) = label.as_object_mut() {
                fields.remove("richRuns");
                fields.remove("contentText");
            }
            let size = label["textSize"].as_f64().unwrap_or(16.);
            [size + 24., size + 12.]
        } else {
            *b.bounds.get_or_init(|| bubble_bounds(&label))
        };
        if let Some(radius) = b.corner.as_ref().and_then(|v| super::gui::udim(v, w.min(h), 1.)) {
            label["cornerRadius"] = json!(radius.clamp(0., w.min(h) / 2.));
        }
        *height += h + spacing;
        label["box"] = json!([cx - w / 2., cy - *height, w, h, 0]);
        label["id"] = json!(format!("chat-bubble:{}", labels.len()));
        labels.push(label);
    }
    gui.splice(..0, labels);
}

fn display_bubble(lua: &Lua, ctx: &WorldRef, service: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let mut args = args.into_iter();
    let target = args.next().unwrap_or(Value::Nil);
    if world::instance_id_in(&target, ctx).is_none() {
        return Err(error("partOrCharacter must be non-nil"));
    }
    let text = string_arg(lua, args.next(), 2, "DisplayBubble", true)?;
    let callback = callback_members::assigned(lua, service, "OnBubbleAdded")?;
    if callback.is_nil() && !signals::has_listeners(lua, ctx, service, "BubbleDisplayed")? {
        queue_bubble(lua, ctx, service, &target, &text, None);
        return Ok(MultiValue::new());
    }
    let bubble = ChatMessage {
        text, translation: String::new(), prefix_text: String::new(), metadata: String::new(),
        message_id: new_guid()?, text_source: None, text_channel: None,
        timestamp_ms: now_ms(), status: STATUS_SUCCESS,
    };
    let message = world::create_internal_node(lua, ctx, "TextChatMessage", None, bubble.properties())?;
    if let Value::Function(callback) = callback {
        display_style(lua, ctx, service, &message, Some(target.clone()), callback)?;
    }
    queue_bubble(lua, ctx, service, &target, &bubble.text, Some(&message));
    signals::fire(lua, ctx, service, "BubbleDisplayed", MultiValue::from_vec(vec![target, message]))?;
    Ok(MultiValue::new())
}

fn speaker_character(ctx: &WorldRef, message: &ChatMessage) -> Option<String> {
    let user = source_user_id(ctx, message.text_source.as_deref()?)?;
    let players = ctx.borrow().services.get("Players").cloned()?;
    let player = world::children(ctx, &players).into_iter().find(|id| {
        world::get_property(ctx, id, "UserId").ok().as_ref().and_then(json_i64) == Some(user)
    })?;
    wire_ref(&world::get_property(ctx, &player, "Character").ok()?)
}

fn muted(lua: &Lua, ctx: &WorldRef, user: i64) -> bool {
    let Some(owner) = local_user_id(ctx) else { return false };
    if user == owner || user <= 0 { return false; }
    if states(lua).0.borrow().get(&wk(ctx)).is_some_and(|s| s.muted.contains(&user)) {
        return true;
    }
    let mut found = false;
    let _ = super::client_data::visit_social_list(lua, ctx, owner, "mutedUserIds", |row| {
        found = super::client_data::friend_id(row) == Some(user);
        Ok(!found)
    });
    found
}

fn deliver(lua: &Lua, ctx: &WorldRef, message: &ChatMessage) -> mlua::Result<()> {
    if message.text_source.as_deref().and_then(|id| source_user_id(ctx, id))
        .is_some_and(|user| muted(lua, ctx, user)) {
        return Ok(());
    }
    let instance = world::create_internal_node(lua, ctx, "TextChatMessage", None, message.properties())?;
    let channel = message
        .text_channel
        .as_deref()
        .filter(|c| class_of(ctx, c).as_deref() == Some("TextChannel"));
    run_incoming_callbacks(lua, ctx, channel, &instance)?;
    if let Some(service) = service_id(ctx) {
        if let Value::Function(callback) = callback_members::assigned(lua, &service, "OnChatWindowAdded")? {
            display_style(lua, ctx, &service, &instance, None, callback)?;
        }
        if message.text_source.is_some() && message.status == STATUS_SUCCESS {
            if let Value::Function(callback) = callback_members::assigned(lua, &service, "OnBubbleAdded")? {
                display_style(lua, ctx, &service, &instance, Some(Value::Nil), callback)?;
            }
            if let Some(character) = speaker_character(ctx, message) {
                if let Ok(target) = world::instance(lua, ctx, &character) {
                    queue_bubble(lua, ctx, &service, &target, &message.text, Some(&instance));
                }
            }
        }
    }
    if let Some(channel) = channel {
        signals::fire(lua, ctx, channel, "MessageReceived", MultiValue::from_vec(vec![instance.clone()]))?;
    }
    if let Some(service) = service_id(ctx) {
        signals::fire(lua, ctx, &service, "MessageReceived", MultiValue::from_vec(vec![instance]))?;
    }
    record(lua, ctx, "received", message);
    Ok(())
}

/// A server chat event arrived on TextChatService.
pub fn receive(lua: &Lua, ctx: &WorldRef, event: &str, args: &[Json]) -> mlua::Result<()> {
    let message = decode_incoming(event, args).map_err(error)?;
    deliver(lua, ctx, &message)
}

fn string_arg(lua: &Lua, value: Option<Value>, index: usize, method: &str, required: bool) -> mlua::Result<String> {
    match value {
        Some(Value::String(s)) => Ok(s.to_str()?.to_string()),
        Some(number @ (Value::Integer(_) | Value::Number(_))) => Ok(lua
            .coerce_string(number)?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()),
        None | Some(Value::Nil) if required => Err(error(format!("Argument {index} missing or nil"))),
        None | Some(Value::Nil) => Ok(String::new()),
        Some(other) => Err(error(format!(
            "invalid argument #{index} to '{method}' (string expected, got {})",
            other.type_name()
        ))),
    }
}

/// What SendAsync does before anything is sent: the message and whether it
/// goes to the server (status Sending) or was refused here.
pub fn local_status(chars: usize, blank: bool, can_send: bool, recent_sends: usize) -> i64 {
    if !can_send {
        STATUS_NO_PERMISSION
    } else if chars > MAX_MESSAGE_CHARS {
        STATUS_TOO_LONG
    } else if blank {
        STATUS_UNKNOWN
    } else if recent_sends >= RATE_MESSAGES {
        STATUS_FLOODCHECKED
    } else {
        STATUS_SENDING
    }
}

fn recent_sends(lua: &Lua, ctx: &WorldRef, now: Instant) -> usize {
    let all = states(lua);
    let mut all = all.0.borrow_mut();
    let state = all.entry(wk(ctx)).or_default();
    while state.sent.front().is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW) {
        state.sent.pop_front();
    }
    state.sent.len()
}

fn live_session(ctx: &WorldRef) -> bool {
    let world = ctx.borrow();
    world.snapshot["persistent"] == true || world.sequence > 0
}

fn command_mode(value: Option<Json>) -> i64 {
    value.and_then(|v| {
        v.pointer("/$enum/value").and_then(json_i64).or_else(|| json_i64(&v))
    }).unwrap_or(0)
}

fn matches_alias(text: &str, alias: &str, mode: i64) -> bool {
    let (text, alias) = (text.as_bytes(), alias.as_bytes());
    if alias.is_empty() || alias.len() > text.len() {
        return false;
    }
    match mode {
        0 => text[..alias.len()].eq_ignore_ascii_case(alias)
            && matches!(text.get(alias.len()), None | Some(b' ')),
        1 => alias.len() >= 2 && text.eq_ignore_ascii_case(alias),
        2 => alias.len() >= 2 && text.windows(alias.len()).enumerate().any(|(i, word)| {
            (i == 0 || text[i - 1].is_ascii_whitespace())
                && word.eq_ignore_ascii_case(alias)
                && text.get(i + alias.len()).is_none_or(|b| b.is_ascii_whitespace() || b.is_ascii_punctuation())
        }),
        _ => false,
    }
}

#[derive(PartialEq, Eq)]
enum CommandRoute {
    Chat,
    Local,
    Server,
}

fn command_player(ctx: &WorldRef, query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty() { return None; }
    let players = ctx.borrow().services.get("Players").cloned()?;
    let mut display = None;
    let mut ambiguous = false;
    for id in world::children(ctx, &players) {
        if !world::is_a(ctx, &id, "Player") { continue; }
        if node_name(ctx, &id).eq_ignore_ascii_case(query.trim_start_matches('@')) {
            return Some(id);
        }
        if !query.starts_with('@') && world::get_property(ctx, &id, "DisplayName").ok()
            .is_some_and(|v| v.as_str().is_some_and(|name| name.eq_ignore_ascii_case(query))) {
            ambiguous |= display.replace(id).is_some();
        }
    }
    if ambiguous { None } else { display }
}

fn command_reply(lua: &Lua, ctx: &WorldRef, service: &str, text: &str) -> mlua::Result<()> {
    let Some(channels) = ctx.borrow().first_child_named(service, "TextChannels") else { return Ok(()) };
    let Some(system) = ctx.borrow().first_child_named(&channels, "RBXSystem") else { return Ok(()) };
    if !world::is_a(ctx, &system, "TextChannel") { return Ok(()); }
    display_system_message(lua, ctx, &system, MultiValue::from_vec(vec![Value::String(lua.create_string(text)?)]))?;
    Ok(())
}

fn show_command_help(lua: &Lua, ctx: &WorldRef, service: &str) -> mlua::Result<()> {
    let mut aliases = Vec::new();
    let commands = ctx.borrow().nodes.class_ids("TextChatCommand");
    for id in commands {
        if !ctx.borrow().nodes.is_live(&id) || !world::is_inside(ctx, &id, service)
            || ["Enabled", "AutocompleteVisible"].iter()
                .any(|key| world::stored_property(ctx, &id, key) == Some(Json::Bool(false))) {
            continue;
        }
        for key in ["PrimaryAlias", "SecondaryAlias"] {
            if let Some(Json::String(alias)) = world::stored_property(ctx, &id, key) {
                if !alias.is_empty() && alias.len() <= 128 && !alias.contains(['<', '>', '\n', '\r']) {
                    aliases.push(alias);
                }
            }
        }
        if aliases.len() >= 128 { break; }
    }
    aliases.sort_unstable();
    aliases.dedup();
    let text = format!("Chat commands: {}", aliases.join(", "));
    command_reply(lua, ctx, service, &text)
}

// Switching the input bar never creates a private channel, grants membership,
// or resends the command's arguments as an ordinary chat message.
fn choose_default_channel(ctx: &WorldRef, service: &str, whisper: Option<&str>) -> Option<String> {
    let me = local_user_id(ctx)?;
    let channels = ctx.borrow().first_child_named(service, "TextChannels")?;
    let (channel, recipient) = if let Some(query) = whisper {
        let player = command_player(ctx, query)?;
        let other = super::services::player_user_id(ctx, &player);
        if other <= 0 || other == me { return None; }
        let world = ctx.borrow();
        let channel = world.first_child_named(&channels, &format!("RBXWhisper:{me}_{other}"))
            .or_else(|| world.first_child_named(&channels, &format!("RBXWhisper:{other}_{me}")))?;
        (channel, Some(other))
    } else {
        let player = super::services::live_local_player(&ctx.borrow())?.to_owned();
        if world::get_property(ctx, &player, "Neutral").ok()?.as_bool()? { return None; }
        let color = world::stored_property(ctx, &player, "TeamColor").or_else(|| {
            let team = wire_ref(&world::stored_property(ctx, &player, "Team")?)?;
            world::stored_property(ctx, &team, "TeamColor")
        })?;
        let name = format!("RBXTeam{}", super::sequences::brick_name(&color)?);
        (ctx.borrow().first_child_named(&channels, &name)?, None)
    };
    if !world::is_a(ctx, &channel, "TextChannel")
        || ctx.borrow().nodes.server_owned(&channel) != Some(true) {
        return None;
    }
    let source = local_text_source(ctx, &channel)?;
    if ctx.borrow().nodes.server_owned(&source) != Some(true)
        || !world::get_property(ctx, &source, "CanSend").ok()?.as_bool()? {
        return None;
    }
    if let Some(other) = recipient {
        let mut found = false;
        for child in world::children(ctx, &channel) {
            if !world::is_a(ctx, &child, "TextSource") || child == source { continue; }
            if found || ctx.borrow().nodes.server_owned(&child) != Some(true)
                || source_user_id(ctx, &child)? != other {
                return None;
            }
            found = true;
        }
        if !found { return None; }
    }
    Some(channel)
}

fn builtin_command(lua: &Lua, ctx: &WorldRef, service: &str, id: &str, text: &str) -> mlua::Result<()> {
    let Some(folder) = ctx.borrow().first_child_named(service, "TextChatCommands") else { return Ok(()) };
    if ctx.borrow().nodes.live_parent(id).as_deref() != Some(folder.as_str()) { return Ok(()); }
    let mute = match node_name(ctx, id).as_str() {
        "RBXEmoteCommand" => {
            let Some((_, name)) = text.split_once(' ') else { return Ok(()) };
            let name = name.trim();
            if !name.is_empty() {
                super::avatar::chat_emote(lua, ctx, name)?;
            }
            return Ok(());
        }
        command @ ("RBXTeamCommand" | "RBXWhisperCommand") => {
            let query = if command == "RBXWhisperCommand" {
                let Some((_, query)) = text.split_once(' ') else { return Ok(()) };
                Some(query)
            } else { None };
            let Some(input) = ctx.borrow().first_child_of_class(service, "ChatInputBarConfiguration")
                else { return Ok(()) };
            if let Some(channel) = choose_default_channel(ctx, service, query) {
                world::set_property(lua, ctx, &input, "TargetTextChannel", json!({"$ref": channel}))?;
            }
            return Ok(());
        }
        "RBXHelpCommand" => return show_command_help(lua, ctx, service),
        "RBXVersionCommand" => {
            let Some(Value::UserData(item)) =
                super::service_requests::chat_property(lua, ctx, service, "ChatVersion")?
                else { return Ok(()) };
            if super::enums::enum_item_type(&item) == Some("ChatVersion") {
                let name = super::enums::enum_item_name(&item)?;
                command_reply(lua, ctx, service, &format!("Chat version: {name}"))?;
            }
            return Ok(());
        }
        "RBXConsoleCommand" => {
            super::services::set_dev_console_visible(lua, ctx, true);
            return Ok(());
        }
        "RBXClearCommand" => {
            if let Some(state) = states(lua).0.borrow_mut().get_mut(&wk(ctx)) {
                state.log.clear();
            }
            return Ok(());
        }
        "RBXMuteCommand" => true,
        "RBXUnmuteCommand" => false,
        _ => return Ok(()),
    };
    let Some((_, query)) = text.split_once(' ') else { return Ok(()) };
    let Some(player) = command_player(ctx, query) else { return Ok(()) };
    let user = super::services::player_user_id(ctx, &player);
    if user <= 0 || Some(user) == local_user_id(ctx) { return Ok(()); }
    let before = muted(lua, ctx, user);
    {
        let data = states(lua);
        let mut all = data.0.borrow_mut();
        let local = &mut all.entry(wk(ctx)).or_default().muted;
        if mute { local.insert(user); } else { local.remove(&user); }
    }
    // A local unmute cannot remove a host-side restriction.
    if before != muted(lua, ctx, user) {
        let name = if mute { "PlayerMutedEvent" } else { "PlayerUnmutedEvent" };
        let event = lua.named_registry_value::<Value>(&format!("rove.getcore.{name}"))?;
        if let Some(event) = world::instance_id_in(&event, ctx) {
            signals::fire(lua, ctx, &event, "Event", MultiValue::from_vec(vec![world::instance(lua, ctx, &player)?]))?;
        }
    }
    Ok(())
}

fn trigger_commands(lua: &Lua, ctx: &WorldRef, service: &str, source: &str, text: &str)
    -> mlua::Result<CommandRoute>
{
    let mut matches = Vec::new();
    let mut route = CommandRoute::Chat;
    // Resolve every match before firing anything: one consuming command
    // suppresses all pass-through matches, regardless of creation order.
    let commands = ctx.borrow().nodes.class_ids("TextChatCommand");
    for id in commands {
        if !ctx.borrow().nodes.is_live(&id) || !world::is_inside(ctx, &id, service) {
            continue;
        }
        let property = |key| world::stored_property(ctx, &id, key);
        if property("Enabled") == Some(Json::Bool(false)) { continue; }
        let mode = command_mode(property("MatchMode"));
        let Some(alias) = ["PrimaryAlias", "SecondaryAlias"].into_iter().find_map(|key| {
            let value = property(key)?;
            let alias = value.as_str()?;
            matches_alias(text, alias, mode).then(|| alias.to_owned())
        }) else { continue };
        let deliver = property("DeliverMessage") == Some(Json::Bool(true));
        if !deliver {
            // A client-only alias edit must not turn private command arguments
            // into ordinary chat on a server that does not know that alias.
            let replicated = {
                let world = ctx.borrow();
                let received = |key| world::stored_parts(&world, &id, key).1;
                world.nodes.server_owned(&id) == Some(true)
                    && received("Enabled") != Some(Json::Bool(false))
                    && received("DeliverMessage") != Some(Json::Bool(true))
                    && ["PrimaryAlias", "SecondaryAlias"].iter().any(|key| {
                        let Some(value) = received(key) else { return false };
                        let original_mode = command_mode(received("MatchMode"));
                        value.as_str().is_some_and(|a| matches_alias(text, a, original_mode))
                    })
            };
            if replicated {
                route = CommandRoute::Server;
            } else if route == CommandRoute::Chat {
                route = CommandRoute::Local;
            }
        }
        matches.push((id, deliver, alias));
    }
    for (id, deliver, alias) in matches {
        if deliver != (route == CommandRoute::Chat) { continue; }
        if !deliver { builtin_command(lua, ctx, service, &id, text)?; }
        let argument = if deliver { alias.as_str() } else { text };
        signals::fire(lua, ctx, &id, "Triggered", MultiValue::from_vec(vec![
            world::instance(lua, ctx, source)?, Value::String(lua.create_string(argument)?),
        ]))?;
    }
    Ok(route)
}

/// TextChannel:SendAsync(message, metadata). Returns the TextChatMessage.
pub fn send(lua: &Lua, ctx: &WorldRef, channel: &str, args: MultiValue) -> mlua::Result<Value> {
    let mut args = args.into_iter();
    let text = string_arg(lua, args.next(), 1, "SendAsync", true)?;
    let metadata = string_arg(lua, args.next(), 2, "SendAsync", false)?;
    if !descends_from_service(ctx, channel) {
        return Err(error("SendAsync error: TextChannel not a descendant of TextChatService"));
    }
    let service = service_id(ctx).ok_or_else(|| error("SendAsync error: TextChannel not a descendant of TextChatService"))?;
    let server_owned = ctx.borrow().nodes.server_owned(channel).unwrap_or(false);
    let event = SEND_EVENTS
        .iter()
        .copied()
        .find(|event| reflected_signals::has_signature(ctx, "TextChatService", event));
    let (true, true, Some(event)) = (server_owned, live_session(ctx), event) else {
        return Err(error("SendAsync error: TextChannel is not initialized."));
    };
    let source = local_text_source(ctx, channel);
    let can_send = source.as_deref().is_some_and(|s| {
        world::get_property(ctx, s, "CanSend").ok().and_then(|v| v.as_bool()) != Some(false)
    });
    let now = Instant::now();
    let status = local_status(
        text.chars().count(),
        text.trim().is_empty(),
        can_send,
        recent_sends(lua, ctx, now),
    );
    let user = local_user_id(ctx).unwrap_or(0);
    let message = ChatMessage {
        text: text.clone(),
        translation: String::new(),
        prefix_text: String::new(),
        metadata: metadata.clone(),
        message_id: message_id(user, &new_guid()?),
        text_source: source.clone(),
        text_channel: Some(channel.to_owned()),
        timestamp_ms: now_ms(),
        status,
    };
    let instance = world::create_internal_node(lua, ctx, "TextChatMessage", None, message.properties())?;
    if status != STATUS_SENDING {
        record(lua, ctx, "refused", &message);
        return Ok(instance);
    }
    let route = trigger_commands(lua, ctx, &service, source.as_deref().unwrap_or_default(), &text)?;
    match route {
        CommandRoute::Local => return Ok(instance),
        CommandRoute::Server => {} // The server also needs the command, through normal chat transport.
        CommandRoute::Chat => {
            run_incoming_callbacks(lua, ctx, Some(channel), &instance)?;
            signals::fire(lua, ctx, &service, "SendingMessage", MultiValue::from_vec(vec![instance.clone()]))?;
        }
    }
    let escaped = current_place(ctx).is_some_and(|place| ESCAPE_POST_FILTER_PLACES.contains(&place));
    let mut wire = vec![
        Value::String(lua.create_string(&text)?),
        Value::String(lua.create_string(&metadata)?),
        Value::String(lua.create_string(&message.message_id)?),
        world::instance(lua, ctx, source.as_deref().unwrap_or_default())?,
        world::instance(lua, ctx, channel)?,
        Value::Boolean(false), // verified: only the chat bar's own typing is
        Value::Boolean(escaped),
        Value::String(lua.create_string("")?), // presetId
        Value::String(lua.create_string("")?), // presetChatVersion
    ];
    wire.truncate(match event {
        "ClientToServerMessageReplicateSignalV4" => 9,
        "ClientToServerMessageReplicateSignalV3" => 7,
        _ => 5,
    });
    reflected_signals::queue_typed(lua, ctx, &service, "TextChatService", event, wire)?;
    {
        let all = states(lua);
        let mut all = all.0.borrow_mut();
        all.entry(wk(ctx)).or_default().sent.push_back(now);
    }
    if route == CommandRoute::Chat {
        record(lua, ctx, "sent", &message);
    }
    Ok(instance)
}

/// TextChannel:DisplaySystemMessage(systemMessage, metadata): a message only
/// this client sees, delivered like a received one.
fn display_system_message(lua: &Lua, ctx: &WorldRef, channel: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let mut args = args.into_iter();
    let text = string_arg(lua, args.next(), 1, "DisplaySystemMessage", true)?;
    let metadata = string_arg(lua, args.next(), 2, "DisplaySystemMessage", false)?;
    if !descends_from_service(ctx, channel) {
        return Err(error("DisplaySystemMessage error: TextChannel not a descendant of TextChatService"));
    }
    let message = ChatMessage {
        text,
        translation: String::new(),
        prefix_text: String::new(),
        metadata,
        message_id: new_guid()?,
        text_source: None,
        text_channel: Some(channel.to_owned()),
        timestamp_ms: now_ms(),
        status: STATUS_SUCCESS,
    };
    let instance = world::create_internal_node(lua, ctx, "TextChatMessage", None, message.properties())?;
    run_incoming_callbacks(lua, ctx, Some(channel), &instance)?;
    if let Some(service) = service_id(ctx) {
        if let Value::Function(callback) = callback_members::assigned(lua, &service, "OnChatWindowAdded")? {
            display_style(lua, ctx, &service, &instance, None, callback)?;
        }
    }
    signals::fire(lua, ctx, channel, "MessageReceived", MultiValue::from_vec(vec![instance.clone()]))?;
    if let Some(service) = service_id(ctx) {
        signals::fire(lua, ctx, &service, "MessageReceived", MultiValue::from_vec(vec![instance.clone()]))?;
    }
    record(lua, ctx, "system", &message);
    Ok(MultiValue::from_vec(vec![instance]))
}

fn send_getter(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if class_of(ctx, id).as_deref() != Some("TextChannel") {
        return Ok(None);
    }
    let weak = Rc::downgrade(ctx);
    let channel = id.to_owned();
    let begin = lua.create_function(move |lua, args: MultiValue| {
        let ctx = weak.upgrade().ok_or_else(|| error("world has been released"))?;
        send(lua, &ctx, &channel, args)
    })?;
    // A yielding function: the caller resumes with the message on the
    // scheduler's next pass, as the client's resume callback does. The task
    // library and coroutine functions are the engine's own, taken here, so a
    // script replacing its globals changes nothing.
    let factory: Function = lua
        .load("local defer, running, yield, yieldable = task.defer, coroutine.running, coroutine.yield, coroutine.isyieldable; return function(begin) return function(self, ...) local message = begin(...); if not yieldable() then return message end; defer(running()); yield(); return message end end").set_name("=[C]")
        .eval()?;
    Ok(Some(Value::Function(factory.call::<Function>(begin)?)))
}

// Only a newly created, client-owned service needs this hierarchy. Replicated
// services receive their own channels, participants, and commands from the place.
pub(super) fn initialize_local_service(lua: &Lua, ctx: &WorldRef, service: &str) -> mlua::Result<()> {
    let child = |parent: &str, class: &str, name: &str, fields: Map<String, Json>| {
        let object = world::create_initialized_instance(
            lua, ctx, class, Some(parent), Some((name, fields)), None,
        )?;
        world::instance_id(&object).ok_or_else(|| error("missing chat instance"))
    };
    let channels = child(service, "Folder", "TextChannels", Map::new())?;
    let channel = |name| child(&channels, "TextChannel", name, Map::from_iter([
        ("IsDefaultTextChannel".into(), Json::Bool(true)),
    ]));
    let general = channel("RBXGeneral")?;
    channel("RBXSystem")?;
    let commands = child(service, "Folder", "TextChatCommands", Map::new())?;
    for (name, primary, secondary) in [
        ("RBXClearCommand", "/clear", "/cls"),
        ("RBXConsoleCommand", "/console", ""),
        ("RBXEmoteCommand", "/emote", "/e"),
        ("RBXHelpCommand", "/help", "/?"),
        ("RBXMuteCommand", "/mute", "/m"),
        ("RBXTeamCommand", "/team", "/t"),
        ("RBXUnmuteCommand", "/unmute", "/um"),
        ("RBXVersionCommand", "/version", "/v"),
        ("RBXWhisperCommand", "/whisper", "/w"),
    ] {
        child(&commands, "TextChatCommand", name, Map::from_iter([
            ("PrimaryAlias".into(), json!(primary)),
            ("SecondaryAlias".into(), json!(secondary)),
        ]))?;
    }
    for kind in ["ChatWindowConfiguration", "ChatInputBarConfiguration",
                 "ChannelTabsConfiguration", "BubbleChatConfiguration"] {
        let object = world::create_internal_instance(lua, ctx, kind, Some(service))?;
        if kind == "ChatInputBarConfiguration" {
            let id = world::instance_id(&object).ok_or_else(|| error("missing chat input bar"))?;
            world::set_property(lua, ctx, &id, "TargetTextChannel", json!({"$ref": general}))?;
        }
    }
    Ok(())
}

/// The input bar's channel before anything sets it. A real client's chat
/// (the ExperienceChat CoreScript) points it at TextChannels.RBXGeneral once
/// that channel exists (read on a real 0.751 client, 23 Dec 2026: Work at a
/// Pizza Place's bar reads RBXGeneral though the server never sends it). A
/// value the place or a script set, nil included, is kept.
fn target_channel_getter(lua: &Lua, ctx: &WorldRef, id: &str, _key: &str) -> mlua::Result<Option<Value>> {
    if class_of(ctx, id).as_deref() != Some("ChatInputBarConfiguration")
        || world::stored_property(ctx, id, "TargetTextChannel").is_some()
    {
        return Ok(None);
    }
    let general = {
        let world = ctx.borrow();
        world.nodes.live_parent(id)
            .filter(|parent| world.nodes.class_name(parent) == Some("TextChatService"))
            .and_then(|service| world.first_child_named(&service, "TextChannels"))
            .and_then(|folder| world.first_child_named(&folder, "RBXGeneral"))
            .filter(|channel| world.nodes.class_name(channel) == Some("TextChannel"))
    };
    general.map(|channel| world::instance(lua, ctx, &channel)).transpose()
}

fn user_id_getter(_lua: &Lua, ctx: &WorldRef, id: &str, _key: &str) -> mlua::Result<Option<Value>> {
    if class_of(ctx, id).as_deref() != Some("TextSource") {
        return Ok(None);
    }
    Ok(Some(Value::Number(source_user_id(ctx, id).unwrap_or(0) as f64)))
}

fn derive_message_properties(
    lua: &Lua, ctx: &WorldRef, window: &str, _: MultiValue,
) -> mlua::Result<MultiValue> {
    let mut properties = Map::new();
    for key in ["FontFace", "TextColor3", "TextSize", "TextStrokeColor3", "TextStrokeTransparency"] {
        let value = world::get_property(ctx, window, key).or_else(|err| {
            if err.to_string().contains("unavailable in snapshot") {
                super::reflection::missing_property_value(ctx, window, key).ok_or(err)
            } else {
                Err(err)
            }
        })?;
        properties.insert(key.into(), value);
    }
    for key in ["Text", "PrefixText", "Translation"] {
        properties.insert(key.into(), json!(""));
    }
    properties.insert("PrefixTextProperties".into(), Json::Null);
    let message = world::create_internal_node(lua, ctx, "ChatWindowMessageProperties", None, properties)?;
    Ok(MultiValue::from_vec(vec![message]))
}

pub fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    world::register_method(ctx, "TextChatService", "DisplayBubble", display_bubble);
    world::register_method(ctx, "ChatWindowConfiguration", "DeriveNewMessageProperties", derive_message_properties);
    world::register_getter(ctx, "SendAsync", send_getter);
    world::register_method(ctx, "TextChannel", "DisplaySystemMessage", display_system_message);
    world::register_keyed_getter(ctx, "UserId", user_id_getter);
    world::register_class_keyed_getter(ctx, "ChatInputBarConfiguration", "TargetTextChannel", target_channel_getter);
    let weak = Rc::downgrade(ctx);
    // getchatlog([limit]): the chat this client saw, oldest first, as tables
    // {kind, time, channel, from, display_name, user_id, text, prefix, status,
    // message_id}. kind is received, sent, refused, system or legacy.
    // getchatlog([limit [, options]]): with a history folder, the account's
    // kept history for this place (options.place_id for another place,
    // options.all_places for every one, options.since in Unix seconds),
    // up to HISTORY_KEEP messages; without one, this session's last 200.
    let getchatlog = lua.create_function(move |lua, (limit, options): (Option<f64>, Option<mlua::Table>)| {
        let ctx = weak.upgrade().ok_or_else(|| error("world has been released"))?;
        let since = options.as_ref().map(|o| o.get::<Option<f64>>("since")).transpose()?.flatten().filter(|n| n.is_finite());
        let place_option = options.as_ref().map(|o| o.get::<Option<f64>>("place_id")).transpose()?.flatten().filter(|n| n.is_finite() && *n > 0.0).map(|n| n as i64);
        let all_places = options.as_ref().map(|o| o.get::<Option<bool>>("all_places")).transpose()?.flatten() == Some(true);
        let place = place_option.or_else(|| current_place(&ctx));
        let entries = match (history_root(), local_user_id(&ctx)) {
            (Some(root), Some(user)) if all_places || place.is_some() => {
                let limit = limit.filter(|n| n.is_finite() && *n >= 1.0).map_or(HISTORY_KEEP, |n| (n as usize).min(HISTORY_KEEP));
                read_history(&root, user, if all_places { None } else { place }, since, limit)
            }
            _ => {
                let limit = limit.filter(|n| n.is_finite() && *n >= 1.0).map_or(LOG_LIMIT, |n| (n as usize).min(LOG_LIMIT));
                chat_log(lua, &ctx, LOG_LIMIT)
                    .into_iter()
                    .filter(|e| since.is_none_or(|since| e["time"].as_f64().is_some_and(|t| t >= since)))
                    .collect::<Vec<_>>()
                    .split_off_last(limit)
            }
        };
        values::from_json(lua, &Json::Array(entries))
    })?;
    super::closures::mark_executor_closure(lua, &getchatlog)?;
    lua.globals().set("getchatlog", getchatlog)?;
    let _ = states(lua);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_host::{
        remotes,
        scheduler::{self, Scheduler, SchedulerRef},
        world::World,
    };
    use std::cell::RefCell;

    const ME: i64 = 12093424022;
    const OTHER: i64 = 11883406876;

    // A live session's world: TextChatService/TextChannels/RBXGeneral with a
    // TextSource for us and one for another player, as the server sends it
    // (UserIdReplicated, CanSend), and the server schema's V4 signature.
    fn runtime() -> (Lua, WorldRef, SchedulerRef) {
        runtime_with_nodes(vec![])
    }

    fn runtime_with_nodes(extra: Vec<Json>) -> (Lua, WorldRef, SchedulerRef) {
        let mut snapshot = json!({"version":1,"sequence":3,"persistent":true,
            "services":{"TextChatService":"tcs","Players":"players"},
            "local_player":"me",
            "class_event_signatures":{"TextChatService":{
                "ClientToServerMessageReplicateSignalV4":[2,2,2,28,28,9,9,2,2]}},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","server_owned":true,"properties":{}},
                {"id":"players","class_name":"Players","name":"Players","parent":"game","server_owned":true,"properties":{}},
                {"id":"me","class_name":"Player","name":"EvXx4149385","parent":"players","server_owned":true,"properties":{"UserId":ME,"DisplayName":"Ev"}},
                {"id":"them","class_name":"Player","name":"RavenPaws72","parent":"players","server_owned":true,"properties":{"UserId":OTHER,"DisplayName":"Raven"}},
                {"id":"tcs","class_name":"TextChatService","name":"TextChatService","parent":"game","server_owned":true,"properties":{}},
                {"id":"folder","class_name":"Folder","name":"TextChannels","parent":"tcs","server_owned":true,"properties":{}},
                {"id":"cmd","class_name":"TextChatCommand","name":"Wave","parent":"tcs","server_owned":true,"properties":{"PrimaryAlias":"/wave"}},
                {"id":"general","class_name":"TextChannel","name":"RBXGeneral","parent":"folder","server_owned":true,"properties":{}},
                {"id":"system","class_name":"TextChannel","name":"RBXSystem","parent":"folder","server_owned":true,"properties":{}},
                {"id":"src_me","class_name":"TextSource","name":"EvXx4149385","parent":"general","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":true}},
                {"id":"src_them","class_name":"TextSource","name":"RavenPaws72","parent":"general","server_owned":true,"properties":{"UserIdReplicated":OTHER,"CanSend":true}},
                {"id":"sys_me","class_name":"TextSource","name":"EvXx4149385","parent":"system","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":false}}
            ]});
        snapshot["nodes"].as_array_mut().unwrap().extend(extra);
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(Scheduler::new()));
        scheduler::install(&lua, &sched).unwrap();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        (lua, ctx, sched)
    }

    fn step(lua: &Lua, sched: &SchedulerRef) {
        let report = scheduler::step(lua, sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    fn sent(ctx: &WorldRef) -> Vec<Json> {
        ctx.borrow()
            .effects
            .get("remote_server_events")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn message_ids_are_the_user_id_and_a_braced_guid() {
        let guid = new_guid().unwrap();
        assert_eq!(guid.len(), 38);
        assert!(guid.starts_with('{') && guid.ends_with('}'));
        assert_eq!(guid.as_bytes()[15], b'4');
        assert!(guid[1..37].chars().all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase()));
        assert_eq!(message_id(ME, "{A}"), "12093424022-{A}");
    }

    #[test]
    fn local_refusals_follow_roblox_limits() {
        assert_eq!(local_status(5, false, true, 0), STATUS_SENDING);
        assert_eq!(local_status(200, false, true, 9), STATUS_SENDING);
        assert_eq!(local_status(201, false, true, 0), STATUS_TOO_LONG);
        assert_eq!(local_status(5, false, true, 10), STATUS_FLOODCHECKED);
        assert_eq!(local_status(5, false, false, 0), STATUS_NO_PERMISSION);
        assert_eq!(local_status(3, true, true, 0), STATUS_UNKNOWN);
    }

    #[test]
    fn decodes_the_servers_v2_dictionary_in_either_encoding() {
        let pairs = json!({"$remote_map":[
            ["text","hello there"],["translation",""],["prefixText","<font color='#F5CD30'>Raven</font>"],
            ["metadata",""],["messageId","11883406876-{0F8FAD5B-D9CB-469F-A165-70867728950E}"],
            ["textSource",{"$ref":"src_them"}],["textChannel",{"$ref":"general"}],
            ["timestamp",1764950000123i64],["status",{"$enum":{"type":"TextChatMessageStatus","value":2}}],
            ["forModeration",false],["wasRewritten",false]]});
        let m = decode_incoming("ServerToClientMessageReplicateSignalV2", &[pairs]).unwrap();
        assert_eq!(m.text, "hello there");
        assert_eq!(m.prefix_text, "<font color='#F5CD30'>Raven</font>");
        assert_eq!(m.text_source.as_deref(), Some("src_them"));
        assert_eq!(m.text_channel.as_deref(), Some("general"));
        assert_eq!(m.timestamp_ms, 1764950000123);
        assert_eq!(m.status, STATUS_SUCCESS);
        let object = json!({"text":{"$bytes_hex":"6869"},"status":5,"timestamp":1764950000,"textChannel":{"$ref":"general"}});
        let m = decode_incoming("ServerToClientMessageReplicateSignalV2", &[object]).unwrap();
        assert_eq!((m.text.as_str(), m.status, m.timestamp_ms), ("hi", STATUS_FLOODCHECKED, 1764950000000));
        let v1 = [json!("yo"), json!(""), json!(""), json!("id"), Json::Null, json!({"$ref":"general"}), json!(1764950000123i64), json!(2)];
        let m = decode_incoming("ServerToClientMessageReplicateSignal", &v1).unwrap();
        assert_eq!((m.text.as_str(), m.text_source.is_none()), ("yo", true));
        assert!(decode_incoming("ServerToClientMessageReplicateSignalV2", &[json!("nope")]).is_err());
        assert!(decode_incoming("ServerToClientMessageReplicateSignalV2", &[json!({"text":"x","status":12})]).is_err());
        assert!(decode_incoming("ServerToClientMessageReplicateSignal", &v1[..7]).is_err());
    }

    #[test]
    fn decodes_the_payload_a_live_server_sent() {
        // The server's answer to alt01's "hi" in Natural Disaster Survival
        // (5 Dec 2026): the account may not chat, so InvalidPrivacySettings
        // and an empty text, and it reached no one else.
        let live = json!([["presetId",""],["chatActionType",""],["rewrittenText",""],["isHiddenMessage",false],
            ["rewrittenTranslation",""],["originalText",""],
            ["status",{"$enum":{"type":"TextChatMessageStatus","name":"InvalidPrivacySettings","value":6}}],
            ["textSource",{"$ref":"src_me"}],["wasRewritten",false],["timestamp",1796500227997i64],
            ["textChannel",{"$ref":"general"}],["messageId","12093424022-{995DAB53-F5E0-4740-BE84-725023F524E1}"],
            ["prefixText","EvXx4149385:"],["presetChatVersion",""],["metadata",""],["translation",""],
            ["forModeration",false],["text",""]]);
        let m = decode_incoming("ServerToClientMessageReplicateSignalV2", &[live]).unwrap();
        assert_eq!(m.status, 6);
        assert_eq!(m.text, "");
        assert_eq!(m.prefix_text, "EvXx4149385:");
        assert_eq!(m.message_id, "12093424022-{995DAB53-F5E0-4740-BE84-725023F524E1}");
        assert_eq!((m.text_source.as_deref(), m.text_channel.as_deref()), (Some("src_me"), Some("general")));
        assert_eq!(m.timestamp_ms, 1796500227997);
    }

    #[test]
    fn replicated_chat_settings_take_precedence_over_client_defaults() {
        let (lua, ctx, _sched) = runtime();
        for key in ["CreateDefaultCommands", "CreateDefaultTextChannels"] {
            world::set_engine_property(&ctx, "tcs", key, json!(false), None).unwrap();
        }
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            assert(not chat.CreateDefaultCommands and not chat.CreateDefaultTextChannels)
            assert(not chat:FindFirstChild("TextChatCommands"))
            assert(#chat.TextChannels:GetChildren() == 2)
            assert(chat.TextChannels.RBXGeneral:FindFirstChildOfClass("TextSource"))
        "#).exec().unwrap();
    }

    #[test]
    fn command_alias_boundaries_follow_the_selected_mode() {
        assert!(matches_alias("/E dance", "/e", 0));
        assert!(!matches_alias("/emote", "/e", 0));
        assert!(!matches_alias("/e\tdance", "/e", 0));
        assert!(matches_alias("a", "A", 0));
        assert!(!matches_alias("a", "A", 1));
        assert!(matches_alias("WaVe", "wave", 1));
        assert!(!matches_alias("wave hi", "wave", 1));
        assert!(matches_alias("waves\tWAVE!", "wave", 2));
        assert!(!matches_alias("hi,wave!", "wave", 2));
        assert!(!matches_alias("a!", "a", 2));
        assert!(matches_alias("hi é.", "é", 2));
        for mode in 0..=2 {
            assert!(!matches_alias("hello", "", mode));
        }
    }

    #[test]
    fn channel_commands_require_permitted_membership_and_the_right_recipient() {
        let (lua, ctx, sched) = runtime_with_nodes(vec![
            json!({"id":"bar","class_name":"ChatInputBarConfiguration","name":"Bar","parent":"tcs","properties":{"TargetTextChannel":{"$ref":"general"}}}),
            json!({"id":"team","class_name":"TextChannel","name":"RBXTeamBright red","parent":"folder","server_owned":true,"properties":{}}),
            json!({"id":"red","class_name":"TextSource","name":"Me","parent":"team","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":true}}),
            json!({"id":"whisper","class_name":"TextChannel","name":format!("RBXWhisper:{OTHER}_{ME}"),"parent":"folder","server_owned":true,"properties":{}}),
            json!({"id":"sender","class_name":"TextSource","name":"Me","parent":"whisper","server_owned":true,"properties":{"UserIdReplicated":ME,"CanSend":false}}),
            json!({"id":"recipient","class_name":"TextSource","name":"Other","parent":"whisper","server_owned":true,"properties":{"UserIdReplicated":OTHER,"CanSend":true}}),
        ]);
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local folder = Instance.new("Folder", chat)
            folder.Name = "TextChatCommands"
            for name, alias in pairs({Team="/t", Whisper="/w"}) do
                local cmd = Instance.new("TextChatCommand", folder)
                cmd.Name = "RBX" .. name .. "Command"
                cmd.PrimaryAlias = alias
            end
            function choose(text)
                task.spawn(function() chat.TextChannels.RBXGeneral:SendAsync(text) end)
            end
        "#).exec().unwrap();
        let check = |text: &str, target: &str| {
            lua.globals().get::<Function>("choose").unwrap().call::<()>(text).unwrap();
            for _ in 0..3 { step(&lua, &sched); }
            let channel = world::get_property(&ctx, "bar", "TargetTextChannel").unwrap();
            assert_eq!(channel["$ref"], target, "{text}");
        };
        world::set_engine_property(&ctx, "me", "TeamColor", json!({"$brickcolor":21}), None).unwrap();
        world::set_engine_property(&ctx, "me", "Neutral", json!(true), None).unwrap();
        check("/t", "general");
        world::set_engine_property(&ctx, "me", "Neutral", json!(false), None).unwrap();
        check("/t", "team");
        check("/w Raven", "team");
        world::set_engine_property(&ctx, "sender", "CanSend", json!(true), None).unwrap();
        world::set_engine_property(&ctx, "recipient", "UserIdReplicated", json!(42), None).unwrap();
        check("/w @RavenPaws72", "team");
        world::set_engine_property(&ctx, "recipient", "UserIdReplicated", json!(OTHER), None).unwrap();
        check("/w Raven", "whisper");
        assert!(sent(&ctx).is_empty());
    }

    #[test]
    fn chat_emote_waits_for_clip_and_skips_replaced_character() {
        for replaced in [false, true] {
            let (lua, ctx, sched) = runtime();
            lua.load(r#"
                local chat = game:GetService("TextChatService")
                local folder = Instance.new("Folder", chat)
                folder.Name = "TextChatCommands"
                local cmd = Instance.new("TextChatCommand", folder)
                cmd.Name = "RBXEmoteCommand"
                cmd.PrimaryAlias = "/emote"
                cmd.SecondaryAlias = "/e"
                rig = Instance.new("Model", game)
                h = Instance.new("Humanoid", rig)
                Instance.new("Animator", h)
                local d = Instance.new("HumanoidDescription", h)
                d:SetEmotes({["Hello World"]={1234}})
                function command(text)
                    task.spawn(function() chat.TextChannels.RBXGeneral:SendAsync(text) end)
                end
            "#).exec().unwrap();
            let rig = world::instance_id(&lua.globals().get::<Value>("rig").unwrap()).unwrap();
            world::set_engine_property(&ctx, "me", "Character", json!({"$ref":rig}), None).unwrap();
            lua.load(if replaced { "command('/emote Hello World')" } else { "command('/e hello world')" }).exec().unwrap();
            for _ in 0..3 { step(&lua, &sched); }
            lua.load("assert(#h:GetPlayingAnimationTracks()==0)").exec().unwrap();
            if replaced {
                world::set_engine_property(&ctx, "me", "Character", Json::Null, None).unwrap();
            }
            crate::rust_host::playback::complete_animation_requests(&lua, &json!([{
                "reference":"rbxassetid://1234",
                "clip":{"version":1,"kind":"KeyframeSequence","length":1.0,"looped":false,
                    "priority":1000,"keyframes":[
                        {"time":0.0,"name":"Start","markers":[],"poses":[]},
                        {"time":1.0,"name":"End","markers":[],"poses":[]}
                    ]}
            }])).unwrap();
            let report = scheduler::step(&lua, &sched, Instant::now() + Duration::from_millis(100), Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            if replaced {
                lua.load("assert(#h:GetPlayingAnimationTracks()==0)").exec().unwrap();
            } else {
                lua.load(r#"
                    local tracks = h:GetPlayingAnimationTracks()
                    assert(#tracks==1 and tracks[1].Animation.Name=="Hello World")
                    assert(tracks[1].Priority==Enum.AnimationPriority.Action)
                "#).exec().unwrap();
            }
            assert!(sent(&ctx).is_empty());
        }
    }

    #[test]
    fn version_aliases_report_effective_chat_version_locally() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local folder = Instance.new("Folder", chat)
            folder.Name = "TextChatCommands"
            local cmd = Instance.new("TextChatCommand", folder)
            cmd.Name = "RBXVersionCommand"
            cmd.PrimaryAlias = "/version"
            cmd.SecondaryAlias = "/v"
            replies = {}
            chat.TextChannels.RBXSystem.MessageReceived:Connect(function(m)
                assert(m.TextSource == nil)
                table.insert(replies, m.Text)
            end)
            function ask(alias)
                task.spawn(function() chat.TextChannels.RBXGeneral:SendAsync(alias) end)
            end
            ask("/version")
        "#).exec().unwrap();
        for _ in 0..4 { step(&lua, &sched); }
        world::set_engine_property(&ctx, "tcs", "ChatVersion", json!({
            "$enum":{"type":"ChatVersion","name":"LegacyChatService","value":0}
        }), None).unwrap();
        lua.load("ask('/v')").exec().unwrap();
        for _ in 0..4 { step(&lua, &sched); }
        lua.load(r#"
            assert(#replies == 2)
            assert(replies[1] == "Chat version: TextChatService", replies[1])
            assert(replies[2] == "Chat version: LegacyChatService", replies[2])
        "#).exec().unwrap();
        assert!(sent(&ctx).is_empty());
    }

    #[test]
    fn help_and_console_commands_use_system_channel_and_starter_gui_state() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local folder = Instance.new("Folder", chat)
            folder.Name = "TextChatCommands"
            for name, alias in pairs({Help="/help", Console="/console", Disabled="/off", Hidden="/hidden"}) do
                local cmd = Instance.new("TextChatCommand", folder)
                cmd.Name = "RBX" .. name .. "Command"
                cmd.PrimaryAlias = alias
                cmd.Enabled = name ~= "Disabled"
                cmd.AutocompleteVisible = name ~= "Hidden"
            end
            chat.TextChannels.RBXSystem.MessageReceived:Connect(function(m) helpText = m.Text end)
            task.spawn(function()
                chat.TextChannels.RBXGeneral:SendAsync("/help")
                chat.TextChannels.RBXGeneral:SendAsync("/console")
            end)
        "#).exec().unwrap();
        for _ in 0..4 { step(&lua, &sched); }
        lua.load(r#"
            assert(helpText == "Chat commands: /console, /help, /wave", tostring(helpText))
            assert(game:GetService("StarterGui"):GetCore("DevConsoleVisible"))
        "#).exec().unwrap();
        assert!(sent(&ctx).is_empty());
    }

    #[test]
    fn mute_commands_filter_incoming_messages_and_clear_only_session_history() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local folder = Instance.new("Folder", chat)
            folder.Name = "TextChatCommands"
            for name, alias in pairs({Mute="/mute", Unmute="/unmute", Clear="/clear"}) do
                local command = Instance.new("TextChatCommand", folder)
                command.Name = "RBX" .. name .. "Command"
                command.PrimaryAlias = alias
            end
            events = {}
            local gui = game:GetService("StarterGui")
            gui:GetCore("PlayerMutedEvent").Event:Connect(function(p) table.insert(events, "mute:" .. p.Name) end)
            gui:GetCore("PlayerUnmutedEvent").Event:Connect(function(p) table.insert(events, "unmute:" .. p.Name) end)
            chat.MessageReceived:Connect(function(m) table.insert(events, m.Text) end)
            function command(text)
                task.spawn(function() chat.TextChannels.RBXGeneral:SendAsync(text) end)
            end
        "#).exec().unwrap();
        let command = |text: &str| {
            lua.globals().get::<Function>("command").unwrap().call::<()>(text).unwrap();
            for _ in 0..3 { step(&lua, &sched); }
        };
        let receive = |text: &str| {
            deliver(&lua, &ctx, &ChatMessage {
                text: text.into(), translation: String::new(), prefix_text: String::new(),
                metadata: String::new(), message_id: text.into(), timestamp_ms: now_ms(),
                text_source: Some("src_them".into()), text_channel: Some("general".into()),
                status: STATUS_SUCCESS,
            }).unwrap();
            step(&lua, &sched);
        };
        command("/mute raven");
        command("/mute @RavenPaws72");
        receive("hidden");
        assert!(chat_log(&lua, &ctx, 10).is_empty());
        command("/unmute ravenpaws72");
        receive("shown");
        assert_eq!(chat_log(&lua, &ctx, 10).len(), 1);
        command("/clear");
        assert!(chat_log(&lua, &ctx, 10).is_empty());
        assert!(sent(&ctx).is_empty());
        let events: Vec<String> = lua.globals().get("events").unwrap();
        assert_eq!(events, ["mute:RavenPaws72", "unmute:RavenPaws72", "shown"]);
        ctx.borrow_mut().snapshot["client_api"] = json!({"mutedUserIds":{(ME.to_string()):[OTHER]}});
        command("/unmute Raven");
        receive("still hidden");
        assert!(chat_log(&lua, &ctx, 10).is_empty());
    }

    #[test]
    fn server_commands_send_once_but_client_only_aliases_stay_local() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local channel = chat.TextChannels.RBXGeneral
            commands = {}
            chat.Wave.Triggered:Connect(function(_, text) table.insert(commands, text) end)
            chat.SendingMessage:Connect(function() leaked = true end)
            task.spawn(function()
                channel:SendAsync("/wave one")
                chat.Wave.SecondaryAlias = "/local"
                channel:SendAsync("/local two")
                channel:SendAsync("/wave three")
            end)
        "#).exec().unwrap();
        for _ in 0..5 { step(&lua, &sched); }
        lua.load("assert(not leaked)").exec().unwrap();
        let commands: Vec<String> = lua.globals().get("commands").unwrap();
        assert_eq!(commands, ["/wave one", "/local two", "/wave three"]);
        let rows = sent(&ctx);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["arguments"][0], "/wave one");
        assert_eq!(rows[1]["arguments"][0], "/wave three");
        assert!(chat_log(&lua, &ctx, 10).is_empty());
    }

    #[test]
    fn local_commands_consume_before_chat_and_pass_through_aliases_keep_authored_case() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local channel = chat.TextChannels.RBXGeneral
            seen = {}
            local pass = Instance.new("TextChatCommand", chat)
            pass.PrimaryAlias = "Wave"
            pass.SecondaryAlias = "hello"
            pass.MatchMode = Enum.TextChatCommandMatchMode.WholeWord
            pass.DeliverMessage = true
            pass.Triggered:Connect(function(_, text) table.insert(seen, "alias:" .. text) end)
            local cmd = Instance.new("TextChatCommand", Instance.new("Folder", chat))
            cmd.PrimaryAlias = "/wave"
            cmd.SecondaryAlias = "hello"
            cmd.AutocompleteVisible = false
            cmd.Triggered:Connect(function(source, text)
                assert(source == channel.EvXx4149385)
                table.insert(seen, "local:" .. text)
            end)
            chat.SendingMessage:Connect(function(m) table.insert(seen, "send:" .. m.Text) end)
            task.spawn(function()
                channel:SendAsync("HELLO wave!")
                cmd.Enabled = false
                channel:SendAsync("hello WAVE!")
                cmd.Enabled = true
                cmd.Parent = nil
                pass.MatchMode = Enum.TextChatCommandMatchMode.Exact
                channel:SendAsync("HELLO there")
            end)
        "#).exec().unwrap();
        for _ in 0..6 { step(&lua, &sched); }
        let seen: Vec<String> = lua.globals().get("seen").unwrap();
        assert_eq!(seen, ["local:HELLO wave!", "alias:Wave", "send:hello WAVE!", "send:HELLO there"]);
        assert_eq!(sent(&ctx).len(), 2);
        assert_eq!(chat_log(&lua, &ctx, 10).len(), 2);
    }

    #[test]
    fn send_async_sends_v4_like_the_client_and_returns_a_sending_message() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local tcs = game:GetService("TextChatService")
            local general = tcs.TextChannels.RBXGeneral
            seen = {}
            tcs.OnIncomingMessage = function(m) table.insert(seen, "cb:" .. m.Status.Name) end
            tcs.SendingMessage:Connect(function(m) table.insert(seen, "sending:" .. m.Text) end)
            task.spawn(function()
                local ok, m = pcall(function() return general:SendAsync("hi", "meta") end)
                if not ok then failure = tostring(m) return end
                result = {m.ClassName, m.Text, m.Metadata, m.Status.Name, m.MessageId, m.TextSource == general.EvXx4149385, m.TextChannel == general, typeof(m.Timestamp)}
            end)
        "#).exec().unwrap();
        step(&lua, &sched);
        step(&lua, &sched);
        let failure: Option<String> = lua.load("return failure").eval().unwrap();
        assert!(failure.is_none(), "SendAsync failed: {failure:?}");
        let result: Vec<Value> = lua.load("return result").eval::<mlua::Table>().unwrap().sequence_values().collect::<mlua::Result<_>>().unwrap();
        let s = |i: usize| match &result[i] { Value::String(s) => s.to_str().unwrap().to_string(), v => format!("{v:?}") };
        assert_eq!((s(0), s(1), s(2), s(3)), ("TextChatMessage".into(), "hi".into(), "meta".into(), "Sending".into()));
        assert!(s(4).starts_with("12093424022-{") && s(4).len() == 12 + 38, "{}", s(4));
        assert_eq!((result[5].clone(), result[6].clone()), (Value::Boolean(true), Value::Boolean(true)));
        assert_eq!(s(7), "DateTime");
        let seen: Vec<String> = lua.load("return seen").eval::<Vec<String>>().unwrap();
        assert_eq!(seen, vec!["cb:Sending", "sending:hi"]);
        let rows = sent(&ctx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["node"], "tcs");
        assert_eq!(rows[0]["event"], "ClientToServerMessageReplicateSignalV4");
        let args = rows[0]["arguments"].as_array().unwrap();
        assert_eq!(args[0], "hi");
        assert_eq!(args[1], "meta");
        assert_eq!(args[2], json!(s(4)));
        assert_eq!(args[3], json!({"$ref":"src_me"}));
        assert_eq!(args[4], json!({"$ref":"general"}));
        assert_eq!(&args[5..], &[json!(false), json!(false), json!(""), json!("")]);
        let log = chat_log(&lua, &ctx, 10);
        assert_eq!(log.len(), 1);
        assert_eq!((log[0]["kind"].as_str(), log[0]["text"].as_str(), log[0]["channel"].as_str()), (Some("sent"), Some("hi"), Some("RBXGeneral")));
    }

    #[test]
    fn send_async_refuses_locally_what_the_server_would() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local tcs = game:GetService("TextChatService")
            local general = tcs.TextChannels.RBXGeneral
            statuses = {}
            task.spawn(function() local ok, e = pcall(function()
                for i = 1, 11 do table.insert(statuses, general:SendAsync("msg " .. i).Status.Name) end
                table.insert(statuses, general:SendAsync(string.rep("a", 201)).Status.Name)
                table.insert(statuses, tcs.TextChannels.RBXSystem:SendAsync("x").Status.Name)
                local loose = Instance.new("TextChannel")
                local ok, err = pcall(function() return loose:SendAsync("x") end)
                table.insert(statuses, err)
                local ok2, err2 = pcall(function() return general:SendAsync() end)
                table.insert(statuses, err2)
            end) if not ok then table.insert(statuses, "FAILED: " .. tostring(e)) end end)
        "#).exec().unwrap();
        for _ in 0..20 {
            step(&lua, &sched);
        }
        let statuses: Vec<String> = lua.load("return statuses").eval().unwrap();
        assert_eq!(statuses.len(), 15, "{statuses:?}");
        assert!(statuses[..10].iter().all(|s| s == "Sending"), "{statuses:?}");
        assert_eq!(statuses[10], "Floodchecked");
        assert_eq!(statuses[11], "MessageTooLong");
        assert_eq!(statuses[12], "InvalidTextChannelPermissions");
        assert!(statuses[13].contains("SendAsync error: TextChannel not a descendant of TextChatService"), "{}", statuses[13]);
        assert!(statuses[14].contains("Argument 1 missing or nil"), "{}", statuses[14]);
        assert_eq!(sent(&ctx).len(), 10);
    }

    #[test]
    fn explicit_bubbles_pass_the_target_and_stay_local() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local part = Instance.new("Part")
            chat.OnBubbleAdded = function(m, target)
                assert(target == part and m.Text == "hello" and m.TextSource == nil)
                local style = Instance.new("BubbleChatMessageProperties")
                style.TextSize = 23
                bubble = m
                return style
            end
            chat.BubbleDisplayed:Connect(function(target, m)
                observed = target == part and m == bubble and m.BubbleChatMessageProperties.TextSize == 23
            end)
            chat.MessageReceived:Connect(function() leaked = true end)
            assert(not pcall(function() chat:DisplayBubble(nil, "hello") end))
            assert(not pcall(function() chat:DisplayBubble(part) end))
            assert(select('#', chat:DisplayBubble(part, "hello")) == 0)
        "#).exec().unwrap();
        step(&lua, &sched);
        lua.load("assert(observed and not leaked)").exec().unwrap();
        assert!(sent(&ctx).is_empty());
        let data = states(&lua);
        {
            let mut states = data.0.borrow_mut();
            let bubble = states.get_mut(&wk(&ctx)).unwrap().bubbles.front_mut().unwrap();
            assert_eq!(bubble.label["textSize"].as_f64(), Some(23.));
            bubble.expires = Instant::now();
        }
        render_bubbles(&lua, &ctx, &mut json!({"gui":[]}));
        assert!(data.0.borrow()[&wk(&ctx)].bubbles.is_empty());
    }

    #[test]
    fn server_messages_fire_message_received_with_a_text_chat_message() {
        let (lua, ctx, sched) = runtime();
        lua.load(r#"
            local tcs = game:GetService("TextChatService")
            got = {}
            tcs.OnIncomingMessage = function(m) table.insert(got, "service-cb:" .. m.Text) end
            tcs.TextChannels.RBXGeneral.OnIncomingMessage = function(m) error("boom") end
            tcs.OnBubbleAdded = function(m, target)
                assert(target == nil)
                playerBubble = m.TextSource.UserId
                return Instance.new("BubbleChatMessageProperties")
            end
            tcs.OnChatWindowAdded = function(m) windowText = m.Text end
            tcs.BubbleDisplayed:Connect(function() explicitBubble = true end)
            tcs.TextChannels.RBXGeneral.MessageReceived:Connect(function(m)
                table.insert(got, string.format("channel:%s:%s:%s:%d:%s", m.Text, m.Status.Name, m.TextSource.Name, m.TextSource.UserId, m.PrefixText))
            end)
            tcs.MessageReceived:Connect(function(m) table.insert(got, "service:" .. m.MessageId .. ":" .. m.Timestamp.UnixTimestampMillis) end)
        "#).exec().unwrap();
        let delta = json!({"version":1,"delta":true,"sequence":9,"actions":[
            {"sequence":9,"kind":"event","id":"tcs","name":"ServerToClientMessageReplicateSignalV2","arguments":[{"$remote_map":[
                ["text","hello"],["prefixText","Raven"],["metadata",""],["translation",""],
                ["messageId","11883406876-{X}"],["textSource",{"$ref":"src_them"}],["textChannel",{"$ref":"general"}],
                ["timestamp",1764950000123i64],["status",{"$enum":{"type":"TextChatMessageStatus","value":2}}]]}]}
        ]});
        let report = remotes::process_delta_events(&lua, &ctx, &delta, 3).unwrap();
        assert_eq!(report.rejected_payloads, 0);
        step(&lua, &sched);
        step(&lua, &sched);
        assert_eq!(lua.globals().get::<i64>("playerBubble").unwrap(), OTHER);
        lua.load("assert(windowText == 'hello' and not explicitBubble)").exec().unwrap();
        let got: Vec<String> = lua.load("return got").eval().unwrap();
        assert_eq!(got, vec![
            "service-cb:hello".to_string(),
            format!("channel:hello:Success:RavenPaws72:{OTHER}:Raven"),
            "service:11883406876-{X}:1764950000123".to_string(),
        ]);
        let log = chat_log(&lua, &ctx, 10);
        assert_eq!(log[0]["from"], "RavenPaws72");
        assert_eq!(log[0]["display_name"], "Raven");
        assert_eq!(log[0]["user_id"], OTHER);
        let entries: i64 = lua.load("local l = getchatlog(5); return #l").eval().unwrap();
        assert_eq!(entries, 1);
        let text: String = lua.load("return getchatlog()[1].text").eval().unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn incoming_styles_merge_before_channel_and_listener_delivery() {
        let (lua, _ctx, sched) = runtime();
        lua.load(r#"
            local chat = game:GetService("TextChatService")
            local general = chat.TextChannels.RBXGeneral
            chat.OnIncomingMessage = function(message)
                local props = Instance.new("TextChatMessageProperties")
                props.PrefixText = "[Notice]"
                props.Text = message.Text .. "!"
                return props
            end
            general.OnIncomingMessage = function(message)
                local props = Instance.new("BubbleChatMessageProperties")
                props.Translation = message.PrefixText .. message.Text
                return props
            end
            general.MessageReceived:Connect(function(m) delivered = m.Translation end)
            local msg = general:DisplaySystemMessage("welcome", "notice")
            assert(msg.Text == "welcome!" and msg.PrefixText == "[Notice]")
            assert(msg.Translation == "[Notice]welcome!" and msg.Metadata == "notice")
            assert(msg.BubbleChatMessageProperties.Translation == msg.Translation)
        "#).exec().unwrap();
        step(&lua, &sched);
        assert_eq!(lua.globals().get::<String>("delivered").unwrap(), "[Notice]welcome!");
    }

    #[test]
    fn display_system_message_is_local_and_text_source_user_id_reads_the_replicated_id() {
        let (lua, _ctx, sched) = runtime();
        lua.load(r#"
            local general = game:GetService("TextChatService").TextChannels.RBXGeneral
            got = {}
            general.MessageReceived:Connect(function(m) table.insert(got, m.Text .. ":" .. tostring(m.TextSource) .. ":" .. m.Status.Name) end)
            local m = general:DisplaySystemMessage("welcome")
            table.insert(got, m.ClassName)
            table.insert(got, tostring(general.RavenPaws72.UserId))
        "#).exec().unwrap();
        step(&lua, &sched);
        let got: Vec<String> = lua.load("return got").eval().unwrap();
        // MessageReceived fires deferred, after the calling script goes on.
        assert_eq!(got, vec!["TextChatMessage".to_string(), OTHER.to_string(), "welcome:nil:Success".into()]);
    }

    #[test]
    fn history_is_kept_per_account_and_place_across_sessions_and_trimmed() {
        let root = std::env::temp_dir().join(format!("rove-chat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("ROVE_CHAT_HISTORY_DIR", &root);
        TEST_PLACE.with(|c| c.set(Some(189707)));
        let deliver = |lua: &Lua, ctx: &WorldRef, text: &str, time: i64| {
            let delta = json!({"version":1,"delta":true,"sequence":9,"actions":[
                {"sequence":9,"kind":"event","id":"tcs","name":"ServerToClientMessageReplicateSignalV2","arguments":[{
                    "text":text,"messageId":format!("{OTHER}-{text}"),"textSource":{"$ref":"src_them"},
                    "textChannel":{"$ref":"general"},"timestamp":time,"status":2}]}]});
            remotes::process_delta_events(lua, ctx, &delta, 3).unwrap();
        };
        {
            let (lua, ctx, _) = runtime();
            deliver(&lua, &ctx, "first session", 1764950000000);
        }
        // A new join (a new engine) of the same account and place sees it.
        let (lua, ctx, _) = runtime();
        deliver(&lua, &ctx, "second session", 1764950060000);
        let texts: Vec<String> = lua.load("local out = {} for _, e in getchatlog() do table.insert(out, e.text) end return out").eval().unwrap();
        assert_eq!(texts, vec!["first session".to_string(), "second session".into()]);
        let since: Vec<String> = lua.load("local out = {} for _, e in getchatlog(nil, {since = 1764950030}) do table.insert(out, e.text .. '@' .. e.place_id) end return out").eval().unwrap();
        assert_eq!(since, vec!["second session@189707".to_string()]);
        // Another place is its own file; all_places reads both.
        TEST_PLACE.with(|c| c.set(Some(42)));
        deliver(&lua, &ctx, "elsewhere", 1764950090000);
        let here: i64 = lua.load("return #getchatlog()").eval().unwrap();
        let other: i64 = lua.load("return #getchatlog(nil, {place_id = 189707})").eval().unwrap();
        let all: i64 = lua.load("return #getchatlog(nil, {all_places = true})").eval().unwrap();
        assert_eq!((here, other, all), (1, 2, 3));
        let file = history_path(&root, ME, 189707);
        assert!(file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Trimming keeps the newest messages.
        for i in 0..30 {
            append_line(&file, &json!({"time": 1764960000 + i, "text": format!("m{i}")})).unwrap();
        }
        assert_eq!(trim_history(&file, 5).unwrap(), 5);
        let kept = read_history(&root, ME, Some(189707), None, 100);
        assert_eq!(kept.iter().map(|e| e["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), vec!["m25", "m26", "m27", "m28", "m29"]);
        TEST_PLACE.with(|c| c.set(None));
        std::env::remove_var("ROVE_CHAT_HISTORY_DIR");
        let _ = std::fs::remove_dir_all(&root);
    }

    // What a real 0.751 client reads on TextChatService's configurations
    // (Work at a Pizza Place, 23 Dec 2026). The server sends only what differs
    // from the class default (here BubbleChat's Enabled), so the rest must come
    // from the engine's defaults rather than black and SourceSans.
    #[test]
    fn chat_configurations_answer_the_real_clients_defaults() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game","server_owned":true,"properties":{}}),
            json!({"id":"tcs","class_name":"TextChatService","name":"TextChatService","parent":"game","server_owned":true,"properties":{},"received_creation_complete":true}),
            json!({"id":"folder","class_name":"Folder","name":"TextChannels","parent":"tcs","server_owned":true,"properties":{},"received_creation_complete":true}),
            json!({"id":"general","class_name":"TextChannel","name":"RBXGeneral","parent":"folder","server_owned":true,"properties":{},"received_creation_complete":true}),
        ];
        for class in ["ChatWindowConfiguration", "ChatInputBarConfiguration", "ChannelTabsConfiguration", "BubbleChatConfiguration"] {
            let properties = if class == "BubbleChatConfiguration" { json!({"Enabled": false}) } else { json!({}) };
            nodes.push(json!({"id":class,"class_name":class,"name":class,"parent":"tcs","server_owned":true,
                "properties":properties,"received_creation_complete":true}));
        }
        let snapshot = json!({"version":1,"sequence":3,"services":{"TextChatService":"tcs"},"nodes":nodes});
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(Scheduler::new()));
        scheduler::install(&lua, &sched).unwrap();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            local tcs = game:GetService("TextChatService")
            local window, bar = tcs.ChatWindowConfiguration, tcs.ChatInputBarConfiguration
            local tabs, bubble = tcs.ChannelTabsConfiguration, tcs.BubbleChatConfiguration
            local dark = Color3.fromRGB(25, 27, 29)
            for _, config in {window, bar, tabs} do
                assert(config.BackgroundColor3 == dark, config.ClassName)
                assert(config.AbsoluteSize == Vector2.zero and config.AbsolutePosition == Vector2.zero, config.ClassName)
            end
            assert(window.TextColor3 == Color3.new(1, 1, 1) and bar.TextColor3 == Color3.new(1, 1, 1))
            assert(bar.PlaceholderColor3 == Color3.fromRGB(178, 178, 178))
            assert(tabs.TextColor3 == Color3.fromRGB(175, 175, 175))
            assert(tabs.HoverBackgroundColor3 == Color3.fromRGB(125, 125, 125))
            assert(tabs.SelectedTabTextColor3 == Color3.new(1, 1, 1))
            assert(bubble.BackgroundColor3 == Color3.fromRGB(250, 250, 250))
            assert(bubble.TextColor3 == Color3.fromRGB(57, 59, 61))
            assert(bubble.Enabled == false and bubble.Font == Enum.Font.GothamMedium)
            local gotham = Font.new("rbxasset://fonts/families/GothamSSm.json", Enum.FontWeight.Medium)
            for _, config in {window, bar, bubble} do
                assert(config.FontFace == gotham, config.ClassName .. " " .. tostring(config.FontFace))
            end
            assert(tabs.FontFace == Font.new("rbxasset://fonts/families/BuilderSans.json", Enum.FontWeight.Bold))
            -- The chat points the bar at RBXGeneral; a channel a script sets, nil too, stays.
            local general = tcs.TextChannels.RBXGeneral
            assert(bar.TargetTextChannel == general, tostring(bar.TargetTextChannel))
            bar.TargetTextChannel = nil
            assert(bar.TargetTextChannel == nil)
            bar.TargetTextChannel = general
            assert(bar.TargetTextChannel == general)
        "#).exec().unwrap();
    }
}
