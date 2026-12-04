//! Agent sign-in (OAuth 2.1 with PKCE and rotating refresh tokens), the plugin marketplace over Git smart HTTP and
//! the agent commands.

mod common;

use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{Client, Env, MCP_TOKEN, PUBLIC, TestResult, WEB, bearer};
use relay_hub::agents::{Repository, plugin_files};
use relay_hub::cli::{Command, run};
use relay_hub::oauth::MAX_PENDING;
use relay_hub::store::Store;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const REDIRECT: &str = "http://127.0.0.1:43123/callback";
const ACCEPT: (&str, &str) = ("accept", "application/json, text/event-stream");

fn hub() -> (Env, Client) {
    let env = Env::with_public_url(Some(PUBLIC));
    let client = env.client(PUBLIC);
    (env, client)
}

async fn sign_in_browser(hub: &mut Client, env: &Env) {
    let response = hub
        .post_json("/web/api/sign-in", json!({"code": env.web_code("Laptop")}), &[WEB])
        .await;
    assert_eq!(response.code(), 201);
}

async fn register(hub: &mut Client, redirect: &str, name: &str) -> String {
    let response = hub
        .post_json(
            "/register",
            json!({
                "redirect_uris": [redirect],
                "client_name": name,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            }),
            &[],
        )
        .await;
    assert_eq!(response.code(), 201, "{}", response.text());
    response.json()["client_id"].as_str().unwrap_or_default().to_string()
}

fn pkce() -> (String, String) {
    let verifier = URL_SAFE_NO_PAD.encode(relay_hub::secrets::random_bytes::<48>().unwrap_or([7; 48]));
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn query(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter())
        .finish()
}

/// The agent opens /authorize in the browser, which lands on the approval page.
async fn start(hub: &mut Client, client_id: &str, challenge: &str, extra: &[(&str, &str)]) -> String {
    let resource = format!("{PUBLIC}/mcp");
    let mut params: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", "state-1"),
        ("scope", "relay"),
        ("resource", &resource),
    ];
    for (key, value) in extra {
        params.retain(|(name, _)| name != key);
        params.push((key, value));
    }
    let response = hub.get(&format!("/authorize?{}", query(&params))).await;
    assert_eq!(response.code(), 302, "{}", response.text());
    assert_eq!(response.header("cache-control"), "no-store");
    let location = response.header("location");
    assert!(location.starts_with(&format!("{PUBLIC}/#/connect/")), "{location}");
    location.rsplit('/').next().unwrap_or_default().to_string()
}

fn redirect_params(redirect: &str) -> std::collections::BTreeMap<String, String> {
    let (base, query) = redirect.split_once('?').unwrap_or((redirect, ""));
    assert_eq!(base, REDIRECT);
    url::form_urlencoded::parse(query.as_bytes()).into_owned().collect()
}

async fn decide(hub: &mut Client, request_id: &str, allow: bool) -> std::collections::BTreeMap<String, String> {
    let response = hub
        .post_json(
            &format!("/web/api/connect/{request_id}"),
            json!({"allow": allow}),
            &[WEB],
        )
        .await;
    assert_eq!(response.code(), 200, "{}", response.text());
    redirect_params(response.json()["redirect"].as_str().unwrap_or_default())
}

async fn exchange(hub: &mut Client, client_id: &str, code: &str, verifier: &str) -> common::TestResponse {
    hub.post_form(
        "/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ],
    )
    .await
}

