//! Web UI: a private dashboard for the data Relay uploaded, signed in with a one-time code.
//!
//! The browser calls the same tools as an MCP client, so the web UI and an assistant always see the same numbers and
//! meals logged in either place follow the same rules. It is also where the user connects MCP apps, approves their
//! OAuth sign-in, and disconnects them.
//!
//! Browsers sign in with a `__Host-` cookie, which is only ever sent over HTTPS (Tailscale Serve) or to localhost.
//! The desktop app's own window uses a separate cookie that only works on the loopback address the app serves,
//! because WebKit does not keep `Secure` cookies on plain `http://127.0.0.1`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH, SET_COOKIE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::agents::{MARKETPLACE, PLUGIN, REPOSITORY, TOKEN_ENV, claude_desktop_stdio, mcp_install};
use crate::app::{AppState, blocking};
use crate::http::{header, json_response, read_json};
use crate::store::{AGENT_IDLE_SECONDS, DIRECT_TOKEN_CLIENT_ID, Session, StoreError, WEB_SESSION_IDLE_SECONDS};
use crate::time::DAY;
use crate::tools::{self, ToolError};

/// `__Host-` cookies are only accepted over HTTPS (or localhost), for this exact host and path.
pub const COOKIE_NAME: &str = "__Host-relay-hub";
/// The desktop app's window, on `http://127.0.0.1:<port>` only.
pub const DESKTOP_COOKIE_NAME: &str = "relay-hub-desktop";
/// Cross-site pages cannot send a custom header without a CORS preflight, which the hub never grants.
pub const CSRF_HEADER: &str = "x-relay-hub";

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; \
     manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Security headers on every page and API response.
pub const PAGE_HEADERS: [(HeaderName, &str); 5] = [
    (HeaderName::from_static("content-security-policy"), CSP),
    (HeaderName::from_static("x-content-type-options"), "nosniff"),
    (HeaderName::from_static("referrer-policy"), "no-referrer"),
    (HeaderName::from_static("cross-origin-opener-policy"), "same-origin"),
    (HeaderName::from_static("x-frame-options"), "DENY"),
];

fn media_type(name: &str) -> Option<&'static str> {
    match name.rsplit_once('.').map(|(_, suffix)| suffix) {
        Some("html") => Some("text/html; charset=utf-8"),
        Some("css") => Some("text/css; charset=utf-8"),
        Some("js") => Some("text/javascript; charset=utf-8"),
        Some("webmanifest") => Some("application/manifest+json"),
        Some("png") => Some("image/png"),
        Some("jpg") => Some("image/jpeg"),
        _ => None,
    }
}

/// One file of the web UI: body, content type and ETag.
pub struct Asset {
    pub body: &'static [u8],
    pub media_type: &'static str,
    pub etag: String,
}

/// Every embedded file in `web/` with a known type, by name. Nothing else is ever served.
pub static ASSETS: LazyLock<BTreeMap<&'static str, Asset>> = LazyLock::new(|| {
    crate::assets::WEB
        .iter()
        .filter(|(name, _)| !name.contains('/'))
        .filter_map(|(name, body)| {
            let media_type = media_type(name)?;
            let etag = format!("\"{}\"", &hex::encode(Sha256::digest(body))[..16]);
            Some((*name, Asset { body, media_type, etag }))
        })
        .collect()
});

fn with_page_headers(mut response: Response) -> Response {
    for (name, value) in PAGE_HEADERS {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

/// `{"error": message}` with the security headers and `Cache-Control: no-store`.
pub fn failure(status: StatusCode, message: &str) -> Response {
    no_store(json_response(status, &json!({"error": message})))
}

pub fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    with_page_headers(response)
}

fn ok(value: &Value) -> Response {
    no_store(json_response(StatusCode::OK, value))
}

fn asset(headers: &HeaderMap, name: &str) -> Response {
    let Some(asset) = ASSETS.get(name) else {
        return crate::http::not_found();
    };
    let etag = HeaderValue::from_str(&asset.etag).unwrap_or_else(|_| HeaderValue::from_static("\"\""));
    // Revalidate every time: a new hub version must never run against cached scripts.
    let finish = |mut response: Response| {
        response.headers_mut().insert(ETAG, etag.clone());
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        with_page_headers(response)
    };
    if header(headers, IF_NONE_MATCH.as_str()) == Some(asset.etag.as_str()) {
        return finish(StatusCode::NOT_MODIFIED.into_response());
    }
    let mut response = asset.body.into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(asset.media_type));
    finish(response)
}

