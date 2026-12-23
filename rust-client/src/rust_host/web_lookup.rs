//! Client-side Roblox APIs that the real client answers from Roblox's web
//! services: group membership, game pass and asset ownership, product info,
//! user names and badges. Public HTTPS lookups carry no credentials.
//! Joined-player data uses separate session readers. Calls are merged
//! when several scripts ask the same thing. The calling script waits (one
//! frame at a time, like Roblox's yielding *Async calls) while a request is in
//! flight.
use super::world::{self, WorldRef};
use mlua::{Function, Lua, MultiValue, Value};
use serde_json::Value as Json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const MAX_IN_FLIGHT: usize = 8;
const MAX_BODY: u64 = 1024 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub(crate) struct SessionFriends {
    pub user: u64,
    pub assets: Arc<crate::animation_assets::AnimationAssetBackend>,
    pub recent: Arc<std::sync::Mutex<Option<(Instant, Vec<i64>)>>>,
}

impl SessionFriends {
    pub(super) fn contains(&self, target: i64) -> Option<bool> {
        self.with_recent(|ids| ids.binary_search(&target).is_ok())
    }

    pub(super) fn with_recent<T>(&self, read: impl FnOnce(&[i64]) -> T) -> Option<T> {
        let cache = self.recent.lock().ok()?;
        let (when, ids) = cache.as_ref()?;
        (when.elapsed() < Duration::from_secs(30)).then(|| read(ids))
    }
}

/// Fetches one Roblox web endpoint. Swappable so tests never use the network.
pub(crate) trait Fetch: Send + Sync {
    fn fetch(&self, request: &Request) -> Result<Json, String>;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Request {
    Get(String),
    PostJson(String, String),
    Users(Vec<i64>),
    GroupRoles(i64),
    GroupInfo(i64),
    BadgeInfo(i64),
    GamePass(i64, i64),
    ItemOwnership(i64, &'static str, i64),
    BadgeAwards(u64, i64, Vec<i64>),
    PlayerPolicy(u64, i64),
    SessionGet(u64, String),
    Friends(i64),
    FriendIds(i64),
    Thumbnail(i64, String),
    Avatar(i64, String),
    Outfit(i64, String),
}

impl Request {
    fn is_appearance(&self, user: i64, avatar: &Request) -> bool {
        self == avatar || matches!(self, Request::Thumbnail(id, _) if *id == user)
    }

    pub(crate) fn url(&self) -> &str {
        match self {
            Request::Get(url) | Request::PostJson(url, _) | Request::Thumbnail(_, url)
            | Request::Avatar(_, url) | Request::Outfit(_, url) => url,
            Request::Users(_) => "https://users.roblox.com/v1/users",
            Request::GroupRoles(_) => "https://groups.roblox.com/v2/users",
            Request::GroupInfo(_) => "https://groups.roblox.com/v1/groups",
            Request::BadgeInfo(_) => "https://badges.roblox.com/v1/badges",
            Request::GamePass(..) | Request::ItemOwnership(..) => "https://inventory.roblox.com/v1/users",
            Request::BadgeAwards(..) => "host:badge-awards",
            Request::PlayerPolicy(..) => "host:player-policy",
            Request::SessionGet(..) => "host:session-get",
            Request::Friends(_) | Request::FriendIds(_) => "host:friends",
        }
    }
}

/// Used by tests unless they install canned replies.
struct Offline;

impl Fetch for Offline {
    fn fetch(&self, _: &Request) -> Result<Json, String> {
        Err("offline".into())
    }
}

struct Https(ureq::Agent);

/// Hosts that answered 429, and until when every worker holds off them.
fn rate_limited_hosts() -> &'static std::sync::Mutex<HashMap<String, Instant>> {
    static HOSTS: OnceLock<std::sync::Mutex<HashMap<String, Instant>>> = OnceLock::new();
    HOSTS.get_or_init(Default::default)
}

/// How long to hold off a host after a 429: its Retry-After (capped), or a
/// doubling pause from one second.
fn rate_limit_pause(retry_after: Option<&str>, attempt: u32) -> Duration {
    retry_after
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs.clamp(1, 8)))
        .unwrap_or_else(|| Duration::from_secs(1 << attempt.min(3)))
}

/// Public product details (no credentials) are the same for every session.
/// Many sessions on one address (a runner) joining the same game each priced
/// its ~170 products and met Roblox's rate limit; they now share answers for
/// a few minutes through a disk cache, as one client caches its own.
const SHARED_TTL: Duration = Duration::from_secs(600);

fn shared_path(url: &str) -> Option<std::path::PathBuf> {
    let public = [
        "https://apis.roblox.com/developer-products/v1/developer-products/",
        "https://apis.roblox.com/game-passes/v1/game-passes/",
        "https://economy.roblox.com/v2/assets/",
        "https://catalog.roblox.com/v1/bundles/",
    ];
    if !public.iter().any(|prefix| url.starts_with(prefix)) {
        return None;
    }
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(url.as_bytes());
    let name: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".cache")))?;
    Some(base.join("rove").join("web").join(format!("{name}.json")))
}

