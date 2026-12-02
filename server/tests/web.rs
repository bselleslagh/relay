//! The web UI: assets and their security headers, sign-in with one-time codes, sessions and tool calls.

mod common;

use common::{Client, Env, MCP_TOKEN, PUBLIC, TestResult, WEB, bearer, lunch, merged};
use relay_hub::cli::{Command, run};
use relay_hub::store::{CodeKind, Store, StoreError};
use relay_hub::web::COOKIE_NAME;
use serde_json::json;

const BASE: &str = "https://hub.tailnet.ts.net:8443";

async fn sign_in(browser: &mut Client, env: &Env) {
    let response = browser
        .post_json("/web/api/sign-in", json!({"code": env.web_code("Laptop")}), &[WEB])
        .await;
    assert_eq!(response.code(), 201, "{}", response.text());
}

#[tokio::test]
async fn page_and_assets_are_served_with_a_strict_policy() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    let page = browser.get("/").await;
    assert_eq!(page.code(), 200);
    assert!(page.header("content-type").starts_with("text/html"));
    let policy = page.header("content-security-policy");
    assert!(
        policy.contains("script-src 'self'") && policy.contains("frame-ancestors 'none'") && !policy.contains("unsafe")
    );
    assert_eq!(page.header("x-content-type-options"), "nosniff");
    assert_eq!(page.header("x-frame-options"), "DENY");
    assert_eq!(page.header("referrer-policy"), "no-referrer");
    assert_eq!(page.header("cross-origin-opener-policy"), "same-origin");
    assert_eq!(page.header("cache-control"), "no-cache");
    let script = browser.get("/web/app.js").await;
    assert!(script.header("content-type").starts_with("text/javascript"));
    let etag = script.header("etag");
    assert!(etag.starts_with('"') && etag.len() == 18);
    let cached = browser
        .get_with("/web/app.js", &[("if-none-match", etag.as_str())])
        .await;
    assert_eq!(cached.code(), 304);
    assert!(cached.body.is_empty());
    assert_eq!(cached.header("etag"), etag);
    for name in [
        "atmosphere.jpg",
        "icon.png",
        "app.css",
        "manifest.webmanifest",
        "ui.js",
        "charts.js",
        "pixel.js",
    ] {
        assert_eq!(browser.get(&format!("/web/{name}")).await.code(), 200, "{name}");
    }
    for missing in ["/web/web.py", "/web/..%2Fstore.py", "/web/nothing.js", "/web/a/b.js"] {
        assert_eq!(browser.get(missing).await.code(), 404, "{missing}");
    }
    Ok(())
}

#[tokio::test]
async fn sign_in_sets_a_protected_cookie_and_opens_the_tools() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    assert_eq!(
        browser.get("/web/api/session").await.json(),
        json!({"signed_in": false})
    );
    let response = browser
        .post_json(
            "/web/api/sign-in",
            json!({"code": env.web_code("Ben's laptop")}),
            &[WEB],
        )
        .await;
    assert_eq!(response.code(), 201);
    assert_eq!(
        response.json(),
        json!({"signed_in": true, "name": "Ben's laptop", "time_zone": "Europe/Brussels", "version": relay_hub::VERSION})
    );
    let cookie = response.header("set-cookie").to_lowercase();
    assert!(cookie.starts_with(&format!("{}=rhw_", COOKIE_NAME.to_lowercase())));
    for flag in ["httponly", "secure", "samesite=strict", "path=/", "max-age=2592000"] {
        assert!(cookie.contains(flag), "{flag}");
    }
    assert_eq!(response.header("cache-control"), "no-store");
    let session = browser.get("/web/api/session").await;
    assert_eq!(session.json()["signed_in"], true);
    assert_eq!(session.json()["name"], "Ben's laptop");
    assert!(
        session.header("set-cookie").starts_with(COOKIE_NAME),
        "the cookie slides with the session"
    );
    let status = browser
        .post_json("/web/api/tools/get_sync_status", json!({}), &[WEB])
        .await;
    assert_eq!(status.code(), 200);
    assert_eq!(status.json()["time_zone"], "Europe/Brussels");
    // Only the token's hash is stored.
    let token = browser.cookies.get(COOKIE_NAME).cloned().unwrap_or_default();
    let stored: i64 = env.store.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM web_sessions WHERE token_hash = ?",
            [&token],
            |r| r.get(0),
        )
    })?;
    assert_eq!(stored, 0);
    Ok(())
}