pub async fn index(headers: HeaderMap) -> Response {
    asset(&headers, "index.html")
}

pub async fn static_file(Path(name): Path<String>, headers: HeaderMap) -> Response {
    asset(&headers, &name)
}

/// The value of one cookie from the request's Cookie headers.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().trim_matches('"').to_string())
        .filter(|value| !value.is_empty())
}

fn session_cookie(token: &str) -> String {
    format!("{COOKIE_NAME}={token}; HttpOnly; Max-Age={WEB_SESSION_IDLE_SECONDS}; Path=/; SameSite=strict; Secure")
}

fn cleared_cookie() -> &'static str {
    "__Host-relay-hub=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; HttpOnly; Max-Age=0; Path=/; SameSite=strict; Secure"
}

/// The desktop window's cookie: no `Secure` and no `__Host-` prefix, so WebKit keeps it on `http://127.0.0.1`. It
/// lasts as long as the window, and the hub only honours it on that loopback address.
pub fn desktop_cookie(token: &str) -> String {
    format!("{DESKTOP_COOKIE_NAME}={token}; HttpOnly; Path=/; SameSite=Strict")
}

fn set_cookie(response: &mut Response, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().append(SET_COOKIE, value);
    }
}

/// Who is signed in to the web UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Viewer {
    /// A browser with a web session.
    Browser { session: Session, token: String },
    /// The desktop app's own window on this computer.
    Desktop,
}

impl Viewer {
    fn name(&self) -> &str {
        match self {
            Viewer::Browser { session, .. } => &session.name,
            Viewer::Desktop => "This computer",
        }
    }
}

pub async fn viewer(state: &AppState, headers: &HeaderMap) -> Result<Option<Viewer>, Response> {
    if let Some(desktop) = &state.desktop
        && state.is_local_desktop(headers)
        && cookie(headers, DESKTOP_COOKIE_NAME).is_some_and(|token| desktop.accepts(&token))
    {
        return Ok(Some(Viewer::Desktop));
    }
    let Some(token) = cookie(headers, COOKIE_NAME) else {
        return Ok(None);
    };
    let store = state.store.clone();
    let lookup = token.clone();
    match blocking(move || store.authenticate_web_session(&lookup)).await {
        Ok(Ok(session)) => Ok(session.map(|session| Viewer::Browser { session, token })),
        Ok(Err(problem)) => Err(internal(problem)),
        Err(join) => Err(internal(join)),
    }
}

/// The signed-in viewer, or the 401 the page answers by showing the sign-in screen.
pub async fn require_viewer(state: &AppState, headers: &HeaderMap) -> Result<Viewer, Response> {
    viewer(state, headers)
        .await?
        .ok_or_else(|| failure(StatusCode::UNAUTHORIZED, "Sign in again."))
}

pub fn refuse_cross_site(headers: &HeaderMap) -> Result<(), Response> {
    if header(headers, CSRF_HEADER) == Some("web") {
        Ok(())
    } else {
        Err(failure(StatusCode::FORBIDDEN, "Use the Relay Hub web page."))
    }
}

fn internal(problem: impl std::fmt::Display) -> Response {
    tracing::error!("web API failed: {problem}");
    failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong on the Relay Hub.",
    )
}

fn signed_in(state: &AppState, viewer: &Viewer) -> Value {
    let mut body = json!({
        "signed_in": true,
        "name": viewer.name(),
        "time_zone": state.settings.timezone,
        "version": crate::VERSION,
    });
    if matches!(viewer, Viewer::Desktop) {
        body["desktop"] = json!(true);
    }
    body
}

pub(crate) async fn has_viewer(state: &AppState, headers: &HeaderMap) -> bool {
    viewer(state, headers).await.ok().flatten().is_some()
}

