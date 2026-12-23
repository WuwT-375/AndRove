//! Explicit CLI flows for account validation and ordinary join allocation.
//!
//! Optional transport probing or Rust live reception uses this allocation's
//! actual credentials. Authored scripts and optional own-character physics run
//! inside the Rust live session; replicated game scripts remain separate work.

use crate::{
    account_auth::AccountSession,
    allocation::SessionError,
    join_coordinator::{
        lookup_target, read_private_share_link, request_until_ready,
        resolve_owned_private_server_file, resolve_private_share_link, CancellationToken,
        JoinOutcome, JoinProgress, ProgressState,
    },
};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Auth {
        credential_file: Option<PathBuf>,
    },
    Join {
        credential_file: Option<PathBuf>,
        place_id: Option<u64>,
        private_link_file: Option<PathBuf>,
        owned_private_server_file: Option<PathBuf>,
        job_id: Option<String>,
        transport_seconds: Option<u64>,
        session_seconds: Option<u64>,
        script: Option<PathBuf>,
        lua_memory_mib: Option<u32>,
        physics: bool,
        lightweight: bool,
        afk: bool,
    },
}

fn parse(args: &[String]) -> Result<Command, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    let mut credential_file = None;
    let mut place_id = None;
    let mut private_link_file = None;
    let mut owned_private_server_file = None;
    let mut job_id = None;
    let mut transport_seconds = None;
    let mut session_seconds = None;
    let mut script = None;
    let mut lua_memory_mib = None;
    let mut physics = false;
    let mut no_physics = false;
    let mut lightweight = false;
    let mut afk = false;
    let mut seen = std::collections::HashSet::new();
    let mut options = args[1..].iter();
    while let Some(flag) = options.next() {
        if !seen.insert(flag.as_str()) {
            return Err("duplicate option".into());
        }
        if command == "join" && flag == "--physics" {
            physics = true;
            continue;
        }
        if command == "join" && flag == "--no-physics" {
            no_physics = true;
            physics = false;
            continue;
        }
        if command == "join" && flag == "--lightweight" {
            lightweight = true;
            continue;
        }
        if command == "join" && flag == "--afk" {
            afk = true;
            continue;
        }
        let Some(value) = options.next() else {
            return Err(format!("missing value for {flag}"));
        };
        match (command, flag.as_str()) {
            ("auth" | "join", "--credential-file") => {
                if value.is_empty() {
                    return Err("credential file path is empty".into());
                }
                credential_file = Some(value.into());
            }
            ("join", "--place-id") => {
                let id = value
                    .parse::<u64>()
                    .ok()
                    .filter(|id| (1..=9_007_199_254_740_991).contains(id))
                    .ok_or("invalid place id")?;
                place_id = Some(id);
            }
            ("join", "--private-link-file") => {
                if value.is_empty() {
                    return Err("private link file path is empty".into());
                }
                private_link_file = Some(value.into());
            }
            ("join", "--owned-private-server-file") => {
                if value.is_empty() {
                    return Err("owned server file path is empty".into());
                }
                owned_private_server_file = Some(value.into());
            }
            ("join", "--job-id") => {
                if !canonical_uuid(value) {
                    return Err("invalid public server id".into());
                }
                job_id = Some(value.clone());
            }
            ("join", "--transport-seconds") => {
                transport_seconds = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|seconds| (1..=30).contains(seconds))
                        .ok_or("transport probe duration must be 1..30 seconds")?,
                );
            }
            ("join", "--session-seconds") => {
                session_seconds = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|seconds| (1..=3600).contains(seconds))
                        .ok_or("session duration must be 1..3600 seconds")?,
                );
            }
            ("join", "--script") => {
                if value.is_empty() {
                    return Err("script file path is empty".into());
                }
                script = Some(value.into());
            }
            ("join", "--lua-memory-mib") => {
                lua_memory_mib = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|v| (8..=1536).contains(v))
                        .ok_or("Lua memory limit must be 8..1536 MiB")?,
                );
            }
            _ => return Err("unknown command or option".into()),
        }
    }
    match command {
        "auth" if place_id.is_none() && private_link_file.is_none() && job_id.is_none() => {
            Ok(Command::Auth { credential_file })
        }
        "join" => {
            if transport_seconds.is_some() && session_seconds.is_some() {
                return Err("choose --transport-seconds or --session-seconds".into());
            }
            if script.is_some() && session_seconds.is_none() {
                return Err("--script requires --session-seconds".into());
            }
            if seen.contains("--physics") && no_physics {
                return Err("choose --physics or --no-physics".into());
            }
            if physics && session_seconds.is_none() {
                return Err("--physics requires --session-seconds".into());
            }
            if lightweight && session_seconds.is_none() {
                return Err("--lightweight requires --session-seconds".into());
            }
            if afk && session_seconds.is_none() {
                return Err("--afk requires --session-seconds".into());
            }
            if lua_memory_mib.is_some() && script.is_none() {
                return Err("--lua-memory-mib requires --script".into());
            }
            if usize::from(place_id.is_some())
                + usize::from(private_link_file.is_some())
                + usize::from(owned_private_server_file.is_some())
                != 1
            {
                return Err(
                    "join requires exactly one of --place-id, --private-link-file, or --owned-private-server-file".into(),
                );
            }
            if job_id.is_some() && place_id.is_none() {
                return Err("--job-id requires --place-id".into());
            }
            Ok(Command::Join {
                credential_file,
                place_id,
                private_link_file,
                owned_private_server_file,
                job_id,
                transport_seconds,
                session_seconds,
                script,
                lua_memory_mib,
                physics,
                lightweight,
                afk,
            })
        }
        _ => Err(usage()),
    }
}