#[tokio::test]
async fn codes_work_once_and_only_for_their_own_purpose() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    let code = env.web_code("Laptop");
    assert_eq!(
        browser.post_json("/v1/pair", json!({"code": code}), &[]).await.code(),
        403
    );
    assert_eq!(
        browser
            .post_json("/web/api/sign-in", json!({"code": code}), &[WEB])
            .await
            .code(),
        201
    );
    let again = browser
        .post_json("/web/api/sign-in", json!({"code": code}), &[WEB])
        .await;
    assert_eq!(again.code(), 403);
    assert_eq!(
        again.json()["error"],
        "This sign-in code is invalid, expired or already used."
    );
    let (device_code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    assert_eq!(
        browser
            .post_json("/web/api/sign-in", json!({"code": device_code}), &[WEB])
            .await
            .code(),
        403
    );
    assert_eq!(
        browser
            .post_json("/v1/pair", json!({"code": device_code}), &[])
            .await
            .code(),
        201
    );
    assert_eq!(
        browser
            .post_json("/web/api/sign-in", json!({"code": 7}), &[WEB])
            .await
            .code(),
        400
    );
    assert_eq!(
        browser
            .post_json("/web/api/sign-in", json!({"code": "  "}), &[WEB])
            .await
            .json()["error"],
        "Enter your sign-in code."
    );
    Ok(())
}

#[tokio::test]
async fn wrong_sign_in_codes_share_the_pairing_rate_limit() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    let (device_code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    let mut statuses = Vec::new();
    for _ in 0..10 {
        statuses.push(
            browser
                .post_json("/web/api/sign-in", json!({"code": "WRONG-CODE"}), &[WEB])
                .await
                .code(),
        );
    }
    assert_eq!(statuses[9], 429);
    assert!(statuses[..9].iter().all(|status| *status == 403));
    // Open codes of both kinds were revoked; a new one works at once.
    assert!(matches!(
        env.store.redeem_pairing_code(&device_code, None),
        Err(StoreError::NotFound(_))
    ));
    sign_in(&mut browser, &env).await;
    Ok(())
}

#[tokio::test]
async fn requests_without_the_web_header_are_refused() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    assert_eq!(
        browser
            .post_json("/web/api/sign-in", json!({"code": env.web_code("Laptop")}), &[])
            .await
            .code(),
        403
    );
    sign_in(&mut browser, &env).await;
    let refused = browser
        .post_json("/web/api/tools/get_sync_status", json!({}), &[])
        .await;
    assert_eq!(refused.code(), 403);
    assert_eq!(refused.json()["error"], "Use the Relay Hub web page.");
    assert_eq!(browser.post_json("/web/api/sign-out", json!({}), &[]).await.code(), 403);
    assert_eq!(
        browser
            .post_json("/web/api/tools/get_sync_status", json!({}), &[("x-relay-hub", "other")])
            .await
            .code(),
        403
    );
    Ok(())
}

#[tokio::test]
async fn tools_require_a_web_session() -> TestResult {
    let env = Env::new();
    let device_token = env.device_token();
    let mut browser = env.client(BASE);
    let mcp = bearer(MCP_TOKEN);
    let device = bearer(&device_token);
    for headers in [
        vec![WEB],
        vec![WEB, ("authorization", mcp.as_str())],
        vec![WEB, ("authorization", device.as_str())],
    ] {
        assert_eq!(
            browser
                .post_json("/web/api/tools/get_sync_status", json!({}), &headers)
                .await
                .code(),
            401
        );
    }
    browser.cookies.insert(COOKIE_NAME.into(), "rhw_forged".into());
    let forged = browser
        .post_json("/web/api/tools/get_sync_status", json!({}), &[WEB])
        .await;
    assert_eq!(forged.code(), 401);
    assert_eq!(forged.json()["error"], "Sign in again.");
    Ok(())
}

#[tokio::test]
async fn web_session_does_not_open_mcp_or_the_device_api() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    assert_eq!(browser.get("/v1/device").await.code(), 401);
    assert_eq!(
        browser
            .post_json("/mcp", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), &[])
            .await
            .code(),
        401
    );
    Ok(())
}

