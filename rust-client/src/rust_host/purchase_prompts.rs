//! A game's purchase prompts under the session's purchase policy
//! (`crate::purchases`): `PromptProductPurchase` / `PromptGamePassPurchase`
//! from a LocalScript, the server's `Prompt…PurchaseRequested`, and the
//! executor's `confirmpurchase` (Rove AI's buy_product). With no policy a
//! prompt is declined at once, as before. Under a policy the prompt stays
//! open until it is bought, refused or closed; then the Finished event fires
//! here and goes to the server, as Roblox's client does when its purchase
//! prompt closes (`SignalPromptProductPurchaseFinished`).
use super::world::{self, WorldRef};
use crate::purchases::{self, Kind, Polled, Prompted};
use mlua::{Function, Lua, MultiValue, Value};
use serde_json::Value as Json;
use std::rc::Rc;

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

fn finished_event(kind: Kind) -> &'static str {
    match kind {
        Kind::Product => "PromptProductPurchaseFinished",
        Kind::GamePass => "PromptGamePassPurchaseFinished",
    }
}

/// End a prompt: the Finished event with its outcome, here and (with
/// `tell_server`) on the server.
fn finish(
    lua: &Lua,
    ctx: &WorldRef,
    service_id: &str,
    kind: Kind,
    player_id: &str,
    id: i64,
    bought: bool,
    tell_server: bool,
) -> mlua::Result<()> {
    if !ctx.borrow().nodes.is_live(service_id) || !ctx.borrow().nodes.is_live(player_id) {
        return Ok(());
    }
    let who = match kind {
        Kind::Product => Value::Integer(super::services::player_user_id(ctx, player_id)),
        Kind::GamePass => world::instance(lua, ctx, player_id)?,
    };
    let args = vec![who, Value::Integer(id), Value::Boolean(bought)];
    let event = finished_event(kind);
    if tell_server {
        if let Err(e) = super::reflected_signals::queue_typed(lua, ctx, service_id, "MarketplaceService", event, args.clone()) {
            eprintln!("[purchases] could not send MarketplaceService.{event} to the server: {e}");
        }
    }
    super::services::fire_service_signal(lua, ctx, service_id, event, MultiValue::from_vec(args))
}

const WATCH: &str = r#"
    return function(poll, done)
        while true do
            local finished, bought = poll()
            if finished then return done(bought) end
            task.wait(0.1)
        end
    end
"#;

/// Wait (in a script thread) for the purchase behind `ticket`, then end the prompt.
fn watch(lua: &Lua, ctx: &WorldRef, service_id: &str, kind: Kind, player_id: &str, id: i64, ticket: u64) -> mlua::Result<()> {
    let poll = lua.create_function(move |_, ()| {
        Ok(match purchases::poll(ticket) {
            Polled::Pending => (false, false),
            Polled::Done { bought, .. } => (true, bought),
            Polled::Unknown => (true, false),
        })
    })?;
    let weak = Rc::downgrade(ctx);
    let (service, player) = (service_id.to_owned(), player_id.to_owned());
    let done = lua.create_function(move |lua, bought: bool| {
        let Some(ctx) = weak.upgrade() else { return Ok(()) };
        finish(lua, &ctx, &service, kind, &player, id, bought, true)
    })?;
    let watcher: Function = lua.load(WATCH).set_name("=purchase").eval()?;
    super::scheduler::enqueue(lua, watcher, MultiValue::from_vec(vec![Value::Function(poll), Value::Function(done)]))?;
    Ok(())
}

/// A prompt the game opened for the local player.
pub(super) fn handle_prompt(
    lua: &Lua,
    ctx: &WorldRef,
    service_id: &str,
    kind: Kind,
    player_id: &str,
    id: i64,
) -> mlua::Result<()> {
    match purchases::prompt(kind, u64::try_from(id).unwrap_or(0)) {
        // No policy: declined at once, the event only here (as before).
        Prompted::Off => finish(lua, ctx, service_id, kind, player_id, id, false, false),
        Prompted::Declined(_) => finish(lua, ctx, service_id, kind, player_id, id, false, true),
        Prompted::Duplicate => Ok(()),
        Prompted::Held(ticket) => watch(lua, ctx, service_id, kind, player_id, id, ticket),
    }
}