/// Run an already parsed `auth` or `join` command. Parser validation and
/// private-target file validation occur before any network access.
pub fn run(args: &[String]) -> Result<Value, String> {
    match parse(args)? {
        Command::Auth { credential_file } => {
            let mut account = load_account(credential_file.as_ref())?;
            account.validate().map_err(|error| error.to_string())?;
            Ok(json!({
                "ok": true,
                "command": "auth",
                "account_authenticated": true,
                "identity": "verified",
            }))
        }
        Command::Join {
            credential_file,
            place_id,
            private_link_file,
            owned_private_server_file,
            job_id,
            transport_seconds,
            session_seconds,
            script,
            lua_memory_mib,
            physics,
            lightweight,
            afk,
        } => {
            // This CLI owns a fresh process and configures storage before any
            // world or VM worker is constructed.
            if afk {
                std::env::set_var("ROVE_AFK", "1");
            }
            if lightweight || afk {
                std::env::set_var("ROVE_LIGHTWEIGHT","1");
                if std::env::var_os("ROVE_PROPERTY_CACHE_MIB").is_none() {
                    std::env::set_var("ROVE_PROPERTY_CACHE_MIB","1");
                }
            }
            let runtime_config = script
                .as_ref()
                .map(|path| {
                    crate::live_runtime::RuntimeConfig::from_file(
                        path,
                        lua_memory_mib.unwrap_or(1536),
                    )
                })
                .transpose()?;
            // Validate local file shape and permissions before the authenticated
            // identity request. The URL remains process-local and is never logged.
            let private_link = private_link_file
                .as_ref()
                .map(|path| read_private_share_link(path).map_err(|error| error.to_string()))
                .transpose()?;
            let mut account = load_account(credential_file.as_ref())?;
            let identity = account.validate().map_err(|error| error.to_string())?;
            let user_id = identity.user_id();
            let (mut session, _identity) = account.into_parts();
            let (target, invite) = if let Some(path) = owned_private_server_file {
                let (target, invite) =
                    resolve_owned_private_server_file(&mut session, path, user_id)
                        .map_err(safe_session_error)?;
                (target, Some(invite))
            } else if let Some(link) = private_link.as_deref() {
                let (target, invite) =
                    resolve_private_share_link(&mut session, link).map_err(safe_session_error)?;
                (target, Some(invite))
            } else {
                (
                    lookup_target(&mut session, place_id, job_id.as_deref(), user_id)
                        .map_err(safe_session_error)?,
                    None,
                )
            };
            let cancellation = CancellationToken::new();
            let mut last_progress: Option<JoinProgress> = None;
            let outcome = request_until_ready(
                &mut session,
                &target,
                invite.as_ref(),
                user_id,
                &cancellation,
                |progress| last_progress = Some(progress),
            )
            .map_err(safe_session_error)?;
            let mut result = match outcome {
                JoinOutcome::Ready {
                    attempts,
                    allocation,
                } => {
                    let mut ready = json!({
                    "ok": true,
                    "command": "join",
                    "account_authenticated": true,
                    "target_verified": true,
                    "allocation_issued": true,
                    "allocation_attempts": attempts,
                    "game_authentication_attempted": false,
                    "player_spawned": false,
                    "stage": "allocation_ready",
                    });
                    if let Some(seconds) = transport_seconds {
                        let probe = crate::connection_probe::probe(&allocation, seconds)?;
                        ready["ok"] = json!(transport_probe_succeeded(&probe));
                        ready["stage"] = probe["stage"].clone();
                        ready["transport"] = probe;
                    }
                    if let Some(seconds) = session_seconds {
                        let runtime_config = runtime_config.map(|config| config.with_teleport_settings(
                            crate::live_runtime::TeleportSettings::default()));
                        let base_config = runtime_config.clone();
                        let asset_session = session.fork().map_err(safe_session_error)?;
                        let runtime_config = runtime_config.map(|config| config.with_session_assets(user_id,
                            std::sync::Arc::new(crate::animation_assets::AnimationAssetBackend::authenticated(
                                crate::engine_services::local_text::default_content_root(), asset_session.with_asset_place(allocation.place_id)))));
                        let budget = crate::join_coordinator::TeleportBudget::new(seconds);
                        let resolver = crate::join_coordinator::TeleportResolver::spawn(
                            session.fork().map_err(safe_session_error)?, user_id, budget.token(&cancellation));
                        // ROVE_PURCHASES: this client may buy developer products within the policy.
                        let purchases = crate::purchases::PurchasePolicy::from_env()?;
                        crate::purchases::configure(purchases.clone(), session.fork().map_err(safe_session_error)?,
                            user_id, allocation.place_id, None, None);
                        let result = crate::live_session::run_with_options(
                            &allocation,
                            seconds,
                            runtime_config,
                            physics,
                        );
                        let mut purchase_report = purchases.as_ref().map(|_| crate::purchases::status());
                        crate::purchases::clear();
                        let mut live = result?;
                        drop(resolver);
                        // Follow the game server's teleports, as a real client
                        // does, while the requested time lasts (at most 4 hops).
                        let mut hops = Vec::new();
                        let mut from_place = allocation.place_id;
                        let mut destination_end = None;
                        while let Some((request, cached)) = crate::session_control::take_session_teleport(&live) {
                            let mut hop = json!({"teleport": request.summary(),
                                "from_place": from_place, "previous_stage": live["stage"].clone()});
                            // Requested while the session was still in the source
                            // server; only without that answer is it asked now.
                            let outcome = budget.resolve(hops.len(), &cancellation, |token| {
                                cached.unwrap_or_else(|| crate::join_coordinator::request_teleport_until_ready(
                                    &mut session, &request, user_id, token).map_err(safe_session_error))
                            });
                            match outcome {
                                Ok((next, attempts, left)) => {
                                    from_place = next.place_id;
                                    hop["followed"] = json!(true);
                                    hop["allocation_attempts"] = json!(attempts);
                                    hop["job_id"] = json!(next.game_id);
                                    let asset_session = session.fork().map_err(safe_session_error)?;
                                    let config = base_config.clone().map(|config| config.with_session_assets(user_id,
                                        std::sync::Arc::new(crate::animation_assets::AnimationAssetBackend::authenticated(
                                            crate::engine_services::local_text::default_content_root(), asset_session.with_asset_place(next.place_id)))));
                                    let resolver = crate::join_coordinator::TeleportResolver::spawn(
                                        session.fork().map_err(safe_session_error)?, user_id, budget.token(&cancellation));
                                    crate::purchases::configure(purchases.clone(), session.fork().map_err(safe_session_error)?,
                                        user_id, next.place_id, None, None);
                                    let result = crate::live_session::run_with_options(&next, left, config, physics);
                                    purchase_report = purchases.as_ref().map(|_| crate::purchases::status());
                                    crate::purchases::clear();
                                    let previous = std::mem::replace(&mut live, result?);
                                    drop(resolver);
                                    hop["previous_session_ok"] = previous["ok"].clone();
                                    hops.push(hop);
                                }
                                Err(destination) => {
                                    hop["followed"] = json!(false);
                                    hop["outcome"] = destination["stage"].clone();
                                    hop["reason"] = destination["teleport_reason"].clone();
                                    hop["previous_session_ok"] = live["ok"].clone();
                                    destination_end = Some(destination);
                                    hops.push(hop);
                                    break;
                                }
                            }
                        }
                        if !hops.is_empty() {
                            ready["teleports"] = json!(hops);
                        }
                        if let Some(status) = purchase_report {
                            ready["purchases"] = status;
                        }
                        finish_session(&mut ready, live, destination_end);
                    }
                    ready
                }
                JoinOutcome::PendingExhausted {
                    attempts,
                    http_status,
                    status,
                } => json!({
                    "ok": false,
                    "command": "join",
                    "account_authenticated": true,
                    "allocation_issued": false,
                    "allocation_attempts": attempts,
                    "last_http_status": http_status,
                    "last_allocation_status": status,
                    "stage": "pending_exhausted",
                    "game_authentication_attempted": false,
                    "player_spawned": false,
                }),
                JoinOutcome::Challenge {
                    attempts,
                    http_status,
                } => json!({
                    "ok": false,
                    "command": "join",
                    "account_authenticated": true,
                    "allocation_issued": false,
                    "allocation_attempts": attempts,
                    "last_http_status": http_status,
                    "stage": "account_challenge_required",
                    "game_authentication_attempted": false,
                    "player_spawned": false,
                }),
                JoinOutcome::Rejected {
                    attempts,
                    http_status,
                    status,
                    message,
                } => json!({
                    "ok": false,
                    "command": "join",
                    "account_authenticated": true,
                    "allocation_issued": false,
                    "allocation_attempts": attempts,
                    "last_http_status": http_status,
                    "last_allocation_status": status,
                    "last_allocation_message": message,
                    "stage": "allocation_rejected",
                    "game_authentication_attempted": false,
                    "player_spawned": false,
                }),
                JoinOutcome::Cancelled { attempts } => json!({
                    "ok": false,
                    "command": "join",
                    "account_authenticated": true,
                    "allocation_issued": false,
                    "allocation_attempts": attempts,
                    "stage": "cancelled",
                    "game_authentication_attempted": false,
                    "player_spawned": false,
                }),
            };
            if let Some(progress) = last_progress {
                result["last_allocation_attempt"] = json!(progress.attempt);
                result["last_http_status"] = json!(progress.http_status);
                if progress.state == ProgressState::Pending {
                    result["last_allocation_status"] = json!(progress.status);
                }
            }
            result["lightweight_assets"] = json!(rove_client_core::lightweight::enabled());
            Ok(result)
        }
    }
}