#[tokio::test]
async fn meals_logged_in_the_browser_join_the_queue() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    let arguments = merged(
        lunch(),
        json!({"name": "Chicken salad", "meal_type": "lunch", "idempotency_key": "web-1"}),
    );
    let logged = browser
        .post_json("/web/api/tools/log_meal", arguments.clone(), &[WEB])
        .await
        .json();
    let entry = &logged["entry"];
    assert_eq!(logged["created"], true);
    assert_eq!(entry["status"], "pending");
    assert_eq!(entry["name"], "Chicken salad");
    let again = browser
        .post_json("/web/api/tools/log_meal", arguments, &[WEB])
        .await
        .json();
    assert_eq!(again["entry"]["id"], entry["id"]);
    assert_eq!(again["created"], false);
    let ids: Vec<String> = env
        .store
        .list_writes(None, 50)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, [entry["id"].as_str().unwrap_or_default()]);
    let cancelled = browser
        .post_json("/web/api/tools/cancel_entry", json!({"entry_id": entry["id"]}), &[WEB])
        .await
        .json();
    assert_eq!(cancelled["entry"]["status"], "cancelled");
    Ok(())
}

#[tokio::test]
async fn tool_errors_are_explained() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    let invalid = browser
        .post_json("/web/api/tools/log_meal", json!({"energy_kcal": "lots"}), &[WEB])
        .await;
    assert_eq!(invalid.code(), 422);
    assert_eq!(
        invalid.json()["error"],
        "energy_kcal: Input should be a valid number, unable to parse string as a number; protein_g: Missing required argument; \
         carbohydrates_g: Missing required argument; fat_g: Missing required argument"
    );
    let rejected = browser
        .post_json(
            "/web/api/tools/log_meal",
            merged(lunch(), json!({"meal_type": "brunch"})),
            &[WEB],
        )
        .await;
    assert_eq!(rejected.code(), 422);
    let future = browser
        .post_json(
            "/web/api/tools/log_meal",
            merged(lunch(), json!({"consumed_at": "2026-10-22T12:00:00+02:00"})),
            &[WEB],
        )
        .await;
    assert_eq!(future.code(), 400);
    assert!(
        future.json()["error"]
            .as_str()
            .is_some_and(|error| error.contains("future"))
    );
    let unknown = browser
        .post_json("/web/api/tools/get_samples", json!({"type": "nope"}), &[WEB])
        .await;
    assert_eq!(unknown.code(), 400);
    assert!(
        unknown.json()["error"]
            .as_str()
            .is_some_and(|error| error.contains("Unknown data type"))
    );
    assert_eq!(
        browser
            .post_json("/web/api/tools/run_shell", json!({}), &[WEB])
            .await
            .code(),
        404
    );
    assert_eq!(
        browser
            .post_json("/web/api/tools/list_recent", json!([1]), &[WEB])
            .await
            .code(),
        400
    );
    let types = browser
        .post_json(
            "/web/api/tools/get_daily_summary",
            json!({"types": "step_count"}),
            &[WEB],
        )
        .await;
    assert_eq!(
        (types.code(), types.json()["error"].clone()),
        (422, json!("types: Input should be a valid list"))
    );
    let fraction = browser
        .post_json("/web/api/tools/list_recent", json!({"limit": 5.5}), &[WEB])
        .await;
    assert_eq!(
        fraction.json()["error"],
        "limit: Input should be a valid integer, got a number with a fractional part"
    );
    Ok(())
}

#[test]
fn the_web_ui_may_call_every_mcp_tool() {
    let defined: Vec<String> = relay_hub::tools::definitions()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(defined, relay_hub::tools::TOOL_NAMES);
}

#[tokio::test]
async fn sign_out_and_revocation_end_the_session() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    let response = browser.post_json("/web/api/sign-out", json!({}), &[WEB]).await;
    assert_eq!(response.json(), json!({"signed_in": false}));
    assert!(
        response
            .header("set-cookie")
            .to_lowercase()
            .contains(&COOKIE_NAME.to_lowercase())
    );
    assert!(response.header("set-cookie").to_lowercase().contains("max-age=0"));
    assert_eq!(
        browser
            .post_json("/web/api/tools/get_sync_status", json!({}), &[WEB])
            .await
            .code(),
        401
    );
    sign_in(&mut browser, &env).await;
    let sessions = env.store.list_web_sessions(false)?;
    assert_eq!(sessions.len(), 1);
    assert!(env.store.revoke_web_session(&sessions[0].id)?);
    assert!(!env.store.revoke_web_session(&sessions[0].id)?);
    assert_eq!(
        browser.get("/web/api/session").await.json(),
        json!({"signed_in": false})
    );
    assert_eq!(env.store.list_web_sessions(true)?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn sessions_expire_after_a_month_without_use() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    env.clock.advance_days(29);
    assert_eq!(browser.get("/web/api/session").await.json()["signed_in"], true);
    env.clock.advance_days(29);
    assert_eq!(browser.get("/web/api/session").await.json()["signed_in"], true);
    env.clock.advance_days(31);
    assert_eq!(
        browser.get("/web/api/session").await.json(),
        json!({"signed_in": false})
    );
    assert!(env.store.list_web_sessions(false)?.is_empty());
    Ok(())
}