pub async fn current_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match viewer(&state, &headers).await {
        Err(response) => response,
        Ok(None) => ok(&json!({"signed_in": false})),
        Ok(Some(viewer)) => {
            let mut response = ok(&signed_in(&state, &viewer));
            // The session slides with use, so the cookie does too.
            if let Viewer::Browser { token, .. } = &viewer {
                set_cookie(&mut response, &session_cookie(token));
            }
            response
        }
    }
}

pub async fn sign_in(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };
    let Some(code) = body
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| !code.trim().is_empty())
    else {
        return failure(StatusCode::BAD_REQUEST, "Enter your sign-in code.");
    };
    let code = code.to_string();
    let store = state.store.clone();
    match blocking(move || store.redeem_web_code(&code)).await {
        Ok(Ok(signed)) => {
            let viewer = Viewer::Browser {
                session: Session {
                    id: signed.session_id,
                    name: signed.name,
                    created_at: String::new(),
                },
                token: signed.token.clone(),
            };
            let mut response = no_store(json_response(StatusCode::CREATED, &signed_in(&state, &viewer)));
            set_cookie(&mut response, &session_cookie(&signed.token));
            response
        }
        Ok(Err(StoreError::RateLimited(message))) => failure(StatusCode::TOO_MANY_REQUESTS, &message),
        Ok(Err(StoreError::NotFound(message))) => failure(StatusCode::FORBIDDEN, &message),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    let viewer = match viewer(&state, &headers).await {
        Ok(viewer) => viewer,
        Err(response) => return response,
    };
    if let Some(Viewer::Browser { session, .. }) = &viewer {
        let store = state.store.clone();
        let id = session.id.clone();
        if let Ok(Err(problem)) = blocking(move || store.revoke_web_session(&id)).await {
            return internal(problem);
        }
    }
    let mut response = ok(&json!({"signed_in": false}));
    set_cookie(&mut response, cleared_cookie());
    response
}

pub async fn call_tool(
    State(state): State<AppState>,
    Path(tool): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    let viewer = match require_viewer(&state, &headers).await {
        Ok(viewer) => viewer,
        Err(response) => return response,
    };
    if !tools::TOOL_NAMES.contains(&tool.as_str()) {
        return failure(StatusCode::NOT_FOUND, "Unknown tool.");
    }
    let arguments = match read_json(&headers, body).await {
        Ok(Value::Object(arguments)) => arguments,
        Ok(_) => return failure(StatusCode::BAD_REQUEST, "Expected a JSON object"),
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };
    let actor = match &viewer {
        Viewer::Desktop => "Desktop app".to_string(),
        Viewer::Browser { session, .. } => format!("Web ({})", session.name),
    };
    let context = state.tools.with_actor(actor);
    let name = tool.clone();
    match blocking(move || tools::call(&context, &name, &arguments)).await {
        Ok(Ok(result)) => ok(&result),
        Ok(Err(ToolError::Unknown(_))) => failure(StatusCode::NOT_FOUND, "Unknown tool."),
        Ok(Err(error @ ToolError::Invalid { .. })) => failure(StatusCode::UNPROCESSABLE_ENTITY, &error.explanation()),
        Ok(Err(ToolError::Failed(message))) => failure(StatusCode::BAD_REQUEST, &message),
        Ok(Err(ToolError::Internal(problem))) => internal(format!("{tool}: {problem}")),
        Err(join) => internal(join),
    }
}

// Connected AI apps and MCP install details

