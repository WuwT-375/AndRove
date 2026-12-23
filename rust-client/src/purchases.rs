//! Buying developer products and game passes with the account's Robux, the
//! way Roblox's client completes a purchase when the player confirms the
//! prompt a game opened.
//!
//! Off unless the session has a purchase policy (`ROVE_PURCHASES` for the CLI
//! and the worker, or the worker's `--purchases`): then a prompt from a policy
//! account, in an allowed place, for an allowed product, is held open until
//! it is confirmed (Rove AI's `buy_product`, the executor's
//! `confirmpurchase`) or, with `auto_confirm`, bought at once, within the
//! Robux caps. Everything else is declined, as before. Every attempt is
//! written to the client's log and kept in its status.
//!
//! The purchase is the request Roblox's client sends (RobloxPlayer 0.749,
//! `MarketplaceService::PerformPurchase`, read in IDA): for a developer
//! product `POST apis.roblox.com/developer-products/v1/developer-products/
//! {productId}/purchase` with `{expectedPrice, requestId, saleLocationType:
//! "Game", saleLocationId: placeId}`; for a game pass `POST apis.roblox.com/
//! game-passes/v1/game-passes/{its ProductId}/purchase` with `{expectedCurrency:
//! 1, expectedPrice, expectedSellerId: 0, expectedPromoId: 0, userAssetId: 0,
//! saleLocationType: "Game", saleLocationId: placeId}`; both with the
//! `Roblox-Place-Id` header (without it Roblox answers "Invalid placeId") and
//! Roblox's anti-CSRF token. The price is read from Roblox first and sent as
//! the expected price, so Roblox refuses the sale if it changed. The game's
//! server hears of the sale from Roblox (ProcessReceipt); the client only
//! reports the prompt's outcome, as Roblox's own client does.
//!
//! Checked for real on 6 Dec 2026 (one 5 Robux developer product): Roblox
//! answered 200 `{"transactionStatus":"Success","success":true,"productId",
//! "price","receiptType":"DeveloperProduct","purchased":true,"receipt"}` and
//! the balance dropped by the price. An account short of Robux gets 400
//! `{"errorCode":"BadRequest","errorMessage":"... Insufficient funds ..."}`.
use crate::allocation::{HttpReply, RobloxSession};
use crate::dashboard::DashboardControl;
use serde_json::{json, Value as Json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_RECORDS: usize = 50;
const MAX_PROMPTS: usize = 16;
const DONE_KEPT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Product,
    GamePass,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Product => "developer product",
            Kind::GamePass => "game pass",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Kind::Product => "product",
            Kind::GamePass => "game_pass",
        }
    }
}

/// Who may buy what, and how much may be spent. Every limit is explicit:
/// a policy names its accounts, places and caps, or it doesn't load.
#[derive(Clone, Debug, PartialEq)]
pub struct PurchasePolicy {
    /// Roblox user ids allowed to buy (the funded account).
    pub accounts: Vec<u64>,
    /// Place ids purchases may be made in.
    pub places: Vec<u64>,
    pub max_robux_per_purchase: u64,
    pub max_robux_per_session: u64,
    /// Only these product (or game pass) ids, when given.
    pub products: Option<Vec<u64>>,
    /// Game passes too (developer products only by default).
    pub game_passes: bool,
    /// Buy a game's prompt at once instead of waiting for a confirmation.
    pub auto_confirm: bool,
    /// How long an unconfirmed prompt stays open before it is declined.
    pub prompt_seconds: u64,
    /// The owner's own accounts (~/.config/rove/cookie, main-cookie) may buy.
    pub allow_owner_account: bool,
    /// Do everything but the purchase request: the log shows the request
    /// that would have been sent (cookie and token redacted).
    pub dry_run: bool,
}

fn id_list(value: &Json, key: &str) -> Result<Vec<u64>, String> {
    let list = value
        .as_array()
        .ok_or_else(|| format!("purchase policy: {key} must be a list of ids"))?;
    if list.is_empty() || list.len() > 100 {
        return Err(format!("purchase policy: {key} must list 1 to 100 ids"));
    }
    list.iter()
        .map(|item| {
            item.as_u64()
                .or_else(|| item.as_str().and_then(|s| s.trim().parse().ok()))
                .filter(|id| *id > 0)
                .ok_or_else(|| format!("purchase policy: {key} has an id that isn't a positive number"))
        })
        .collect()
}