async fn connect(hub: &mut Client, env: &Env) -> (String, Value) {
    sign_in_browser(hub, env).await;
    let client_id = register(hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (verifier, challenge) = pkce();
    let request_id = start(hub, &client_id, &challenge, &[]).await;
    let returned = decide(hub, &request_id, true).await;
    let response = exchange(hub, &client_id, &returned["code"], &verifier).await;
    assert_eq!(response.code(), 200, "{}", response.text());
    (client_id, response.json())
}

async fn call_tool(hub: &mut Client, token: &str) -> common::TestResponse {
    let auth = bearer(token);
    hub.post_json(
        "/mcp",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_sync_status"}}),
        &[ACCEPT, ("authorization", auth.as_str())],
    )
    .await
}

#[tokio::test]
async fn the_hub_advertises_itself_as_the_authorization_server() -> TestResult {
    let (_env, mut hub) = hub();
    let metadata = hub.get("/.well-known/oauth-authorization-server").await;
    assert_eq!(metadata.header("cache-control"), "public, max-age=3600");
    let metadata = metadata.json();
    assert_eq!(
        metadata["issuer"].as_str().map(|issuer| issuer.trim_end_matches('/')),
        Some(PUBLIC)
    );
    assert_eq!(metadata["authorization_endpoint"], format!("{PUBLIC}/authorize"));
    assert_eq!(metadata["registration_endpoint"], format!("{PUBLIC}/register"));
    assert_eq!(metadata["token_endpoint"], format!("{PUBLIC}/token"));
    assert_eq!(metadata["revocation_endpoint"], format!("{PUBLIC}/revoke"));
    assert_eq!(metadata["code_challenge_methods_supported"], json!(["S256"]));
    let resource = hub.get("/.well-known/oauth-protected-resource/mcp").await.json();
    assert_eq!(resource["resource"], format!("{PUBLIC}/mcp"));
    assert_eq!(resource["authorization_servers"], json!([format!("{PUBLIC}/")]));
    assert_eq!(hub.get("/.well-known/oauth-protected-resource").await.json(), resource);
    let challenge = hub
        .post_json(
            "/mcp",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_sync_status"}}),
            &[ACCEPT],
        )
        .await;
    assert_eq!(challenge.code(), 401);
    assert_eq!(
        challenge.header("www-authenticate"),
        format!("Bearer resource_metadata=\"{PUBLIC}/.well-known/oauth-protected-resource/mcp\"")
    );
    let wrong = call_tool(&mut hub, "rha_wrong").await;
    assert!(wrong.header("www-authenticate").contains("error=\"invalid_token\""));
    assert!(
        wrong
            .header("www-authenticate")
            .contains("/.well-known/oauth-protected-resource/mcp")
    );
    // Browser-based MCP clients may call the OAuth endpoints.
    let cors = hub
        .get_with(
            "/.well-known/oauth-authorization-server",
            &[("origin", "http://localhost:6274")],
        )
        .await;
    assert_eq!(cors.header("access-control-allow-origin"), "*");
    let preflight = hub
        .send(
            axum::http::Method::OPTIONS,
            "/token",
            common::Payload::None,
            &[("origin", "x")],
        )
        .await;
    assert_eq!(preflight.code(), 200);
    assert!(preflight.header("access-control-allow-methods").contains("POST"));
    Ok(())
}

#[tokio::test]
async fn only_apps_on_the_users_own_computer_can_register() -> TestResult {
    let (_env, mut hub) = hub();
    for redirect in [
        "http://hub.tailnet.ts.net/callback",
        "myapp://callback",
        "https://connector.example/cb#frag",
        "https://user:pass@connector.example/cb",
    ] {
        let response = hub
            .post_json(
                "/register",
                json!({"redirect_uris": [redirect], "client_name": "Agent"}),
                &[],
            )
            .await;
        assert_eq!(response.code(), 400);
        assert_eq!(response.json()["error"], "invalid_redirect_uri");
    }
    for redirect in ["http://localhost:5555/callback", "http://[::1]:5555/cb", REDIRECT] {
        register(&mut hub, redirect, "Claude Code (relay-hub)").await;
    }
    // Remote HTTPS connectors (with no loopback option) are allowed and clearly flagged as remote at approval time.
    let remote_redirect = "https://grokbot.example/oauth/callback";
    let remote = hub
        .post_json(
            "/register",
            json!({
                "redirect_uris": [remote_redirect],
                "client_name": "Grokbot",
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            }),
            &[],
        )
        .await;
    assert_eq!(remote.code(), 201);
    assert_eq!(remote.json()["redirect_uris"], json!([remote_redirect]));
    // Desktop apps that advertise web or scheme fallbacks alongside loopback still keep only loopback redirects.
    let mixed = hub
        .post_json(
            "/register",
            json!({
                "redirect_uris": [REDIRECT, "https://www.cursor.com/agents/mcp/oauth/callback"],
                "client_name": "Cursor",
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            }),
            &[],
        )
        .await;
    assert_eq!(mixed.code(), 201);
    assert_eq!(mixed.json()["redirect_uris"], json!([REDIRECT]));
    assert_eq!(mixed.json()["scope"], "relay");
    assert!(mixed.json().get("client_secret").is_none());
    let (_, challenge) = pkce();
    let client_id = mixed.json()["client_id"].as_str().unwrap_or_default().to_string();
    let refused = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", "https://www.cursor.com/agents/mcp/oauth/callback"),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ])
        ))
        .await;
    assert_eq!(refused.code(), 400);
    // Registration problems are explained.
    let missing = hub.post_json("/register", json!({"client_name": "Agent"}), &[]).await;
    assert_eq!(
        missing.json(),
        json!({"error": "invalid_client_metadata", "error_description": "redirect_uris: Field required"})
    );
    let scope = hub
        .post_json("/register", json!({"redirect_uris": [REDIRECT], "scope": "admin"}), &[])
        .await;
    assert_eq!(
        scope.json()["error_description"],
        "Requested scopes are not valid: admin"
    );
    assert_eq!(
        hub.post_raw("/register", b"xx", "application/json", &[]).await.code(),
        400
    );
    // Without an auth method, the client gets a secret and must send it.
    let confidential = hub
        .post_json("/register", json!({"redirect_uris": [REDIRECT]}), &[])
        .await
        .json();
    assert_eq!(confidential["token_endpoint_auth_method"], "client_secret_post");
    assert_eq!(confidential["client_secret"].as_str().map(str::len), Some(64));
    Ok(())
}