fn shared_read(url: &str) -> Option<Json> {
    let path = shared_path(url)?;
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > MAX_BODY || meta.modified().ok()?.elapsed().ok()? > SHARED_TTL {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn shared_write(url: &str, row: &Json) {
    let Some(path) = shared_path(url) else { return };
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    if serde_json::to_vec(row).is_ok_and(|bytes| std::fs::write(&temp, bytes).is_ok()) {
        let _ = std::fs::rename(&temp, &path);
    }
}

impl Fetch for Https {
    fn fetch(&self, request: &Request) -> Result<Json, String> {
        let host = request.url().strip_prefix("https://").and_then(|rest| rest.split('/').next()).unwrap_or("");
        if !host.ends_with(".roblox.com") {
            return Err("refusing a request outside roblox.com".into());
        }
        if let Request::Get(url) = request {
            if let Some(row) = shared_read(url) {
                return Ok(row);
            }
            let row = self.fetch_retrying(request, host)?;
            shared_write(url, &row);
            return Ok(row);
        }
        self.fetch_retrying(request, host)
    }
}

impl Https {
    fn fetch_retrying(&self, request: &Request, host: &str) -> Result<Json, String> {
        // A burst (Adopt Me prices ~170 developer products at once) meets
        // Roblox's rate limit: wait it out and retry, within the caller's
        // deadline, so the script's call just takes longer.
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let hold = rate_limited_hosts().lock().ok().and_then(|hosts| hosts.get(host).copied());
            if let Some(until) = hold.filter(|until| *until > Instant::now()) {
                if until.duration_since(started) > REQUEST_DEADLINE - Duration::from_secs(3) {
                    return Err("Roblox is rate limiting requests; try again later".into());
                }
                std::thread::sleep(until - Instant::now());
            }
            match self.fetch_once(request) {
                Err(FetchFailure::RateLimited(retry_after)) => {
                    let pause = rate_limit_pause(retry_after.as_deref(), attempt);
                    if let Ok(mut hosts) = rate_limited_hosts().lock() {
                        let until = Instant::now() + pause;
                        let entry = hosts.entry(host.to_owned()).or_insert(until);
                        *entry = (*entry).max(until);
                    }
                    attempt += 1;
                    if attempt > 4 {
                        return Err("Roblox is rate limiting requests; try again later".into());
                    }
                }
                Err(FetchFailure::Other(message)) => return Err(message),
                Ok(row) => return Ok(row),
            }
        }
    }
}

enum FetchFailure {
    RateLimited(Option<String>),
    Other(String),
}

impl Https {
    fn fetch_once(&self, request: &Request) -> Result<Json, FetchFailure> {
        let result = match request {
            Request::GamePass(..) | Request::ItemOwnership(..) => return Err(FetchFailure::Other("unexpanded lookup".into())),
            Request::Outfit(..) | Request::Avatar(..) | Request::FriendIds(_) | Request::Friends(_) | Request::Users(_) | Request::GroupRoles(_) | Request::GroupInfo(_) | Request::BadgeInfo(_) | Request::BadgeAwards(..) | Request::PlayerPolicy(..) | Request::SessionGet(..) | Request::Thumbnail(..) =>
                return Err(FetchFailure::Other("unexpanded lookup".into())),
            Request::Get(url) => self.0.get(url).set("Accept", "application/json").call(),
            Request::PostJson(url, body) => self
                .0
                .post(url)
                .set("Accept", "application/json")
                .set("Content-Type", "application/json")
                .send_string(body),
        };
        match result {
            Ok(response) => {
                let mut body = String::new();
                response
                    .into_reader()
                    .take(MAX_BODY)
                    .read_to_string(&mut body)
                    .map_err(|_| FetchFailure::Other("Roblox's reply was interrupted".to_string()))?;
                serde_json::from_str(&body).map_err(|_| FetchFailure::Other("Roblox sent an unreadable reply".to_string()))
            }
            Err(ureq::Error::Status(429, response)) => {
                Err(FetchFailure::RateLimited(response.header("Retry-After").map(str::to_owned)))
            }
            Err(ureq::Error::Status(404, _)) => Err(FetchFailure::Other("HTTP 404 (Not Found)".into())),
            Err(ureq::Error::Status(code, _)) => Err(FetchFailure::Other(format!("HTTP {code}"))),
            Err(_) => Err(FetchFailure::Other("could not reach Roblox".into())),
        }
    }
}

type Reply = OnceLock<Result<Arc<Json>, String>>;
type Slot = Arc<Reply>;
pub(super) type Finish = Rc<dyn Fn(&Lua, &Json) -> mlua::Result<MultiValue>>;
pub(super) type Resolve = Rc<dyn Fn(&Lua, mlua::Result<&Json>) -> mlua::Result<MultiValue>>;

fn fetch_awards(reader: &dyn super::client_data::BadgeAwardReader, user: i64, ids: &[i64]) -> Result<Json, String> {
        let mut awards = serde_json::Map::new();
        let deadline = Instant::now() + REQUEST_DEADLINE;
        for chunk in ids.chunks(100) {
            if Instant::now() >= deadline { return Err("Badge lookup timed out".into()); }
            let reply = reader.read(user, chunk).map_err(|_| "Badge awards unavailable")?;
            let rows = reply["data"].as_array().ok_or("Invalid badge awards")?;
            for row in rows {
                let id = row["badgeId"].as_i64().filter(|id| chunk.contains(id))
                    .ok_or("Unexpected badge award")?;
                if ["userId", "UserId"].iter().any(|k| row.get(*k).is_some_and(|v| v.as_i64() != Some(user)))
                    || row.get("BadgeId").is_some_and(|v| v.as_i64() != Some(id))
                { return Err("Mismatched badge award".into()); }
                let value = match row.get("awardedDate") {
                    Some(date) => Json::from(super::temporal::award_millis(date).ok_or("Invalid award date")?),
                    None => Json::Bool(true),
                };
                if awards.insert(id.to_string(), value).is_some() {
                    return Err("Duplicate badge award".into());
                }
            }
        }
        // Only an omitted ID that was actually requested means absent.
        // Another local record may have disappeared during the fetch.
        for id in ids {
            awards.entry(id.to_string()).or_insert(Json::Bool(false));
        }
        Ok(Json::Object(awards))
}

fn fetch_request(fetch: &dyn Fetch, request: &Request) -> Result<Json, String> {
    if let Request::Outfit(id, url) = request {
        let row = fetch.fetch(&Request::Get(url.clone()))?;
        return appearance_queries::public_outfit(row, *id);
    }
    if let Request::Avatar(user, url) = request {
        let row = fetch.fetch(&Request::Get(url.clone()))?;
        return appearance_queries::normalize_avatar(row, *user).map_err(String::from);
    }
    if let Request::ItemOwnership(user, kind, item) = request {
        let reply = fetch.fetch(&Request::Get(format!(
            "{}/{user}/items/{kind}/{item}/is-owned", request.url()
        )))?;
        return reply.as_bool().map(Json::Bool).ok_or_else(|| "Invalid ownership response".into());
    }
    if let Request::GamePass(user, pass) = request {
        let response = fetch.fetch(&Request::Get(format!(
            "{}/{user}/items/GamePass/{pass}", request.url()
        )))?;
        let matches = |row: &Json| {
            ["UserId", "userId"].iter().all(|k| row.get(*k).is_none_or(|n| n.as_i64() == Some(*user)))
                && ["GamePassId", "gamePassId", "PassId", "passId"].iter()
                    .all(|k| row.get(*k).is_none_or(|n| n.as_i64() == Some(*pass)))
        };
        if matches(&response) {
            match response["data"].as_array().map(Vec::as_slice) {
                Some([row]) if matches(row) && row["id"].as_i64() == Some(*pass)
                    && row.get("Id").is_none_or(|n| n.as_i64() == Some(*pass))
                    && row.get("type").is_none_or(|v| v == "GamePass") => return Ok(Json::Bool(true)),
                Some([]) if ["nextPageCursor", "previousPageCursor"].iter()
                    .all(|k| response[*k].is_null() || response[*k] == "") => return Ok(Json::Bool(false)),
                _ => {}
            }
        }
        return Err("Invalid game pass ownership response".into());
    }
    if let Request::Thumbnail(user, url) = request {
        let response = fetch.fetch(&Request::Get(url.clone()))?;
        let row = response["data"].as_array().and_then(|rows| match rows.as_slice() {
            [row] if row["targetId"].as_i64() == Some(*user) => Some(row),
            _ => None,
        }).ok_or("Invalid thumbnail target")?;
        return thumbnail_image(row, *user).map(|image| image.map_or(Json::Null, |s| Json::String(s.into())))
            .map_err(String::from);
    }
    if let Request::BadgeInfo(id) = request {
        let mut row = fetch.fetch(&Request::Get(format!("{}/{id}", request.url())))?;
        if row["id"].as_i64() != Some(*id)
            || row.get("Id").is_some_and(|v| v.as_i64() != Some(*id))
            || !row["name"].is_string() || !row["enabled"].is_boolean()
            || !row["iconImageId"].is_u64()
        {
            return Err("Invalid badge information".into());
        }
        // Keep only the experience ID for IsLegal, never the full universe.
        let universe = row["awardingUniverse"]["id"].as_i64().filter(|id| *id > 0);
        row.as_object_mut().unwrap().retain(|k, _|
            matches!(k.as_str(), "id" | "name" | "description" | "iconImageId" | "enabled"));
        if let Some(id) = universe {
            row["UniverseId"] = Json::from(id);
        }
        return Ok(row);
    }
    if let Request::GroupInfo(group) = request {
        return fetch_group_info(fetch, *group);
    }
    if let Request::GroupRoles(user) = request {
        return fetch_groups(fetch, *user);
    }
    let Request::Users(ids) = request else { return fetch.fetch(request) };
    let mut rows = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(100) {
        let body = serde_json::json!({"userIds": chunk, "excludeBannedUsers": false});
        let mut response = fetch.fetch(&Request::PostJson(request.url().into(), body.to_string()))?;
        let Some(batch) = response.get_mut("data").and_then(Json::as_array_mut) else {
            return Err("Invalid user information reply".into());
        };
        // Keep only public scalar fields in the shared cache. Reject
        // conflicting identities and never accept an ID from another chunk.
        for row in batch.drain(..) {
            let Some(id) = row["id"].as_i64() else { continue };
            if chunk.binary_search(&id).is_err() { continue; }
            let Some((name, display, verified)) = super::client_data::profile_fields(&row, id) else { continue };
            rows.push(serde_json::json!({"id":id,"name":name,"displayName":display,
                "hasVerifiedBadge":verified}));
        }
    }
    rows.sort_by_key(|row| row["id"].as_i64());
    // Identical repeats are harmless. Conflicting records cannot be
    // resolved by response order, even for a shared friend-page batch.
    let mut kept = 0;
    let mut start = 0;
    while start < rows.len() {
        let mut end = start + 1;
        while end < rows.len() && rows[end]["id"] == rows[start]["id"] { end += 1; }
        if rows[start+1..end].iter().all(|other| other == &rows[start]) {
            rows.swap(kept, start);
            kept += 1;
        }
        start = end;
    }
    rows.truncate(kept);
    Ok(Json::Array(rows))
}

#[path = "lookup_cache.rs"]
mod lookup_cache;

type LookupRevision = (u64, u64);

fn lookup_revision(ctx: &WorldRef, name: &str) -> LookupRevision {
    let w = ctx.borrow();
    let roster = match name {
        "GetUserInfosByUserIdsAsync" | "GetFriendsAsync"
        | "IsFriendsWith" | "IsFriendsWithAsync" | "isFriendsWith" | "IsBestFriendsWith"
        | "GetFriendsInServerAsync"
        | "GetPassOwnershipAsync" | "PlayerOwnsAsset" | "PlayerOwnsAssetAsync"
        | "PlayerOwnsBundle" | "PlayerOwnsBundleAsync"
        | "IsInGroup" | "IsInGroupAsync" | "GetRankInGroup" | "GetRankInGroupAsync"
        | "GetRoleInGroup" | "GetRoleInGroupAsync" => w.nodes.roster_epoch,
        _ => 0,
    };
    (w.snapshot.lookup_revision, roster)
}

struct Pending {
    owner: usize,
    revision: std::cell::Cell<LookupRevision>,
    request: Request,
    slot: Slot,
    finish: Resolve,
    deadline: Instant,
}

struct State {
    fetch: Arc<dyn Fetch>,
    cache: lookup_cache::Cache,
    // Only workers and waiters own replies. An abandoned fetch releases
    // its response on completion even if this VM never looks up another ID.
    in_flight: HashMap<Request, std::sync::Weak<Reply>>,
    // Invalidated lookups still consume a worker until the fetch ends.
    detached: Vec<std::sync::Weak<Reply>>,
    waiting: HashMap<u64, Rc<Pending>>,
    next_token: u64,
    drivers: HashMap<&'static str, Function>,
}

type StateRef = Rc<RefCell<State>>;

pub(super) fn cache_bytes(lua: &Lua) -> usize {
    // Reading Stats must not initialize the HTTP agent.
    let Some(state) = lua.app_data_ref::<StateRef>() else { return 0 };
    state.try_borrow().map_or(0, |s| s.cache.storage_bytes())
}

/// A closed task will never poll its token again. Keep only a numeric
/// thread key so the lookup cannot keep a suspended Luau stack alive.
pub(super) fn cancel_waiter(lua: &Lua, owner: usize) {
    cancel_waiters(lua, |key| key == owner);
}

pub(super) fn cancel_waiters(lua: &Lua, cancelled: impl Fn(usize) -> bool) {
    let Some(state) = lua.app_data_ref::<StateRef>() else { return };
    let mut s = state.borrow_mut();
    if s.waiting.is_empty() { return; }
    let before = s.waiting.len();
    s.waiting.retain(|_, p| !cancelled(p.owner));
    if before != s.waiting.len() {
        s.prune_abandoned();
    }
}

impl State {
    fn prune_abandoned(&mut self) {
        self.in_flight.retain(|_, slot| slot.strong_count() != 0);
    }

    fn detach(&mut self, request: &Request) {
        if let Some(slot) = self.in_flight.remove(request) {
            if slot.upgrade().is_some_and(|reply| reply.get().is_none()) {
                self.detached.push(slot);
            }
        }
    }
}

fn state(lua: &Lua) -> StateRef {
    if let Some(state) = lua.app_data_ref::<StateRef>() {
        return state.clone();
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .redirects(0)
        .user_agent("Rove")
        .build();
    let state = Rc::new(RefCell::new(State {
        fetch: if cfg!(test) { Arc::new(Offline) } else { Arc::new(Https(agent)) },
        cache: lookup_cache::Cache::default(),
        in_flight: HashMap::new(),
        detached: Vec::new(),
        waiting: HashMap::new(),
        next_token: 1,
        drivers: HashMap::new(),
    }));
    lua.set_app_data(state.clone());
    state
}

/// Tests replace the network with canned replies.
#[cfg(test)]
pub(crate) fn set_fetch(lua: &Lua, fetch: Arc<dyn Fetch>) {
    state(lua).borrow_mut().fetch = fetch;
}

#[cfg(test)]
pub(crate) fn pending_count(lua: &Lua) -> usize {
    state(lua).borrow().waiting.len()
}

/// What a method needs: an answer now, or the reply to one web request.
pub(super) enum Start {
    Ready(MultiValue),
    Fetch(Request, Resolve),
}

impl Start {
    // Session records can use a different schema from public replies.
    // Re-run only the local reader on completion, never the request itself.
    pub(super) fn session_first(
        lua: &Lua, ctx: &WorldRef,
        local: impl Fn(&Lua, &WorldRef) -> mlua::Result<Option<MultiValue>> + 'static,
        request: impl FnOnce() -> mlua::Result<Request>, public: Finish,
    ) -> mlua::Result<Self> {
        if let Some(values) = local(lua, ctx)? {
            return Ok(Self::Ready(values));
        }
        let weak = Rc::downgrade(ctx);
        Ok(Self::Fetch(request()?, Rc::new(move |lua, reply| {
            let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
            match local(lua, &ctx)? {
                Some(values) => Ok(values),
                None => public(lua, reply?),
            }
        })))
    }

}

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// Begin: answer from the cache if possible, otherwise start (or join) the
/// request and hand back a token to poll.
fn begin(lua: &Lua, start: Start, can_wait: bool, revision: LookupRevision) -> mlua::Result<MultiValue> {
    let (request, finish) = match start {
        Start::Ready(values) => {
            let mut out = vec![Value::Boolean(true)];
            out.extend(values);
            return Ok(MultiValue::from_vec(out));
        }
        Start::Fetch(request, finish) => (request, finish),
    };
    let state = state(lua);
    let cached = state.borrow().cache.get(&request);
    if let Some(result) = cached {
        let mut out = vec![Value::Boolean(true)];
        out.extend(finish(lua, Ok(&result))?);
        return Ok(MultiValue::from_vec(out));
    }
    if !can_wait {
        // Outside a yieldable thread: answer as if Roblox had nothing on
        // record (not in the group, rank 0, "Guest"), like Rove did before.
        let mut out = vec![Value::Boolean(true)];
        out.extend(finish(lua, Ok(&Json::Null))?);
        return Ok(MultiValue::from_vec(out));
    }
    let mut s = state.borrow_mut();
    // A canceled coroutine won't poll again. Don't let it hold a completed
    // response or prevent new requests indefinitely.
    let now = Instant::now();
    // Allow a resumed caller to observe its own timeout even if another
    // script starts a lookup earlier in the same scheduler frame.
    s.waiting.retain(|_, p| p.deadline + REQUEST_DEADLINE > now);
    if s.waiting.len() >= 256 {
        // Bound scratch space by the waiter limit, not the scheduler backlog.
        let mut owners = s.waiting.values().map(|p| p.owner).collect();
        super::scheduler::prune_closed_owners(lua, &mut owners);
        s.waiting.retain(|_, p| p.deadline > now && owners.contains(&p.owner));
    }
    s.prune_abandoned();
    if s.waiting.len() >= 256 {
        return Err(err("too many pending web queries"));
    }
    let slot = if let Some(slot) = s.in_flight.get(&request).and_then(std::sync::Weak::upgrade) {
        slot
    } else {
        s.in_flight.remove(&request);
        s.detached.retain(|slot| slot.upgrade().is_some_and(|reply| reply.get().is_none()));
        if s.in_flight.len() + s.detached.len() >= MAX_IN_FLIGHT {
            // Busy: the caller waits its turn (no token), as a Roblox client's
            // queued web call just takes longer. Throwing here broke product,
            // game pass and avatar lookups in big games (Pet Simulator 99 sent
            // ~20 at once) with an error Roblox never raises.
            return Ok(MultiValue::from_vec(vec![Value::Boolean(false), Value::Nil]));
        }
        let slot: Slot = Arc::new(OnceLock::new());
        let fetch = s.fetch.clone();
        let thread_slot = slot.clone();
        let thread_request = request.clone();
        let friends = if matches!(request, Request::Friends(_) | Request::FriendIds(_)) {
            lua.app_data_ref::<SessionFriends>().map(|s| s.clone())
        } else { None };
        let reader = if matches!(request, Request::BadgeAwards(..) | Request::PlayerPolicy(..) | Request::SessionGet(..)) {
            super::client_data::award_reader(lua)
        } else { None };
        std::thread::Builder::new()
            .name("rove-web-lookup".into())
            .spawn(move || {
                let result = match &thread_request {
                    Request::Friends(user) => fetch_friends(friends, *user, Some(fetch.as_ref())),
                    Request::FriendIds(user) => fetch_friends(friends, *user, None),
                    Request::BadgeAwards(generation, user, ids) => match reader {
                        Some((current, reader)) if current == *generation => fetch_awards(reader.as_ref(), *user, ids),
                        _ => Err("Badge reader disconnected".into()),
                    },
                    Request::SessionGet(generation, path) => match reader {
                        Some((current, reader)) if current == *generation => reader.session_get(path)
                            .map_err(|_| "Roblox did not answer".to_string()),
                        _ => Err("Roblox did not answer".into()),
                    },
                    Request::PlayerPolicy(generation, user) => match reader {
                        Some((current, reader)) if current == *generation => reader.player_policy(*user)
                            .map_err(|_| "Player policy unavailable".to_string()),
                        _ => Err("Player policy unavailable".into()),
                    },
                    _ => fetch_request(fetch.as_ref(), &thread_request),
                };
                let _ = thread_slot.set(result.map(Arc::new));
            })
            .map_err(|_| err("could not start a web request"))?;
        s.in_flight.insert(request.clone(), Arc::downgrade(&slot));
        slot
    };
    let token = s.next_token;
    s.next_token += 1;
    s.waiting.insert(token, Rc::new(Pending {
        owner: lua.current_thread().to_pointer() as usize,
        request, slot, finish, deadline: now + REQUEST_DEADLINE, revision: revision.into(),
    }));
    Ok(MultiValue::from_vec(vec![Value::Boolean(false), Value::Number(token as f64)]))
}

/// Poll: "pending", or "ok" plus the answer, or "err" plus the reason.
fn poll(lua: &Lua, token: u64, revision: LookupRevision) -> mlua::Result<MultiValue> {
    let state = state(lua);
    let Some(p) = state.borrow().waiting.get(&token).cloned() else {
        return Err(err("unknown web request"));
    };
    let reply = p.slot.get();
    let result = match reply {
        Some(result) => result.as_ref().map_err(|msg| err(msg.clone())),
        None if Instant::now() > p.deadline => Err(err("Roblox did not answer in time")),
        None => {
            if p.revision.replace(revision) != revision {
                // Resolvers consult host records first and propagate the
                // supplied error only when a public reply is still needed.
                let local = (p.finish)(lua, Err(mlua::Error::external(AwaitingReply)));
                if !matches!(&local, Err(e) if e.downcast_ref::<AwaitingReply>().is_some()) {
                    // Other callers can still need this same public slot.
                    state.borrow_mut().waiting.remove(&token);
                    return poll_result(lua, local);
                }
            }
            return Ok(MultiValue::from_vec(vec![Value::String(lua.create_string("pending")?)]));
        }
    };
    {
        let mut s = state.borrow_mut();
        s.waiting.remove(&token);
        // Late joiners still own their slot. A retry after a failure may have
        // already installed a different slot for the same request.
        if s.in_flight.get(&p.request).is_some_and(|slot| slot.as_ptr() == Arc::as_ptr(&p.slot)) {
            if let Some(reply) = reply {
                s.in_flight.remove(&p.request);
                if let Ok(row) = reply {
                    s.cache.insert(p.request.clone(), Arc::clone(row));
                }
            } else if !s.waiting.values().any(|other| Arc::ptr_eq(&other.slot, &p.slot)) {
                // A deadline belongs to one waiter, not the public fetch.
                // A retry may start fresh, but the old worker still counts.
                s.detach(&p.request);
            }
        }
    }
    poll_result(lua, (p.finish)(lua, result.map(Arc::as_ref)))
}

#[derive(Debug)]
struct AwaitingReply;

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn only_public_product_details_are_shared_between_sessions() {
        let product = "https://apis.roblox.com/developer-products/v1/developer-products/42/details";
        let path = shared_path(product).expect("product details are shared");
        assert!(path.ends_with(path.file_name().unwrap()) && path.to_string_lossy().contains("rove/web"));
        assert_eq!(shared_path(product), Some(path));
        assert!(shared_path("https://inventory.roblox.com/v1/users/1/items/0/2").is_none());
        assert!(shared_path("https://groups.roblox.com/v2/users/1/groups/roles").is_none());
        assert_ne!(
            shared_path("https://economy.roblox.com/v2/assets/1/details"),
            shared_path("https://economy.roblox.com/v2/assets/2/details"),
        );
    }

    #[test]
    fn rate_limit_pause_follows_retry_after_within_the_lookup_deadline() {
        assert_eq!(rate_limit_pause(Some("3"), 0), Duration::from_secs(3));
        assert_eq!(rate_limit_pause(Some("600"), 0), Duration::from_secs(8));
        assert_eq!(rate_limit_pause(Some("0"), 0), Duration::from_secs(1));
        assert_eq!(rate_limit_pause(None, 0), Duration::from_secs(1));
        assert_eq!(rate_limit_pause(Some("soon"), 2), Duration::from_secs(4));
        assert_eq!(rate_limit_pause(None, 9), Duration::from_secs(8));
    }

    #[test]
    fn phase_reclaims_lookup_capacity_from_closed_sleepers() -> mlua::Result<()> {
        use crate::rust_host::scheduler;
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler)?;
        let state = state(&lua);
        let request = avatar_request(72);
        let worker = Arc::new(OnceLock::new());
        state.borrow_mut().in_flight.insert(request.clone(), Arc::downgrade(&worker));
        lua.globals().set("lookup", lua.create_function(move |lua, ()| {
            begin(lua, start(&request), true, (0, 0))?;
            Ok(())
        })?)?;
        lua.load("lookup()").exec()?;
        lua.load(r#"
            local t = task.spawn(function()
                for i = 1, 255 do lookup() end
                task.wait(60)
            end)
            assert(coroutine.close(t))
        "#).exec()?;
        assert_eq!(state.borrow().waiting.len(), 256);
        scheduler::step_phase(&lua, &scheduler, Duration::from_millis(50), || {
            lua.load("lookup()").exec()
        })?;
        assert_eq!(state.borrow().waiting.len(), 2);
        Ok(())
    }

    fn start(request: &Request) -> Start {
        Start::Fetch(request.clone(), Rc::new(|_, data| {
            Ok(values(vec![Value::Boolean(data? == &Json::Bool(true))]))
        }))
    }

    #[test]
    fn timed_out_workers_still_count_until_they_finish() -> mlua::Result<()> {
        let lua = Lua::new();
        let state = state(&lua);
        let mut workers = Vec::new();
        for i in 0..MAX_IN_FLIGHT {
            let request = avatar_request(i as i64 + 1);
            let slot = Arc::new(OnceLock::new());
            state.borrow_mut().in_flight.insert(request.clone(), Arc::downgrade(&slot));
            workers.push(slot);
            begin(&lua, start(&request), true, (0,0))?;
            let token = i as u64 + 1;
            Rc::get_mut(state.borrow_mut().waiting.get_mut(&token).unwrap()).unwrap().deadline =
                Instant::now() - Duration::from_secs(1);
            poll(&lua, token, (0,0))?;
        }
        let retry = avatar_request(1);
        // Over the cap the caller gets no token and waits its turn.
        let busy = begin(&lua, start(&retry), true, (0,0))?;
        assert!(matches!(busy.get(0), Some(Value::Boolean(false))) && matches!(busy.get(1), Some(Value::Nil)));
        workers[0].set(Ok(Arc::new(Json::Null))).unwrap();
        begin(&lua, start(&retry), true, (0,0))?;
        assert_eq!(state.borrow().detached.len(), MAX_IN_FLIGHT - 1);
        Ok(())
    }

    #[test]
    fn timeout_leaves_shared_reply_joinable_and_cacheable() -> mlua::Result<()> {
        let lua = Lua::new();
        let state = state(&lua);
        let request = avatar_request(12);
        let slot = Arc::new(OnceLock::new());
        state.borrow_mut().in_flight.insert(request.clone(), Arc::downgrade(&slot));
        begin(&lua, start(&request), true, (0,0))?;
        begin(&lua, start(&request), true, (0,0))?;
        Rc::get_mut(state.borrow_mut().waiting.get_mut(&1).unwrap()).unwrap().deadline =
            Instant::now() - Duration::from_secs(1);
        begin(&lua, start(&request), true, (0,0))?;
        let timeout = poll(&lua, 1, (0,0))?;
        assert_eq!(timeout[0].as_string().unwrap().to_str()?, "err");
        assert!(state.borrow().in_flight.contains_key(&request));
        begin(&lua, start(&request), true, (0,0))?;
        slot.set(Ok(Arc::new(Json::Bool(true)))).unwrap();
        for token in [2,3,4] {
            assert_eq!(poll(&lua, token, (0,0))?[1], Value::Boolean(true));
        }
        assert!(state.borrow().cache.get(&request).is_some());
        Ok(())
    }

    #[test]
    fn http_cache_stats_track_shared_replies_and_invalidation() -> mlua::Result<()> {
        let (lua, _ctx) = crate::rust_host::editable_tests::setup()?;
        let bytes = || lua.load("return stats():GetMemoryUsageMbForTag('HttpCache')*1048576").eval::<usize>();
        let initialized = lua.app_data_ref::<StateRef>().is_some();
        assert_eq!(bytes()?, 0);
        assert_eq!(lua.app_data_ref::<StateRef>().is_some(), initialized);
        let state = state(&lua);
        let reply = Arc::new(serde_json::json!({"data":["x".repeat(16384)]}));
        let insert = |id| state.borrow_mut().cache.insert(Request::Thumbnail(id, "head".into()), reply.clone());
        insert(71);
        let first = bytes()?;
        assert!(first >= 16384);
        insert(72);
        assert!(bytes()? < first + 16384);
        clear_appearance(&lua, 71);
        assert!(bytes()? >= 16384);
        clear_appearance(&lua, 72);
        assert!(bytes()? < 16384);
        Ok(())
    }

    #[test]
    fn clearing_appearance_isolates_thumbnail_variants_and_late_replies() -> mlua::Result<()> {
        let lua = Lua::new();
        let state = state(&lua);
        let head = Request::Thumbnail(71, "head".into());
        let bust = Request::Thumbnail(71, "bust".into());
        let other = Request::Thumbnail(72, "head".into());
        let pending = Request::Thumbnail(71, "full".into());
        let worker = Arc::new(OnceLock::new());
        {
            let mut s = state.borrow_mut();
            for key in [&head, &bust, &other] {
                s.cache.insert(key.clone(), Arc::new(Json::String("cached".into())));
            }
            s.in_flight.insert(pending.clone(), Arc::downgrade(&worker));
        }
        begin(&lua, start(&pending), true, (0,0))?;
        clear_appearance(&lua, 71);
        {
            let mut s = state.borrow_mut();
            assert!(s.cache.get(&head).is_none() && s.cache.get(&bust).is_none());
            assert!(s.cache.get(&other).is_some());
            assert!(!s.in_flight.contains_key(&pending));
            assert_eq!(s.detached.len(), 1);
            s.cache.insert(pending.clone(), Arc::new(Json::String("new".into())));
        }
        worker.set(Ok(Arc::new(Json::String("old".into())))).unwrap();
        poll(&lua, 1, (0,0))?;
        assert_eq!(state.borrow().cache.get(&pending).unwrap().as_str(), Some("new"));
        Ok(())
    }

    #[test]
    fn abandoned_reply_drops_when_worker_finishes_without_another_poll() -> mlua::Result<()> {
        let lua = Lua::new();
        let state = state(&lua);
        let request = avatar_request(72);
        let worker = Arc::new(OnceLock::new());
        state.borrow_mut().in_flight.insert(request.clone(), Arc::downgrade(&worker));
        begin(&lua, start(&request), true, (0,0))?;
        cancel_waiter(&lua, lua.current_thread().to_pointer() as usize);
        let reply = Arc::new(Json::Bool(true));
        let observer = Arc::downgrade(&reply);
        worker.set(Ok(reply)).unwrap();
        drop(worker);
        assert!(observer.upgrade().is_none());
        Ok(())
    }
}
impl std::fmt::Display for AwaitingReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("awaiting public reply")
    }
}
impl std::error::Error for AwaitingReply {}