pub async fn agents(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let viewer = match require_viewer(&state, &headers).await {
        Ok(viewer) => viewer,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let grants = match blocking(move || store.list_agent_grants(false)).await {
        Ok(Ok(grants)) => grants,
        Ok(Err(problem)) => return internal(problem),
        Err(join) => return internal(join),
    };
    let url = state.settings.public_url.as_deref();
    let mcp_url = url.map(|url| format!("{url}/mcp"));
    let mut install = mcp_url.as_deref().map(mcp_install).unwrap_or(Value::Null);
    let mut body = json!({
        "sign_in": state.oauth.is_some(),
        "mcp_url": mcp_url,
        "marketplace_url": url.map(|url| format!("{url}{REPOSITORY}")),
        "plugin": PLUGIN,
        "marketplace": MARKETPLACE,
        "token_env": TOKEN_ENV,
        "install": Value::Null,
        "agents": grants
            .iter()
            .map(|grant| json!({
                "id": grant.id,
                "name": grant.name,
                "kind": if grant.client_id == DIRECT_TOKEN_CLIENT_ID { "token" } else { "oauth" },
                "created_at": grant.created_at,
                "last_used_at": grant.last_used_at,
                "expires_at": grant.expires_at,
            }))
            .collect::<Vec<_>>(),
    });
    // On this computer, Claude Desktop starts the desktop app's own MCP server: no Node.js, no network.
    if let (Viewer::Desktop, Some(desktop)) = (&viewer, &state.desktop)
        && !install.is_null()
        && let Some(command) = desktop.stdio_command()
    {
        install["claude_desktop"] = json!({"config": claude_desktop_stdio(command), "local": true});
    }
    body["install"] = std::mem::take(&mut install);
    ok(&body)
}

pub async fn create_agent_token(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    if let Err(response) = require_viewer(&state, &headers).await {
        return response;
    }
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("MCP client")
        .to_string();
    let store = state.store.clone();
    match blocking(move || store.create_direct_agent_token(&name)).await {
        Ok(Ok(created)) => no_store(json_response(
            StatusCode::CREATED,
            &json!({
                "id": created.id,
                "name": created.name,
                "token": created.token,
                "expires_at": created.expires_at,
                "expires_in_days": AGENT_IDLE_SECONDS / DAY,
            }),
        )),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn revoke_agent(State(state): State<AppState>, Path(grant_id): Path<String>, headers: HeaderMap) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    if let Err(response) = require_viewer(&state, &headers).await {
        return response;
    }
    let store = state.store.clone();
    match blocking(move || store.revoke_agent_grant(&grant_id)).await {
        Ok(Ok(revoked)) => ok(&json!({"revoked": revoked})),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

const EXPIRED: &str = "This sign-in request expired or was already answered. Start the sign-in again from your agent.";

pub async fn connect_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = require_viewer(&state, &headers).await {
        return response;
    }
    let details = match state.oauth.clone() {
        Some(oauth) => blocking(move || oauth.pending(&request_id)).await.ok().flatten(),
        None => None,
    };
    match details {
        Some(details) => ok(&details),
        None => failure(StatusCode::NOT_FOUND, EXPIRED),
    }
}

pub async fn connect_decision(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if let Err(response) = refuse_cross_site(&headers) {
        return response;
    }
    if let Err(response) = require_viewer(&state, &headers).await {
        return response;
    }
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return failure(StatusCode::BAD_REQUEST, &message),
    };
    let Some(allow) = body.get("allow").and_then(Value::as_bool) else {
        return failure(StatusCode::BAD_REQUEST, "Choose allow or deny.");
    };
    let decision = match state.oauth.clone() {
        Some(oauth) => match blocking(move || oauth.decide(&request_id, allow)).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(problem)) => return internal(problem),
            Err(join) => return internal(join),
        },
        None => None,
    };
    match decision {
        Some(decision) if decision.handed_off => ok(&json!({"redirect": decision.redirect, "handed_off": true})),
        Some(decision) => ok(&json!({"redirect": decision.redirect})),
        None => failure(StatusCode::NOT_FOUND, EXPIRED),
    }
}

fn file_size(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0)
}