// A live capture can stay connected for its entire budget without ever
// receiving a usable world. Preserve that transport result in live_session,
// but don't count it as a successful join. A character spawn is optional.
fn incomplete_join(live: &Value) -> Option<(&'static str, &'static str)> {
    if live["ok"] != true || live["stage"] != "receive_duration_complete"
        || live["stopped_by_user"] == true || live["error"].is_string()
        || live["transport_error"].is_string()
    {
        return None;
    }
    let vm = &live["engine_runtime"];
    if live["globals_received"] != true {
        if live["schema_received"] == false {
            return Some(("schema", "Session ended before the world schema was installed."));
        }
        if live["world_packets_rejected"].as_u64().unwrap_or(0) > 0 {
            return Some(("globals", "World packets were rejected before the initial world was loaded."));
        }
        return Some(("globals", "Session ended before the first world data arrived."));
    }
    if live["initial_world_tag_received"] != true {
        return Some(("world", "Session ended before initial world replication finished."));
    }
    if live["world_and_player_seen"] == false {
        return Some(("local_player", "The completed world never contained a unique local player."));
    }
    // Receive-only captures have no VM. A submitted job proves the VM
    // reached readiness even if the player was removed during teardown.
    if vm.is_object() && vm["source_submitted"] != true {
        if vm["initial_replication_complete"] != true {
            return Some(("runtime", "Luau did not finish applying the initial world."));
        }
        if vm["local_player_bound"] != true {
            return Some(("local_player", "World received, but the local player was not bound."));
        }
    }
    None
}