impl PurchasePolicy {
    /// A policy from JSON, e.g. `{"accounts":[123],"places":[14787369036],
    /// "max_robux_per_purchase":25,"max_robux_per_session":50,
    /// "products":[1698495048]}`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: Json = serde_json::from_str(text.trim())
            .map_err(|_| "purchase policy: not valid JSON".to_string())?;
        let object = value
            .as_object()
            .ok_or("purchase policy: expected a JSON object")?;
        const KEYS: &[&str] = &[
            "accounts", "places", "max_robux_per_purchase", "max_robux_per_session", "products",
            "game_passes", "auto_confirm", "prompt_seconds", "allow_owner_account", "dry_run",
        ];
        if let Some(unknown) = object.keys().find(|key| !KEYS.contains(&key.as_str())) {
            return Err(format!("purchase policy: unknown setting {unknown}"));
        }
        let required = |key: &str| {
            object
                .get(key)
                .ok_or_else(|| format!("purchase policy: {key} is required"))
        };
        let robux = |key: &str, max: u64| -> Result<u64, String> {
            required(key)?
                .as_u64()
                .filter(|n| (1..=max).contains(n))
                .ok_or_else(|| format!("purchase policy: {key} must be 1 to {max} Robux"))
        };
        let flag = |key: &str| -> Result<bool, String> {
            match object.get(key) {
                None => Ok(false),
                Some(Json::Bool(on)) => Ok(*on),
                Some(_) => Err(format!("purchase policy: {key} must be true or false")),
            }
        };
        Ok(Self {
            accounts: id_list(required("accounts")?, "accounts")?,
            places: id_list(required("places")?, "places")?,
            max_robux_per_purchase: robux("max_robux_per_purchase", 100_000)?,
            max_robux_per_session: robux("max_robux_per_session", 1_000_000)?,
            products: object
                .get("products")
                .map(|list| id_list(list, "products"))
                .transpose()?,
            game_passes: flag("game_passes")?,
            auto_confirm: flag("auto_confirm")?,
            prompt_seconds: match object.get("prompt_seconds") {
                None => 120,
                Some(n) => n
                    .as_u64()
                    .filter(|n| (5..=3600).contains(n))
                    .ok_or("purchase policy: prompt_seconds must be 5 to 3600")?,
            },
            allow_owner_account: flag("allow_owner_account")?,
            dry_run: flag("dry_run")?,
        })
    }

    /// `ROVE_PURCHASES`: unset, empty or "off" means no purchases.
    pub fn from_env() -> Result<Option<Self>, String> {
        match std::env::var("ROVE_PURCHASES") {
            Ok(text) if !text.trim().is_empty() && !matches!(text.trim(), "0" | "off" | "false") => {
                Self::parse(&text).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn summary(&self) -> Json {
        json!({
            "accounts": self.accounts,
            "places": self.places,
            "max_robux_per_purchase": self.max_robux_per_purchase,
            "max_robux_per_session": self.max_robux_per_session,
            "products": self.products,
            "game_passes": self.game_passes,
            "auto_confirm": self.auto_confirm,
            "prompt_seconds": self.prompt_seconds,
            "allow_owner_account": self.allow_owner_account,
            "dry_run": self.dry_run,
        })
    }

    /// Checks that need no network: kind, product list, place.
    fn admits(&self, kind: Kind, id: u64, place_id: u64) -> Result<(), String> {
        if kind == Kind::GamePass && !self.game_passes {
            return Err("game passes aren't allowed by the purchase policy".into());
        }
        if id == 0 {
            return Err("there is no product 0".into());
        }
        if let Some(products) = &self.products {
            if !products.contains(&id) {
                return Err(format!("{} {id} isn't on the purchase policy's product list", kind.label()));
            }
        }
        if !self.places.contains(&place_id) {
            return Err(format!("purchases aren't allowed in place {place_id}"));
        }
        Ok(())
    }
}

/// The paths a purchase defaults to (the files the owner's accounts are in).
pub fn owner_cookie_files() -> Vec<std::path::PathBuf> {
    let Some(home) = std::env::var_os("HOME") else { return Vec::new() };
    let dir = std::path::PathBuf::from(home).join(".config/rove");
    vec![dir.join("cookie"), dir.join("main-cookie")]
}

/// What Roblox says about a product before buying it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProductInfo {
    /// The id the purchase goes to (a game pass's ProductId, not its id).
    pub product_id: u64,
    pub name: String,
    pub price: u64,
    pub for_sale: bool,
    pub universe_id: Option<u64>,
}

/// Roblox's web API, as a purchase uses it. Tests replace the network.
pub(crate) trait Web: Send {
    fn product_info(&mut self, kind: Kind, id: u64) -> Result<ProductInfo, String>;
    fn balance(&mut self) -> Result<u64, String>;
    fn purchase(&mut self, kind: Kind, info: &ProductInfo, request_id: &str) -> Result<HttpReply, String>;
    /// The purchase request as it would be sent, secrets redacted.
    fn preview(&self, kind: Kind, info: &ProductInfo, request_id: &str) -> Json;
}

/// The account's own authenticated session.
pub(crate) struct SessionWeb {
    session: RobloxSession,
    user_id: u64,
    place_id: u64,
}

/// The JSON body Roblox's client sends to buy `info` (see the module notes).
pub(crate) fn purchase_body(kind: Kind, price: u64, request_id: &str, place_id: u64) -> Json {
    match kind {
        Kind::Product => json!({
            "expectedPrice": price,
            "requestId": request_id,
            "saleLocationType": "Game",
            "saleLocationId": place_id,
        }),
        Kind::GamePass => json!({
            "expectedCurrency": 1,
            "expectedPrice": price,
            "expectedSellerId": 0,
            "expectedPromoId": 0,
            "userAssetId": 0,
            "saleLocationType": "Game",
            "saleLocationId": place_id,
        }),
    }
}

pub(crate) fn purchase_path(kind: Kind, product_id: u64) -> String {
    match kind {
        Kind::Product => format!("/developer-products/v1/developer-products/{product_id}/purchase"),
        Kind::GamePass => format!("/game-passes/v1/game-passes/{product_id}/purchase"),
    }
}

fn reply_error(reply: &HttpReply) -> String {
    let data = reply.data.as_ref();
    let message = data
        .and_then(|d| {
            d.get("errorMessage")
                .or_else(|| d.get("errorMsg"))
                .or_else(|| d.pointer("/errors/0/message"))
                .or_else(|| d.get("reason"))
        })
        .and_then(Json::as_str)
        .filter(|m| !m.is_empty());
    match message {
        Some(m) => format!("HTTP {}: {}", reply.http_status, m.chars().take(300).collect::<String>()),
        None => format!("HTTP {}", reply.http_status),
    }
}

impl SessionWeb {
    pub(crate) fn new(session: RobloxSession, user_id: u64, place_id: u64) -> Self {
        Self { session, user_id, place_id }
    }

    /// A read-only GET. Roblox's product details endpoint now and then
    /// answers a burst with 429 or a bare 5xx, so those (and transport
    /// errors) are tried again twice; nothing here spends anything.
    fn get(&mut self, host: &str, path: &str) -> Result<Json, String> {
        let mut tries = 0;
        let reply = loop {
            tries += 1;
            let reply = self.session.request(host, path, "GET", None, false);
            let again = match &reply {
                Ok(r) => r.http_status == 429 || r.http_status >= 500,
                Err(_) => true,
            };
            if !again || tries >= 3 {
                break reply.map_err(|e| e.to_string())?;
            }
            std::thread::sleep(Duration::from_millis(700 * tries));
        };
        if reply.challenge_present {
            return Err("Roblox asked for a security check".into());
        }
        if reply.http_status != 200 {
            return Err(reply_error(&reply));
        }
        reply.data.ok_or_else(|| "Roblox sent an unreadable reply".into())
    }
}

impl Web for SessionWeb {
    fn product_info(&mut self, kind: Kind, id: u64) -> Result<ProductInfo, String> {
        let path = match kind {
            Kind::Product => format!("/developer-products/v1/developer-products/{id}/details"),
            Kind::GamePass => format!("/game-passes/v1/game-passes/{id}/product-info"),
        };
        let data = self.get("apis.roblox.com", &path)?;
        let number = |key: &str| data.get(key).and_then(Json::as_u64);
        let product_id = number("ProductId").filter(|n| *n > 0).ok_or("Roblox gave no ProductId")?;
        if kind == Kind::Product && product_id != id {
            return Err(format!("Roblox describes product {product_id}, not {id}"));
        }
        Ok(ProductInfo {
            product_id,
            name: data
                .get("Name")
                .or_else(|| data.get("DisplayName"))
                .and_then(Json::as_str)
                .unwrap_or("")
                .chars()
                .take(100)
                .collect(),
            price: number("PriceInRobux").ok_or("Roblox gave no Robux price (not sold for Robux)")?,
            for_sale: data.get("IsForSale").and_then(Json::as_bool).unwrap_or(false),
            universe_id: number("UniverseId"),
        })
    }

    fn balance(&mut self) -> Result<u64, String> {
        let data = self.get("economy.roblox.com", &format!("/v1/users/{}/currency", self.user_id))?;
        data.get("robux").and_then(Json::as_u64).ok_or_else(|| "Roblox gave no Robux balance".into())
    }

    fn preview(&self, kind: Kind, info: &ProductInfo, request_id: &str) -> Json {
        let body = purchase_body(kind, info.price, request_id, self.place_id);
        self.session.preview_request(
            "apis.roblox.com",
            &purchase_path(kind, info.product_id),
            "POST",
            Some(&body),
            &[("Roblox-Place-Id", self.place_id.to_string())],
        )
    }

    fn purchase(&mut self, kind: Kind, info: &ProductInfo, request_id: &str) -> Result<HttpReply, String> {
        let body = purchase_body(kind, info.price, request_id, self.place_id);
        self.session
            .request_with_headers(
                "apis.roblox.com",
                &purchase_path(kind, info.product_id),
                "POST",
                Some(&body),
                true,
                &[("Roblox-Place-Id", self.place_id.to_string())],
            )
            .map_err(|e| e.to_string())
    }
}

/// One attempt's outcome.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub bought: bool,
    /// Robux that left the account (also when Roblox's answer was lost).
    pub charged: u64,
    pub record: Json,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub(crate) struct Attempt<'a> {
    pub policy: &'a PurchasePolicy,
    pub kind: Kind,
    pub id: u64,
    pub max_price: u64,
    pub place_id: u64,
    pub universe_id: Option<u64>,
    pub spent: u64,
}