#[tokio::test]
async fn an_approved_agent_reads_data_until_it_is_disconnected() -> TestResult {
    let (env, mut hub) = hub();
    let (client_id, tokens) = connect(&mut hub, &env).await;
    assert!(
        tokens["access_token"]
            .as_str()
            .is_some_and(|token| token.starts_with("rha_"))
    );
    assert!(
        tokens["refresh_token"]
            .as_str()
            .is_some_and(|token| token.starts_with("rhr_"))
    );
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["expires_in"], 366 * 86_400);
    assert_eq!(tokens["scope"], "relay");
    let access = tokens["access_token"].as_str().unwrap_or_default().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap_or_default().to_string();
    let status = call_tool(&mut hub, &access).await;
    assert_eq!(status.code(), 200);
    assert_eq!(
        status.json()["result"]["structuredContent"]["time_zone"],
        "Europe/Brussels"
    );
    // Only hashes are stored.
    let stored: i64 = env.store.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM agent_grants WHERE access_hash = ?",
            [&access],
            |r| r.get(0),
        )
    })?;
    assert_eq!(stored, 0);
    let agents = hub.get("/web/api/agents").await.json();
    let agent = &agents["agents"][0];
    assert_eq!(agent["name"], "Claude Code (relay-hub)");
    let keys: Vec<String> = agent
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    assert_eq!(keys, ["id", "name", "kind", "created_at", "last_used_at", "expires_at"]);
    assert_eq!(agent["kind"], "oauth");
    let revoke_path = format!("/web/api/agents/{}/revoke", agent["id"].as_str().unwrap_or_default());
    assert_eq!(hub.post_json(&revoke_path, json!({}), &[]).await.code(), 403);
    assert_eq!(
        hub.post_json(&revoke_path, json!({}), &[WEB]).await.json(),
        json!({"revoked": true})
    );
    assert_eq!(call_tool(&mut hub, &access).await.code(), 401);
    let refreshed = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client_id),
            ],
        )
        .await;
    assert_eq!(refreshed.code(), 401);
    assert_eq!(refreshed.json()["error"], "invalid_grant");
    assert_eq!(refreshed.header("cache-control"), "no-store");
    assert_eq!(refreshed.header("pragma"), "no-cache");
    assert_eq!(hub.get("/web/api/agents").await.json()["agents"], json!([]));
    Ok(())
}