fn environment(path: &std::path::Path) -> impl Fn(&str) -> Option<String> + use<> {
    let database = path.display().to_string();
    move |name: &str| match name {
        "RELAY_HUB_DATABASE" => Some(database.clone()),
        "RELAY_HUB_TIMEZONE" => Some("Europe/Brussels".into()),
        _ => None,
    }
}

#[test]
fn web_login_command_prints_a_sign_in_code() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hub.sqlite3");
    let lookup = environment(&path);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        run(Command::WebLogin { name: "Laptop".into() }, &lookup, &mut out, &mut err),
        0
    );
    let printed = String::from_utf8(out)?;
    let first = printed.lines().next().unwrap_or_default();
    let code = first.strip_prefix("Sign-in code: ").ok_or("no code")?;
    assert_eq!(code.len(), 9);
    assert!(
        printed
            .lines()
            .nth(1)
            .is_some_and(|line| line.starts_with("Valid until 2") && line.ends_with("It works once."))
    );
    let store = Store::open(&path)?;
    let session = store.redeem_web_code(code)?;
    assert_eq!(session.name, "Laptop");
    let mut out = Vec::new();
    assert_eq!(run(Command::WebSessions { all: false }, &lookup, &mut out, &mut err), 0);
    assert!(String::from_utf8(out)?.contains(&session.session_id));
    let mut out = Vec::new();
    assert_eq!(
        run(
            Command::RevokeWebSession {
                session_id: session.session_id.clone()
            },
            &lookup,
            &mut out,
            &mut err
        ),
        0
    );
    assert_eq!(
        run(
            Command::RevokeWebSession {
                session_id: session.session_id
            },
            &lookup,
            &mut out,
            &mut err
        ),
        1
    );
    assert!(String::from_utf8(err)?.contains("no signed-in browser with that id"));
    Ok(())
}

#[test]
fn device_commands_pair_list_and_revoke() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hub.sqlite3");
    let lookup = environment(&path);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        run(
            Command::PairDevice {
                name: "My iPhone".into()
            },
            &lookup,
            &mut out,
            &mut err
        ),
        0
    );
    let printed = String::from_utf8(out)?;
    let code = printed
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Pairing code: "))
        .ok_or("no code")?;
    let store = Store::open(&path)?;
    let paired = store.redeem_pairing_code(code, None)?;
    assert_eq!(paired.name, "My iPhone");
    let mut out = Vec::new();
    assert_eq!(run(Command::Devices { all: false }, &lookup, &mut out, &mut err), 0);
    assert!(String::from_utf8(out)?.contains(&format!("{}  My iPhone  (last seen 2", paired.device_id)));
    let mut out = Vec::new();
    assert_eq!(
        run(
            Command::RevokeDevice {
                device_id: paired.device_id.clone()
            },
            &lookup,
            &mut out,
            &mut err
        ),
        0
    );
    assert_eq!(String::from_utf8(out)?, "Revoked. That iPhone must pair again.\n");
    let mut out = Vec::new();
    assert_eq!(run(Command::Devices { all: true }, &lookup, &mut out, &mut err), 0);
    assert!(String::from_utf8(out)?.contains("(revoked)"));
    let copy = dir.path().join("backup.sqlite3");
    let mut out = Vec::new();
    assert_eq!(
        run(Command::Backup { path: copy.clone() }, &lookup, &mut out, &mut err),
        0
    );
    assert_eq!(Store::open(&copy)?.list_devices(true)?.len(), 1);
    assert_eq!(
        run(Command::Backup { path: copy }, &lookup, &mut Vec::new(), &mut err),
        1,
        "never overwrites"
    );
    let mut out = Vec::new();
    assert_eq!(run(Command::GenerateToken, &lookup, &mut out, &mut err), 0);
    assert_eq!(String::from_utf8(out)?.trim().len(), 64);
    let bad = |name: &str| {
        if name == "RELAY_HUB_TIMEZONE" {
            Some("Mars/Base".to_string())
        } else {
            None
        }
    };
    let mut err = Vec::new();
    assert_eq!(run(Command::Devices { all: false }, &bad, &mut Vec::new(), &mut err), 2);
    assert!(String::from_utf8(err)?.starts_with("relay-hub: Unknown time zone"));
    Ok(())
}