/// Check the price and caps, then buy: the whole purchase, network included.
pub(crate) fn run_purchase(web: &mut dyn Web, attempt: &Attempt) -> Outcome {
    let policy = attempt.policy;
    let mut record = json!({
        "time": now_unix(),
        "kind": attempt.kind.key(),
        "id": attempt.id,
        "place_id": attempt.place_id,
        "max_price": attempt.max_price,
    });
    let finish = |mut record: Json, result: &str, reason: String, bought: bool, charged: u64| {
        record["result"] = json!(result);
        record["reason"] = json!(reason);
        record["spent_robux"] = json!(attempt.spent + charged);
        Outcome { bought, charged, record }
    };
    let info = match web.product_info(attempt.kind, attempt.id) {
        Ok(info) => info,
        Err(e) => return finish(record, "failed", format!("could not read the price: {e}"), false, 0),
    };
    record["name"] = json!(info.name);
    record["price"] = json!(info.price);
    record["product_id"] = json!(info.product_id);
    let refuse = |record, reason: String| finish(record, "refused", reason, false, 0);
    if !info.for_sale {
        return refuse(record, "it isn't for sale".into());
    }
    if let (Some(product), Some(game)) = (info.universe_id, attempt.universe_id) {
        if product != game {
            return refuse(record, format!("it belongs to experience {product}, not this one ({game})"));
        }
    }
    if info.price > attempt.max_price {
        return refuse(record, format!("it costs {} Robux, more than the {} allowed for this purchase", info.price, attempt.max_price));
    }
    if info.price > policy.max_robux_per_purchase {
        return refuse(record, format!("it costs {} Robux, over the policy's {} per purchase", info.price, policy.max_robux_per_purchase));
    }
    if attempt.spent + info.price > policy.max_robux_per_session {
        return refuse(record, format!(
            "it costs {} Robux and {} of the session's {} are spent",
            info.price, attempt.spent, policy.max_robux_per_session
        ));
    }
    let before = match web.balance() {
        Ok(balance) => balance,
        Err(e) => return finish(record, "failed", format!("could not read the Robux balance: {e}"), false, 0),
    };
    record["balance_before"] = json!(before);
    let short = before < info.price;
    if short && !policy.dry_run {
        return refuse(record, format!("the account has {before} Robux and it costs {}", info.price));
    }
    let request_id = match crate::allocation::new_join_attempt_id() {
        Ok(id) => id.to_uppercase(),
        Err(_) => return finish(record, "failed", "could not make a request id".into(), false, 0),
    };
    record["request_id"] = json!(request_id);
    if policy.dry_run {
        record["dry_run_request"] = web.preview(attempt.kind, &info, &request_id);
        let reason = if short {
            format!("dry run: the purchase request was not sent (and the account has {before} Robux, short of {})", info.price)
        } else {
            "dry run: everything checked; the purchase request was not sent".into()
        };
        return finish(record, "dry_run", reason, false, 0);
    }
    let reply = web.purchase(attempt.kind, &info, &request_id);
    let after = web.balance().ok();
    record["balance_after"] = json!(after);
    // What left the account, by the balance (Roblox's answer may be lost).
    let dropped = after.map_or(0, |after| before.saturating_sub(after));
    match reply {
        Err(e) => {
            let reason = format!("the purchase request failed: {e}");
            finish(record, if dropped > 0 { "uncertain" } else { "failed" }, reason, false, dropped)
        }
        Ok(reply) => {
            let data = reply.data.clone().unwrap_or(Json::Null);
            // Roblox's answer as it came (it holds no secrets), for the log.
            record["http_status"] = json!(reply.http_status);
            record["response"] = data.clone();
            let purchased = data.get("purchased").and_then(Json::as_bool) == Some(true);
            let reason = data.get("reason").and_then(Json::as_str).unwrap_or("");
            if reply.challenge_present {
                finish(record, "failed", "Roblox asked for a security check (two-step verification?)".into(), false, dropped)
            } else if reply.http_status == 200 && purchased {
                let charged = data.get("price").and_then(Json::as_u64).unwrap_or(info.price).max(dropped);
                finish(record, "bought", "Roblox confirmed the purchase".into(), true, charged)
            } else if reply.http_status == 200 && data.get("purchased").is_none() && dropped >= info.price {
                // An answer without the flag, but the Robux left: it went through.
                finish(record, "bought", "the Robux left the account (Roblox's answer had no purchased flag)".into(), true, dropped)
            } else if reply.http_status == 200 && attempt.kind == Kind::GamePass && reason == "AlreadyOwned" {
                // Roblox's prompt counts this as done (bought on the web meanwhile).
                finish(record, "bought", "the account already owns it".into(), true, dropped)
            } else {
                finish(record, "failed", reply_error(&reply), false, dropped)
            }
        }
    }
}

/// What happened to a prompt.
#[derive(Clone, Debug, PartialEq)]
pub enum Polled {
    Pending,
    Done { bought: bool, record: Json },
    Unknown,
}

/// What a game's prompt becomes.
#[derive(Clone, Debug, PartialEq)]
pub enum Prompted {
    /// No purchase policy: declined at once, as before.
    Off,
    /// Refused by the policy (logged): declined at once.
    Declined(String),
    /// The same prompt is already open.
    Duplicate,
    /// Held open (or being bought): poll the ticket.
    Held(u64),
}

#[derive(Clone, Debug)]
enum Status {
    Waiting,
    Buying,
    Done { bought: bool, record: Json, at: Instant },
}

#[derive(Clone, Debug)]
struct Prompt {
    ticket: u64,
    kind: Kind,
    id: u64,
    opened: Instant,
    origin: &'static str,
    status: Status,
}

struct Session {
    policy: PurchasePolicy,
    web: Arc<Mutex<Box<dyn Web>>>,
    user_id: u64,
    place_id: u64,
    universe_id: Option<u64>,
    control: Option<DashboardControl>,
    /// Why this account may not buy at all.
    refused: Option<String>,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    // Prompts belong to one place. An outstanding charge, like the
    // spending cap, belongs to the worker and survives a teleport.
    in_flight: Option<u64>,
    spent: u64,
    records: Vec<Json>,
    prompts: Vec<Prompt>,
    next_ticket: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(guard.get_or_insert_with(State::default))
}

/// Start (or, after a teleport, continue) a session's purchases. Robux spent
/// count across the whole worker run. With no policy, purchases stay off.
pub fn configure(
    policy: Option<PurchasePolicy>,
    session: RobloxSession,
    user_id: u64,
    place_id: u64,
    universe_id: Option<u64>,
    control: Option<DashboardControl>,
) {
    let owner = owner_cookie_files().iter().any(|path| session.cookie_matches_file(path));
    install(policy, Box::new(SessionWeb::new(session, user_id, place_id)), user_id, place_id, universe_id, control, owner);
}