fn finish_session(ready: &mut Value, live: Value, destination_end: Option<Value>) {
    if let Some(destination) = destination_end {
        ready["previous_session"] = live;
        ready["allocation_issued"] = json!(false);
        ready["game_authentication_attempted"] = json!(false);
        ready["player_spawned"] = json!(false);
        for key in ["ok", "stage", "error", "teleport_reason", "stopped_by_user", "join_ready_seen", "connect_retryable"] {
            if let Some(value) = destination.get(key) {
                ready[key] = value.clone();
            }
        }
    } else {
        for key in ["ok", "stage", "game_authentication_attempted", "player_spawned"] {
            ready[key] = live[key].clone();
        }
        if live["stage"] == "connection_rejected" || live["connect_retryable"].is_boolean() {
            for key in ["error", "connect_http_status", "join_ready_seen", "connect_retryable"] {
                if let Some(value) = live.get(key) { ready[key] = value.clone(); }
            }
        } else if let Some((stage, message)) = incomplete_join(&live) {
            ready["ok"] = json!(false);
            ready["stage"] = json!("join_incomplete");
            ready["load_stage"] = json!(stage);
            ready["join_ready_seen"] = json!(false);
            ready["error"] = json!(message);
        }
        ready["live_session"] = live;
    }
}

fn load_account(path: Option<&PathBuf>) -> Result<AccountSession, String> {
    match path {
        Some(path) => AccountSession::from_private_file(path),
        None => AccountSession::from_default_project(),
    }
    .map_err(|error| error.to_string())
}

