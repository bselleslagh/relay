//! Desktop mode: the desktop app's window opens signed in through a per-process secret, and its admin endpoints work
//! only there, never through Tailscale Serve or for a browser signed in with a code.

mod common;

use std::sync::{Arc, Mutex};

use common::{Client, Env, PUBLIC, TestResult, WEB};
use relay_hub::app::Hub;
use relay_hub::desktop::{DesktopBackend, DesktopMode};
use relay_hub::web::{COOKIE_NAME, DESKTOP_COOKIE_NAME};
use serde_json::{Value, json};

const SECRET: &str = "desktop-secret-0123456789abcdef0123456789abcdef";
const PORT: u16 = 8787;

#[derive(Default)]
struct Backend {
    calls: Mutex<Vec<String>>,
}

impl Backend {
    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl DesktopBackend for Backend {
    fn info(&self) -> Value {
        json!({"data_dir": "/data"})
    }
    fn tailscale(&self) -> Value {
        json!({
            "installed": true,
            "running": true,
            "serve": {
                "active": true,
                "url": "https://macbook.tail97bc9d.ts.net:8443"
            }
        })
    }
    fn enable_serve(&self, https_port: Option<u16>, replace: bool) -> Value {
        self.record(format!("serve {https_port:?} {replace}"));
        json!({"ok": true})
    }
    fn open_data_folder(&self) -> Result<(), String> {
        self.record("open folder".into());
        Ok(())
    }
    fn backup_database(&self) -> Result<String, String> {
        Ok("/data/backup.sqlite3".into())
    }
    fn set_timezone(&self, time_zone: &str) -> Result<(), String> {
        self.record(format!("timezone {time_zone}"));
        Ok(())
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.record(format!("open {url}"));
        Ok(())
    }
    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.record(format!("copy {text}"));
        Ok(())
    }
    fn restart(&self) -> Result<(), String> {
        self.record("restart".into());
        Ok(())
    }
    fn stop_server(&self) -> Result<(), String> {
        self.record("stop".into());
        Ok(())
    }
    fn start_server(&self) -> Result<(), String> {
        self.record("start".into());
        Ok(())
    }
    fn set_run_in_background(&self, enabled: bool) -> Result<(), String> {
        self.record(format!("background {enabled}"));
        Ok(())
    }
    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        self.record(format!("autostart {enabled}"));
        Ok(())
    }
    fn update_status(&self) -> Value {
        json!({"available": true, "version": "0.2.0", "current_version": "0.1.0", "installing": false})
    }
    fn check_update(&self) -> Result<Value, String> {
        self.record("check_update".into());
        Ok(json!({"available": true, "version": "0.2.0", "current_version": "0.1.0"}))
    }
    fn install_update(&self) -> Result<(), String> {
        self.record("install_update".into());
        Ok(())
    }
    fn quit_app(&self) -> Result<(), String> {
        self.record("quit".into());
        Ok(())
    }
    fn minimize_window(&self) -> Result<(), String> {
        self.record("minimize".into());
        Ok(())
    }
    fn close_window(&self) -> Result<(), String> {
        self.record("close".into());
        Ok(())
    }
    fn start_dragging(&self) -> Result<(), String> {
        self.record("drag".into());
        Ok(())
    }
    fn open_page(&self, page: &str) -> Result<(), String> {
        self.record(format!("open_page {page}"));
        Ok(())
    }
    fn mcp_clients(&self) -> Result<Value, String> {
        self.record("mcp_clients".into());
        Ok(json!({
            "clients": [
                {"id": "claude_code", "name": "Claude Code", "detected": true, "installed": false, "up_to_date": false},
                {"id": "antigravity", "name": "AntiGravity", "detected": true, "installed": false, "up_to_date": false},
            ]
        }))
    }
    fn install_mcp_client(&self, client_id: &str, token: Option<&str>) -> Result<Value, String> {
        self.record(format!(
            "install:{client_id}:{}",
            token.map(|t| t.starts_with("rha_")).unwrap_or(false)
        ));
        if client_id == "grok_cli" {
            return Err("simulated write failure".into());
        }
        Ok(json!({"id": client_id, "installed": true, "up_to_date": true}))
    }
    fn uninstall_mcp_client(&self, client_id: &str) -> Result<Value, String> {
        self.record(format!("uninstall:{client_id}"));
        Ok(json!({"id": client_id, "installed": false, "up_to_date": false}))
    }
}

