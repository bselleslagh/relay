//! Desktop mode: the hub running inside the Relay Hub desktop app.
//!
//! The app opens its window at `/desktop/bootstrap?token=…` with a secret that lives only as long as the app process.
//! That sets a loopback-only cookie, so the window opens signed in without a sign-in code on WebKitGTK, WKWebView
//! and WebView2 alike. The cookie and the `/web/api/desktop/*` endpoints only work on the address the app serves
//! (`127.0.0.1:<port>` or `localhost:<port>`), never through Tailscale Serve or any other proxy.
//!
//! Operating-system actions (Tailscale, folders, the clipboard) are the app's job: it implements [`DesktopBackend`].

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{HOST, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::app::{AppState, blocking};
use crate::http::{header, read_json};
use crate::secrets::{constant_time_eq, format_code};
use crate::store::{AGENT_IDLE_SECONDS, CodeKind};
use crate::time::{DAY, iso_utc};
use crate::web::{Viewer, desktop_cookie, failure, no_store, refuse_cross_site, require_viewer};

/// What the desktop app does for the dashboard. Every method may block; the hub calls them off the async runtime.
pub trait DesktopBackend: Send + Sync + 'static {
    /// Facts about the app for the Settings card: data folder, database, config file and so on.
    fn info(&self) -> Value;
    /// Tailscale's state: installed, signed in, HTTPS certificates, and whether Serve exposes this hub.
    fn tailscale(&self) -> Value;
    /// Expose the hub to the tailnet with Tailscale Serve on `https_port`, replacing another mapping only when asked.
    fn enable_serve(&self, https_port: Option<u16>, replace: bool) -> Value;
    fn open_data_folder(&self) -> Result<(), String>;
    /// Copy the database next to the original; returns the copy's path.
    fn backup_database(&self) -> Result<String, String>;
    /// Save a new time zone; the hub restarts with it.
    fn set_timezone(&self, time_zone: &str) -> Result<(), String>;
    fn open_url(&self, url: &str) -> Result<(), String>;
    fn copy_text(&self, text: &str) -> Result<(), String>;
    /// Restart the embedded hub, for example after Tailscale Serve changed the public address.
    fn restart(&self) -> Result<(), String>;
    /// Stop serving external iPhone/MCP traffic while keeping the desktop window open.
    fn stop_server(&self) -> Result<(), String> {
        Ok(())
    }
    /// Resume serving external iPhone/MCP traffic after stopping.
    fn start_server(&self) -> Result<(), String> {
        Ok(())
    }
    /// Choose whether closing the desktop window hides to the menu bar/tray (`true`) or quits (`false`).
    fn set_run_in_background(&self, enabled: bool) -> Result<(), String> {
        let _ = enabled;
        Ok(())
    }
    /// Enable or disable launching Relay Hub automatically when the user logs in.
    fn set_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        let _ = enabled;
        Ok(())
    }
    /// What the app's background update check last found, without asking GitHub again: `available`, `version`,
    /// `current_version`, `installing`, `checked_at` and `error`.
    fn update_status(&self) -> Value {
        json!({
            "available": false,
            "current_version": crate::VERSION,
            "installing": false,
        })
    }
    /// Check GitHub Releases now for a newer signed desktop version; answers like [`Self::update_status`].
    fn check_update(&self) -> Result<Value, String> {
        Ok(self.update_status())
    }
    /// Start downloading, verifying and installing the update that was found; the app restarts into it.
    fn install_update(&self) -> Result<(), String> {
        Err("In-app updates are only available in the desktop app.".into())
    }
    /// Stop the hub and exit the desktop app.
    fn quit_app(&self) -> Result<(), String> {
        Ok(())
    }
    /// Minimize the desktop window.
    fn minimize_window(&self) -> Result<(), String> {
        Ok(())
    }
    /// Close (hide to tray/menu bar) the desktop window.
    fn close_window(&self) -> Result<(), String> {
        Ok(())
    }
    /// Begin dragging the frameless desktop window from its custom header.
    fn start_dragging(&self) -> Result<(), String> {
        Ok(())
    }
    /// Show and focus the desktop window on a specific hash page (such as `#/connect/<id>`).
    fn open_page(&self, page: &str) -> Result<(), String> {
        let _ = page;
        Err("Desktop window is not available.".into())
    }
    /// Inspect local MCP clients on this computer (Claude Desktop, Claude Code, Codex, AntiGravity, Grok CLI).
    fn mcp_clients(&self) -> Result<Value, String> {
        Ok(json!({ "clients": [] }))
    }
    /// Install or update `relay-hub` in a local MCP client's config file.
    fn install_mcp_client(&self, _client_id: &str, _token: Option<&str>) -> Result<Value, String> {
        Err("One-click local installation is only available in the Relay Hub desktop app.".into())
    }
    /// Remove `relay-hub` from a local MCP client's config file.
    fn uninstall_mcp_client(&self, _client_id: &str) -> Result<Value, String> {
        Err("One-click local uninstallation is only available in the Relay Hub desktop app.".into())
    }
}