fn safe_session_error(error: SessionError) -> String {
    // SessionError contains a static diagnostic, never a response body or URL.
    error.to_string()
}

fn canonical_uuid(value: &str) -> bool {
    let mut nonzero = false;
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                let valid = byte.is_ascii_hexdigit();
                nonzero |= valid && byte != b'0';
                valid
            }
        })
        && nonzero
}

fn transport_probe_succeeded(probe: &Value) -> bool {
    probe["accepted"].as_bool() == Some(true)
        && probe["stayed_open_for_requested_duration"].as_bool() == Some(true)
}

fn usage() -> String {
    "usage: rove auth [--credential-file FILE] | rove join (--place-id ID [--job-id UUID] | --private-link-file FILE | --owned-private-server-file FILE) [--credential-file FILE] [--transport-seconds 1..30 | --session-seconds 1..3600 [--physics | --no-physics] [--lightweight] [--afk] [--script FILE [--lua-memory-mib 1536]]]".into()
}

#[cfg(test)]
mod tests {
    use super::{parse, Command};
    use std::path::PathBuf;

    #[test]
    fn elapsed_capture_is_not_a_completed_join() {
        use serde_json::json;
        let mut live = json!({"ok":true,"stage":"receive_duration_complete",
            "schema_received":false,"globals_received":false,"initial_world_tag_received":false,
            "player_spawned":false,"stayed_open_for_requested_duration":true});
        for (key, stage) in [("schema_received","schema"), ("globals_received","globals"),
            ("initial_world_tag_received","world")] {
            let mut ready = json!({});
            super::finish_session(&mut ready, live.clone(), None);
            assert_eq!(ready["ok"], false);
            assert_eq!(ready["stage"], "join_incomplete");
            assert_eq!(ready["load_stage"], stage);
            assert_eq!(ready["live_session"], live);
            live[key] = json!(true);
        }
        let mut ready = json!({});
        live["world_and_player_seen"] = json!(false);
        assert_eq!(super::incomplete_join(&live).unwrap().0, "local_player");
        live["world_and_player_seen"] = json!(true);
        super::finish_session(&mut ready, live.clone(), None);
        assert_eq!(ready["ok"], true);
        live["engine_runtime"] = json!({"initial_replication_complete":false,"local_player_bound":false});
        assert_eq!(super::incomplete_join(&live).unwrap().0, "runtime");
        live["engine_runtime"]["initial_replication_complete"] = json!(true);
        assert_eq!(super::incomplete_join(&live).unwrap().0, "local_player");
        live["engine_runtime"]["source_submitted"] = json!(true);
        assert!(super::incomplete_join(&live).is_none());
    }

