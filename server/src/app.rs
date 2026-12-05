//! The HTTP application: MCP at `/mcp`, the Relay device API under `/v1`, the web UI at `/` and, with a public
//! address, agent sign-in (OAuth) and the coding-agent plugin at `/agents.git`.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{MatchedPath, Request, State};
use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::agents::{self, Repository};
use crate::config::Settings;
use crate::desktop::{self, DesktopMode};
use crate::device_api;
use crate::http::{BodyError, header, json_response, read_body, text};
use crate::mcp::{
    self, DEFAULT_NEGOTIATED_VERSION, INVALID_PARAMS, INVALID_REQUEST, PARSE_ERROR, SUPPORTED_PROTOCOL_VERSIONS,
};
use crate::oauth::{self, Caller, INVALID_TOKEN_DESCRIPTION, OAuth};
use crate::store::{Store, StoreError};
use crate::tools::ToolContext;
use crate::web;

/// MCP requests are small; the SDK limits them to 4 MiB.
pub const MCP_BODY_LIMIT: usize = 4 * 1024 * 1024;

/// Live run/stop switch shared between the embedded hub and the desktop app.
pub struct ServerControl {
    running: AtomicBool,
    started_at: StdMutex<Instant>,
    started_utc: StdMutex<String>,
}

impl ServerControl {
    pub fn new(started_utc: String) -> Arc<ServerControl> {
        Arc::new(ServerControl {
            running: AtomicBool::new(true),
            started_at: StdMutex::new(Instant::now()),
            started_utc: StdMutex::new(started_utc),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn set_running(&self, running: bool, now_utc: Option<String>) {
        let was_running = self.running.swap(running, Ordering::Relaxed);
        if running && !was_running {
            *self
                .started_at
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
            if let Some(utc) = now_utc {
                *self
                    .started_utc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = utc;
            }
        }
    }

    pub fn uptime_seconds(&self) -> u64 {
        if !self.is_running() {
            return 0;
        }
        self.started_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .elapsed()
            .as_secs()
    }

    pub fn started_utc(&self) -> String {
        self.started_utc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Shared by every request.
pub struct HubState {
    pub settings: Arc<Settings>,
    pub store: Arc<Store>,
    pub tools: ToolContext,
    pub oauth: Option<Arc<OAuth>>,
    pub repository: Option<Arc<Repository>>,
    pub desktop: Option<DesktopMode>,
    pub control: Arc<ServerControl>,
    pub requests: AtomicU64,
}

impl HubState {
    /// A request made by the desktop app's own window, directly on its loopback address.
    pub fn is_local_desktop(&self, headers: &HeaderMap) -> bool {
        self.desktop.is_some() && desktop::is_local(headers, self.settings.port)
    }

    /// A request that both arrives directly on the desktop loopback address and proves the per-process desktop cookie.
    pub fn is_authenticated_desktop(&self, headers: &HeaderMap) -> bool {
        self.desktop.as_ref().is_some_and(|desktop| {
            desktop::is_local(headers, self.settings.port)
                && web::cookie(headers, web::DESKTOP_COOKIE_NAME).is_some_and(|token| desktop.accepts(&token))
        })
    }
}

pub type AppState = Arc<HubState>;

/// Run blocking work (SQLite, processes) off the async runtime.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    tokio::task::spawn_blocking(work).await
}

/// Builds the hub's router.
pub struct Hub {
    settings: Settings,
    store: Arc<Store>,
    desktop: Option<DesktopMode>,
    control: Option<Arc<ServerControl>>,
}

impl Hub {
    pub fn new(settings: Settings, store: Arc<Store>) -> Hub {
        Hub {
            settings,
            store,
            desktop: None,
            control: None,
        }
    }

    /// Open (and migrate) the database the settings name.
    pub fn open(settings: Settings) -> Result<Hub, StoreError> {
        let store = Arc::new(Store::open(&settings.database)?);
        Ok(Hub::new(settings, store))
    }

    pub fn desktop(mut self, desktop: DesktopMode) -> Hub {
        self.desktop = Some(desktop);
        self
    }

    pub fn control(mut self, control: Arc<ServerControl>) -> Hub {
        self.control = Some(control);
        self
    }

    pub fn store(&self) -> Arc<Store> {
        self.store.clone()
    }

    pub fn state(self) -> AppState {
        let settings = Arc::new(self.settings);
        let oauth = settings
            .public_url
            .as_deref()
            .map(|url| Arc::new(OAuth::new(url, &settings.mcp_token, self.store.clone())));
        let repository = settings
            .public_url
            .as_deref()
            .map(|url| Arc::new(Repository::build(&agents::plugin_files(url))));
        let started_utc = crate::time::iso_utc(self.store.now());
        let control = self.control.unwrap_or_else(|| ServerControl::new(started_utc));
        Arc::new(HubState {
            tools: ToolContext {
                store: self.store.clone(),
                settings: settings.clone(),
                actor: None,
            },
            settings,
            store: self.store,
            oauth,
            repository,
            desktop: self.desktop,
            control,
            requests: AtomicU64::new(0),
        })
    }

    pub fn router(self) -> Router {
        router(self.state())
    }
}

pub fn router(state: AppState) -> Router {
    let mut app = Router::new()
        .route("/healthz", get(device_api::healthz))
        // Device API
        .route("/v1/pair", post(device_api::pair))
        .route("/v1/device", get(device_api::status))
        .route("/v1/types", post(device_api::register_types))
        .route("/v1/health", post(device_api::upload))
        .route("/v1/writes/pull", post(device_api::pull))
        .route("/v1/writes/{write_id}/ack", post(device_api::ack))
        .route("/v1/dashboards", get(device_api::list_dashboards))
        .route("/v1/dashboards/{dashboard_id}", get(device_api::get_dashboard))
        // MCP
        .route("/mcp", post(mcp_post).get(mcp_get).delete(mcp_delete))
        .route("/mcp/", post(mcp_post).get(mcp_get).delete(mcp_delete))
        // Web UI
        .route("/", get(web::index))
        .route("/web/{name}", get(web::static_file))
        .route("/web/api/session", get(web::current_session))
        .route("/web/api/sign-in", post(web::sign_in))
        .route("/web/api/sign-out", post(web::sign_out))
        .route("/web/api/tools/{tool}", post(web::call_tool))
        .route("/web/api/stats", get(web::stats))
        .route("/web/api/agents", get(web::agents))
        .route("/web/api/agents/tokens", post(web::create_agent_token))
        .route("/web/api/agents/{grant_id}/revoke", post(web::revoke_agent))
        .route(
            "/web/api/connect/{request_id}",
            get(web::connect_request).post(web::connect_decision),
        );
    if state.desktop.is_some() {
        app = app
            .route("/desktop/bootstrap", get(desktop::bootstrap))
            .route("/web/api/desktop", get(desktop::overview))
            .route("/web/api/desktop/tailscale", get(desktop::tailscale))
            .route("/web/api/desktop/tailscale/serve", post(desktop::enable_serve))
            .route("/web/api/desktop/pairing-code", post(desktop::pairing_code))
            .route("/web/api/desktop/devices", get(desktop::devices))
            .route(
                "/web/api/desktop/devices/{device_id}/revoke",
                post(desktop::revoke_device),
            )
            .route("/web/api/desktop/browser-sign-in", post(desktop::browser_sign_in))
            .route("/web/api/desktop/open-data-folder", post(desktop::open_data_folder))
            .route("/web/api/desktop/backup", post(desktop::backup))
            .route("/web/api/desktop/timezone", post(desktop::set_timezone))
            .route("/web/api/desktop/open-url", post(desktop::open_url))
            .route("/web/api/desktop/copy", post(desktop::copy))
            .route("/web/api/desktop/restart", post(desktop::restart))
            .route("/web/api/desktop/stop", post(desktop::stop_server))
            .route("/web/api/desktop/start", post(desktop::start_server))
            .route("/web/api/desktop/background", post(desktop::set_run_in_background))
            .route("/web/api/desktop/autostart", post(desktop::set_launch_at_login))
            .route("/web/api/desktop/updates", get(desktop::update_status))
            .route("/web/api/desktop/updates/check", post(desktop::check_update))
            .route("/web/api/desktop/updates/install", post(desktop::install_update))
            .route("/web/api/desktop/quit", post(desktop::quit_app))
            .route("/web/api/desktop/window/minimize", post(desktop::minimize_window))
            .route("/web/api/desktop/window/close", post(desktop::close_window))
            .route("/web/api/desktop/window/drag", post(desktop::start_dragging))
            .route(
                "/web/api/oauth-handoff/{handoff_id}",
                get(desktop::oauth_handoff_status),
            )
            .route(
                "/web/api/oauth-handoff/{handoff_id}/focus",
                post(desktop::oauth_handoff_focus),
            )
            .route("/web/api/desktop/clients", get(desktop::mcp_clients))
            .route(
                "/web/api/desktop/clients/{client_id}/install",
                post(desktop::install_mcp_client),
            )
            .route(
                "/web/api/desktop/clients/{client_id}/uninstall",
                post(desktop::uninstall_mcp_client),
            );
    }
    if state.oauth.is_some() {
        let preflight_get = || async { oauth::preflight("GET, OPTIONS") };
        let preflight_post = || async { oauth::preflight("POST, OPTIONS") };
        app = app
            .route(
                "/.well-known/oauth-authorization-server",
                get(oauth::authorization_server).options(preflight_get),
            )
            .route(
                "/.well-known/oauth-protected-resource",
                get(oauth::protected_resource).options(preflight_get),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(oauth::protected_resource).options(preflight_get),
            )
            .route("/register", post(oauth::register).options(preflight_post))
            .route("/authorize", get(oauth::authorize_get).post(oauth::authorize_post))
            .route("/token", post(oauth::token).options(preflight_post))
            .route("/revoke", post(oauth::revoke).options(preflight_post));
    }
    if state.repository.is_some() {
        app = app
            .route(agents::REPOSITORY, get(agents::landing))
            .route("/agents.git/info/refs", get(agents::refs))
            .route("/agents.git/git-upload-pack", post(agents::upload_pack));
    }
    let mut app = app.fallback(|| async { crate::http::not_found() });
    if !state.settings.tailscale_logins.is_empty() {
        app = app.layer(middleware::from_fn_with_state(
            state.clone(),
            device_api::tailnet_identity,
        ));
    }
    app.layer(middleware::from_fn_with_state(state.clone(), gate_stopped))
        .layer(middleware::from_fn_with_state(state.clone(), log_requests))
        .with_state(state)
}

/// When the user stops the server from the desktop app, refuse all external/iPhone/MCP/healthz traffic while keeping
/// the local desktop dashboard and its control endpoints reachable so the user can start the server again.
async fn gate_stopped(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.control.is_running() {
        return next.run(request).await;
    }
    let path = request.uri().path();
    let local_ui = state.is_local_desktop(request.headers())
        && (path == "/" || path.starts_with("/web/") || path == "/desktop/bootstrap");
    if local_ui {
        return next.run(request).await;
    }
    if path == "/healthz" {
        return json_response(StatusCode::SERVICE_UNAVAILABLE, &json!({"status": "stopped"}));
    }
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &json!({"error": "Relay Hub is stopped. Start it from the Relay Hub desktop app."}),
    )
}

/// One line per request: method, route, status and time. Query strings carry OAuth codes, so they are never logged.
async fn log_requests(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.extensions().get::<MatchedPath>().map_or_else(
        || request.uri().path().to_string(),
        |matched| matched.as_str().to_string(),
    );
    if path != "/healthz" {
        state.requests.fetch_add(1, Ordering::Relaxed);
    }
    let started = Instant::now();
    let response = next.run(request).await;
    let status = response.status().as_u16();
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    // Health checks arrive every 30 seconds; keep them out of the normal log.
    if path == "/healthz" {
        tracing::debug!(target: "relay_hub::http", "{method} {path} {status} {elapsed:.1}ms");
    } else {
        tracing::info!(target: "relay_hub::http", "{method} {path} {status} {elapsed:.1}ms");
    }
    response
}

fn mcp_error(status: StatusCode, code: i64, message: &str) -> Response {
    json_response(status, &mcp::error_response(json!("server-error"), code, message))
}

/// The 401 MCP clients react to: without a token, a bare challenge that points OAuth clients at the resource
/// metadata; with a wrong one, an `invalid_token` error.
fn unauthorized(state: &AppState, presented: bool) -> Response {
    let metadata = state.oauth.as_ref().map(|oauth| oauth.resource_metadata_url());
    if !presented {
        let challenge = match &metadata {
            Some(url) => format!("Bearer resource_metadata=\"{url}\""),
            None => "Bearer".into(),
        };
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        if let Ok(value) = HeaderValue::from_str(&challenge) {
            response.headers_mut().insert(WWW_AUTHENTICATE, value);
        }
        return response;
    }
    let mut parts = vec![
        "error=\"invalid_token\"".to_string(),
        format!("error_description=\"{INVALID_TOKEN_DESCRIPTION}\""),
    ];
    if let Some(url) = metadata {
        parts.push(format!("resource_metadata=\"{url}\""));
    }
    let mut response = json_response(
        StatusCode::UNAUTHORIZED,
        &json!({"error": "invalid_token", "error_description": INVALID_TOKEN_DESCRIPTION}),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", parts.join(", "))) {
        response.headers_mut().insert(WWW_AUTHENTICATE, value);
    }
    response
}

/// Accept the static MCP token (compared in constant time) and, with OAuth on, approved agents' access tokens.
async fn authenticate_mcp(state: &AppState, headers: &HeaderMap) -> Result<Caller, Response> {
    let Some(value) = header(headers, AUTHORIZATION.as_str()) else {
        return Err(unauthorized(state, headers.contains_key(AUTHORIZATION)));
    };
    let token = match value.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("bearer ") => value[7..].to_string(),
        _ => return Err(unauthorized(state, true)),
    };
    if let Some(oauth) = state.oauth.clone() {
        return match blocking(move || oauth.verify(&token)).await {
            Ok(Ok(Some(caller))) => Ok(caller),
            Ok(Ok(None)) => Err(unauthorized(state, true)),
            Ok(Err(problem)) => {
                tracing::error!("could not check an MCP token: {problem}");
                Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
            Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        };
    }
    let expected = state.settings.mcp_token.as_bytes();
    if !expected.is_empty() && crate::secrets::constant_time_eq(token.as_bytes(), expected) {
        return Ok(Caller::StaticToken);
    }
    if token.starts_with("rha_") {
        let store = state.store.clone();
        return match blocking(move || store.authenticate_agent(&token)).await {
            Ok(Ok(Some(grant))) => Ok(Caller::Agent(grant)),
            Ok(Ok(None)) => Err(unauthorized(state, true)),
            Ok(Err(problem)) => {
                tracing::error!("could not check an MCP token: {problem}");
                Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
            Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        };
    }
    Err(unauthorized(state, true))
}

/// MCP Streamable HTTP DNS-rebinding defense: if a browser sends `Origin`, allow only loopback or this hub's origin.
fn allowed_mcp_origin(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = header(headers, ORIGIN.as_str()) else {
        return true;
    };
    if let Some(public) = state.settings.public_url.as_deref()
        && origin.eq_ignore_ascii_case(public)
    {
        return true;
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && match url.host() {
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(address)) => address == std::net::Ipv4Addr::LOCALHOST,
            Some(url::Host::Ipv6(address)) => address == std::net::Ipv6Addr::LOCALHOST,
            None => false,
        }
}

async fn mcp_post(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    if !allowed_mcp_origin(&state, &headers) {
        return text(StatusCode::FORBIDDEN, "Origin not allowed");
    }
    let caller = match authenticate_mcp(&state, &headers).await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let content_type = header(&headers, CONTENT_TYPE.as_str()).unwrap_or_default();
    if !content_type.to_ascii_lowercase().starts_with("application/json") {
        return text(StatusCode::BAD_REQUEST, "Invalid Content-Type header");
    }
    let accepts_json = header(&headers, ACCEPT.as_str())
        .unwrap_or_default()
        .split(',')
        .any(|media_type| media_type.trim().starts_with("application/json"));
    if !accepts_json {
        return mcp_error(
            StatusCode::NOT_ACCEPTABLE,
            INVALID_REQUEST,
            "Not Acceptable: Client must accept application/json",
        );
    }
    let body = match read_body(&headers, body, MCP_BODY_LIMIT).await {
        Ok(body) => body,
        Err(BodyError::TooLarge) => return text(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
        Err(BodyError::Unreadable) => {
            return mcp_error(StatusCode::BAD_REQUEST, PARSE_ERROR, "Parse error: unreadable body");
        }
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => return mcp_error(StatusCode::BAD_REQUEST, PARSE_ERROR, &format!("Parse error: {error}")),
    };
    let message = match mcp::classify(&value) {
        Ok(message) => message,
        Err(problem) => {
            return mcp_error(
                StatusCode::BAD_REQUEST,
                INVALID_PARAMS,
                &format!("Validation error: {problem}"),
            );
        }
    };
    let (id, method, params) = match message {
        mcp::Message::Request { id, method, params } => (id, method, params),
        mcp::Message::Notification | mcp::Message::Response => {
            let mut response = StatusCode::ACCEPTED.into_response();
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            return response;
        }
    };
    if method != "initialize" {
        let version = header(&headers, "mcp-protocol-version").unwrap_or(DEFAULT_NEGOTIATED_VERSION);
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
            return mcp_error(
                StatusCode::BAD_REQUEST,
                INVALID_REQUEST,
                &format!(
                    "Bad Request: Unsupported protocol version: {version}. Supported versions: {}",
                    SUPPORTED_PROTOCOL_VERSIONS.join(", ")
                ),
            );
        }
    }
    let actor = match caller {
        Caller::StaticToken => "MCP token".to_string(),
        Caller::Agent(grant) => grant.name,
    };
    let context = state.tools.with_actor(actor);
    match blocking(move || mcp::handle_request(&context, id, &method, &params)).await {
        Ok(response) => json_response(StatusCode::OK, &response),
        Err(_) => mcp_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            mcp::INTERNAL_ERROR,
            "Error processing request",
        ),
    }
}

/// Stateless JSON responses: there is no event stream to open.
async fn mcp_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authenticate_mcp(&state, &headers).await {
        return response;
    }
    let mut response = text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
    response
        .headers_mut()
        .insert("allow", HeaderValue::from_static("DELETE, POST"));
    response
}

async fn mcp_delete(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authenticate_mcp(&state, &headers).await {
        return response;
    }
    mcp_error(
        StatusCode::METHOD_NOT_ALLOWED,
        INVALID_REQUEST,
        "Method Not Allowed: Session termination not supported",
    )
}

/// Serve the router on `listener` until `shutdown` completes, then finish open requests.
pub async fn serve(
    listener: tokio::net::TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}