/// How the hub knows its own desktop window.
pub struct DesktopMode {
    token: String,
    stdio_command: Option<Vec<String>>,
    backend: Arc<dyn DesktopBackend>,
}

impl std::fmt::Debug for DesktopMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DesktopMode").finish_non_exhaustive()
    }
}

impl DesktopMode {
    /// `token` is the per-process secret the app puts in its window's first URL.
    pub fn new(token: impl Into<String>, backend: Arc<dyn DesktopBackend>) -> DesktopMode {
        DesktopMode {
            token: token.into(),
            stdio_command: None,
            backend,
        }
    }

    /// The command Claude Desktop runs for a local MCP server, such as `["/path/to/relay-desktop", "mcp-stdio"]`.
    pub fn with_stdio_command(mut self, command: Vec<String>) -> DesktopMode {
        self.stdio_command = Some(command).filter(|command| !command.is_empty());
        self
    }

    pub fn stdio_command(&self) -> Option<&[String]> {
        self.stdio_command.as_deref()
    }

    pub fn backend(&self) -> &Arc<dyn DesktopBackend> {
        &self.backend
    }

    pub fn accepts(&self, token: &str) -> bool {
        !self.token.is_empty() && constant_time_eq(token.as_bytes(), self.token.as_bytes())
    }

    /// The path the desktop window opens first, optionally landing on a page such as `#/hub/setup`.
    pub fn bootstrap_path(token: &str, page: Option<&str>) -> String {
        let mut path = format!("/desktop/bootstrap?token={}", crate::http::quote(token));
        if let Some(page) = page {
            path.push_str("&page=");
            path.push_str(&crate::http::quote(page));
        }
        path
    }
}

/// Headers a proxy such as Tailscale Serve adds. A request carrying any of them did not come from the desktop window.
const PROXY_HEADERS: [&str; 6] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "tailscale-user-login",
    "tailscale-user-name",
];

/// Whether a request was made directly to the loopback address the desktop app serves.
pub fn is_local(headers: &HeaderMap, port: u16) -> bool {
    if headers.get_all(HOST).iter().count() != 1 {
        return false;
    }
    let host = header(headers, HOST.as_str()).unwrap_or_default().to_ascii_lowercase();
    let local = host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}");
    local && PROXY_HEADERS.iter().all(|name| !headers.contains_key(*name))
}

/// Only hash routes of the dashboard, such as `#/hub/setup`, are valid landing pages.
fn landing(page: Option<&str>) -> String {
    match page {
        Some(page)
            if page.starts_with("#/")
                && page.len() <= 100
                && page
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"#/-_?=&".contains(&byte)) =>
        {
            format!("/{page}")
        }
        _ => "/".into(),
    }
}