pub(crate) fn install(
    policy: Option<PurchasePolicy>,
    web: Box<dyn Web>,
    user_id: u64,
    place_id: u64,
    universe_id: Option<u64>,
    control: Option<DashboardControl>,
    owner_account: bool,
) {
    let Some(policy) = policy else {
        with_state(|state| {
            state.session = None;
            state.prompts.clear();
        });
        return;
    };
    let refused = if !policy.accounts.contains(&user_id) {
        Some(format!("account {user_id} isn't one of the purchase policy's accounts"))
    } else if owner_account && !policy.allow_owner_account {
        Some("this is the owner's own account (allow_owner_account isn't set)".into())
    } else {
        None
    };
    let message = match &refused {
        Some(reason) => format!("Purchases stay off: {reason}."),
        None => format!(
            "Purchases are on for this client: up to {} Robux each and {} this session, in place{} {}{}{}.",
            policy.max_robux_per_purchase,
            policy.max_robux_per_session,
            if policy.places.len() == 1 { "" } else { "s" },
            policy.places.iter().map(u64::to_string).collect::<Vec<_>>().join(", "),
            policy.products.as_ref().map_or(String::new(), |p| format!(
                ", products {}",
                p.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")
            )),
            if policy.auto_confirm { "; a game's prompt is bought without asking" } else { "; a prompt waits for buy_product" },
        ),
    };
    let control_for_log = control.clone();
    with_state(|state| {
        state.prompts.clear();
        state.session = Some(Session {
            policy,
            web: Arc::new(Mutex::new(web)),
            user_id,
            place_id,
            universe_id,
            control,
            refused,
        });
    });
    log(control_for_log.as_ref(), &message);
    publish();
}

/// Whether this session has a purchase policy (even one refusing its account).
pub fn configured() -> bool {
    with_state(|state| state.session.is_some())
}

/// The session's purchases end (the worker stops or rejoins without a policy).
pub fn clear() {
    with_state(|state| {
        state.session = None;
        state.prompts.clear();
    });
}