#[tokio::test]
async fn refresh_rotates_both_tokens() -> TestResult {
    let (env, mut hub) = hub();
    let (client_id, tokens) = connect(&mut hub, &env).await;
    let access = tokens["access_token"].as_str().unwrap_or_default().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap_or_default().to_string();
    // Still valid after a full year without needing to refresh.
    env.clock.advance_days(365);
    assert_eq!(call_tool(&mut hub, &access).await.code(), 200);
    // Past the 366-day access-token lifetime, refresh rotates both tokens.
    env.clock.advance_days(2);
    assert_eq!(call_tool(&mut hub, &access).await.code(), 401);
    let renewed = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client_id),
            ],
        )
        .await;
    assert_eq!(renewed.code(), 200);
    let new = renewed.json();
    let new_access = new["access_token"].as_str().unwrap_or_default().to_string();
    let new_refresh = new["refresh_token"].as_str().unwrap_or_default().to_string();
    assert_ne!(new_access, access);
    assert_ne!(new_refresh, refresh);
    assert_eq!(call_tool(&mut hub, &new_access).await.code(), 200);
    // The old refresh token is spent, and another client cannot use the new one.
    let spent = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client_id),
            ],
        )
        .await;
    assert_eq!(spent.code(), 401);
    let other = register(&mut hub, REDIRECT, "Other").await;
    let stolen = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &new_refresh),
                ("client_id", &other),
            ],
        )
        .await;
    assert_eq!(stolen.code(), 401);
    let scope = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &new_refresh),
                ("client_id", &client_id),
                ("scope", "admin"),
            ],
        )
        .await;
    assert_eq!(
        (scope.code(), scope.json()["error"].clone()),
        (400, json!("invalid_scope"))
    );
    // Unused for over 400 days (> 1 year), the agent has to sign in again.
    env.clock.advance_days(401);
    let later = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &new_refresh),
                ("client_id", &client_id),
            ],
        )
        .await;
    assert_eq!(later.code(), 401);
    Ok(())
}

#[tokio::test]
async fn grok_bot_oauth_connector_can_register_and_stay_connected_over_a_year() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let grok_redirect = "https://grok.com/connectors-oauth-exchange-code/";
    let client_id = register(&mut hub, grok_redirect, "xAI Grok Bot").await;
    let (verifier, challenge) = pkce();
    let resource = format!("{PUBLIC}/mcp");
    let response = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", grok_redirect),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("state", "grok-state"),
                ("scope", "relay"),
                ("resource", &resource),
            ])
        ))
        .await;
    assert_eq!(response.code(), 302);
    let request_id = response
        .header("location")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let details = hub.get(&format!("/web/api/connect/{request_id}")).await.json();
    assert_eq!(details["returns_to"], "grok.com");
    let decided = hub
        .post_json(
            &format!("/web/api/connect/{request_id}"),
            json!({"allow": true}),
            &[WEB],
        )
        .await
        .json();
    let redirect = decided["redirect"].as_str().unwrap_or_default();
    let (base, qs) = redirect.split_once('?').unwrap_or((redirect, ""));
    assert_eq!(base, grok_redirect);
    let params: std::collections::BTreeMap<String, String> =
        url::form_urlencoded::parse(qs.as_bytes()).into_owned().collect();
    let exchanged = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", params["code"].as_str()),
                ("redirect_uri", grok_redirect),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
            ],
        )
        .await;
    assert_eq!(exchanged.code(), 200, "{}", exchanged.text());
    let access = exchanged.json()["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(call_tool(&mut hub, &access).await.code(), 200);
    // Remains validated and authenticated after a full year.
    env.clock.advance_days(365);
    assert_eq!(call_tool(&mut hub, &access).await.code(), 200);
    Ok(())
}

#[tokio::test]
async fn ui_created_tokens_work_over_a_year_and_slide_on_use() -> TestResult {
    // Works even when OAuth / RELAY_HUB_PUBLIC_URL is unset.
    let env = Env::new();
    let mut hub = env.client(PUBLIC);
    sign_in_browser(&mut hub, &env).await;
    assert_eq!(
        hub.post_json("/web/api/agents/tokens", json!({"name": "AntiGravity"}), &[])
            .await
            .code(),
        403
    );
    let created = hub
        .post_json("/web/api/agents/tokens", json!({"name": "AntiGravity"}), &[WEB])
        .await;
    assert_eq!(created.code(), 201, "{}", created.text());
    let body = created.json();
    let token = body["token"].as_str().unwrap_or_default().to_string();
    let id = body["id"].as_str().unwrap_or_default().to_string();
    assert!(token.starts_with("rha_"));
    assert!(body["expires_in_days"].as_i64().unwrap_or(0) >= 365);
    assert_eq!(call_tool(&mut hub, &token).await.code(), 200);

    // Active connections slide forward and stay authenticated well past one year.
    env.clock.advance_days(300);
    assert_eq!(call_tool(&mut hub, &token).await.code(), 200);
    env.clock.advance_days(300);
    assert_eq!(call_tool(&mut hub, &token).await.code(), 200);

    // Re-sign the browser in after 600 days idle so we can inspect and revoke the still-active agent.
    sign_in_browser(&mut hub, &env).await;
    let agents = hub.get("/web/api/agents").await.json();
    assert_eq!(agents["agents"][0]["name"], "AntiGravity");
    assert_eq!(agents["agents"][0]["kind"], "token");

    // Revoking immediately cuts off access.
    assert_eq!(
        hub.post_json(&format!("/web/api/agents/{id}/revoke"), json!({}), &[WEB])
            .await
            .json(),
        json!({"revoked": true})
    );
    assert_eq!(call_tool(&mut hub, &token).await.code(), 401);
    Ok(())
}