    #[test]
    fn incomplete_join_does_not_override_other_end_reasons() {
        use serde_json::json;
        for stage in ["user_left", "teleport_requested", "receive_session_ended"] {
            let live = json!({"ok":true,"stage":stage,"globals_received":false});
            assert!(super::incomplete_join(&live).is_none());
        }
    }

    #[test]
    fn allocation_is_not_a_successful_game_connection() {
        use super::finish_session;
        use serde_json::json;
        let mut ready = json!({"ok":true,"allocation_issued":true,"account_authenticated":true});
        finish_session(&mut ready, json!({"ok":false,"stage":"connection_rejected",
            "game_authentication_attempted":false,"player_spawned":false,
            "connect_http_status":403,"error":"denied","join_ready_seen":false}), None);
        assert_eq!(ready["allocation_issued"], true);
        assert_eq!(ready["ok"], false);
        assert_eq!(ready["game_authentication_attempted"], false);
        assert_eq!(ready["connect_http_status"], 403);
        assert_eq!(ready["error"], "denied");
    }

    #[test]
    fn failed_destination_does_not_report_lobby_as_current_session() {
        use serde_json::json;
        let mut ready = json!({"ok":true,"allocation_issued":true});
        let live = json!({"ok":true,"player_spawned":true,"stage":"teleport_requested"});
        let failure = crate::join_coordinator::teleport_destination(Err("offline".into()), false);
        super::finish_session(&mut ready, live, failure.err());
        assert_eq!(ready["ok"], false);
        assert_eq!(ready["allocation_issued"], false);
        assert_eq!(ready["stage"], "teleport_failed");
        assert_eq!(ready["connect_retryable"], false);
        assert_eq!(ready["game_authentication_attempted"], false);
        assert_eq!(ready["player_spawned"], false);
        assert_eq!(ready["previous_session"]["player_spawned"], true);
        assert!(ready.get("live_session").is_none());
    }