fn poll_result(lua: &Lua, result: mlua::Result<MultiValue>) -> mlua::Result<MultiValue> {
    match result {
        Ok(values) => {
            let mut out = vec![Value::String(lua.create_string("ok")?)];
            out.extend(values);
            Ok(MultiValue::from_vec(out))
        }
        Err(error) => Ok(MultiValue::from_vec(vec![
            Value::String(lua.create_string("err")?),
            Value::String(lua.create_string(error.to_string().trim_start_matches("runtime error: "))?),
        ])),
    }
}

const DRIVER: &str = r#"
    return function(name, start, poll)
        return function(...)
            local results = table.pack(start(coroutine.isyieldable() and task ~= nil, ...))
            if results[1] then return table.unpack(results, 2, results.n) end
            local token = results[2]
            local waited = 0
            while token == nil do
                -- Every request slot is busy: wait a frame and ask again.
                waited += task.wait()
                if waited > 15 then error(name .. ": Roblox did not answer in time", 2) end
                results = table.pack(start(true, ...))
                if results[1] then return table.unpack(results, 2, results.n) end
                token = results[2]
            end
            while true do
                local step = table.pack(poll(token))
                if step[1] == "ok" then return table.unpack(step, 2, step.n) end
                if step[1] == "err" then error(name .. ": " .. tostring(step[2]), 2) end
                task.wait()
            end
        end
    end