#[tokio::test]
async fn approval_needs_the_signed_in_browser() -> TestResult {
    let (env, mut hub) = hub();
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (_, challenge) = pkce();
    let request_id = start(&mut hub, &client_id, &challenge, &[]).await;
    let path = format!("/web/api/connect/{request_id}");
    assert_eq!(hub.get(&path).await.code(), 401);
    assert_eq!(hub.post_json(&path, json!({"allow": true}), &[WEB]).await.code(), 401);
    sign_in_browser(&mut hub, &env).await;
    let details = hub.get(&path).await.json();
    assert_eq!(details["name"], "Claude Code (relay-hub)");
    assert_eq!(details["returns_to"], "127.0.0.1:43123");
    assert!(
        details["expires_in"]
            .as_i64()
            .is_some_and(|seconds| (590..=600).contains(&seconds))
    );
    // Cross-site pages cannot approve: they cannot send the web UI's header.
    assert_eq!(hub.post_json(&path, json!({"allow": true}), &[]).await.code(), 403);
    assert_eq!(hub.post_json(&path, json!({"allow": "yes"}), &[WEB]).await.code(), 400);
    decide(&mut hub, &request_id, true).await;
    assert_eq!(hub.get(&path).await.code(), 404);
    assert_eq!(hub.post_json(&path, json!({"allow": true}), &[WEB]).await.code(), 404);
    Ok(())
}

#[tokio::test]
async fn unanswered_sign_ins_are_capped_and_expire() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (_, challenge) = pkce();
    let first = start(&mut hub, &client_id, &challenge, &[]).await;
    for _ in 0..MAX_PENDING {
        start(&mut hub, &client_id, &challenge, &[]).await;
    }
    assert_eq!(hub.get(&format!("/web/api/connect/{first}")).await.code(), 404);
    let late = start(&mut hub, &client_id, &challenge, &[]).await;
    env.clock.advance_minutes(11);
    assert_eq!(hub.get(&format!("/web/api/connect/{late}")).await.code(), 404);
    Ok(())
}

#[tokio::test]
async fn denied_agents_get_no_code() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let (_, challenge) = pkce();
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let request_id = start(&mut hub, &client_id, &challenge, &[]).await;
    let returned = decide(&mut hub, &request_id, false).await;
    assert_eq!(returned.get("error").map(String::as_str), Some("access_denied"));
    assert_eq!(returned.get("state").map(String::as_str), Some("state-1"));
    assert_eq!(
        returned.get("error_description").map(String::as_str),
        Some("Denied on the Relay Hub.")
    );
    assert!(!returned.contains_key("code"));
    assert!(env.store.list_agent_grants(false)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn codes_are_single_use_and_bound_to_the_verifier() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (verifier, challenge) = pkce();
    let request_id = start(&mut hub, &client_id, &challenge, &[]).await;
    let code = decide(&mut hub, &request_id, true).await["code"].clone();
    let wrong = exchange(&mut hub, &client_id, &code, &format!("wrong-{verifier}")).await;
    assert_eq!(
        (wrong.code(), wrong.json()["error_description"].clone()),
        (401, json!("incorrect code_verifier"))
    );
    let other = register(&mut hub, REDIRECT, "Other").await;
    assert_eq!(exchange(&mut hub, &other, &code, &verifier).await.code(), 401);
    let redirect = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", "http://127.0.0.1:1/x"),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
            ],
        )
        .await;
    assert_eq!(redirect.code(), 400);
    assert_eq!(exchange(&mut hub, &client_id, &code, &verifier).await.code(), 200);
    assert_eq!(exchange(&mut hub, &client_id, &code, &verifier).await.code(), 401);
    let no_client = hub
        .post_form("/token", &[("grant_type", "authorization_code"), ("code", &code)])
        .await;
    assert_eq!(
        no_client.json(),
        json!({"error": "invalid_client", "error_description": "Missing client_id"})
    );
    let unknown = hub
        .post_form("/token", &[("grant_type", "password"), ("client_id", &client_id)])
        .await;
    assert_eq!(
        (unknown.code(), unknown.json()["error"].clone()),
        (400, json!("invalid_request"))
    );
    Ok(())
}