    fn argv(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn lightweight_flag_is_explicit_and_requires_live_session() {
        assert!(parse(&argv(&["join","--place-id","4","--lightweight"])).is_err());
        assert!(matches!(parse(&argv(&["join","--place-id","4","--session-seconds","60","--physics","--lightweight"])),
            Ok(Command::Join {lightweight:true,physics:true,..})));
        assert!(parse(&argv(&["join","--place-id","4","--session-seconds","60","--lightweight","--lightweight"])).is_err());
        assert!(parse(&argv(&["join","--place-id","4","--afk"])).is_err());
        assert!(matches!(parse(&argv(&["join","--place-id","4","--session-seconds","60","--afk"])),
            Ok(Command::Join {afk:true,lightweight:false,..})));
    }

    #[test]
    fn physics_flag_requires_a_live_session_and_rejects_duplicates() {
        assert!(parse(&argv(&["join", "--place-id", "4", "--physics"])).is_err());
        assert!(matches!(
            parse(&argv(&[
                "join",
                "--physics",
                "--place-id",
                "4",
                "--session-seconds",
                "60"
            ])),
            Ok(Command::Join { physics: true, .. })
        ));
        assert!(matches!(
            parse(&argv(&[
                "join",
                "--place-id",
                "4",
                "--session-seconds",
                "60",
                "--physics"
            ])),
            Ok(Command::Join { physics: true, .. })
        ));
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "60",
            "--physics",
            "--physics"
        ]))
        .is_err());
        assert!(parse(&argv(&["auth", "--physics"])).is_err());
        assert!(parse(&argv(&["auth", "--no-physics"])).is_err());
        assert!(matches!(
            parse(&argv(&[
                "join",
                "--place-id",
                "4",
                "--session-seconds",
                "60",
                "--no-physics"
            ])),
            Ok(Command::Join { physics: false, .. })
        ));
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "60",
            "--physics",
            "--no-physics"
        ]))
        .is_err());
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "60",
            "--no-physics",
            "--physics"
        ]))
        .is_err());
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "60",
            "--no-physics",
            "--no-physics"
        ]))
        .is_err());
    }

    #[test]
    fn parses_auth_with_optional_private_credential_path() {
        assert_eq!(
            parse(&argv(&["auth"])).unwrap(),
            Command::Auth {
                credential_file: None
            }
        );
        assert_eq!(
            parse(&argv(&["auth", "--credential-file", "/tmp/cred"])).unwrap(),
            Command::Auth {
                credential_file: Some(PathBuf::from("/tmp/cred"))
            }
        );
    }

    #[test]
    fn requires_exactly_one_explicit_join_target() {
        assert!(parse(&argv(&["join"])).is_err());
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--private-link-file",
            "x"
        ]))
        .is_err());
        assert!(parse(&argv(&["join", "--place-id", "4"])).is_ok());
        assert!(parse(&argv(&["join", "--private-link-file", "x"])).is_ok());
        assert!(parse(&argv(&["join", "--owned-private-server-file", "x"])).is_ok());
        assert!(parse(&argv(&[
            "join",
            "--owned-private-server-file",
            "x",
            "--private-link-file",
            "y"
        ]))
        .is_err());
        assert!(parse(&argv(&[
            "join",
            "--owned-private-server-file",
            "x",
            "--place-id",
            "4"
        ]))
        .is_err());
    }

    #[test]
    fn rejects_bad_ids_duplicate_flags_and_unexpected_values_without_network() {
        for args in [
            argv(&["join", "--place-id", "0"]),
            argv(&["join", "--place-id", "NaN"]),
            argv(&["join", "--place-id", "4", "--job-id", "bad"]),
            argv(&[
                "join",
                "--place-id",
                "4",
                "--job-id",
                "00000000-0000-0000-0000-000000000000",
            ]),
            argv(&["join", "--place-id", "4", "--place-id", "5"]),
            argv(&["auth", "--credential-file"]),
            argv(&["auth", "--cookie", "secret"]),
            argv(&["join", "--place-id", "4", "--transport-seconds", "0"]),
            argv(&["join", "--place-id", "4", "--transport-seconds", "31"]),
            argv(&["auth", "--transport-seconds", "1"]),
            argv(&["auth", "--session-seconds", "1"]),
            argv(&["join", "--place-id", "4", "--session-seconds", "0"]),
            argv(&["join", "--place-id", "4", "--session-seconds", "3601"]),
            argv(&[
                "join",
                "--place-id",
                "4",
                "--transport-seconds",
                "1",
                "--session-seconds",
                "1",
            ]),
        ] {
            assert!(parse(&args).is_err());
        }
    }

    #[test]
    fn live_receive_requires_an_explicit_duration() {
        let Command::Join {
            session_seconds,
            transport_seconds,
            ..
        } = parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "30",
        ]))
        .unwrap()
        else {
            panic!("wrong command")
        };
        assert_eq!(session_seconds, Some(30));
        assert_eq!(transport_seconds, None);
        let Command::Join {
            session_seconds, ..
        } = parse(&argv(&["join", "--place-id", "4"])).unwrap()
        else {
            panic!("wrong command")
        };
        assert_eq!(session_seconds, None);
    }

    #[test]
    fn live_script_requires_explicit_session_and_valid_allocator_limit() {
        for options in [
            vec!["--script", "source.luau"],
            vec!["--transport-seconds", "1", "--script", "source.luau"],
            vec!["--session-seconds", "1", "--lua-memory-mib", "32"],
            vec![
                "--session-seconds",
                "1",
                "--script",
                "source.luau",
                "--lua-memory-mib",
                "1537",
            ],
        ] {
            let mut args = vec!["join", "--place-id", "4"];
            args.extend(options);
            assert!(parse(&argv(&args)).is_err());
        }
        let Command::Join {
            script,
            lua_memory_mib,
            ..
        } = parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "1",
            "--script",
            "source.luau",
            "--lua-memory-mib",
            "32",
        ]))
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(script, Some(PathBuf::from("source.luau")));
        assert_eq!(lua_memory_mib, Some(32));
        let error = super::run(&argv(&[
            "join",
            "--place-id",
            "4",
            "--session-seconds",
            "1",
            "--credential-file",
            "/unavailable/credential",
            "--script",
            "/unavailable/source.luau",
        ]))
        .unwrap_err();
        assert_eq!(error, "script file unavailable");
    }

    #[test]
    fn accepts_non_nil_uuid_shape_without_restricting_version_or_variant() {
        assert!(parse(&argv(&[
            "join",
            "--place-id",
            "4",
            "--job-id",
            "ffffffff-ffff-ffff-ffff-ffffffffffff"
        ]))
        .is_ok());
    }

    #[test]
    fn top_level_probe_success_requires_connection_to_last_requested_duration() {
        assert!(super::transport_probe_succeeded(&serde_json::json!({
            "accepted": true,
            "stayed_open_for_requested_duration": true
        })));
        assert!(!super::transport_probe_succeeded(&serde_json::json!({
            "accepted": true,
            "stayed_open_for_requested_duration": false
        })));
        assert!(!super::transport_probe_succeeded(&serde_json::json!({
            "accepted": false,
            "stayed_open_for_requested_duration": true
        })));
    }

    #[test]
    fn validates_private_link_shape_before_any_network_flow() {
        assert!(crate::join_coordinator::valid_share_link_shape(
            "https://www.roblox.com/share?code=0123456789abcdef0123456789abcdef&type=Server"
        ));
        assert!(!crate::join_coordinator::valid_share_link_shape(
            "https://www.roblox.com/share?code=secret&type=Server"
        ));
        assert!(!crate::join_coordinator::valid_share_link_shape(
            "https://example.com/share?code=0123456789abcdef0123456789abcdef&type=Server"
        ));
    }
}