"#;

type Starter = fn(&Lua, &WorldRef, &str, MultiValue) -> mlua::Result<Start>;

/// Yielding reads for the Luau subscription methods when the session has no
/// record: (marketplace, subscriptionId) -> camelCase product row, and
/// (marketplace, subscriptionId) -> the local player's {isSubscribed, isRenewing}.
pub(super) fn subscription_readers(lua: &Lua, ctx: &WorldRef) -> mlua::Result<(Function, Function)> {
    Ok((
        driver(lua, ctx, "MarketplaceService", "GetSubscriptionProductInfoAsync", |l, c, _, a| subscription_read(l, c, a, false))?,
        driver(lua, ctx, "MarketplaceService", "GetUserSubscriptionStatusAsync", |l, c, _, a| subscription_read(l, c, a, true))?,
    ))
}

fn subscription_read(lua: &Lua, ctx: &WorldRef, args: MultiValue, status: bool) -> mlua::Result<Start> {
    let unavailable = || err("Subscription record unavailable");
    let id = match args.front() {
        Some(Value::String(s)) => s.to_str()?.to_string(),
        _ => return Err(unavailable()),
    };
    // Experience subscription ids look like EXP-4337914776394662151.
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(unavailable());
    }
    let user = super::services::player_user_id_of_local(ctx).filter(|user| *user > 0).ok_or_else(unavailable)?;
    let (generation, _) = super::client_data::award_reader(lua).ok_or_else(unavailable)?;
    let path = if status {
        format!("/v1/subscriptions/{id}/status?userId={user}")
    } else {
        format!("/v1/subscriptions/{id}/product-info")
    };
    Ok(Start::Fetch(Request::SessionGet(generation, path), Rc::new(move |lua, reply| {
        let reply = reply.map_err(|_| unavailable())?;
        let row = if status { reply } else { reply.get("subscriptionProductInfo").ok_or_else(unavailable)? };
        if !row.is_object() { return Err(unavailable()); }
        Ok(values(vec![super::values::from_json(lua, row)?]))
    })))
}

pub(super) fn server_friends(lua: &Lua, ctx: &WorldRef) -> mlua::Result<Function> {
    driver(lua, ctx, "Player", "GetFriendsInServerAsync", super::services::server_friends)
}