#[tokio::test]
async fn codes_expire_after_five_minutes() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (verifier, challenge) = pkce();
    let request_id = start(&mut hub, &client_id, &challenge, &[]).await;
    let code = decide(&mut hub, &request_id, true).await["code"].clone();
    env.clock.advance_minutes(6);
    assert_eq!(exchange(&mut hub, &client_id, &code, &verifier).await.code(), 401);
    Ok(())
}

#[tokio::test]
async fn tokens_are_only_issued_for_this_hub() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    let (_, challenge) = pkce();
    let response = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("state", "s"),
                ("resource", "https://elsewhere.example/mcp"),
            ])
        ))
        .await;
    assert_eq!(response.code(), 302);
    let params = redirect_params(&response.header("location"));
    assert_eq!(params.get("error").map(String::as_str), Some("invalid_request"));
    assert_eq!(params.get("state").map(String::as_str), Some("s"));
    // Other request problems follow the SDK: plain PKCE and bad scopes go back to the agent, unknown clients do not.
    let plain = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT),
                ("code_challenge", &challenge),
                ("code_challenge_method", "plain")
            ])
        ))
        .await;
    assert_eq!(plain.code(), 302);
    assert!(plain.header("location").contains("error=invalid_request"));
    let scope = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT),
                ("code_challenge", &challenge),
                ("scope", "admin")
            ])
        ))
        .await;
    assert!(scope.header("location").contains("error=invalid_scope"));
    let token_type = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "token"),
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT),
                ("code_challenge", &challenge)
            ])
        ))
        .await;
    assert!(
        token_type
            .header("location")
            .contains("error=unsupported_response_type")
    );
    let unknown = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", "nope"),
                ("code_challenge", &challenge),
                ("state", "s1")
            ])
        ))
        .await;
    assert_eq!(unknown.code(), 400);
    assert_eq!(
        unknown.json(),
        json!({"error": "invalid_request", "error_description": "Client ID 'nope' not found", "state": "s1"})
    );
    // A client with one redirect URI may leave it out.
    let implicit = hub
        .get(&format!(
            "/authorize?{}",
            query(&[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("code_challenge", &challenge)
            ])
        ))
        .await;
    assert_eq!(implicit.code(), 302);
    assert!(implicit.header("location").starts_with(&format!("{PUBLIC}/#/connect/")));
    Ok(())
}

#[tokio::test]
async fn the_static_token_keeps_working_and_cannot_be_revoked() -> TestResult {
    let (_env, mut hub) = hub();
    assert_eq!(call_tool(&mut hub, MCP_TOKEN).await.code(), 200);
    let client_id = register(&mut hub, REDIRECT, "Claude Code (relay-hub)").await;
    // The SDK's revocation form wants client_secret even for public clients; agents send it empty.
    let response = hub
        .post_form(
            "/revoke",
            &[("token", MCP_TOKEN), ("client_id", &client_id), ("client_secret", "")],
        )
        .await;
    assert_eq!(response.code(), 200);
    assert_eq!(response.header("cache-control"), "no-store");
    assert_eq!(call_tool(&mut hub, MCP_TOKEN).await.code(), 200);
    let missing_secret = hub
        .post_form("/revoke", &[("token", "x"), ("client_id", &client_id)])
        .await;
    assert_eq!(
        missing_secret.json(),
        json!({"error": "invalid_request", "error_description": "client_secret: Field required"})
    );
    let unknown = hub
        .post_form(
            "/revoke",
            &[("token", "x"), ("client_id", "nope"), ("client_secret", "")],
        )
        .await;
    assert_eq!(
        (unknown.code(), unknown.json()["error"].clone()),
        (401, json!("unauthorized_client"))
    );
    Ok(())
}