#[cfg(test)]
pub(crate) struct TestSession { _guard: std::sync::MutexGuard<'static, ()> }

#[cfg(test)]
impl Drop for TestSession {
    fn drop(&mut self) {
        *STATE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

// Fake workers use the same process-wide session as the prompt handlers.
// Hold this separate lock across the entire scenario, including async polls.
#[cfg(test)]
pub(crate) fn test_session() -> TestSession {
    static SESSION: Mutex<()> = Mutex::new(());
    let guard = SESSION.lock().unwrap_or_else(|p| p.into_inner());
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    TestSession { _guard: guard }
}

fn log(control: Option<&DashboardControl>, message: &str) {
    eprintln!("[purchases] {message}");
    if let Some(control) = control {
        control.emit(json!({"kind": "notice", "message": message}));
    }
}

/// Put the purchase status into the client's status.
fn publish() {
    let (control, status) = with_state(|state| (state.session.as_ref().and_then(|s| s.control.clone()), status_of(state)));
    if let Some(control) = control {
        control.update(json!({"purchases": status}));
    }
}

fn status_of(state: &State) -> Json {
    let pending: Vec<Json> = state
        .prompts
        .iter()
        .filter(|p| matches!(p.status, Status::Waiting | Status::Buying))
        .map(|p| json!({
            "kind": p.kind.key(),
            "id": p.id,
            "from": p.origin,
            "state": if matches!(p.status, Status::Buying) { "buying" } else { "waiting for confirmation" },
            "open_seconds": p.opened.elapsed().as_secs(),
        }))
        .collect();
    let recent: Vec<Json> = state.records.iter().rev().take(20).rev().cloned().collect();
    match &state.session {
        None => json!({"enabled": false, "reason": "no purchase policy", "spent_robux": state.spent, "purchases": recent}),
        Some(session) => json!({
            "enabled": session.refused.is_none(),
            "reason": session.refused,
            "user_id": session.user_id,
            "place_id": session.place_id,
            "policy": session.policy.summary(),
            "spent_robux": state.spent,
            "remaining_robux": session.policy.max_robux_per_session.saturating_sub(state.spent),
            "pending": pending,
            "purchases": recent,
        }),
    }
}

/// The purchase policy, what was spent and each attempt, for status and tools.
pub fn status() -> Json {
    with_state(|state| status_of(state))
}

fn add_record(state: &mut State, record: Json) {
    state.records.push(record);
    let excess = state.records.len().saturating_sub(MAX_RECORDS);
    state.records.drain(..excess);
}

fn describe(record: &Json) -> String {
    let kind = record["kind"].as_str().map_or("product", |k| if k == "game_pass" { "game pass" } else { "developer product" });
    let id = &record["id"];
    let name = record["name"].as_str().filter(|n| !n.is_empty()).map_or(String::new(), |n| format!(" “{n}”"));
    let price = record["price"].as_u64().map_or(String::new(), |p| format!(" for {p} Robux"));
    let balance = match (record["balance_before"].as_u64(), record["balance_after"].as_u64()) {
        (Some(b), Some(a)) => format!(" (balance {b} → {a})"),
        (Some(b), None) => format!(" (balance {b})"),
        _ => String::new(),
    };
    let reason = record["reason"].as_str().unwrap_or("");
    match record["result"].as_str().unwrap_or("") {
        "bought" => format!("Purchase: bought {kind} {id}{name}{price}{balance}; {} Robux spent this session.", record["spent_robux"]),
        "refused" => format!("Purchase refused: {kind} {id}{name}{price}: {reason}{balance}."),
        "declined" => format!("Purchase prompt declined: {kind} {id}: {reason}."),
        "closed" => format!("Purchase prompt closed: {kind} {id}: {reason}."),
        "dry_run" => format!("Purchase dry run: {kind} {id}{name}{price}{balance} would be bought now; nothing was sent."),
        "uncertain" => format!("Purchase UNCERTAIN: {kind} {id}{name}{price}: {reason}{balance}; Robux may have been spent."),
        _ => format!("Purchase failed: {kind} {id}{name}{price}: {reason}{balance}."),
    }
}

fn prune(state: &mut State) {
    state
        .prompts
        .retain(|p| !matches!(p.status, Status::Done { at, .. } if at.elapsed() > DONE_KEPT));
}

fn decline_record(kind: Kind, id: u64, place_id: u64, result: &str, reason: &str) -> Json {
    json!({"time": now_unix(), "kind": kind.key(), "id": id, "place_id": place_id, "result": result, "reason": reason})
}

/// A game opened a purchase prompt (`PromptProductPurchase` and friends, or
/// the server's request for one).
pub fn prompt(kind: Kind, id: u64) -> Prompted {
    let mut start = None;
    let mut message = None;
    let result = with_state(|state| {
        prune(state);
        let Some(session) = &state.session else { return Prompted::Off };
        let place_id = session.place_id;
        let refusal = session
            .refused
            .clone()
            .map_or_else(|| session.policy.admits(kind, id, place_id), Err);
        if let Err(reason) = refusal {
            // A refused account's prompts are only noted in the worker log.
            let quiet = session.refused.is_some();
            let record = decline_record(kind, id, place_id, "declined", &reason);
            let text = describe(&record);
            if quiet {
                eprintln!("[purchases] {text}");
            } else {
                message = Some(text);
            }
            add_record(state, record);
            return Prompted::Declined(reason);
        }
        if state
            .prompts
            .iter()
            .any(|p| p.kind == kind && p.id == id && matches!(p.status, Status::Waiting | Status::Buying))
        {
            return Prompted::Duplicate;
        }
        if state.prompts.iter().filter(|p| !matches!(p.status, Status::Done { .. })).count() >= MAX_PROMPTS {
            return Prompted::Declined("too many purchase prompts are open".into());
        }
        let auto = session.policy.auto_confirm;
        let max = session.policy.max_robux_per_purchase;
        state.next_ticket += 1;
        let ticket = state.next_ticket;
        state.prompts.push(Prompt { ticket, kind, id, opened: Instant::now(), origin: "game", status: Status::Waiting });
        message = Some(format!(
            "Purchase prompt: {} {id} is open{}.",
            kind.label(),
            if auto { "; automatic confirmation requested" } else { "; buy_product confirms it" }
        ));
        if auto {
            start = Some((ticket, max));
        }
        Prompted::Held(ticket)
    });
    if let Some(message) = message {
        log(control().as_ref(), &message);
    }
    if let Some((ticket, max)) = start {
        if let Err(reason) = begin_buying(ticket, max) {
            log(control().as_ref(), &format!("Automatic confirmation skipped: {reason}"));
        }
    }
    publish();
    result
}

fn control() -> Option<DashboardControl> {
    with_state(|state| state.session.as_ref().and_then(|s| s.control.clone()))
}

/// Confirm the open prompt for this product (Rove AI's buy_product), or open
/// one and confirm it. Returns the ticket and whether a prompt was opened
/// (its PromptProductPurchaseFinished then fires when it ends).
pub fn confirm(kind: Kind, id: u64, max_price: u64) -> Result<(u64, bool), String> {
    let (ticket, opened, max) = with_state(|state| {
        prune(state);
        let session = state.session.as_ref().ok_or("Purchases are off for this client (no purchase policy).")?;
        if let Some(reason) = &session.refused {
            return Err(format!("Purchases are off for this client: {reason}."));
        }
        session.policy.admits(kind, id, session.place_id).map_err(|r| format!("Not allowed: {r}."))?;
        if max_price == 0 {
            return Err("max_price must be at least 1 Robux".into());
        }
        let max = max_price.min(session.policy.max_robux_per_purchase);
        if state.in_flight.is_some() {
            return Err("Another purchase is in progress; wait for it to finish.".into());
        }
        if let Some(p) = state
            .prompts
            .iter()
            .find(|p| p.kind == kind && p.id == id && matches!(p.status, Status::Waiting))
        {
            return Ok((p.ticket, false, max));
        }
        state.next_ticket += 1;
        let ticket = state.next_ticket;
        state.prompts.push(Prompt { ticket, kind, id, opened: Instant::now(), origin: "buy_product", status: Status::Waiting });
        Ok((ticket, true, max))
    })?;
    begin_buying(ticket, max)?;
    Ok((ticket, opened))
}

fn begin_buying(ticket: u64, max_price: u64) -> Result<(), String> {
    let job = with_state(|state| {
        // Both automatic prompts and manual confirmations pass through
        // this lock. Never snapshot spent until the prior charge settles.
        if state.in_flight.is_some() {
            return Err("Another purchase is in progress; wait for it to finish.");
        }
        let spent = state.spent;
        let closed = "That purchase prompt is no longer open.";
        let session = state.session.as_ref().ok_or(closed)?;
        // The joined game's experience, once the session knows it.
        let universe = session.universe_id.or_else(|| {
            crate::session_control::place_ids()
                .filter(|(place, universe)| *place as u64 == session.place_id && *universe > 0)
                .map(|(_, universe)| universe as u64)
        });
        let (web, policy, place) = (session.web.clone(), session.policy.clone(), session.place_id);
        let prompt = state.prompts.iter_mut().find(|p| p.ticket == ticket).ok_or(closed)?;
        if !matches!(prompt.status, Status::Waiting) {
            return Err(closed);
        }
        prompt.status = Status::Buying;
        state.in_flight = Some(ticket);
        Ok((web, policy, place, universe, prompt.kind, prompt.id, spent))
    })?;
    let (web, policy, place_id, universe_id, kind, id, spent) = job;
    let work = move || {
        let outcome = {
            let mut web = web.lock().unwrap_or_else(|p| p.into_inner());
            run_purchase(
                &mut **web,
                &Attempt { policy: &policy, kind, id, max_price, place_id, universe_id, spent },
            )
        };
        let text = describe(&outcome.record);
        with_state(|state| {
            state.spent += outcome.charged;
            state.in_flight = None;
            add_record(state, outcome.record.clone());
            if let Some(prompt) = state.prompts.iter_mut().find(|p| p.ticket == ticket) {
                prompt.status = Status::Done { bought: outcome.bought, record: outcome.record, at: Instant::now() };
            }
        });
        log(control().as_ref(), &text);
        publish();
    };
    std::thread::Builder::new()
        .name("rove-purchase".into())
        .spawn(work)
        .map(|_| ())
        .map_err(|_| {
            with_state(|state| {
                state.in_flight = None;
                if let Some(prompt) = state.prompts.iter_mut().find(|p| p.ticket == ticket) {
                    prompt.status = Status::Waiting;
                }
            });
            "Could not start the purchase.".to_string()
        })
}

/// How a prompt stands. An unconfirmed prompt closes (declined) after the
/// policy's prompt_seconds.
pub fn poll(ticket: u64) -> Polled {
    let mut closed = None;
    let result = with_state(|state| {
        let timeout = state.session.as_ref().map(|s| Duration::from_secs(s.policy.prompt_seconds));
        let place_id = state.session.as_ref().map_or(0, |s| s.place_id);
        let Some(index) = state.prompts.iter().position(|p| p.ticket == ticket) else { return Polled::Unknown };
        let prompt = &state.prompts[index];
        match &prompt.status {
            Status::Done { bought, record, .. } => Polled::Done { bought: *bought, record: record.clone() },
            Status::Buying => Polled::Pending,
            Status::Waiting => {
                if timeout.is_some_and(|t| prompt.opened.elapsed() < t) {
                    return Polled::Pending;
                }
                let reason = match timeout {
                    Some(t) => format!("nobody confirmed it within {} s", t.as_secs()),
                    None => "purchases ended for this client".into(),
                };
                let record = decline_record(prompt.kind, prompt.id, place_id, "closed", &reason);
                state.prompts[index].status = Status::Done { bought: false, record: record.clone(), at: Instant::now() };
                closed = Some(describe(&record));
                add_record(state, record.clone());
                Polled::Done { bought: false, record }
            }
        }
    });
    if let Some(text) = closed {
        log(control().as_ref(), &text);
        publish();
    }
    result
}

/// Roblox's web API with canned answers, for tests (never the network).
#[cfg(test)]
pub(crate) struct FakeWeb {
    pub replies: Vec<Result<Json, String>>,
    pub balances: Vec<u64>,
}

#[cfg(test)]
pub(crate) fn fake(replies: Vec<Result<Json, String>>) -> Box<FakeWeb> {
    Box::new(FakeWeb { replies, balances: vec![] })
}

#[cfg(test)]
impl Web for FakeWeb {
    fn product_info(&mut self, _: Kind, id: u64) -> Result<ProductInfo, String> {
        Ok(ProductInfo { product_id: id, name: "Revive".into(), price: 25, for_sale: true, universe_id: None })
    }
    fn balance(&mut self) -> Result<u64, String> {
        Ok(if self.balances.is_empty() { 100 } else { self.balances.remove(0) })
    }
    fn preview(&self, kind: Kind, info: &ProductInfo, request_id: &str) -> Json {
        json!({"url": purchase_path(kind, info.product_id), "body": purchase_body(kind, info.price, request_id, 1)})
    }
    fn purchase(&mut self, _: Kind, _: &ProductInfo, _: &str) -> Result<HttpReply, String> {
        if self.replies.is_empty() {
            return Err("no reply".into());
        }
        let data = self.replies.remove(0)?;
        Ok(HttpReply { http_status: 200, challenge_present: false, content_type: String::new(), data: Some(data) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocation::scripted_web_session;

    fn policy() -> PurchasePolicy {
        PurchasePolicy::parse(r#"{"accounts":[77],"places":[14787369036],"max_robux_per_purchase":25,"max_robux_per_session":40,"products":[1698495048]}"#).unwrap()
    }

    fn details(price: u64) -> String {
        json!({"ProductId":1698495048,"Name":"Revive","PriceInRobux":price,"IsForSale":true,"UniverseId":5096440156u64}).to_string()
    }

    fn attempt<'a>(policy: &'a PurchasePolicy, max_price: u64, spent: u64) -> Attempt<'a> {
        Attempt { policy, kind: Kind::Product, id: 1698495048, max_price, place_id: 14787369036, universe_id: Some(5096440156), spent }
    }

    fn web(replies: Vec<(u16, Option<&str>, String)>) -> (SessionWeb, Arc<Mutex<Vec<crate::allocation::ScriptedCall>>>) {
        let (session, log) = scripted_web_session(replies.into_iter().map(|(s, c, b)| (s, c.map(str::to_owned), b)).collect());
        (SessionWeb::new(session, 77, 14787369036), log)
    }

    #[test]
    fn policy_needs_accounts_places_and_caps_and_rejects_unknown_settings() {
        assert!(PurchasePolicy::parse("{}").unwrap_err().contains("accounts"));
        assert!(PurchasePolicy::parse(r#"{"accounts":[1],"places":[2],"max_robux_per_purchase":0,"max_robux_per_session":5}"#).is_err());
        assert!(PurchasePolicy::parse(r#"{"accounts":[1],"places":[],"max_robux_per_purchase":5,"max_robux_per_session":5}"#).is_err());
        assert!(PurchasePolicy::parse(r#"{"accounts":[1],"places":[2],"max_robux_per_purchase":5,"max_robux_per_session":5,"max":9}"#)
            .unwrap_err()
            .contains("unknown setting max"));
        let p = PurchasePolicy::parse(r#"{"accounts":["1"],"places":[2],"max_robux_per_purchase":5,"max_robux_per_session":9,"auto_confirm":true}"#).unwrap();
        assert_eq!((p.accounts.clone(), p.places.clone(), p.products.clone(), p.auto_confirm, p.game_passes, p.prompt_seconds), (vec![1], vec![2], None, true, false, 120));
        assert_eq!(p.admits(Kind::Product, 5, 3), Err("purchases aren't allowed in place 3".into()));
        assert!(p.admits(Kind::GamePass, 5, 2).unwrap_err().contains("game passes"));
        assert!(policy().admits(Kind::Product, 6, 14787369036).unwrap_err().contains("product list"));
    }

    #[test]
    fn success_sends_robloxs_request_and_counts_the_spend() {
        let (mut web, log) = web(vec![
            (200, None, details(25)),
            (200, None, r#"{"robux":100}"#.into()),
            (403, Some("csrf-token-1"), r#"{"errors":[{"code":0,"message":"Token Validation Failed"}]}"#.into()),
            // The answer Roblox sent for a real 5 Robux purchase on 6 Dec 2026, re-priced.
            (200, None, r#"{"transactionStatus":"Success","success":true,"productId":1698495048,"price":25,"receiptType":"DeveloperProduct","purchased":true,"receipt":"8dcaa91a9e3447839c06577990365eaa"}"#.into()),
            (200, None, r#"{"robux":75}"#.into()),
        ]);
        let policy = policy();
        let out = run_purchase(&mut web, &attempt(&policy, 30, 10));
        assert!(out.bought, "{}", out.record);
        assert_eq!(out.charged, 25);
        assert_eq!(out.record["result"], "bought");
        assert_eq!((out.record["balance_before"].as_u64(), out.record["balance_after"].as_u64()), (Some(100), Some(75)));
        assert_eq!(out.record["spent_robux"], 35);
        assert_eq!((out.record["http_status"].as_u64(), out.record["response"]["purchased"].as_bool()), (Some(200), Some(true)));
        let calls = log.lock().unwrap();
        let summary: Vec<(String, String, String)> = calls.iter().map(|c| (c.0.clone(), c.1.clone(), c.2.clone())).collect();
        assert_eq!(summary, vec![
            ("apis.roblox.com".into(), "GET".into(), "/developer-products/v1/developer-products/1698495048/details".into()),
            ("economy.roblox.com".into(), "GET".into(), "/v1/users/77/currency".into()),
            ("apis.roblox.com".into(), "POST".into(), "/developer-products/v1/developer-products/1698495048/purchase".into()),
            ("apis.roblox.com".into(), "POST".into(), "/developer-products/v1/developer-products/1698495048/purchase".into()),
            ("economy.roblox.com".into(), "GET".into(), "/v1/users/77/currency".into()),
        ]);
        let body: Json = serde_json::from_slice(calls[3].4.as_ref().unwrap()).unwrap();
        assert_eq!(body["expectedPrice"], 25);
        assert_eq!(body["saleLocationType"], "Game");
        assert_eq!(body["saleLocationId"], 14787369036u64);
        let rid = body["requestId"].as_str().unwrap();
        assert_eq!(rid, out.record["request_id"].as_str().unwrap());
        assert!(rid.len() == 36 && rid.chars().all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase()), "{rid}");
        assert_eq!(body.as_object().unwrap().len(), 4);
        let header = |call: &crate::allocation::ScriptedCall, key: &str| call.3.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert_eq!(header(&calls[3], "Roblox-Place-Id").as_deref(), Some("14787369036"));
        assert_eq!(header(&calls[3], "X-CSRF-TOKEN").as_deref(), Some("csrf-token-1"));
        assert_eq!(header(&calls[2], "X-CSRF-TOKEN"), None);
        assert_eq!(header(&calls[0], "Roblox-Place-Id"), None);
    }

    #[test]
    fn price_over_the_callers_or_policys_cap_is_refused_before_buying() {
        let policy = policy();
        let (mut w, log) = web(vec![(200, None, details(25))]);
        let out = run_purchase(&mut w, &attempt(&policy, 20, 0));
        assert_eq!((out.bought, out.record["result"].as_str()), (false, Some("refused")));
        assert!(out.record["reason"].as_str().unwrap().contains("more than the 20 allowed"), "{}", out.record);
        assert_eq!(log.lock().unwrap().len(), 1);
        let (mut w, _) = web(vec![(200, None, details(30))]);
        let out = run_purchase(&mut w, &attempt(&policy, 100, 0));
        assert!(out.record["reason"].as_str().unwrap().contains("over the policy's 25 per purchase"), "{}", out.record);
    }

    #[test]
    fn session_cap_and_short_balance_are_refused_without_a_purchase_request() {
        let policy = policy();
        let (mut w, log) = web(vec![(200, None, details(25))]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 20));
        assert!(out.record["reason"].as_str().unwrap().contains("20 of the session's 40 are spent"), "{}", out.record);
        assert_eq!(log.lock().unwrap().len(), 1);
        let (mut w, log) = web(vec![(200, None, details(25)), (200, None, r#"{"robux":3}"#.into())]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!(out.record["result"], "refused");
        assert!(out.record["reason"].as_str().unwrap().contains("has 3 Robux"), "{}", out.record);
        assert!(log.lock().unwrap().iter().all(|c| c.1 == "GET"));
    }

    #[test]
    fn not_for_sale_and_other_experiences_products_are_refused() {
        let policy = policy();
        let off = json!({"ProductId":1698495048,"Name":"Revive","PriceInRobux":25,"IsForSale":false}).to_string();
        let (mut w, _) = web(vec![(200, None, off)]);
        assert!(run_purchase(&mut w, &attempt(&policy, 25, 0)).record["reason"].as_str().unwrap().contains("isn't for sale"));
        let other = json!({"ProductId":1698495048,"PriceInRobux":25,"IsForSale":true,"UniverseId":1}).to_string();
        let (mut w, _) = web(vec![(200, None, other)]);
        assert!(run_purchase(&mut w, &attempt(&policy, 25, 0)).record["reason"].as_str().unwrap().contains("experience 1"));
    }

    #[test]
    fn robloxs_refusal_is_a_failure_and_a_lost_answer_counts_what_left_the_account() {
        let policy = policy();
        let (mut w, _) = web(vec![
            (200, None, details(25)),
            (200, None, r#"{"robux":100}"#.into()),
            (400, None, r#"{"errorCode":"BadRequest","errorMessage":"The request parameter Robux amount was invalid. Insufficient funds to complete the purchase.","field":"Robux amount"}"#.into()),
            (200, None, r#"{"robux":100}"#.into()),
        ]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!((out.bought, out.charged, out.record["result"].as_str()), (false, 0, Some("failed")));
        assert!(out.record["reason"].as_str().unwrap().contains("HTTP 400: The request parameter Robux amount"), "{}", out.record);
        // Roblox's answer was lost, yet the balance fell: counted as spent.
        let mut lost = FakeWeb { replies: vec![Err("HTTPS request failed".into())], balances: vec![100, 75] };
        let out = run_purchase(&mut lost, &attempt(&policy, 25, 0));
        assert_eq!((out.bought, out.charged, out.record["result"].as_str()), (false, 25, Some("uncertain")));
        assert_eq!(out.record["spent_robux"], 25);
        // purchased:false in a 200 answer is a failure too.
        let (mut w, _) = web(vec![
            (200, None, details(25)),
            (200, None, r#"{"robux":100}"#.into()),
            (200, None, r#"{"purchased":false,"reason":"InsufficientFunds","errorMsg":"You don't have enough Robux."}"#.into()),
            (200, None, r#"{"robux":100}"#.into()),
        ]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!((out.bought, out.record["result"].as_str()), (false, Some("failed")));
        assert!(out.record["reason"].as_str().unwrap().contains("enough Robux"));
    }

    #[test]
    fn game_pass_buys_its_product_id_with_robloxs_body() {
        let mut policy = policy();
        policy.game_passes = true;
        policy.products = None;
        let info = json!({"TargetId":266291274,"ProductType":"Game Pass","ProductId":1660266901,"Name":"Longer Stamina","PriceInRobux":20,"IsForSale":true}).to_string();
        let (mut w, log) = web(vec![
            (200, None, info),
            (200, None, r#"{"robux":50}"#.into()),
            (200, None, r#"{"purchased":true,"reason":"Success","productId":1660266901,"price":20}"#.into()),
            (200, None, r#"{"robux":30}"#.into()),
        ]);
        let out = run_purchase(&mut w, &Attempt { kind: Kind::GamePass, id: 266291274, ..attempt(&policy, 25, 0) });
        assert!(out.bought);
        let calls = log.lock().unwrap();
        assert_eq!(calls[0].2, "/game-passes/v1/game-passes/266291274/product-info");
        assert_eq!(calls[2].2, "/game-passes/v1/game-passes/1660266901/purchase");
        let body: Json = serde_json::from_slice(calls[2].4.as_ref().unwrap()).unwrap();
        assert_eq!(body, json!({"expectedCurrency":1,"expectedPrice":20,"expectedSellerId":0,"expectedPromoId":0,"userAssetId":0,"saleLocationType":"Game","saleLocationId":14787369036u64}));
    }

    fn wait(ticket: u64) -> (bool, Json) {
        for _ in 0..500 {
            if let Polled::Done { bought, record } = poll(ticket) {
                return (bought, record);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("purchase never finished");
    }

    #[test]
    fn prompts_are_off_without_a_policy_and_declined_outside_it() {
        let _session = test_session();
        assert_eq!(prompt(Kind::Product, 1698495048), Prompted::Off);
        assert!(confirm(Kind::Product, 1698495048, 25).unwrap_err().contains("off"));
        install(Some(policy()), fake(vec![]), 78, 14787369036, None, None, false);
        assert!(matches!(prompt(Kind::Product, 1698495048), Prompted::Declined(r) if r.contains("account 78")));
        assert_eq!(status()["enabled"], false);
        install(Some(policy()), fake(vec![]), 77, 14787369036, None, None, true);
        assert!(matches!(prompt(Kind::Product, 1698495048), Prompted::Declined(r) if r.contains("owner")));
        install(Some(policy()), fake(vec![]), 77, 1, None, None, false);
        assert!(matches!(prompt(Kind::Product, 1698495048), Prompted::Declined(r) if r.contains("place 1")));
        assert!(confirm(Kind::Product, 1698495048, 25).unwrap_err().contains("place 1"));
        let records = status()["purchases"].as_array().unwrap().clone();
        assert!(records.iter().all(|r| r["result"] == "declined"));
    }

    #[test]
    fn outstanding_charge_blocks_new_prompts_across_teleport() {
        let _session = test_session();
        let product = 1698495048;
        let place = 14787369036;
        install(Some(policy()), fake(vec![Ok(json!({"purchased":true,"price":25}))]), 77, place, None, None, false);
        // Hold the simulated web response until the new session starts.
        let web = with_state(|s| s.session.as_ref().unwrap().web.clone());
        let pending = web.lock().unwrap();
        let (first, _) = confirm(Kind::Product, product, 25).unwrap();
        clear();
        let mut next = policy();
        next.auto_confirm = true;
        install(Some(next), fake(vec![]), 77, place, None, None, false);
        assert_eq!(poll(first), Polled::Unknown);
        let Prompted::Held(second) = prompt(Kind::Product, product) else { panic!() };
        assert_eq!(status()["pending"][0]["state"], "waiting for confirmation");
        assert!(confirm(Kind::Product, product, 25).unwrap_err().contains("in progress"));
        drop(pending);
        for _ in 0..500 {
            if with_state(|s| s.in_flight.is_none()) { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(status()["spent_robux"], 25);
        assert_eq!(confirm(Kind::Product, product, 25), Ok((second, false)));
        let (bought, record) = wait(second);
        assert!(!bought);
        assert!(record["reason"].as_str().unwrap().contains("session's 40"));
    }

    #[test]
    fn a_held_prompt_is_bought_on_confirm_and_logged_in_status() {
        let _session = test_session();
        install(Some(policy()), fake(vec![Ok(json!({"purchased":true,"price":25}))]), 77, 14787369036, None, None, false);
        let Prompted::Held(ticket) = prompt(Kind::Product, 1698495048) else { panic!() };
        assert_eq!(prompt(Kind::Product, 1698495048), Prompted::Duplicate);
        assert_eq!(poll(ticket), Polled::Pending);
        assert_eq!(status()["pending"][0]["state"], "waiting for confirmation");
        assert_eq!(confirm(Kind::Product, 1698495048, 25), Ok((ticket, false)));
        let (bought, record) = wait(ticket);
        assert!(bought, "{record}");
        let s = status();
        assert_eq!((s["enabled"].as_bool(), s["spent_robux"].as_u64(), s["remaining_robux"].as_u64()), (Some(true), Some(25), Some(15)));
        assert_eq!(s["purchases"].as_array().unwrap().last().unwrap()["result"], "bought");
        // The session cap now refuses a second one (25 + 25 > 40).
        let (ticket, opened) = confirm(Kind::Product, 1698495048, 25).unwrap();
        assert!(opened);
        let (bought, record) = wait(ticket);
        assert!(!bought);
        assert!(record["reason"].as_str().unwrap().contains("session's 40"), "{record}");
    }

    #[test]
    fn auto_confirm_buys_at_once_and_failure_declines() {
        let _session = test_session();
        let mut p = policy();
        p.auto_confirm = true;
        install(Some(p), fake(vec![Ok(json!({"purchased":false,"reason":"InsufficientFunds"}))]), 77, 14787369036, None, None, false);
        let Prompted::Held(ticket) = prompt(Kind::Product, 1698495048) else { panic!() };
        let (bought, record) = wait(ticket);
        assert!(!bought);
        assert_eq!(record["result"], "failed");
        assert_eq!(status()["spent_robux"], 0);
    }

    #[test]
    fn an_unconfirmed_prompt_closes_after_prompt_seconds() {
        let _session = test_session();
        let mut p = policy();
        p.prompt_seconds = 5;
        install(Some(p), fake(vec![]), 77, 14787369036, None, None, false);
        let Prompted::Held(ticket) = prompt(Kind::Product, 1698495048) else { panic!() };
        with_state(|s| s.prompts[0].opened -= Duration::from_secs(6));
        let Polled::Done { bought, record } = poll(ticket) else { panic!() };
        assert!(!bought);
        assert_eq!(record["result"], "closed");
        assert!(confirm(Kind::Product, 1698495048, 25).is_ok_and(|(t, opened)| t != ticket && opened));
    }

    #[test]
    fn dry_run_checks_everything_and_shows_the_request_without_sending_it() {
        let mut policy = policy();
        policy.dry_run = true;
        let (mut w, log) = web(vec![(200, None, details(25)), (200, None, r#"{"robux":100}"#.into())]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!((out.bought, out.charged, out.record["result"].as_str()), (false, 0, Some("dry_run")));
        assert!(log.lock().unwrap().iter().all(|c| c.1 == "GET"));
        let preview = &out.record["dry_run_request"];
        assert_eq!(preview["url"], "https://apis.roblox.com/developer-products/v1/developer-products/1698495048/purchase");
        assert_eq!(preview["body"]["expectedPrice"], 25);
        let text = preview.to_string();
        assert!(!text.contains("scripted-cookie"), "{text}");
        assert!(text.contains(".ROBLOSECURITY=[redacted]") && text.contains("Roblox-Place-Id"), "{text}");
    }

    #[test]
    fn a_dry_run_with_too_few_robux_still_shows_the_request() {
        let mut policy = policy();
        policy.dry_run = true;
        let (mut w, log) = web(vec![(200, None, details(25)), (200, None, r#"{"robux":0}"#.into())]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!(out.record["result"], "dry_run");
        assert!(out.record["reason"].as_str().unwrap().contains("has 0 Robux"), "{}", out.record);
        assert!(out.record["dry_run_request"]["url"].is_string());
        assert!(log.lock().unwrap().iter().all(|c| c.1 == "GET"));
    }

    #[test]
    fn an_answer_without_the_flag_counts_when_the_robux_left() {
        let policy = policy();
        let (mut w, _) = web(vec![
            (200, None, details(25)),
            (200, None, r#"{"robux":100}"#.into()),
            (200, None, r#"{}"#.into()),
            (200, None, r#"{"robux":75}"#.into()),
        ]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!((out.bought, out.charged), (true, 25), "{}", out.record);
        let (mut w, _) = web(vec![
            (200, None, details(25)),
            (200, None, r#"{"robux":100}"#.into()),
            (200, None, r#"{}"#.into()),
            (200, None, r#"{"robux":100}"#.into()),
        ]);
        assert!(!run_purchase(&mut w, &attempt(&policy, 25, 0)).bought);
    }

    #[test]
    fn reads_are_tried_again_after_a_rate_limit_but_purchases_never_are() {
        let policy = policy();
        let (mut w, log) = web(vec![
            (429, None, r#"{"errors":[{"code":0,"message":""}]}"#.into()),
            (200, None, details(25)),
            (500, None, r#"{"errors":[{"code":0,"message":""}]}"#.into()),
            (200, None, r#"{"robux":100}"#.into()),
            (500, None, r#"{"errors":[{"code":0,"message":"boom"}]}"#.into()),
            (200, None, r#"{"robux":100}"#.into()),
        ]);
        let out = run_purchase(&mut w, &attempt(&policy, 25, 0));
        assert_eq!(out.record["result"], "failed", "{}", out.record);
        let posts = log.lock().unwrap().iter().filter(|c| c.1 == "POST").count();
        assert_eq!(posts, 1);
    }

    /// The read-only half against Roblox, with a pool account (no Robux) and
    /// a dry run: `ROVE_PURCHASE_TEST_COOKIE_FILE=... cargo test --lib
    /// live_dry_run -- --ignored --nocapture`. Never sends a purchase.
    #[test]
    #[ignore]
    fn live_dry_run() {
        let path = std::env::var("ROVE_PURCHASE_TEST_COOKIE_FILE").expect("ROVE_PURCHASE_TEST_COOKIE_FILE");
        let cookie = std::fs::read_to_string(path).unwrap();
        let mut auth = crate::account_auth::AccountSession::from_cookie(cookie.trim()).unwrap();
        let user = auth.validate().unwrap().user_id();
        let (session, _) = auth.into_parts();
        let mut policy = PurchasePolicy::parse(&format!(
            r#"{{"accounts":[{user}],"places":[14787369036],"max_robux_per_purchase":25,"max_robux_per_session":25,"products":[1698495048],"dry_run":true}}"#
        ))
        .unwrap();
        policy.dry_run = true;
        let mut web = SessionWeb::new(session, user, 14787369036);
        let info = web.product_info(Kind::Product, 1698495048).unwrap();
        println!("product: {info:?}");
        println!("balance: {:?}", web.balance());
        let request_id = crate::allocation::new_join_attempt_id().unwrap().to_uppercase();
        println!("request: {}", serde_json::to_string_pretty(&web.preview(Kind::Product, &info, &request_id)).unwrap());
        let out = run_purchase(&mut web, &Attempt { policy: &policy, kind: Kind::Product, id: 1698495048, max_price: 25, place_id: 14787369036, universe_id: Some(5096440156), spent: 0 });
        println!("record: {}", serde_json::to_string_pretty(&out.record).unwrap());
        println!("log line: {}", describe(&out.record));
        assert!(!out.bought);
    }
}