/// The Lua function a script gets for `receiver:Method`: one per method,
/// created on first use.
fn driver(lua: &Lua, ctx: &WorldRef, class: &'static str, name: &'static str, starter: Starter) -> mlua::Result<Function> {
    let state = state(lua);
    if let Some(function) = state.borrow().drivers.get(name) {
        return Ok(function.clone());
    }
    let weak: Weak<RefCell<world::World>> = Rc::downgrade(ctx);
    let start = lua.create_function(move |lua, (can_wait, mut args): (bool, MultiValue)| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let receiver = args.pop_front().unwrap_or(Value::Nil);
        let id = world::instance_id(&receiver)
            .filter(|_| world::instance_belongs_to(&receiver, &ctx))
            .filter(|id| world::is_a(&ctx, id, class))
            .ok_or_else(|| err(format!("Expected ':' not '.' calling member function {name}")))?;
        super::reflection::check_method_capability(lua, class, name)?;
        if super::enums::parallel_unsafe(class, name) == Some(true) {
            world::require_serial(lua, &ctx, name)?;
        }
        #[cfg(test)]
        world::note_dispatch(&ctx, &id, name);
        // User values identify a player in this experience only. They can
        // use local records, never the anonymous global-account endpoints.
        let scoped = matches!(name, "GetGroupsAsync" | "GetRolesInGroupAsync" | "GetCharacterAppearanceInfoAsync"
            | "GetHumanoidDescriptionFromUserId" | "GetHumanoidDescriptionFromUserIdAsync")
            && if let Some(user) = super::scoped_user::argument(&ctx, args.front())? {
                args[0] = Value::Integer(user);
                true
            } else {
                false
            };
        let start = starter(lua, &ctx, &id, args)?;
        if scoped && matches!(start, Start::Fetch(..)) {
            return Err(err("No local record for this scoped User"));
        }
        if matches!(start, Start::Fetch(..))
            && ctx.borrow().snapshot.get("offline_sandbox").and_then(Json::as_bool) == Some(true)
        {
            return Err(err("Web lookup unavailable in the offline sandbox"));
        }
        let revision = lookup_revision(&ctx, name);
        begin(lua, start, can_wait, revision)
    })?;
    let weak = Rc::downgrade(ctx);
    let poll_fn = lua.create_function(move |lua, token: f64| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let revision = lookup_revision(&ctx, name);
        poll(lua, token as u64, revision)
    })?;
    let factory: Function = lua.load(DRIVER).set_name("=[C]").eval()?;
    let function: Function = factory.call((name, start, poll_fn))?;
    let reader = match name {
        "GetBatchItemDetails" => "GetBatchItemDetailsAsync",
        "GetFreeDecals" => "GetFreeDecalsAsync",
        "GetFreeModels" => "GetFreeModelsAsync",
        "SearchAudio" => "SearchAudioAsync",
        _ => name,
    };
    let function = if matches!(reader, "GetBatchItemDetailsAsync" | "GetBundlesByAssetIdAsync" | "SearchAudioAsync"
        | "GetAudioMetadataAsync" | "GetFreeDecalsAsync" | "GetFreeModelsAsync"
        | "GetAlliesAsync" | "GetEnemiesAsync") {
        super::engine_methods::catalog_reader(lua, ctx, reader, function)?
    } else {
        function
    };
    state.borrow_mut().drivers.insert(name, function.clone());
    Ok(function)
}

// ---------- argument helpers ----------

fn integer(args: &MultiValue, index: usize, method: &str, what: &str) -> mlua::Result<i64> {
    match args.get(index) {
        Some(Value::Integer(n)) => Ok(*n),
        Some(Value::Number(n)) if n.fract() == 0.0 && n.is_finite() => Ok(*n as i64),
        Some(Value::String(s)) => s
            .to_str()
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .ok_or_else(|| err(format!("{method}: {what} must be a number"))),
        _ => Err(err(format!("Argument {} missing or nil", index + 1))),
    }
}


fn thumbnail_target(row: &Json, user: i64) -> bool {
    ["targetId", "TargetId", "UserId", "userId", "user_id"].iter()
        .all(|key| row.get(*key).is_none_or(|v| v.as_i64() == Some(user)))
}

fn thumbnail_image(row: &Json, user: i64) -> Result<Option<&str>, &'static str> {
    if row["targetId"].as_i64() != Some(user) || !thumbnail_target(row, user) {
        return Err("Invalid thumbnail target");
    }
    match row["state"].as_str() {
        Some("Completed") => row["imageUrl"].as_str().filter(|s|
            s.len() <= 8192 && !s.chars().any(char::is_control)
            && url::Url::parse(s).is_ok_and(|u| u.scheme() == "https"
                && u.domain().is_some_and(|d| d.ends_with(".rbxcdn.com"))))
            .map(Some).ok_or("Invalid thumbnail image"),
        Some("Pending" | "InReview" | "Blocked" | "TemporarilyUnavailable") => Ok(None),
        _ => Err("Thumbnail unavailable"),
    }
}

/// The host supplies an optional {Content, IsReady} record or service reply per exact variant.
/// A local content reference alone does not establish that the image is ready.
fn thumbnail(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<Start> {
    const METHOD: &str = "GetUserThumbnailAsync";
    let scoped = super::scoped_user::argument(ctx, args.front())?;
    let user = match scoped {
        Some(uid) => uid,
        None => integer(&args, 0, METHOD, "userId")?,
    };
    let variant = |index, class: &str| match args.get(index) {
        Some(Value::UserData(item)) if super::enums::enum_item_type(item) == Some(class) =>
            super::enums::enum_item_name(item),
        _ => Err(mlua::Error::runtime(format!("{METHOD} expects Enum.{class}"))),
    };
    let kind = variant(1, "ThumbnailType")?;
    let size = variant(2, "ThumbnailSize")?;
    let image = match kind.as_str() {
        "HeadShot" => "AvatarHeadShot",
        "AvatarBust" => "AvatarBust",
        "AvatarThumbnail" => "Avatar",
        _ => return Err(mlua::Error::runtime("Invalid thumbnail type")),
    };
    let pixels = size.strip_prefix("Size").and_then(|s| s.split_once('x'))
        .filter(|(w, h)| w == h).map(|(w, _)| w)
        .ok_or_else(|| mlua::Error::runtime("Invalid thumbnail size"))?.to_owned();
    let key = match scoped {
        Some(_) => format!("scoped/{}/{user}/{kind}/{size}", super::scoped_user::experience(ctx)),
        None => format!("{user}/{kind}/{size}"),
    };
    if !(0..=9_007_199_254_740_991).contains(&user) { return Err(err("Invalid user id")); }
    let path = match image {
        "AvatarHeadShot" => "avatar-headshot",
        "AvatarBust" => "avatar-bust",
        _ => "avatar",
    };
    let unsupported = scoped.is_some() || (image == "AvatarBust" && pixels == "48");
    let fallback = if unsupported { String::new() } else {
        format!("rbxthumb://type={image}&id={user}&w={pixels}&h={pixels}")
    };
    let local_only = unsupported || user == 0 || ctx.borrow().snapshot["offline_sandbox"] == true;
    let result = |lua: &Lua, content: &str, ready: bool| -> mlua::Result<MultiValue> {
        Ok(values(vec![Value::String(lua.create_string(content)?), Value::Boolean(ready)]))
    };
    let pending = fallback.clone();
    Start::session_first(
        lua, ctx,
        move |lua, ctx| {
            let row = super::client_data::keyed_record(lua, ctx, "userThumbnails", &key);
            if row.is_none() && !local_only { return Ok(None); }
            let Some(record) = row.as_ref().filter(|v| !v.is_null()) else {
                return result(lua, &pending, false).map(Some);
            };
            let matches_variant = |v: &Json| thumbnail_target(v, user)
                && v.get("ThumbnailType").is_none_or(|t| t.as_str() == Some(kind.as_str()))
                && v.get("ThumbnailSize").is_none_or(|s| s.as_str() == Some(size.as_str()));
            if !matches_variant(record) { return Err(err("Invalid thumbnail variant")); }
            if record.get("data").is_some() || record.get("state").is_some() {
                let image_row = if let Some(data) = record.get("data") {
                    let rows = data.as_array().ok_or_else(|| err("Invalid thumbnail batch"))?;
                    let mut matching = rows.iter().filter(|r| r["targetId"].as_i64() == Some(user));
                    let first = matching.next().ok_or_else(|| err("Missing thumbnail target"))?;
                    if matching.next().is_some() || !matches_variant(first) {
                        return Err(err("Ambiguous thumbnail target"));
                    }
                    first
                } else { record };
                let image = thumbnail_image(image_row, user).map_err(err)?;
                return result(lua, image.unwrap_or(&pending), image.is_some()).map(Some);
            }
            let content = record.get("Content").and_then(Json::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control));
            let ready = content.is_some() && record["IsReady"] == true;
            result(lua, content.unwrap_or(&pending), ready).map(Some)
        },
        || Ok(Request::Thumbnail(user, format!(
            "https://thumbnails.roblox.com/v1/users/{path}?userIds={user}&size={pixels}x{pixels}&format=Png&isCircular=false"
        ))),
        Rc::new(move |lua, row| result(lua, row.as_str().unwrap_or(&fallback), row.is_string())),
    )
}

fn user_id_of(ctx: &WorldRef, player: &str) -> mlua::Result<i64> {
    Ok(super::services::player_user_id(ctx,player))
}

pub(super) fn avatar_request(user: i64) -> Request {
    Request::Avatar(user, format!("https://avatar.roblox.com/v2/avatar/users/{user}/avatar"))
}

pub(super) fn clear_appearance(lua: &Lua, user: i64) {
    if let Some(state) = lua.app_data_ref::<StateRef>() {
        let mut s = state.borrow_mut();
        let request = avatar_request(user);
        s.cache.clear_appearance(user, &request);
        // Existing waiters own the old slot. Removing its key prevents
        // new joins and poll's pointer check keeps stale replies out.
        let State { in_flight, detached, .. } = &mut *s;
        in_flight.retain(|key, slot| {
            if !key.is_appearance(user, &request) { return true; }
            if slot.upgrade().is_some_and(|reply| reply.get().is_none()) {
                detached.push(slot.clone());
            }
            false
        });
    }
}


fn values(items: Vec<Value>) -> MultiValue {
    MultiValue::from_vec(items)
}

// ---------- groups ----------

fn legacy_group(entry: &Json) -> (bool, i64, String) {
    let rank = entry.get("rank").and_then(Json::as_i64).unwrap_or(1).clamp(0, 255);
    let role = entry
        .get("role")
        .and_then(Json::as_str)
        .unwrap_or(if rank > 0 { "Member" } else { "Guest" })
        .to_owned();
    (rank > 0, rank, role)
}

fn group_roles_request(user_id: i64) -> Request {
    Request::GroupRoles(user_id)
}

fn badge_awards(lua: &Lua, ctx: &WorldRef, service: &str, args: MultiValue, method: &str) -> mlua::Result<Start> {
    let query = super::services::social_records::BadgeQuery::new(ctx, service, &args.into_vec(), method)?;
    let (result, missing) = query.read(lua, ctx, None)?;
    if missing.is_empty() { return Ok(Start::Ready(values(vec![result]))); }
    let weak = Rc::downgrade(ctx);
    let (generation, _) = super::client_data::award_reader(lua).ok_or_else(|| err("Badge reader disconnected"))?;
    Ok(Start::Fetch(Request::BadgeAwards(generation, query.user, missing), Rc::new(move |lua, reply| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        if super::client_data::award_reader(lua).is_none_or(|(current, _)| current != generation) {
            return Err(err("Badge reader changed during lookup"));
        }
        let (result, pending) = query.read(lua, &ctx, reply.as_ref().ok().copied())?;
        if !pending.is_empty() { reply?; }
        Ok(values(vec![result]))
    })))
}