#[tokio::test]
async fn agents_can_revoke_their_own_tokens() -> TestResult {
    let (env, mut hub) = hub();
    let (client_id, tokens) = connect(&mut hub, &env).await;
    let refresh = tokens["refresh_token"].as_str().unwrap_or_default().to_string();
    let access = tokens["access_token"].as_str().unwrap_or_default().to_string();
    // Another client cannot revoke them.
    let other = register(&mut hub, REDIRECT, "Other").await;
    assert_eq!(
        hub.post_form(
            "/revoke",
            &[("token", &refresh), ("client_id", &other), ("client_secret", "")]
        )
        .await
        .code(),
        200
    );
    assert_eq!(call_tool(&mut hub, &access).await.code(), 200);
    assert_eq!(
        hub.post_form(
            "/revoke",
            &[("token", &refresh), ("client_id", &client_id), ("client_secret", "")]
        )
        .await
        .code(),
        200
    );
    assert_eq!(call_tool(&mut hub, &access).await.code(), 401);
    Ok(())
}

#[tokio::test]
async fn confidential_clients_authenticate_with_their_secret() -> TestResult {
    let (env, mut hub) = hub();
    sign_in_browser(&mut hub, &env).await;
    let registered = hub
        .post_json(
            "/register",
            json!({"redirect_uris": [REDIRECT], "client_name": "Secret app"}),
            &[],
        )
        .await
        .json();
    let client_id = registered["client_id"].as_str().unwrap_or_default().to_string();
    let secret = registered["client_secret"].as_str().unwrap_or_default().to_string();
    let (verifier, challenge) = pkce();
    let request_id = start(&mut hub, &client_id, &challenge, &[]).await;
    let code = decide(&mut hub, &request_id, true).await["code"].clone();
    let without = exchange(&mut hub, &client_id, &code, &verifier).await;
    assert_eq!(
        (without.code(), without.json()["error_description"].clone()),
        (401, json!("Client secret is required"))
    );
    let with = hub
        .post_form(
            "/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
                ("client_secret", &secret),
            ],
        )
        .await;
    assert_eq!(with.code(), 200);
    Ok(())
}

#[tokio::test]
async fn the_hub_serves_the_plugin_as_a_git_repository() -> TestResult {
    let (_env, mut hub) = hub();
    let refs = hub.get("/agents.git/info/refs?service=git-upload-pack").await;
    assert_eq!(refs.code(), 200);
    assert_eq!(
        refs.header("content-type"),
        "application/x-git-upload-pack-advertisement"
    );
    assert_eq!(refs.header("cache-control"), "no-cache, max-age=0, must-revalidate");
    assert!(refs.body.starts_with(b"001e# service=git-upload-pack\n0000"));
    assert!(refs.text().contains("refs/heads/main"));
    // Read-only: no pushes.
    assert_eq!(
        hub.get("/agents.git/info/refs?service=git-receive-pack").await.code(),
        403
    );
    assert!(matches!(
        hub.post_raw("/agents.git/git-receive-pack", b"", "", &[]).await.code(),
        404 | 405
    ));
    let wrong_type = hub
        .post_raw("/agents.git/git-upload-pack", b"0000", "text/plain", &[])
        .await;
    assert_eq!(wrong_type.code(), 415);
    let mut bomb = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    bomb.write_all(&vec![b'0'; 2 << 20])?;
    let bomb = bomb.finish()?;
    let oversized = hub
        .post_raw(
            "/agents.git/git-upload-pack",
            &bomb,
            "application/x-git-upload-pack-request",
            &[("content-encoding", "gzip")],
        )
        .await;
    assert_eq!(oversized.code(), 400);
    let too_big = hub
        .post_raw(
            "/agents.git/git-upload-pack",
            &vec![b'x'; (1 << 20) + 1],
            "application/x-git-upload-pack-request",
            &[],
        )
        .await;
    assert_eq!(too_big.code(), 413);
    let landing = hub.get("/agents.git").await;
    assert_eq!(
        (landing.code(), landing.header("location")),
        (303, "/#/hub/agents".into())
    );
    Ok(())
}