/// Server runtime, storage and data statistics for the Server screen.
pub async fn stats(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let viewer = match require_viewer(&state, &headers).await {
        Ok(viewer) => viewer,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let running = state.control.is_running();
    let uptime_seconds = state.control.uptime_seconds();
    let started_at = state.control.started_utc();
    let requests = state.requests.load(std::sync::atomic::Ordering::Relaxed);
    let settings = state.settings.clone();
    let desktop_backend = matches!(viewer, Viewer::Desktop)
        .then(|| state.desktop.as_ref().map(|mode| mode.backend().clone()))
        .flatten();
    let desktop_mode = desktop_backend.is_some();
    match blocking(move || -> Result<Value, StoreError> {
        let counts = store.stats()?;
        let desktop_info = desktop_backend.as_ref().map(|backend| backend.info());
        let run_in_background = desktop_info
            .as_ref()
            .and_then(|info| info["run_in_background"].as_bool())
            .unwrap_or(true);
        let launch_at_login = desktop_info
            .as_ref()
            .and_then(|info| info["launch_at_login"].as_bool())
            .unwrap_or(false);
        let update = desktop_backend.as_ref().map(|backend| backend.update_status());
        let db_path = store.path();
        let db_main = file_size(db_path);
        let db_wal = file_size(&std::path::PathBuf::from(format!("{}-wal", db_path.display())));
        let db_shm = file_size(&std::path::PathBuf::from(format!("{}-shm", db_path.display())));
        let database_bytes = db_main + db_wal + db_shm;
        let data_dir = db_path.parent();
        let log_bytes = data_dir.map_or(0, |dir| file_size(&dir.join("relay-hub.log")));
        let config_bytes = data_dir.map_or(0, |dir| file_size(&dir.join("config.json")));
        let mut backups_count: u64 = 0;
        let mut backups_bytes: u64 = 0;
        if let Some(backups_dir) = data_dir.map(|dir| dir.join("backups"))
            && let Ok(entries) = std::fs::read_dir(backups_dir)
        {
            for entry in entries.flatten() {
                if let Ok(metadata) = entry.metadata()
                    && metadata.is_file()
                {
                    backups_count += 1;
                    backups_bytes += metadata.len();
                }
            }
        }
        let total_storage_bytes = database_bytes + log_bytes + config_bytes + backups_bytes;
        Ok(json!({
            "version": crate::VERSION,
            "desktop": desktop_mode,
            "running": running,
            "run_in_background": run_in_background,
            "launch_at_login": launch_at_login,
            "update": update,
            "uptime_seconds": uptime_seconds,
            "started_at": started_at,
            "requests": requests,
            "port": settings.port,
            "local_url": format!("http://127.0.0.1:{}", settings.port),
            "public_url": settings.public_url,
            "time_zone": settings.timezone,
            "storage": {
                "database_bytes": database_bytes,
                "database_main_bytes": db_main,
                "wal_bytes": db_wal,
                "log_bytes": log_bytes,
                "backups_count": backups_count,
                "backups_bytes": backups_bytes,
                "total_bytes": total_storage_bytes,
            },
            "records": {
                "total": counts.total_records(),
                "samples": counts.samples,
                "categories": counts.categories,
                "workouts": counts.workouts,
                "food_entries": counts.food_entries,
                "daily_stats": counts.daily_stats,
                "data_types": counts.data_types,
                "uploads": counts.uploads,
                "last_upload_at": counts.last_upload_at,
            },
            "connections": {
                "devices": counts.devices,
                "agents": counts.agents,
                "web_sessions": counts.web_sessions,
                "pending_writes": counts.pending_writes,
                "total_writes": counts.total_writes,
            },
        }))
    })
    .await
    {
        Ok(Ok(value)) => ok(&value),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_web_file_is_served_with_its_type() {
        for name in [
            "index.html",
            "app.js",
            "app.css",
            "ui.js",
            "charts.js",
            "pixel.js",
            "icon.png",
            "atmosphere.jpg",
            "manifest.webmanifest",
        ] {
            assert!(ASSETS.contains_key(name), "{name}");
        }
    }

    #[test]
    fn web_ui_text_never_names_apple_health() {
        for (name, asset) in ASSETS.iter() {
            if asset.media_type.starts_with("text/") || asset.media_type.starts_with("application/") {
                assert!(
                    !String::from_utf8_lossy(asset.body)
                        .to_lowercase()
                        .contains("apple health"),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn cookies_are_read_from_every_header() {
        let mut headers = HeaderMap::new();
        headers.append(COOKIE, HeaderValue::from_static("a=1; __Host-relay-hub=rhw_x"));
        headers.append(COOKIE, HeaderValue::from_static("relay-hub-desktop=abc"));
        assert_eq!(cookie(&headers, COOKIE_NAME).as_deref(), Some("rhw_x"));
        assert_eq!(cookie(&headers, DESKTOP_COOKIE_NAME).as_deref(), Some("abc"));
        assert_eq!(cookie(&headers, "missing"), None);
    }
}