fn local_player_id(ctx: &WorldRef) -> Option<String> {
    let world = ctx.borrow();
    let id = world.snapshot.get("local_player")?.as_str()?;
    (world.nodes.class_name(id) == Some("Player") && world.nodes.is_live(id)).then(|| id.to_owned())
}

/// The server asked this client to show a purchase prompt (the game's
/// server called PromptProductPurchase): under a purchase policy it is
/// handled like a LocalScript's prompt. Without one nothing changes.
pub(super) fn server_prompt(lua: &Lua, ctx: &WorldRef, service_id: &str, name: &str, args: &[Json]) -> mlua::Result<()> {
    let kind = match name {
        "PromptProductPurchaseRequested" => Kind::Product,
        "PromptGamePassPurchaseRequested" => Kind::GamePass,
        _ => return Ok(()),
    };
    if !purchases::configured() {
        return Ok(());
    }
    let Some(player) = local_player_id(ctx) else { return Ok(()) };
    if args.first().and_then(|v| v.get("$ref")).and_then(Json::as_str) != Some(player.as_str()) {
        return Ok(());
    }
    let id = args
        .get(1)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|n| n.fract() == 0.0 && *n >= 0.0).map(|n| n as i64)));
    let Some(id) = id.filter(|id| *id > 0) else { return Ok(()) };
    handle_prompt(lua, ctx, service_id, kind, &player, id)
}

fn marketplace_id(ctx: &WorldRef) -> Option<String> {
    let world = ctx.borrow();
    world::replicated_service_id(&world, "MarketplaceService").or_else(|| {
        world
            .nodes
            .matching_class_ids(|class| class == "MarketplaceService")
            .find(|id| world.nodes.is_live(id))
            .map(str::to_owned)
    })
}

const CONFIRM: &str = r#"
    return function(start, poll)
        return function(productId, maxPrice, infoType)
            if not coroutine.isyieldable() then
                error("confirmpurchase must be called from a script that can wait", 2)
            end
            local ticket = start(productId, maxPrice, infoType)
            while true do
                local finished, record = poll(ticket)
                if finished then return record end
                task.wait(0.1)
            end
        end
    end
"#;

fn kind_arg(value: &Value) -> mlua::Result<Kind> {
    match value {
        Value::Nil => Ok(Kind::Product),
        Value::String(s) => match s.to_str()?.as_ref() {
            "Product" | "product" | "DeveloperProduct" => Ok(Kind::Product),
            "GamePass" | "gamepass" | "game_pass" => Ok(Kind::GamePass),
            other => Err(err(format!("confirmpurchase: unknown kind {other} (Product or GamePass)"))),
        },
        _ => Err(err("confirmpurchase: kind must be \"Product\" or \"GamePass\"")),
    }
}

fn positive(value: &Value, what: &str) -> mlua::Result<u64> {
    match value {
        Value::Integer(n) if *n > 0 => Ok(*n as u64),
        Value::Number(n) if n.is_finite() && n.fract() == 0.0 && *n >= 1.0 && *n < 9.0e15 => Ok(*n as u64),
        _ => Err(err(format!("confirmpurchase: {what} must be a positive whole number"))),
    }
}