fn desktop_hub(env: &Env, backend: Arc<Backend>) -> axum::Router {
    let mut settings = env.settings.clone();
    settings.port = PORT;
    let mode = DesktopMode::new(SECRET, backend).with_stdio_command(vec!["/Apps/Relay Hub".into(), "mcp-stdio".into()]);
    Hub::new(settings, env.store.clone()).desktop(mode).router()
}

async fn window(env: &Env, backend: Arc<Backend>) -> Client {
    let mut window = Client::new(desktop_hub(env, backend), &format!("http://127.0.0.1:{PORT}"));
    let opened = window
        .get(&format!("/desktop/bootstrap?token={SECRET}&page=%23%2Fhub%2Fsetup"))
        .await;
    assert_eq!(opened.code(), 303);
    assert_eq!(opened.header("location"), "/#/hub/setup");
    let cookie = opened.header("set-cookie");
    assert_eq!(
        cookie,
        format!("{DESKTOP_COOKIE_NAME}={SECRET}; HttpOnly; Path=/; SameSite=Strict")
    );
    assert!(
        !cookie.to_lowercase().contains("secure"),
        "WebKit drops Secure cookies on http://127.0.0.1"
    );
    window
}

#[tokio::test]
async fn the_window_opens_signed_in() -> TestResult {
    let env = Env::new();
    let mut window = window(&env, Arc::default()).await;
    let session = window.get("/web/api/session").await.json();
    assert_eq!(session["signed_in"], true);
    assert_eq!(session["desktop"], true);
    assert_eq!(session["name"], "This computer");
    let status = window
        .post_json("/web/api/tools/get_sync_status", json!({}), &[WEB])
        .await;
    assert_eq!(status.code(), 200);
    // No web session was created for the window.
    assert!(env.store.list_web_sessions(true)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn bootstrap_needs_the_secret_and_the_loopback_address() -> TestResult {
    let env = Env::new();
    let router = desktop_hub(&env, Arc::default());
    let mut local = Client::new(router.clone(), &format!("http://127.0.0.1:{PORT}"));
    assert_eq!(local.get("/desktop/bootstrap?token=wrong").await.code(), 403);
    assert_eq!(local.get("/desktop/bootstrap").await.code(), 403);
    let mut localhost = Client::new(router.clone(), &format!("http://localhost:{PORT}"));
    assert_eq!(
        localhost
            .get(&format!("/desktop/bootstrap?token={SECRET}"))
            .await
            .code(),
        303
    );
    // Tailscale Serve proxies with the tailnet name and its own headers.
    let mut tailnet = Client::new(router.clone(), PUBLIC);
    assert_eq!(
        tailnet.get(&format!("/desktop/bootstrap?token={SECRET}")).await.code(),
        403
    );
    let mut proxied = Client::new(router.clone(), &format!("http://127.0.0.1:{PORT}"));
    let forwarded = proxied
        .get_with(
            &format!("/desktop/bootstrap?token={SECRET}"),
            &[("tailscale-user-login", "someone@github")],
        )
        .await;
    assert_eq!(forwarded.code(), 403);
    // Landing pages are dashboard routes only.
    let elsewhere = local
        .get(&format!(
            "/desktop/bootstrap?token={SECRET}&page=https%3A%2F%2Fevil.example"
        ))
        .await;
    assert_eq!(elsewhere.header("location"), "/");
    Ok(())
}

#[tokio::test]
async fn the_window_cookie_only_works_on_the_loopback_address() -> TestResult {
    let env = Env::new();
    let router = desktop_hub(&env, Arc::default());
    for (base, headers) in [
        (PUBLIC.to_string(), vec![]),
        (
            format!("http://127.0.0.1:{PORT}"),
            vec![("x-forwarded-for", "100.64.0.2")],
        ),
        (format!("http://127.0.0.1:{}", PORT + 1), vec![]),
    ] {
        let mut client = Client::new(router.clone(), &base);
        client.cookies.insert(DESKTOP_COOKIE_NAME.into(), SECRET.into());
        assert_eq!(
            client.get_with("/web/api/session", &headers).await.json(),
            json!({"signed_in": false}),
            "{base}"
        );
        assert_eq!(
            client.get_with("/web/api/desktop", &headers).await.code(),
            401,
            "{base}"
        );
    }
    // A stale cookie from an earlier run of the app is just a signed-out window.
    let mut stale = Client::new(router, &format!("http://127.0.0.1:{PORT}"));
    stale.cookies.insert(DESKTOP_COOKIE_NAME.into(), "old-secret".into());
    assert_eq!(stale.get("/web/api/session").await.json(), json!({"signed_in": false}));
    Ok(())
}

#[tokio::test]
async fn browsers_keep_their_strict_cookie_and_cannot_use_desktop_endpoints() -> TestResult {
    let env = Env::new();
    let router = desktop_hub(&env, Arc::default());
    let mut browser = Client::new(router, PUBLIC);
    let signed = browser
        .post_json("/web/api/sign-in", json!({"code": env.web_code("Laptop")}), &[WEB])
        .await;
    assert!(signed.header("set-cookie").starts_with(&format!("{COOKIE_NAME}=rhw_")));
    assert!(signed.header("set-cookie").contains("Secure"));
    let session = browser.get("/web/api/session").await.json();
    assert_eq!(session["signed_in"], true);
    assert!(session.get("desktop").is_none());
    let refused = browser.get("/web/api/desktop").await;
    assert_eq!(refused.code(), 403);
    assert_eq!(browser.get("/web/api/desktop/updates").await.code(), 403);
    assert_eq!(browser.get("/web/api/stats").await.json()["update"], Value::Null);
    assert_eq!(
        browser
            .post_json("/web/api/desktop/pairing-code", json!({}), &[WEB])
            .await
            .code(),
        403
    );
    Ok(())
}

#[tokio::test]
async fn the_window_pairs_iphones_and_manages_devices() -> TestResult {
    let env = Env::new();
    let mut window = window(&env, Arc::default()).await;
    assert_eq!(
        window
            .post_json("/web/api/desktop/pairing-code", json!({}), &[])
            .await
            .code(),
        403,
        "changes need the header"
    );
    let created = window
        .post_json("/web/api/desktop/pairing-code", json!({"name": "Ben's iPhone"}), &[WEB])
        .await
        .json();
    let code = created["code"].as_str().unwrap_or_default().to_string();
    assert_eq!(code.len(), 9);
    assert_eq!(code.as_bytes()[4], b'-');
    assert_eq!(created["expires_in"], 600);
    assert_eq!(created["hub_url"], "https://macbook.tail97bc9d.ts.net:8443");
    let pairing_uri = created["pairing_uri"].as_str().unwrap_or_default();
    assert_eq!(
        pairing_uri,
        format!("relay://pair?url=https%3A%2F%2Fmacbook.tail97bc9d.ts.net%3A8443&code={code}")
    );
    assert!(created["qr"]["size"].as_u64().unwrap_or_default() >= 29);
    assert!(created["qr"]["path"].as_str().unwrap_or_default().starts_with('M'));
    let paired = env.store.redeem_pairing_code(&code, None)?;
    assert_eq!(paired.name, "Ben's iPhone");
    let devices = window.get("/web/api/desktop/devices").await.json();
    assert_eq!(devices["devices"][0]["id"], json!(paired.device_id));
    let overview = window.get("/web/api/desktop").await.json();
    assert_eq!(overview["devices"].as_array().map(Vec::len), Some(1));
    assert_eq!(overview["hub"]["local_url"], format!("http://127.0.0.1:{PORT}"));
    assert_eq!(overview["app"]["data_dir"], "/data");
    let revoked = window
        .post_json(
            &format!("/web/api/desktop/devices/{}/revoke", paired.device_id),
            json!({}),
            &[WEB],
        )
        .await
        .json();
    assert_eq!(revoked, json!({"revoked": true}));
    assert!(env.store.list_devices(false)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_window_runs_desktop_actions() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let backend = Arc::new(Backend::default());
    let mut window = window(&env, backend.clone()).await;
    assert_eq!(window.get("/web/api/desktop/tailscale").await.json()["installed"], true);
    window
        .post_json(
            "/web/api/desktop/tailscale/serve",
            json!({"https_port": 8444, "replace": true}),
            &[WEB],
        )
        .await;
    window
        .post_json("/web/api/desktop/open-data-folder", json!({}), &[WEB])
        .await;
    assert_eq!(
        window
            .post_json("/web/api/desktop/backup", json!({}), &[WEB])
            .await
            .json()["path"],
        "/data/backup.sqlite3"
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/timezone", json!({"time_zone": "Mars/Base"}), &[WEB])
            .await
            .code(),
        400
    );
    window
        .post_json(
            "/web/api/desktop/timezone",
            json!({"time_zone": "America/New_York"}),
            &[WEB],
        )
        .await;
    assert_eq!(
        window
            .post_json(
                "/web/api/desktop/open-url",
                json!({"url": "file:///etc/passwd"}),
                &[WEB]
            )
            .await
            .code(),
        400
    );
    window
        .post_json(
            "/web/api/desktop/open-url",
            json!({"url": "claude-cli://open?q=x"}),
            &[WEB],
        )
        .await;
    window
        .post_json("/web/api/desktop/copy", json!({"text": "hello"}), &[WEB])
        .await;
    window.post_json("/web/api/desktop/restart", json!({}), &[WEB]).await;
    assert_eq!(
        window
            .post_json("/web/api/desktop/stop", json!({}), &[WEB])
            .await
            .json()["running"],
        false
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/start", json!({}), &[WEB])
            .await
            .json()["running"],
        true
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/background", json!({}), &[WEB])
            .await
            .code(),
        400
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/background", json!({"enabled": false}), &[WEB])
            .await
            .json()["run_in_background"],
        false
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/autostart", json!({"enabled": true}), &[WEB])
            .await
            .json()["launch_at_login"],
        true
    );
    // The background check's answer, without asking GitHub again; the Server screen gets it with its stats.
    assert_eq!(window.get("/web/api/desktop/updates").await.json()["version"], "0.2.0");
    assert_eq!(window.get("/web/api/stats").await.json()["update"]["available"], true);
    assert_eq!(
        window
            .post_json("/web/api/desktop/updates/check", json!({}), &[WEB])
            .await
            .json()["version"],
        "0.2.0"
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/updates/install", json!({}), &[WEB])
            .await
            .json()["restarting"],
        true
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/quit", json!({}), &[WEB])
            .await
            .json()["quitting"],
        true
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/window/minimize", json!({}), &[])
            .await
            .code(),
        403
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/window/minimize", json!({}), &[WEB])
            .await
            .code(),
        200
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/window/close", json!({}), &[WEB])
            .await
            .code(),
        200
    );
    assert_eq!(
        window
            .post_json("/web/api/desktop/window/drag", json!({}), &[WEB])
            .await
            .code(),
        200
    );
    let signed = window
        .post_json("/web/api/desktop/browser-sign-in", json!({}), &[WEB])
        .await
        .json();
    let url = signed["url"].as_str().unwrap_or_default().to_string();
    assert!(url.starts_with(&format!("{PUBLIC}/#/signin/")));
    assert_eq!(signed["opened"], true);
    let code = url.rsplit('/').next().unwrap_or_default();
    assert_eq!(env.store.redeem_web_code(code)?.name, "Browser");
    assert_eq!(
        backend.calls(),
        [
            "serve Some(8444) true".to_string(),
            "open folder".into(),
            "timezone America/New_York".into(),
            "open claude-cli://open?q=x".into(),
            "copy hello".into(),
            "restart".into(),
            "stop".into(),
            "start".into(),
            "background false".into(),
            "autostart true".into(),
            "check_update".into(),
            "install_update".into(),
            "quit".into(),
            "minimize".into(),
            "close".into(),
            "drag".into(),
            format!("open {url}"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn claude_desktop_runs_the_local_stdio_server() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let mut window = window(&env, Arc::default()).await;
    let info = window.get("/web/api/agents").await.json();
    let config: Value = serde_json::from_str(info["install"]["claude_desktop"]["config"].as_str().unwrap_or_default())?;
    assert_eq!(
        config,
        json!({"mcpServers": {"relay-hub": {"command": "/Apps/Relay Hub", "args": ["mcp-stdio"]}}})
    );
    assert_eq!(info["install"]["claude_desktop"]["local"], true);
    // Browsers on other computers keep the mcp-remote bridge.
    let mut browser = Client::new(desktop_hub(&env, Arc::default()), PUBLIC);
    browser
        .post_json("/web/api/sign-in", json!({"code": env.web_code("Laptop")}), &[WEB])
        .await;
    let remote = browser.get("/web/api/agents").await.json();
    assert!(
        remote["install"]["claude_desktop"]["config"]
            .as_str()
            .is_some_and(|config| config.contains("mcp-remote"))
    );
    Ok(())
}

#[tokio::test]
async fn without_desktop_mode_there_are_no_desktop_routes() -> TestResult {
    let env = Env::new();
    let mut client = env.client(&format!("http://127.0.0.1:{PORT}"));
    assert_eq!(
        client.get(&format!("/desktop/bootstrap?token={SECRET}")).await.code(),
        404
    );
    assert_eq!(client.get("/web/api/desktop").await.code(), 404);
    Ok(())
}

#[tokio::test]
async fn stopped_server_refuses_external_traffic_but_keeps_desktop_controls_open() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let control = relay_hub::ServerControl::new(relay_hub::time::iso_utc(env.store.now()));
    let mut settings = env.settings.clone();
    settings.port = PORT;
    let mode = DesktopMode::new(SECRET, Arc::new(Backend::default()));
    let router = Hub::new(settings, env.store.clone())
        .desktop(mode)
        .control(control.clone())
        .router();

    let mut local = Client::new(router.clone(), &format!("http://127.0.0.1:{PORT}"));
    assert_eq!(
        local.get(&format!("/desktop/bootstrap?token={SECRET}")).await.code(),
        303
    );
    assert_eq!(local.get("/healthz").await.code(), 200);
    assert_eq!(local.get("/web/api/stats").await.json()["running"], true);

    control.set_running(false, None);
    assert_eq!(local.get("/healthz").await.code(), 503);
    assert_eq!(
        local
            .post_json("/mcp", json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}), &[])
            .await
            .code(),
        503
    );
    // The local desktop UI stays reachable so the user can inspect status and start it again.
    let stats = local.get("/web/api/stats").await;
    assert_eq!(stats.code(), 200);
    assert_eq!(stats.json()["running"], false);
    assert_eq!(stats.json()["uptime_seconds"], 0);

    // Remote requests through Tailscale Serve are also refused while stopped.
    let mut remote = Client::new(router, PUBLIC);
    assert_eq!(remote.get("/").await.code(), 503);

    control.set_running(true, Some(relay_hub::time::iso_utc(env.store.now())));
    assert_eq!(local.get("/healthz").await.code(), 200);
    assert_eq!(local.get("/web/api/stats").await.json()["running"], true);
    Ok(())
}

#[tokio::test]
async fn oauth_authorize_hands_off_to_desktop_window_without_browser_signin() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let backend = Arc::new(Backend::default());
    let mut settings = env.settings.clone();
    settings.port = PORT;
    let router = Hub::new(settings, env.store.clone())
        .desktop(DesktopMode::new(SECRET, backend.clone()))
        .router();

    // Register a local MCP client (e.g. Grokbot) and start OAuth from an unsigned-in browser.
    let mut browser = Client::new(router.clone(), PUBLIC);
    let registered = browser
        .post_json(
            "/register",
            json!({
                "client_name": "Grokbot",
                "redirect_uris": ["http://127.0.0.1:43210/callback"],
                "token_endpoint_auth_method": "none"
            }),
            &[],
        )
        .await;
    assert_eq!(registered.code(), 201);
    let client_id = registered.json()["client_id"].as_str().unwrap().to_string();

    let authorized = browser
        .get(&format!(
            "/authorize?response_type=code&client_id={client_id}&redirect_uri=http%3A%2F%2F127.0.0.1%3A43210%2Fcallback&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&state=xyz"
        ))
        .await;
    assert_eq!(authorized.code(), 302);
    let location = authorized.header("location").to_string();
    let handoff_id = location
        .strip_prefix(&format!("{PUBLIC}/#/approve/"))
        .expect("browser should land on desktop handoff page, not sign-in")
        .to_string();

    // Desktop backend was asked to open the signed-in approval screen directly.
    let calls = backend.calls();
    let opened = calls
        .iter()
        .find_map(|call| call.strip_prefix("open_page #/connect/"))
        .expect("desktop window should open #/connect/<request_id>")
        .to_string();

    // Browser polls handoff status without needing a web sign-in cookie.
    let pending = browser.get(&format!("/web/api/oauth-handoff/{handoff_id}")).await;
    assert_eq!(pending.code(), 200);
    assert_eq!(pending.json()["status"], "pending");
    assert_eq!(pending.json()["name"], "Grokbot");

    // Browser can re-focus Relay Hub if needed.
    let focused = browser
        .post_json(&format!("/web/api/oauth-handoff/{handoff_id}/focus"), json!({}), &[WEB])
        .await;
    assert_eq!(focused.code(), 200);

    // User clicks Allow inside the already-signed-in Relay Hub desktop window.
    let mut desktop_window = Client::new(router, &format!("http://127.0.0.1:{PORT}"));
    assert_eq!(
        desktop_window
            .get(&format!("/desktop/bootstrap?token={SECRET}"))
            .await
            .code(),
        303
    );
    let approved = desktop_window
        .post_json(&format!("/web/api/connect/{opened}"), json!({"allow": true}), &[WEB])
        .await;
    assert_eq!(approved.code(), 200);
    let approved_body = approved.json();
    assert_eq!(approved_body["handed_off"], true);
    let callback = approved_body["redirect"].as_str().unwrap().to_string();
    assert!(callback.starts_with("http://127.0.0.1:43210/callback?code="));
    assert!(callback.ends_with("&state=xyz"));

    // Next browser poll receives the redirect once and consumes it.
    let done = browser.get(&format!("/web/api/oauth-handoff/{handoff_id}")).await;
    assert_eq!(done.code(), 200);
    assert_eq!(done.json(), json!({"status": "done", "redirect": callback}));
    assert_eq!(
        browser
            .get(&format!("/web/api/oauth-handoff/{handoff_id}"))
            .await
            .code(),
        404
    );
    Ok(())
}

#[tokio::test]
async fn desktop_one_click_mcp_install_mints_replaces_and_cleans_up_tokens() -> TestResult {
    let env = Env::with_public_url(Some(PUBLIC));
    let backend = Arc::new(Backend::default());
    let mut window = window(&env, backend.clone()).await;

    let listed = window.get("/web/api/desktop/clients").await;
    assert_eq!(listed.code(), 200);
    assert_eq!(listed.json()["clients"].as_array().map(Vec::len), Some(2));

    // Unknown client is refused.
    assert_eq!(
        window
            .post_json("/web/api/desktop/clients/unknown/install", json!({}), &[WEB])
            .await
            .code(),
        400
    );

    // Installing AntiGravity mints a 1-year+ revocable token.
    let installed = window
        .post_json("/web/api/desktop/clients/antigravity/install", json!({}), &[WEB])
        .await;
    assert_eq!(installed.code(), 200, "{}", installed.text());
    assert!(installed.json()["expires_in_days"].as_i64().unwrap_or(0) >= 365);
    assert_eq!(env.store.list_agent_grants(false)?.len(), 1);
    assert_eq!(env.store.list_agent_grants(false)?[0].name, "AntiGravity");

    // Re-installing replaces the old token cleanly instead of piling up duplicates.
    let reinstalled = window
        .post_json("/web/api/desktop/clients/antigravity/install", json!({}), &[WEB])
        .await;
    assert_eq!(reinstalled.code(), 200);
    assert_eq!(env.store.list_agent_grants(false)?.len(), 1);

    // A failed install cleans up its newly minted token.
    let failed = window
        .post_json("/web/api/desktop/clients/grok_cli/install", json!({}), &[WEB])
        .await;
    assert_eq!(failed.code(), 400);
    assert_eq!(env.store.list_agent_grants(false)?.len(), 1);

    // Uninstalling revokes the client's token.
    let removed = window
        .post_json("/web/api/desktop/clients/antigravity/uninstall", json!({}), &[WEB])
        .await;
    assert_eq!(removed.code(), 200);
    assert!(env.store.list_agent_grants(false)?.is_empty());

    // Claude Desktop uses local stdio and mints no token.
    let cd = window
        .post_json("/web/api/desktop/clients/claude_desktop/install", json!({}), &[WEB])
        .await;
    assert_eq!(cd.code(), 200);
    assert!(env.store.list_agent_grants(false)?.is_empty());
    assert!(backend.calls().contains(&"install:claude_desktop:false".to_string()));
    assert!(backend.calls().contains(&"install:antigravity:true".to_string()));
    Ok(())
}