fn pkt(line: &[u8]) -> Vec<u8> {
    let mut out = format!("{:04x}", line.len() + 4).into_bytes();
    out.extend_from_slice(line);
    out
}

#[tokio::test]
async fn the_plugin_repository_can_be_cloned() -> TestResult {
    let (_env, mut hub) = hub();
    let refs = hub.get("/agents.git/info/refs?service=git-upload-pack").await.text();
    let line = refs
        .split('\n')
        .find(|line| line.ends_with(" refs/heads/main"))
        .ok_or("no main")?;
    let head = &line[line.len() - 56..line.len() - 16];
    assert_eq!(head, Repository::build(&plugin_files(PUBLIC)).head());
    let mut body = pkt(format!("want {head} ofs-delta side-band-64k thin-pack\n").as_bytes());
    body.extend(pkt(b"deepen 1\n"));
    body.extend_from_slice(b"0000");
    body.extend(pkt(b"done\n"));
    let mut gzipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzipped.write_all(&body)?;
    let gzipped = gzipped.finish()?;
    for (content, encoding) in [(body.clone(), None), (gzipped, Some(("content-encoding", "gzip")))] {
        let headers: Vec<(&str, &str)> = encoding.into_iter().collect();
        let response = hub
            .post_raw(
                "/agents.git/git-upload-pack",
                &content,
                "application/x-git-upload-pack-request",
                &headers,
            )
            .await;
        assert_eq!(response.code(), 200);
        assert_eq!(response.header("content-type"), "application/x-git-upload-pack-result");
        assert!(response.body.windows(4).any(|window| window == b"PACK"));
        assert!(response.text().starts_with(&format!("0034shallow {head}0000")));
    }
    Ok(())
}

#[tokio::test]
async fn without_a_public_address_agents_use_the_static_token() -> TestResult {
    let env = Env::new();
    let mut hub = env.client(PUBLIC);
    assert_eq!(hub.get("/.well-known/oauth-authorization-server").await.code(), 404);
    assert_eq!(
        hub.get("/agents.git/info/refs?service=git-upload-pack").await.code(),
        404
    );
    assert_eq!(hub.get("/register").await.code(), 404);
    assert_eq!(call_tool(&mut hub, MCP_TOKEN).await.code(), 200);
    sign_in_browser(&mut hub, &env).await;
    let info = hub.get("/web/api/agents").await.json();
    assert_eq!(info["sign_in"], false);
    assert_eq!(info["marketplace_url"], Value::Null);
    assert_eq!(info["agents"], json!([]));
    assert_eq!(hub.get("/web/api/connect/anything").await.code(), 404);
    Ok(())
}

#[test]
fn agent_commands_list_and_disconnect() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hub.sqlite3");
    let database = path.display().to_string();
    let lookup = move |name: &str| match name {
        "RELAY_HUB_DATABASE" => Some(database.clone()),
        "RELAY_HUB_TIMEZONE" => Some("Europe/Brussels".into()),
        _ => None,
    };
    let store = Store::open(&path)?;
    let grant = store.create_agent_grant("client", "Codex", &["relay".into()], None)?;
    let id = grant.grant.id.clone();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(run(Command::Agents { all: false }, &lookup, &mut out, &mut err), 0);
    assert!(String::from_utf8(out)?.contains(&format!("{id}  Codex")));
    let mut out = Vec::new();
    assert_eq!(
        run(
            Command::RevokeAgent { agent_id: id.clone() },
            &lookup,
            &mut out,
            &mut err
        ),
        0
    );
    assert_eq!(
        String::from_utf8(out)?,
        "Disconnected. That agent has to sign in again.\n"
    );
    assert_eq!(
        run(
            Command::RevokeAgent { agent_id: id.clone() },
            &lookup,
            &mut Vec::new(),
            &mut err
        ),
        1
    );
    let mut out = Vec::new();
    assert_eq!(run(Command::Agents { all: false }, &lookup, &mut out, &mut err), 0);
    assert!(!String::from_utf8(out)?.contains(&id));
    let mut out = Vec::new();
    assert_eq!(run(Command::Agents { all: true }, &lookup, &mut out, &mut err), 0);
    assert!(String::from_utf8(out)?.contains(&format!("{id}  Codex  (disconnected)")));
    Ok(())
}