#[tokio::test]
async fn agents_api_builds_mcp_install_links_and_configs_without_exposing_token() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let mcp_url = format!("{PUBLIC}/mcp");
    let mut client = env.client(PUBLIC);
    assert_eq!(client.get("/web/api/agents").await.code(), 401);
    sign_in(&mut client, &env).await;
    let response = client.get("/web/api/agents").await;
    assert_eq!(response.code(), 200);
    assert!(!response.text().contains(MCP_TOKEN));
    let info = response.json();
    assert_eq!(info["sign_in"], true);
    assert_eq!(info["mcp_url"], mcp_url);
    assert_eq!(info["marketplace_url"], format!("{PUBLIC}/agents.git"));
    assert_eq!(info["token_env"], "RELAY_HUB_MCP_TOKEN");
    let install = &info["install"];
    assert_eq!(
        install["claude_code"]["command"],
        format!("claude mcp add --transport http --scope user relay-hub {mcp_url}")
    );
    assert_eq!(
        install["codex"]["config"],
        format!("[mcp_servers.relay-hub]\nurl = \"{mcp_url}\"")
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(install["antigravity"]["config"].as_str().unwrap_or_default())?,
        json!({"mcpServers": {"relay-hub": {"url": mcp_url}}})
    );
    assert_eq!(install["grok_bot"]["connectors_url"], "https://grok.com/connectors");
    assert!(
        install["cursor"]["deeplink"].as_str().is_some_and(
            |link| link.starts_with("cursor://anysphere.cursor-deeplink/mcp/install?name=relay-hub&config=")
        )
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(install["cursor"]["config"].as_str().unwrap_or_default())?,
        json!({"mcpServers": {"relay-hub": {"url": mcp_url}}})
    );
    assert!(
        install["vscode"]["deeplink"]
            .as_str()
            .is_some_and(|link| link.starts_with("vscode:mcp/install?"))
    );
    assert_eq!(
        install["gemini_cli"]["command"],
        format!("gemini mcp add --transport http --scope user relay-hub {mcp_url}")
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(install["windsurf"]["config"].as_str().unwrap_or_default())?,
        json!({"mcpServers": {"relay-hub": {"serverUrl": mcp_url}}})
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(install["claude_desktop"]["config"].as_str().unwrap_or_default())?,
        json!({"mcpServers": {"relay-hub": {"command": "npx", "args": ["-y", "mcp-remote", mcp_url]}}})
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(install["mcp_json"]["config"].as_str().unwrap_or_default())?,
        json!({"mcpServers": {"relay-hub": {"type": "http", "url": mcp_url}}})
    );
    Ok(())
}

#[tokio::test]
async fn agents_api_without_public_url_omits_oauth_install_and_hides_token() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    sign_in(&mut browser, &env).await;
    let response = browser.get("/web/api/agents").await;
    assert_eq!(response.code(), 200);
    assert!(!response.text().contains(MCP_TOKEN));
    let info = response.json();
    assert_eq!(info["sign_in"], false);
    assert_eq!(info["mcp_url"], serde_json::Value::Null);
    assert_eq!(info["install"], serde_json::Value::Null);
    assert_eq!(info["token_env"], "RELAY_HUB_MCP_TOKEN");
    Ok(())
}

#[tokio::test]
async fn server_stats_report_runtime_storage_and_counts() -> TestResult {
    let env = Env::new();
    let mut browser = env.client(BASE);
    assert_eq!(browser.get("/web/api/stats").await.code(), 401);
    sign_in(&mut browser, &env).await;
    let response = browser.get("/web/api/stats").await;
    assert_eq!(response.code(), 200);
    let stats = response.json();
    assert!(stats["uptime_seconds"].as_u64().is_some());
    assert!(stats["started_at"].as_str().is_some_and(|text| !text.is_empty()));
    assert!(stats["requests"].as_u64().unwrap_or(0) >= 2);
    assert!(stats["storage"]["database_bytes"].as_u64().unwrap_or(0) > 0);
    assert!(
        stats["storage"]["total_bytes"].as_u64().unwrap_or(0)
            >= stats["storage"]["database_bytes"].as_u64().unwrap_or(0)
    );
    assert_eq!(stats["records"]["total"], 0);
    assert_eq!(stats["connections"]["web_sessions"], 1);
    Ok(())
}