fn badge_info(lua: &Lua, ctx: &WorldRef, method: &'static str, args: MultiValue) -> mlua::Result<Start> {
    let id = integer(&args, 0, method, "badgeId")?;
    if !(1..=9_007_199_254_740_991).contains(&id) { return Err(err("Invalid badge id")); }
    let weak = Rc::downgrade(ctx);
    appearance_queries::lookup(
        lua, ctx,
        move |lua, ctx| Ok(super::client_data::keyed_record(lua, ctx, "badgeInfo", &id.to_string())),
        || Request::BadgeInfo(id),
        Rc::new(move |lua, row| {
            let game = if method == "IsLegal" {
                let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
                super::scoped_user::experience(&ctx)
            } else { 0 };
            Ok(values(vec![super::services::social_records::badge(lua, id, row, method, game)?]))
        }),
    )
}

fn group_info(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<Start> {
    let id = integer(&args, 0, "GetGroupInfoAsync", "groupId")?;
    if !(1..=9_007_199_254_740_991).contains(&id) { return Err(err("Invalid group id")); }
    appearance_queries::lookup(
        lua, ctx,
        move |lua, ctx| Ok(super::client_data::keyed_record(lua, ctx, "groupInfo", &id.to_string())),
        || Request::GroupInfo(id),
        Rc::new(move |lua, row| {
            let table = super::services::social_records::group(lua, id, row)?;
            Ok(values(vec![Value::Table(table)]))
        }),
    )
}

fn fetch_group_info(fetch: &dyn Fetch, id: i64) -> Result<Json, String> {
    let base = format!("https://groups.roblox.com/v1/groups/{id}");
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let get = |url| {
        if Instant::now() >= deadline { return Err("Group lookup timed out".to_owned()); }
        fetch.fetch(&Request::Get(url))
    };
    let mut detail = get(base.clone())?;
    if detail["id"].as_i64() != Some(id) || !detail["name"].is_string() {
        return Err("Invalid group information".into());
    }
    let mut roles = get(format!("{base}/roles"))?;
    if roles["groupId"].as_i64() != Some(id) || !roles["roles"].is_array() {
        return Err("Invalid group roles".into());
    }
    let icons = get(format!("https://thumbnails.roblox.com/v1/groups/icons?groupIds={id}&size=150x150&format=Png&isCircular=false"))?;
    let icon = icons["data"].as_array().and_then(|rows| rows.iter().find(|row| row["targetId"].as_i64() == Some(id)))
        .ok_or("Missing group emblem")?;
    let emblem = match icon["state"].as_str() {
        Some("Completed") => icon["imageUrl"].as_str().filter(|s| !s.is_empty()).ok_or("Invalid group emblem")?,
        Some("Blocked" | "Moderated") => "",
        _ => return Err("Group emblem unavailable".into()),
    };
    // Do not retain unrelated fields such as the group shout in the cache.
    detail.as_object_mut().unwrap().retain(|k, _| matches!(k.as_str(), "id" | "name" | "description" | "owner"));
    detail["roles"] = roles["roles"].take();
    detail["emblemUrl"] = Json::String(emblem.into());
    Ok(detail)
}

fn group_list(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<Start> {
    use super::services::social_records::{groups, GroupSource};
    let user = integer(&args, 0, "GetGroupsAsync", "userId")?;
    let result = |table| values(vec![Value::Table(table)]);
    Start::session_first(
        lua, ctx,
        move |lua, ctx| Ok(groups(lua, GroupSource::Session(ctx, user))?.map(result)),
        || Ok(group_roles_request(user)),
        Rc::new(move |lua, page| groups(lua, GroupSource::Public(page))?.map(result).ok_or_else(|| err("Missing group list"))),
    )
}

// Complete and validate the list on the worker before publishing anything
// to the shared cache. A truncated list cannot prove non-membership.
fn fetch_groups(fetch: &dyn Fetch, user: i64) -> Result<Json, String> {
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let base = format!("https://groups.roblox.com/v2/users/{user}/groups/roles");
    let mut url = base.clone();
    let mut seen = std::collections::HashSet::new();
    let mut all = Vec::new();
    for _ in 0..16 {
        if Instant::now() >= deadline { return Err("Group lookup timed out".into()); }
        let mut page = fetch.fetch(&Request::Get(url))?;
        super::client_data::check_group_owner(&page, user).map_err(|e| e.to_string())?;
        let rows = page.get_mut("data").and_then(Json::as_array_mut)
            .filter(|rows| rows.len() <= 10_000 - all.len())
            .ok_or("Invalid group membership page")?;
        for row in rows.iter() {
            super::client_data::check_membership(row, user).map_err(|e| e.to_string())?;
        }
        all.append(rows);
        match &page["nextPageCursor"] {
            Json::Null => {}
            Json::String(cursor) if cursor.is_empty() => {}
            Json::String(cursor) if cursor.len() <= 512 && seen.insert(cursor.clone()) => {
                url = format!("{base}?cursor=");
                url.extend(url::form_urlencoded::byte_serialize(cursor.as_bytes()));
                continue;
            }
            _ => return Err("Invalid group membership cursor".into()),
        }
        let mut result = Json::Object(Default::default());
        result["data"] = Json::Array(all);
        return Ok(result);
    }
    Err("Too many group membership pages".into())
}

pub(super) fn public_roles(item: &Json) -> impl Iterator<Item = &Json> {
    let ordered = item["roles"].as_array().map_or(&[][..], Vec::as_slice);
    // A legacy summary can lack visibility flags. It must not reintroduce
    // a private or base role already described by the ordered list.
    let legacy = item.get("role").into_iter().filter(move |r| {
        !ordered.iter().any(|entry| match (entry["id"].as_i64(), r["id"].as_i64()) {
            (Some(a), Some(b)) => a == b,
            _ => entry["name"] == r["name"] && entry["rank"] == r["rank"],
        })
    });
    ordered.iter().chain(legacy).filter(|r| {
        ["isPublic", "IsPublic"].iter().all(|k| r.get(*k).is_none_or(|v| v == true))
            && ["isBaseRole", "IsBaseRole"].iter().all(|k| r.get(*k).is_none_or(|v| v == false))
            && r["rank"].as_i64().is_some_and(|rank| (0..=255).contains(&rank))
            && r["name"].is_string()
    })
}

/// Legacy rank and role methods display the first public non-base role.
pub(super) fn public_role(item: &Json) -> Option<&Json> {
    public_roles(item).next()
}

#[derive(Default)]
struct Membership {
    member: bool,
    role: Option<(i64, String)>,
}

impl Membership {
    // Membership alone is conclusive for IsInGroup. Rank and name may
    // arrive in a later chunk when the first contains only private roles.
    fn needs_more(&mut self, item: &Json, group: i64, membership_only: bool) -> bool {
        if item.pointer("/group/id").and_then(Json::as_i64) != Some(group)
            || item["isMember"] == false
        {
            return true;
        }
        self.member = true;
        if membership_only {
            return false;
        }
        if let Some(role) = public_role(item) {
            self.role = Some((role["rank"].as_i64().unwrap(), role["name"].as_str().unwrap().to_owned()));
            return false;
        }
        true
    }

    fn result(self) -> (bool, i64, String) {
        let (rank, name) = self.role.unwrap_or_else(|| {
            (0, if self.member { "Member" } else { "Guest" }.to_owned())
        });
        (self.member, rank, name)
    }
}

pub(super) fn known_group(
    lua: &Lua, ctx: &WorldRef, player: &str, user: i64, group: i64, membership_only: bool,
) -> mlua::Result<Option<(bool, i64, String)>> {
    let key = group.to_string();
    if let Some(entry) = ctx.borrow().nodes.peek(player)
        .and_then(|n| n.local_overrides.get("__Groups"))
        .and_then(|g| g.get(&key))
    {
        return Ok(Some(legacy_group(entry)));
    }
    let mut found = Membership::default();
    if super::client_data::visit_groups(lua, ctx, user, Some(group), !membership_only, |row, _| {
        Ok(found.needs_more(row, group, membership_only))
    })? {
        return Ok(Some(found.result()));
    }
    // The legacy map is not keyed by user. It belongs to the joining player.
    let world = ctx.borrow();
    if world.snapshot["local_player"].as_str() != Some(player) {
        return Ok(None);
    }
    Ok(world.snapshot["groups"].get(&key).map(legacy_group))
}

fn group_starter(lua: &Lua, ctx: &WorldRef, player: &str, args: MultiValue, method: &'static str, pick: fn(&Lua, (bool, i64, String)) -> mlua::Result<Value>) -> mlua::Result<Start> {
    let group = integer(&args, 0, method, "groupId")?;
    let user = user_id_of(ctx, player)?;
    let membership_only = method == "IsInGroup";
    if let Some(known) = known_group(lua, ctx, player, user, group, membership_only)? {
        return Ok(Start::Ready(values(vec![pick(lua, known)?])));
    }
    if user <= 0 {
        return Ok(Start::Ready(values(vec![pick(lua, (false, 0, "Guest".into()))?])));
    }
    let weak = Rc::downgrade(ctx);
    let player = player.to_owned();
    Ok(Start::Fetch(
        group_roles_request(user),
        Rc::new(move |lua, json| {
            let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
            if user_id_of(&ctx, &player)? != user {
                return Err(err("Player changed during group lookup"));
            }
            if let Some(known) = known_group(lua, &ctx, &player, user, group, membership_only)? {
                return Ok(values(vec![pick(lua, known)?]));
            }
            let json = json?;
            let mut found = Membership::default();
            for row in json["data"].as_array().into_iter().flatten() {
                if !found.needs_more(row, group, membership_only) {
                    break;
                }
            }
            Ok(values(vec![pick(lua, found.result())?]))
        }),
    ))
}

fn is_in_group(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<Start> {
    group_starter(lua, ctx, id, args, "IsInGroup", |_, m| Ok(Value::Boolean(m.0)))
}
fn rank_in_group(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<Start> {
    group_starter(lua, ctx, id, args, "GetRankInGroup", |_, m| Ok(Value::Integer(m.1)))
}
fn role_in_group(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<Start> {
    group_starter(lua, ctx, id, args, "GetRoleInGroup", |lua, m| Ok(Value::String(lua.create_string(&m.2)?)))
}







// ---------- users ----------

fn fetch_friends(source: Option<SessionFriends>, user: i64, fetch: Option<&dyn Fetch>) -> Result<Json, String> {
    let source = source.filter(|s| u64::try_from(user) == Ok(s.user)).ok_or("Friend reader unavailable")?;
    let started = Instant::now();
    let ids = source.assets.friend_ids(source.user).map_err(|_| "Friend list unavailable")?;
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    if let Ok(mut cache) = source.recent.lock() {
        if cache.as_ref().is_none_or(|(stamp, _)| *stamp < started) {
            *cache = Some((started, sorted.clone()));
        }
    }
    let Some(fetch) = fetch else { return Ok(serde_json::json!(ids)); };
    let profiles = fetch_request(fetch, &Request::Users(sorted))?;
    Ok(serde_json::json!({"ids": ids, "profiles": profiles}))
}

fn user_infos(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<Start> {
    let (ids, finish) = super::services::user_profiles(lua, ctx, id, args)?;
    if ids.is_empty() {
        return Ok(Start::Ready(finish(lua, Ok(&Json::Null))?));
    }
    Ok(Start::Fetch(Request::Users(ids), finish))
}

fn name_from_user_id(lua: &Lua, ctx: &WorldRef, players: &str, args: MultiValue) -> mlua::Result<Start> {
    let user = integer(&args, 0, "GetNameFromUserIdAsync", "userId")?;
    if let Some(username) = super::client_data::username(lua, ctx, players, user)? {
        return Ok(Start::Ready(values(vec![Value::String(lua.create_string(username)?)])));
    }
    let weak = Rc::downgrade(ctx);
    let players = players.to_owned();
    Ok(Start::Fetch(
        Request::Get(format!("https://users.roblox.com/v1/users/{user}")),
        Rc::new(move |lua, json| {
            let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
            if let Some(current) = super::client_data::username(lua, &ctx, &players, user)? {
                return Ok(values(vec![Value::String(lua.create_string(current)?)]));
            }
            let json = json?;
            let (name, _, _) = super::client_data::profile_fields(json, user)
                .filter(|_| json["id"].as_i64() == Some(user)).ok_or_else(|| err("user not found"))?;
            Ok(values(vec![Value::String(lua.create_string(name)?)]))
        }),
    ))
}

fn user_id_from_name(lua: &Lua, ctx: &WorldRef, players: &str, args: MultiValue) -> mlua::Result<Start> {
    let name = match args.front() {
        Some(Value::String(s)) => s.to_str()?.trim().to_owned(),
        _ => return Err(err("Argument 1 missing or nil")),
    };
    if name.is_empty() || name.len() > 64 {
        return Err(err("GetUserIdFromNameAsync: invalid user name"));
    }
    if let Some(id) = super::client_data::user_id(lua, ctx, players, &name)? {
        return Ok(Start::Ready(values(vec![Value::Integer(id)])));
    }
    let body = serde_json::json!({"usernames": [name], "excludeBannedUsers": true}).to_string();
    let weak = Rc::downgrade(ctx);
    let players = players.to_owned();
    Ok(Start::Fetch(
        Request::PostJson("https://users.roblox.com/v1/usernames/users".into(), body),
        Rc::new(move |lua, json| {
            let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
            if let Some(id) = super::client_data::user_id(lua, &ctx, &players, &name)? {
                return Ok(values(vec![Value::Integer(id)]));
            }
            let json = json?;
            let id = json["data"].as_array().and_then(|rows| {
                let [row] = rows.as_slice() else { return None };
                let requested = row.get("requestedUsername").unwrap_or(&row["name"]);
                if !requested.as_str()?.eq_ignore_ascii_case(&name) { return None; }
                row["id"].as_i64().filter(|id| *id > 0 && super::client_data::profile_id_matches(row, *id))
            }).ok_or_else(|| err("user not found"))?;
            let id = super::client_data::checked_user_id(lua, &ctx, &name, id)?;
            Ok(values(vec![Value::Integer(id)]))
        }),
    ))
}


/// `Players:GetHumanoidDescriptionFromUserId(userId)`: the avatar Roblox
/// has on record (avatar.roblox.com, the public v2 avatar endpoint) as a new
/// unparented HumanoidDescription, with its scales, body colors, body parts,
/// clothing, animations and accessories, and the BodyPartDescription and
/// AccessoryDescription children Roblox gives it (checked on a server).
fn humanoid_description_from_user_id(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<Start> {
    let user = integer(&args, 0, "GetHumanoidDescriptionFromUserId", "userId")?;
    if !(1..(1 << 53)).contains(&user) {
        return Err(err("Players:GetHumanoidDescriptionFromUserId() got invalid userId"));
    }
    let weak = Rc::downgrade(ctx);
    appearance_queries::avatar_lookup(
        lua, ctx, user,
        Rc::new(move |lua, json| {
            let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
            Ok(values(vec![humanoid_description(lua, &ctx, json)?]))
        }),
    )
}

#[path = "appearance_queries.rs"]
mod appearance_queries;

/// The HumanoidDescription property, or the accessory type, an avatar asset
/// type fills (Roblox's AssetType ids).
enum AvatarSlot {
    Property(&'static str),
    Accessory(&'static str, &'static str, bool),
}

fn avatar_slot(asset_type: i64) -> Option<AvatarSlot> {
    use AvatarSlot::*;
    Some(match asset_type {
        2 => Property("GraphicTShirt"),
        11 => Property("Shirt"),
        12 => Property("Pants"),
        17 | 79 => Property("Head"),
        18 => Property("Face"),
        27 => Property("Torso"),
        28 => Property("RightArm"),
        29 => Property("LeftArm"),
        30 => Property("LeftLeg"),
        31 => Property("RightLeg"),
        48 => Property("ClimbAnimation"),
        50 => Property("FallAnimation"),
        51 => Property("IdleAnimation"),
        52 => Property("JumpAnimation"),
        53 => Property("RunAnimation"),
        54 => Property("SwimAnimation"),
        55 => Property("WalkAnimation"),
        78 => Property("MoodAnimation"),
        8 => Accessory("Hat", "HatAccessory", false),
        41 => Accessory("Hair", "HairAccessory", false),
        42 => Accessory("Face", "FaceAccessory", false),
        43 => Accessory("Neck", "NeckAccessory", false),
        44 => Accessory("Shoulder", "ShouldersAccessory", false),
        45 => Accessory("Front", "FrontAccessory", false),
        46 => Accessory("Back", "BackAccessory", false),
        47 => Accessory("Waist", "WaistAccessory", false),
        64 => Accessory("TShirt", "", true),
        65 => Accessory("Shirt", "", true),
        66 => Accessory("Pants", "", true),
        67 => Accessory("Jacket", "", true),
        68 => Accessory("Sweater", "", true),
        69 => Accessory("Shorts", "", true),
        70 => Accessory("LeftShoe", "", true),
        71 => Accessory("RightShoe", "", true),
        72 => Accessory("DressSkirt", "", true),
        76 => Accessory("Eyebrow", "", false),
        77 => Accessory("Eyelash", "", false),
        _ => return None,
    })
}

fn enum_json(kind: &str, name: &str) -> Json {
    let value = super::enums::catalog_items(kind)
        .and_then(|items| items.into_iter().find(|(item, _)| item == name).map(|(_, value)| value))
        .unwrap_or(0);
    serde_json::json!({"$enum": {"type": kind, "name": name, "value": value}})
}

fn avatar_color(value: &Json) -> Option<Json> {
    if let Some(rgb) = value.get("$color3").and_then(Json::as_array) {
        if rgb.len()==3 && rgb.iter().all(|c|c.as_f64().is_some_and(|n|n.is_finite())) {
            return Some(serde_json::json!({"$color3":rgb}));
        }
    }
    color3_hex(value.as_str())
}

fn color3_hex(text: Option<&str>) -> Option<Json> {
    let text = text?.trim_start_matches('#');
    if text.len() != 6 || !text.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).ok().map(|v| v as f64 / 255.0);
    Some(serde_json::json!({"$color3": [channel(0)?, channel(2)?, channel(4)?]}))
}

fn vector3_json(value: Option<&Json>, default: f64) -> Json {
    let axis = |key: &str| value.and_then(|v| v.get(key).or_else(|| v.get(key.to_ascii_lowercase())))
        .and_then(Json::as_f64).unwrap_or(default);
    serde_json::json!({"$vector3": [axis("X"), axis("Y"), axis("Z")]})
}

fn humanoid_description(lua: &Lua, ctx: &WorldRef, json: &Json) -> mlua::Result<Value> {
    let description = world::create_instance(lua, ctx, "HumanoidDescription", None)?;
    let id = world::instance_id(&description).ok_or_else(|| err("HumanoidDescription was not created"))?;
    let set = |id: &str, key: &str, value: Json| world::set_property(lua, ctx, id, key, value);
    for (key, field) in [
        ("HeightScale", "height"),
        ("WidthScale", "width"),
        ("HeadScale", "head"),
        ("DepthScale", "depth"),
        ("ProportionScale", "proportion"),
        ("BodyTypeScale", "bodyType"),
    ] {
        if let Some(value) = json.get("scales").or_else(|| json.get("scale"))
            .and_then(|scales|scales.get(field)).and_then(Json::as_f64) {
            set(&id, key, Json::from(value))?;
        }
    }
    // Roblox's order of the BodyPartDescription children (checked).
    let parts = [
        ("Head", "HeadColor", "headColor3"),
        ("LeftArm", "LeftArmColor", "leftArmColor3"),
        ("RightArm", "RightArmColor", "rightArmColor3"),
        ("Torso", "TorsoColor", "torsoColor3"),
        ("LeftLeg", "LeftLegColor", "leftLegColor3"),
        ("RightLeg", "RightLegColor", "rightLegColor3"),
    ];
    let mut colors = HashMap::new();
    for (part, key, field) in parts {
        let hex = json.get("bodyColor3s").and_then(|v| v.get(field))
            .or_else(|| json.get("bodyColors").and_then(|v| v.get(field.trim_end_matches('3'))));
        let color = hex.and_then(avatar_color).or_else(|| {
            let field = format!("{}Id", field.trim_end_matches('3'));
            let brick = json.get("bodyColors")?.get(field)?.as_i64()?;
            super::sequences::brick_color3_json(&serde_json::json!({"$brickcolor":brick})).ok()
        });
        if let Some(color) = color {
            set(&id, key, color.clone())?;
            colors.insert(part, color);
        }
    }
    let mut part_assets: HashMap<&str, i64> = HashMap::new();
    let mut rigid: HashMap<&str, Vec<String>> = HashMap::new();
    let mut accessories = Vec::new();
    for asset in json.get("assets").and_then(Json::as_array).into_iter().flatten() {
        let (Some(asset_id), Some(kind)) = (
            asset.get("id").and_then(Json::as_i64),
            asset.pointer("/assetType/id").and_then(Json::as_i64),
        ) else {
            continue;
        };
        match avatar_slot(kind) {
            Some(AvatarSlot::Property(key)) => {
                set(&id, key, Json::from(asset_id))?;
                if matches!(key, "Head" | "Torso" | "RightArm" | "LeftArm" | "LeftLeg" | "RightLeg") {
                    part_assets.insert(key, asset_id);
                }
            }
            Some(AvatarSlot::Accessory(kind, key, layered)) => {
                if !key.is_empty() {
                    rigid.entry(key).or_default().push(asset_id.to_string());
                }
                accessories.push((asset_id, kind, layered, asset.get("meta").cloned()));
            }
            None => {}
        }
    }
    for (key, ids) in rigid {
        set(&id, key, Json::from(ids.join(",")))?;
    }
    for (part, _, _) in parts {
        let child = world::create_instance(lua, ctx, "BodyPartDescription", None)?;
        let child_id = world::instance_id(&child).ok_or_else(|| err("BodyPartDescription was not created"))?;
        set(&child_id, "BodyPart", enum_json("BodyPart", part))?;
        set(&child_id, "AssetId", Json::from(part_assets.get(part).copied().unwrap_or(0)))?;
        if let Some(color) = colors.get(part) {
            set(&child_id, "Color", color.clone())?;
        }
        set(&child_id, "Parent", serde_json::json!({"$ref": id}))?;
    }
    for (asset_id, kind, layered, meta) in accessories {
        let child = world::create_instance(lua, ctx, "AccessoryDescription", None)?;
        let child_id = world::instance_id(&child).ok_or_else(|| err("AccessoryDescription was not created"))?;
        set(&child_id, "AssetId", Json::from(asset_id))?;
        set(&child_id, "AccessoryType", enum_json("AccessoryType", kind))?;
        set(&child_id, "IsLayered", Json::from(layered))?;
        let meta = meta.as_ref();
        // Roblox (checked) numbers a rigid accessory's Order 1.
        let order = meta.and_then(|m| m.get("order")).and_then(Json::as_i64).unwrap_or(1);
        set(&child_id, "Order", Json::from(order))?;
        if let Some(puffiness) = meta.and_then(|m| m.get("puffiness")).and_then(Json::as_f64) {
            set(&child_id, "Puffiness", Json::from(puffiness))?;
        }
        set(&child_id, "Position", vector3_json(meta.and_then(|m| m.get("position")), 0.0))?;
        set(&child_id, "Rotation", vector3_json(meta.and_then(|m| m.get("rotation")), 0.0))?;
        set(&child_id, "Scale", vector3_json(meta.and_then(|m| m.get("scale")), 1.0))?;
        set(&child_id, "Parent", serde_json::json!({"$ref": id}))?;
    }
    super::emotes::load_avatar(ctx, &id, json)?;
    Ok(description)
}

// ---------- wiring ----------

#[path = "catalog_queries.rs"]
mod catalog_queries;
pub(super) use catalog_queries::search_rows;
#[path = "store_queries.rs"]
mod store_queries;

const METHODS: &[(&str, &str, Starter)] = &[
    ("MarketplaceService", "PlayerOwnsAsset", |l,c,s,a| super::services::item_ownership(l,c,s,a,"PlayerOwnsAsset")),
    ("MarketplaceService", "PlayerOwnsAssetAsync", |l,c,s,a| super::services::item_ownership(l,c,s,a,"PlayerOwnsAssetAsync")),
    ("MarketplaceService", "PlayerOwnsBundle", |l,c,s,a| super::services::item_ownership(l,c,s,a,"PlayerOwnsBundle")),
    ("MarketplaceService", "PlayerOwnsBundleAsync", |l,c,s,a| super::services::item_ownership(l,c,s,a,"PlayerOwnsBundleAsync")),
    ("MarketplaceService", "UserOwnsGamePassAsync", |l,c,s,a| super::services::pass_ownership(l,c,s,a,false)),
    ("MarketplaceService", "GetPassOwnershipAsync", |l,c,s,a| super::services::pass_ownership(l,c,s,a,true)),
    ("MarketplaceService", "GetProductInfo", |l,c,_,a| super::services::product_info::start(l,c,"GetProductInfo",a)),
    ("MarketplaceService", "GetProductInfoAsync", |l,c,_,a| super::services::product_info::start(l,c,"GetProductInfoAsync",a)),
    ("PolicyService", "GetPolicyInfoForPlayerAsync", super::services::policy_start),
    ("UserService", "GetUserInfosByUserIdsAsync", user_infos),
    ("Players", "GetFriendsAsync", super::services::friend_pages),
    ("Player", "IsFriendsWithAsync", super::services::friend_check),
    ("Player", "IsFriendsWith", super::services::friend_check),
    ("Player", "isFriendsWith", super::services::friend_check),
    ("Player", "IsBestFriendsWith", super::services::friend_check),
    ("Player", "IsInGroup", is_in_group),
    ("Player", "GetRankInGroup", rank_in_group),
    ("Player", "GetRankInGroupAsync", rank_in_group),
    ("Player", "GetRoleInGroup", role_in_group),
    ("Player", "GetRoleInGroupAsync", role_in_group),
    ("Players", "GetNameFromUserIdAsync", name_from_user_id),
    ("Players", "GetUserThumbnailAsync", thumbnail),
    ("Players", "GetUserIdFromNameAsync", user_id_from_name),
    ("Players", "GetHumanoidDescriptionFromUserId", humanoid_description_from_user_id),
    ("Players", "GetHumanoidDescriptionFromUserIdAsync", humanoid_description_from_user_id),
    ("Player", "IsInGroupAsync", is_in_group),
    ("Players", "GetCharacterAppearanceInfoAsync", appearance_queries::appearance),
    ("Players", "GetHumanoidDescriptionFromOutfitIdAsync", appearance_queries::outfit),
    ("Players", "GetHumanoidDescriptionFromOutfitId", appearance_queries::outfit),
    ("GroupService", "GetRolesInGroupAsync", appearance_queries::roles),
    ("GroupService", "GetGroupsAsync", group_list),
    ("GroupService", "GetGroupInfoAsync", group_info),
    ("BadgeService", "GetBadgeInfoAsync", |l,c,_,a| badge_info(l,c,"GetBadgeInfoAsync",a)),
    ("BadgeService", "IsDisabled", |l,c,_,a| badge_info(l,c,"IsDisabled",a)),
    ("BadgeService", "IsLegal", |l,c,_,a| badge_info(l,c,"IsLegal",a)),
    ("BadgeService", "UserHasBadge", |l,c,s,a| badge_awards(l,c,s,a,"UserHasBadge")),
    ("BadgeService", "UserHasBadgeAsync", |l,c,s,a| badge_awards(l,c,s,a,"UserHasBadgeAsync")),
    ("BadgeService", "CheckUserBadgesAsync", |l,c,s,a| badge_awards(l,c,s,a,"CheckUserBadgesAsync")),
    ("BadgeService", "GetUserBadgesAsync", |l,c,s,a| badge_awards(l,c,s,a,"GetUserBadgesAsync")),
    ("GroupService", "GetAlliesAsync", catalog_queries::allies),
    ("GroupService", "GetEnemiesAsync", catalog_queries::enemies),
    ("AssetService", "GetBundleDetailsAsync", catalog_queries::bundle),
    ("AssetService", "SearchAudio", store_queries::audio),
    ("AssetService", "SearchAudioAsync", store_queries::audio),
    ("AssetService", "GetAudioMetadataAsync", store_queries::metadata),
    ("InsertService", "GetFreeDecals", store_queries::decals),
    ("InsertService", "GetFreeDecalsAsync", store_queries::decals),
    ("InsertService", "GetFreeModels", store_queries::models),
    ("InsertService", "GetFreeModelsAsync", store_queries::models),
    ("AvatarEditorService", "GetBundlesByAssetIdAsync", catalog_queries::bundles_by_asset),
    ("AvatarEditorService", "GetRecommendedBundlesAsync", catalog_queries::recommendations),
    ("AvatarEditorService", "GetRecommendedAssetsAsync", catalog_queries::asset_recommendations),
    ("AvatarEditorService", "GetItemDetailsAsync", catalog_queries::item),
    ("AvatarEditorService", "GetBatchItemDetailsAsync", catalog_queries::batch),
    ("AvatarEditorService", "GetOutfitDetailsAsync", catalog_queries::outfit),
    ("AvatarEditorService", "GetOutfitDetails", catalog_queries::outfit),
    ("AvatarEditorService", "GetItemDetails", catalog_queries::item),
    ("AvatarEditorService", "GetBatchItemDetails", catalog_queries::batch),
    ("AvatarEditorService", "GetRecommendedAssets", catalog_queries::asset_recommendations),
    ("AvatarEditorService", "GetRecommendedBundles", catalog_queries::recommendations),
];

fn getter(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let Some(&(class, name, starter)) = METHODS.iter().find(|(c, n, _)| *n == key && world::is_a(ctx,id,c)) else {
        return Ok(None);
    };
    Ok(Some(Value::Function(driver(lua, ctx, class, name, starter)?)))
}

/// True for methods answered here; plain method registrations for these are
/// skipped so the yielding version is the one scripts get.
pub(super) fn handles(class: &str, name: &str) -> bool {
    METHODS.iter().any(|(c, n, _)| *c == class && *n == name)
}

pub(super) fn install(ctx: &WorldRef) {
    for &(class, name, _) in METHODS {
        world::register_class_keyed_getter(ctx, class, name, getter);
    }
}