pub async fn bootstrap(
    State(state): State<AppState>,
    Query(query): Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    let Some(desktop) = state.desktop.as_ref() else {
        return crate::http::not_found();
    };
    let get = |key: &str| {
        query
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    let token = get("token").unwrap_or_default();
    if !state.is_local_desktop(&headers) || !desktop.accepts(token) {
        return failure(StatusCode::FORBIDDEN, "Open Relay Hub from the desktop app.");
    }
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(location) = HeaderValue::from_str(&landing(get("page"))) {
        response.headers_mut().insert(LOCATION, location);
    }
    if let Ok(cookie) = HeaderValue::from_str(&desktop_cookie(token)) {
        response.headers_mut().append(axum::http::header::SET_COOKIE, cookie);
    }
    no_store(response)
}

/// The desktop window itself, or a refusal. Changes also need the web UI's header.
async fn desktop_viewer(
    state: &AppState,
    headers: &HeaderMap,
    change: bool,
) -> Result<Arc<dyn DesktopBackend>, Response> {
    let Some(desktop) = state.desktop.as_ref() else {
        return Err(crate::http::not_found());
    };
    if change {
        refuse_cross_site(headers)?;
    }
    match require_viewer(state, headers).await? {
        Viewer::Desktop => Ok(desktop.backend.clone()),
        Viewer::Browser { .. } => Err(failure(
            StatusCode::FORBIDDEN,
            "Only the Relay Hub desktop app can do this.",
        )),
    }
}

fn ok(value: &Value) -> Response {
    no_store(crate::http::json_response(StatusCode::OK, value))
}

fn internal(problem: impl std::fmt::Display) -> Response {
    tracing::error!("desktop API failed: {problem}");
    failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong on the Relay Hub.",
    )
}

/// Run a backend action off the async runtime and answer `{"ok": true}` or its error.
async fn action(
    backend: Arc<dyn DesktopBackend>,
    work: impl FnOnce(&dyn DesktopBackend) -> Result<Value, String> + Send + 'static,
) -> Response {
    match blocking(move || work(backend.as_ref())).await {
        Ok(Ok(value)) => ok(&value),
        Ok(Err(message)) => failure(StatusCode::BAD_REQUEST, &message),
        Err(join) => internal(join),
    }
}

fn devices_json(devices: &[crate::store::Device]) -> Value {
    json!(
        devices
            .iter()
            .map(|device| json!({
                "id": device.id,
                "name": device.name,
                "created_at": device.created_at,
                "last_seen_at": device.last_seen_at,
                "last_upload_at": device.last_upload_at,
                "app_version": device.app_version,
            }))
            .collect::<Vec<_>>()
    )
}