/// `getpurchasestate()` and `confirmpurchase(productId, maxPrice, kind?)`.
pub(super) fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let globals = lua.globals();
    let state = lua.create_function(|lua, ()| super::values::from_json(lua, &purchases::status()))?;
    super::closures::mark_executor_closure(lua, &state)?;
    globals.set("getpurchasestate", state)?;

    let weak = Rc::downgrade(ctx);
    let start = lua.create_function(move |lua, (product, max_price, kind): (Value, Value, Value)| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let kind = kind_arg(&kind)?;
        let id = positive(&product, "productId")?;
        let max_price = positive(&max_price, "maxPrice")?;
        let (ticket, opened) = purchases::confirm(kind, id, max_price).map_err(err)?;
        if opened {
            // A prompt opened here ends like a game's: its Finished event fires.
            if let (Some(service), Some(player)) = (marketplace_id(&ctx), local_player_id(&ctx)) {
                watch(lua, &ctx, &service, kind, &player, id as i64, ticket)?;
            }
        }
        Ok(ticket)
    })?;
    let poll = lua.create_function(|lua, ticket: u64| {
        Ok(match purchases::poll(ticket) {
            Polled::Pending => (false, Value::Nil),
            Polled::Done { record, .. } => (true, super::values::from_json(lua, &record)?),
            Polled::Unknown => (true, Value::Nil),
        })
    })?;
    let factory: Function = lua.load(CONFIRM).set_name("=confirmpurchase").eval()?;
    let confirm: Function = factory.call((start, poll))?;
    super::closures::mark_executor_closure(lua, &confirm)?;
    globals.set("confirmpurchase", confirm)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{scheduler, world::World};
    use crate::purchases::{self, PurchasePolicy};
    use mlua::{Lua, MultiValue};
    use serde_json::{json, Value as Json};
    use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};

    const REVIVE: u64 = 1698495048;
    const PLACE: u64 = 14787369036;

    fn setup() -> (Lua, super::WorldRef, Rc<RefCell<scheduler::Scheduler>>) {
        let snapshot = json!({"version":1,"sequence":1,"persistent":true,"local_player":"player",
            "services":{"Players":"players","MarketplaceService":"mps"},
            "class_event_signatures":{"MarketplaceService":{
                "PromptProductPurchaseFinished":[44,44,9],"PromptGamePassPurchaseFinished":[28,44,9]}},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
                {"id":"players","class_name":"Players","name":"Players","parent":"game","server_owned":true,"properties":{}},
                {"id":"mps","class_name":"MarketplaceService","name":"MarketplaceService","parent":"game","server_owned":true,"properties":{}},
                {"id":"player","class_name":"Player","name":"Buyer","parent":"players","server_owned":true,
                    "received_creation_complete":true,"properties":{"UserId":77}}
            ]});
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &sched).unwrap();
        super::super::install_bindings(&lua, &ctx).unwrap();
        (lua, ctx, sched)
    }

    fn run(lua: &Lua, source: &str) {
        let f = lua.load(source).into_function().unwrap();
        scheduler::enqueue(lua, f, MultiValue::new()).unwrap();
    }

    fn step_until(lua: &Lua, sched: &Rc<RefCell<scheduler::Scheduler>>, check: &str) {
        for _ in 0..600 {
            scheduler::step(lua, sched, Instant::now(), Duration::from_millis(20));
            if lua.load(check).eval::<bool>().unwrap_or(false) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never true: {check}");
    }

    fn sent(ctx: &super::WorldRef) -> Json {
        ctx.borrow().effects.get("remote_server_events").cloned().unwrap_or(json!([]))
    }

    fn policy(extra: &str) -> PurchasePolicy {
        PurchasePolicy::parse(&format!(
            r#"{{"accounts":[77],"places":[{PLACE}],"max_robux_per_purchase":25,"max_robux_per_session":50,"products":[{REVIVE}]{extra}}}"#
        ))
        .unwrap()
    }

    const LISTEN: &str = r#"
        local mps = game:GetService("MarketplaceService")
        got = nil
        mps.PromptProductPurchaseFinished:Connect(function(u, p, ok) got = {u, p, ok} end)
    "#;

    #[test]
    fn without_a_policy_a_prompt_is_declined_at_once_and_only_here() {
        let _session = purchases::test_session();
        let (lua, ctx, sched) = setup();
        run(&lua, &format!("{LISTEN} mps:PromptProductPurchase(game.Players.LocalPlayer, {REVIVE})"));
        step_until(&lua, &sched, "return got ~= nil");
        assert_eq!(lua.load("return got[1], got[2], got[3]").eval::<(i64, i64, bool)>().unwrap(), (77, REVIVE as i64, false));
        assert_eq!(sent(&ctx), json!([]));
        assert!(!lua.load("return pcall(confirmpurchase, 1, 1)").call::<bool>(()).unwrap());
    }

    #[test]
    fn a_held_prompt_waits_for_confirmpurchase_then_finishes_true_here_and_on_the_server() {
        let _session = purchases::test_session();
        let (lua, ctx, sched) = setup();
        purchases::install(Some(policy("")), purchases::fake(vec![Ok(json!({"purchased":true,"price":25}))]), 77, PLACE, None, None, false);
        run(&lua, &format!("{LISTEN} mps:PromptProductPurchase(game.Players.LocalPlayer, {REVIVE})"));
        for _ in 0..20 {
            scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(20));
        }
        assert!(lua.load("return got == nil").eval::<bool>().unwrap(), "the prompt stays open");
        assert_eq!(lua.load("return getpurchasestate().pending[1].id").eval::<i64>().unwrap(), REVIVE as i64);
        run(&lua, &format!("result = confirmpurchase({REVIVE}, 25)"));
        step_until(&lua, &sched, "return result ~= nil and got ~= nil");
        assert_eq!(lua.load("return result.result, result.price, result.spent_robux").eval::<(String, i64, i64)>().unwrap(), ("bought".into(), 25, 25));
        assert_eq!(lua.load("return got[1], got[2], got[3]").eval::<(i64, i64, bool)>().unwrap(), (77, REVIVE as i64, true));
        assert_eq!(sent(&ctx), json!([{"node":"mps","event":"PromptProductPurchaseFinished","argument_types":[44,44,9],"arguments":[77,REVIVE,true]}]));
        assert_eq!(lua.load("return getpurchasestate().spent_robux").eval::<i64>().unwrap(), 25);
    }

    #[test]
    fn a_refused_or_failed_purchase_finishes_false_and_tells_the_server() {
        let _session = purchases::test_session();
        let (lua, ctx, sched) = setup();
        purchases::install(Some(policy(r#","auto_confirm":true"#)), purchases::fake(vec![Ok(json!({"purchased":false,"reason":"InsufficientFunds"}))]), 77, PLACE, None, None, false);
        // Not on the policy's product list: declined at once.
        run(&lua, &format!("{LISTEN} mps:PromptProductPurchase(game.Players.LocalPlayer, 5)"));
        step_until(&lua, &sched, "return got ~= nil");
        assert_eq!(lua.load("return got[2], got[3]").eval::<(i64, bool)>().unwrap(), (5, false));
        // Bought at once (auto_confirm), and Roblox says no.
        run(&lua, &format!("got = nil game:GetService(\"MarketplaceService\"):PromptProductPurchase(game.Players.LocalPlayer, {REVIVE})"));
        step_until(&lua, &sched, "return got ~= nil");
        assert_eq!(lua.load("return got[2], got[3]").eval::<(i64, bool)>().unwrap(), (REVIVE as i64, false));
        let rows = sent(&ctx);
        assert_eq!(rows[0]["arguments"], json!([77, 5, false]));
        assert_eq!(rows[1]["arguments"], json!([77, REVIVE, false]));
        assert_eq!(lua.load("return getpurchasestate().purchases[2].result").eval::<String>().unwrap(), "failed");
    }

    #[test]
    fn the_servers_prompt_is_bought_under_auto_confirm() {
        let _session = purchases::test_session();
        let (lua, ctx, sched) = setup();
        // Without a policy the server's request changes nothing.
        super::server_prompt(&lua, &ctx, "mps", "PromptProductPurchaseRequested", &[json!({"$ref":"player"}), json!(REVIVE as f64), json!(false), json!(null)]).unwrap();
        assert_eq!(purchases::status()["purchases"], json!([]));
        purchases::install(Some(policy(r#","auto_confirm":true"#)), purchases::fake(vec![Ok(json!({"purchased":true,"price":25}))]), 77, PLACE, None, None, false);
        run(&lua, LISTEN);
        step_until(&lua, &sched, "return true");
        super::server_prompt(&lua, &ctx, "mps", "PromptProductPurchaseRequested", &[json!({"$ref":"player"}), json!(REVIVE as f64), json!(false), json!(null)]).unwrap();
        step_until(&lua, &sched, "return got ~= nil");
        assert_eq!(lua.load("return got[1], got[2], got[3]").eval::<(i64, i64, bool)>().unwrap(), (77, REVIVE as i64, true));
        assert_eq!(sent(&ctx)[0]["arguments"], json!([77, REVIVE, true]));
    }
}