pub async fn overview(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let backend = match desktop_viewer(&state, &headers, false).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let settings = state.settings.clone();
    match blocking(move || -> Result<Value, crate::store::StoreError> {
        let devices = store.list_devices(false)?;
        Ok(json!({
            "app": backend.info(),
            "hub": {
                "version": crate::VERSION,
                "local_url": format!("http://127.0.0.1:{}", settings.port),
                "public_url": settings.public_url,
                "port": settings.port,
                "time_zone": settings.timezone,
                "database": store.path().display().to_string(),
                "oauth": settings.public_url.is_some(),
            },
            "devices": devices_json(&devices),
        }))
    })
    .await
    {
        Ok(Ok(value)) => ok(&value),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn tailscale(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, false).await {
        Ok(backend) => action(backend, |backend| Ok(backend.tailscale())).await,
        Err(response) => response,
    }
}

pub async fn enable_serve(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let https_port = body
        .get("https_port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok());
    let replace = body.get("replace").and_then(Value::as_bool).unwrap_or(false);
    action(backend, move |backend| Ok(backend.enable_serve(https_port, replace))).await
}

pub async fn pairing_code(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| crate::pyjson::clip(name, 80))
        .unwrap_or_else(|| "iPhone".into());
    let store = state.store.clone();
    let minutes = state.settings.pairing_minutes;
    let fallback_url = state.settings.public_url.clone();
    match blocking(move || {
        store
            .create_pairing_code(&name, minutes, CodeKind::Device)
            .map(|created| (created, active_tailscale_url(&backend.tailscale())))
    })
    .await
    {
        Ok(Ok(((code, expires), tailscale_url))) => {
            let formatted = format_code(&code);
            let hub_url = tailscale_url.or(fallback_url);
            let pairing_uri = hub_url
                .as_deref()
                .filter(|url| !url.is_empty())
                .map(|url| pairing_uri(url, &formatted));
            let qr = pairing_uri.as_deref().and_then(qr_svg_path);
            ok(&json!({
                "code": formatted,
                "expires_at": iso_utc(expires),
                "expires_in": minutes * 60,
                "hub_url": hub_url,
                "pairing_uri": pairing_uri,
                "qr": qr,
            }))
        }
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

/// Active Tailscale Serve HTTPS URL from the desktop backend, when Serve is on.
fn active_tailscale_url(tailscale: &Value) -> Option<String> {
    let serve = tailscale.get("serve")?;
    if serve.get("active").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let url = serve.get("url").and_then(Value::as_str)?.trim();
    url.starts_with("https://").then(|| url.to_string())
}

/// Deep link scanned by the Relay iPhone app or the iOS Camera app to pre-fill pairing.
fn pairing_uri(hub_url: &str, code: &str) -> String {
    format!(
        "relay://pair?url={}&code={}",
        crate::http::quote(hub_url),
        crate::http::quote(code),
    )
}

/// Compact SVG path + viewBox size (with a 4-module quiet zone) for a QR code.
fn qr_svg_path(payload: &str) -> Option<Value> {
    let qr = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::M).ok()?;
    let width = qr.width();
    let quiet = 4usize;
    let mut path = String::with_capacity(width * width * 2);
    for y in 0..width {
        let mut x = 0;
        while x < width {
            if qr[(x, y)] == qrcode::Color::Dark {
                let start = x;
                while x < width && qr[(x, y)] == qrcode::Color::Dark {
                    x += 1;
                }
                let run = x - start;
                use std::fmt::Write;
                let _ = write!(path, "M{} {}h{run}v1h-{run}z", start + quiet, y + quiet);
            } else {
                x += 1;
            }
        }
    }
    Some(json!({
        "size": width + quiet * 2,
        "path": path,
    }))
}

pub async fn devices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = desktop_viewer(&state, &headers, false).await {
        return response;
    }
    let store = state.store.clone();
    match blocking(move || store.list_devices(false)).await {
        Ok(Ok(devices)) => ok(&json!({"devices": devices_json(&devices)})),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn revoke_device(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = desktop_viewer(&state, &headers, true).await {
        return response;
    }
    let store = state.store.clone();
    match blocking(move || store.revoke_device(&device_id)).await {
        Ok(Ok(revoked)) => ok(&json!({"revoked": revoked})),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

/// Sign in the computer's own browser, for approving agents' OAuth sign-ins: a one-time code, opened in the browser.
pub async fn browser_sign_in(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let minutes = state.settings.pairing_minutes;
    let base = state
        .settings
        .public_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", state.settings.port));
    action(backend, move |backend| {
        let (code, expires) = store
            .create_pairing_code("Browser", minutes, CodeKind::Web)
            .map_err(|problem| problem.to_string())?;
        let url = format!("{base}/#/signin/{code}");
        let opened = backend.open_url(&url).is_ok();
        Ok(json!({"code": format_code(&code), "url": url, "opened": opened, "expires_at": iso_utc(expires)}))
    })
    .await
}

pub async fn open_data_folder(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.open_data_folder().map(|()| json!({"ok": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn backup(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.backup_database().map(|path| json!({"path": path}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn set_timezone(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let Some(time_zone) = body
        .get("time_zone")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_string)
    else {
        return failure(StatusCode::BAD_REQUEST, "Choose a time zone.");
    };
    if crate::time::zone(&time_zone).is_none() {
        return failure(StatusCode::BAD_REQUEST, &format!("Unknown time zone {time_zone:?}"));
    }
    action(backend, move |backend| {
        backend
            .set_timezone(&time_zone)
            .map(|()| json!({"ok": true, "restarting": true}))
    })
    .await
}

/// Links the dashboard opens outside the window: the web, and the AI apps' own install links.
pub fn openable(url: &str) -> bool {
    const SCHEMES: [&str; 6] = [
        "https://",
        "http://",
        "claude-cli://",
        "codex://",
        "cursor://",
        "vscode:",
    ];
    url.len() <= 8192 && SCHEMES.iter().any(|scheme| url.starts_with(scheme)) && !url.chars().any(char::is_control)
}

pub async fn open_url(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let Some(url) = body
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| openable(url))
        .map(str::to_string)
    else {
        return failure(StatusCode::BAD_REQUEST, "Relay Hub only opens web and AI app links.");
    };
    action(backend, move |backend| {
        backend.open_url(&url).map(|()| json!({"ok": true}))
    })
    .await
}

pub async fn copy(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let Some(text) = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| text.len() <= 64 * 1024)
        .map(str::to_string)
    else {
        return failure(StatusCode::BAD_REQUEST, "Nothing to copy.");
    };
    action(backend, move |backend| {
        backend.copy_text(&text).map(|()| json!({"ok": true}))
    })
    .await
}

pub async fn restart(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.restart().map(|()| json!({"ok": true, "restarting": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn stop_server(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.stop_server().map(|()| json!({"ok": true, "running": false}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn start_server(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.start_server().map(|()| json!({"ok": true, "running": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn set_run_in_background(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return failure(
            StatusCode::BAD_REQUEST,
            "Choose whether Relay Hub keeps running in the background.",
        );
    };
    action(backend, move |backend| {
        backend
            .set_run_in_background(enabled)
            .map(|()| json!({"ok": true, "run_in_background": enabled}))
    })
    .await
}

pub async fn set_launch_at_login(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let body = read_json(&headers, body).await.unwrap_or(Value::Null);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return failure(StatusCode::BAD_REQUEST, "Choose whether Relay Hub starts at login.");
    };
    action(backend, move |backend| {
        backend
            .set_launch_at_login(enabled)
            .map(|()| json!({"ok": true, "launch_at_login": enabled}))
    })
    .await
}

pub async fn update_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, false).await {
        Ok(backend) => action(backend, |backend| Ok(backend.update_status())).await,
        Err(response) => response,
    }
}

pub async fn check_update(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => action(backend, |backend| backend.check_update()).await,
        Err(response) => response,
    }
}

pub async fn install_update(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend
                    .install_update()
                    .map(|()| json!({"ok": true, "restarting": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn quit_app(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.quit_app().map(|()| json!({"ok": true, "quitting": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn minimize_window(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.minimize_window().map(|()| json!({"ok": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

pub async fn close_window(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => action(backend, |backend| backend.close_window().map(|()| json!({"ok": true}))).await,
        Err(response) => response,
    }
}

pub async fn start_dragging(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => {
            action(backend, |backend| {
                backend.start_dragging().map(|()| json!({"ok": true}))
            })
            .await
        }
        Err(response) => response,
    }
}

/// Poll the status of an OAuth authorization handed off from the browser to the desktop app.
pub async fn oauth_handoff_status(State(state): State<AppState>, Path(handoff_id): Path<String>) -> Response {
    let Some(oauth) = state.oauth.clone() else {
        return crate::http::not_found();
    };
    let status = blocking(move || oauth.handoff_status(&handoff_id)).await.ok().flatten();
    match status {
        Some(status) => ok(&status),
        None => failure(
            StatusCode::NOT_FOUND,
            "This sign-in request expired or was already answered. Start the sign-in again from your app.",
        ),
    }
}

/// Re-focus the desktop approval window for an in-flight OAuth handoff.
pub async fn oauth_handoff_focus(
    State(state): State<AppState>,
    Path(handoff_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    let (Some(oauth), Some(backend)) = (
        state.oauth.clone(),
        state.desktop.as_ref().map(|mode| mode.backend().clone()),
    ) else {
        return crate::http::not_found();
    };
    let request_id = blocking(move || oauth.handoff_request_id(&handoff_id))
        .await
        .ok()
        .flatten();
    let Some(request_id) = request_id else {
        return failure(
            StatusCode::NOT_FOUND,
            "This sign-in request expired or was already answered. Start the sign-in again from your app.",
        );
    };
    let page = format!("#/connect/{request_id}");
    action(backend, move |backend| {
        backend.open_page(&page).map(|()| json!({"ok": true}))
    })
    .await
}

fn desktop_client_meta(client_id: &str) -> Option<(&'static str, bool)> {
    match client_id {
        "claude_desktop" => Some(("Claude Desktop", false)),
        "claude_code" => Some(("Claude Code", true)),
        "codex" => Some(("Codex", true)),
        "antigravity" => Some(("AntiGravity", true)),
        "grok_cli" => Some(("Grok CLI", true)),
        _ => None,
    }
}

pub async fn mcp_clients(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match desktop_viewer(&state, &headers, false).await {
        Ok(backend) => action(backend, |backend| backend.mcp_clients()).await,
        Err(response) => response,
    }
}

pub async fn install_mcp_client(
    State(state): State<AppState>,
    Path(client_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let Some((display_name, needs_token)) = desktop_client_meta(&client_id) else {
        return failure(StatusCode::BAD_REQUEST, "Unknown MCP client.");
    };
    let store = state.store.clone();
    match blocking(move || -> Result<Value, String> {
        let created = if needs_token {
            Some(
                store
                    .create_direct_agent_token(display_name)
                    .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        let token_str = created.as_ref().map(|item| item.token.as_str());
        match backend.install_mcp_client(&client_id, token_str) {
            Ok(client) => {
                let mut body = json!({ "ok": true, "client": client });
                if let Some(created) = created {
                    let _ = store.revoke_other_direct_tokens(&created.name, &created.id);
                    body["expires_at"] = json!(created.expires_at);
                    body["expires_in_days"] = json!(AGENT_IDLE_SECONDS / DAY);
                }
                Ok(body)
            }
            Err(message) => {
                if let Some(created) = created {
                    let _ = store.revoke_agent_grant(&created.id);
                }
                Err(message)
            }
        }
    })
    .await
    {
        Ok(Ok(value)) => ok(&value),
        Ok(Err(message)) => failure(StatusCode::BAD_REQUEST, &message),
        Err(join) => internal(join),
    }
}

pub async fn uninstall_mcp_client(
    State(state): State<AppState>,
    Path(client_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let backend = match desktop_viewer(&state, &headers, true).await {
        Ok(backend) => backend,
        Err(response) => return response,
    };
    let Some((display_name, needs_token)) = desktop_client_meta(&client_id) else {
        return failure(StatusCode::BAD_REQUEST, "Unknown MCP client.");
    };
    let store = state.store.clone();
    match blocking(move || -> Result<Value, String> {
        let client = backend.uninstall_mcp_client(&client_id)?;
        if needs_token {
            let _ = store.revoke_other_direct_tokens(display_name, "");
        }
        Ok(json!({ "ok": true, "client": client }))
    })
    .await
    {
        Ok(Ok(value)) => ok(&value),
        Ok(Err(message)) => failure(StatusCode::BAD_REQUEST, &message),
        Err(join) => internal(join),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_loopback_requests_are_local() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("127.0.0.1:8787"));
        assert!(is_local(&headers, 8787));
        assert!(!is_local(&headers, 8788));
        headers.insert("x-forwarded-for", HeaderValue::from_static("100.64.0.1"));
        assert!(!is_local(&headers, 8787));
        let mut proxied = HeaderMap::new();
        proxied.insert(HOST, HeaderValue::from_static("localhost:8787"));
        assert!(is_local(&proxied, 8787));
        proxied.insert("tailscale-user-login", HeaderValue::from_static("someone@github"));
        assert!(!is_local(&proxied, 8787));
        let mut remote = HeaderMap::new();
        remote.insert(HOST, HeaderValue::from_static("hub.tailnet.ts.net:8443"));
        assert!(!is_local(&remote, 8787));
        let mut duplicate = HeaderMap::new();
        duplicate.append(HOST, HeaderValue::from_static("127.0.0.1:8787"));
        duplicate.append(HOST, HeaderValue::from_static("hub.tailnet.ts.net:8443"));
        assert!(!is_local(&duplicate, 8787));
    }

    #[test]
    fn landing_pages_are_dashboard_routes_only() {
        assert_eq!(landing(Some("#/hub/setup")), "/#/hub/setup");
        assert_eq!(landing(Some("https://evil.example")), "/");
        assert_eq!(landing(Some("#/x\"><script>")), "/");
        assert_eq!(landing(None), "/");
        assert!(openable("claude-cli://open?q=x") && openable("https://tailscale.com/download"));
        assert!(!openable("file:///etc/passwd") && !openable("javascript:alert(1)"));
    }
}
