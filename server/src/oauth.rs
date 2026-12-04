//! Agent sign-in: the hub is its own OAuth 2.1 authorization server for MCP clients such as Claude Code and Codex.
//!
//! An agent registers itself (dynamic client registration) and sends the user's browser to `/authorize`. The hub
//! forwards the browser to the web UI, where the signed-in user approves or denies the agent. Approval creates one
//! revocable agent grant with opaque, rotating tokens; only their hashes are stored. Agents may only return to the
//! computer they run on (loopback redirect URIs), and the static MCP token keeps working for clients configured with
//! it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    AUTHORIZATION, CACHE_CONTROL, LOCATION, ORIGIN, PRAGMA,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use indexmap::IndexMap;
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::app::{AppState, blocking};
use crate::http::{BodyError, form_fields, header, json_response, read_body, urlencode};
use crate::secrets::{self, constant_time_eq, hash_secret};
use crate::store::{AGENT_ACCESS_LIFETIME_SECONDS, Grant, Store};
use crate::time::add_seconds;

pub const SCOPE: &str = "relay";
/// The user has this long to approve an agent in the browser, and the agent this long to redeem the code.
pub const REQUEST_SECONDS: i64 = 10 * 60;
pub const CODE_SECONDS: i64 = 5 * 60;
/// Anyone who can reach the hub can start a sign-in; only this many wait for an answer at once.
pub const MAX_PENDING: usize = 100;
const FORM_LIMIT: usize = 64 * 1024;
const MCP_PROTOCOL_VERSION_HEADER: &str = "mcp-protocol-version";
pub const INVALID_TOKEN_DESCRIPTION: &str = "Authentication failed. The provided bearer token is invalid, expired, or \
     no longer recognized by the server. To resolve: clear authentication tokens in your MCP client and reconnect. \
     Your client should automatically re-register and obtain new tokens.";

/// An agent's sign-in waiting for the user's answer in the web UI.
#[derive(Clone, Debug)]
struct Pending {
    client_id: String,
    name: String,
    redirect_uri: String,
    redirect_uri_provided_explicitly: bool,
    scopes: Option<Vec<String>>,
    code_challenge: String,
    state: Option<String>,
    resource: Option<String>,
    expires_at: Timestamp,
}

#[derive(Clone, Debug)]
struct AuthorizationCode {
    client_id: String,
    scopes: Vec<String>,
    expires_at: Timestamp,
    code_challenge: String,
    redirect_uri: String,
    redirect_uri_provided_explicitly: bool,
    resource: Option<String>,
}

struct DesktopHandoff {
    request_id: String,
    name: String,
    returns_to: String,
    created_at: Timestamp,
    expires_at: Timestamp,
    last_poll_at: Option<Timestamp>,
    redirect: Option<String>,
}

/// Outcome of approving or denying an OAuth request.
pub struct Decision {
    pub redirect: String,
    /// True when the initiating browser tab is waiting on a desktop handoff and will receive `redirect`.
    pub handed_off: bool,
}

#[derive(Default)]
struct Requests {
    pending: IndexMap<String, Pending>,
    codes: HashMap<String, AuthorizationCode>,
    handoffs: IndexMap<String, DesktopHandoff>,
}

/// The authorization server's state. Requests and codes are short-lived and single-use, so memory is enough: a
/// restart only means trying again.
pub struct OAuth {
    public_url: String,
    resource: String,
    static_token: Vec<u8>,
    store: Arc<Store>,
    requests: Mutex<Requests>,
}

/// A registered client, as stored at registration.
#[derive(Clone, Debug)]
pub struct Client {
    pub client_id: String,
    pub metadata: Map<String, Value>,
}

impl Client {
    fn string(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).and_then(Value::as_str)
    }

    fn strings(&self, key: &str) -> Vec<String> {
        self.metadata
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn redirect_uris(&self) -> Vec<String> {
        self.strings("redirect_uris")
    }

    fn grant_types(&self) -> Vec<String> {
        match self.metadata.get("grant_types") {
            Some(Value::Array(_)) => self.strings("grant_types"),
            _ => vec!["authorization_code".into(), "refresh_token".into()],
        }
    }

    /// The name the agent gave itself, such as "Claude Code (relay-hub)".
    pub fn display_name(&self) -> String {
        display_name(self.string("client_name"))
    }

    fn validate_scope(&self, requested: Option<&str>) -> Result<Option<Vec<String>>, String> {
        let Some(requested) = requested else { return Ok(None) };
        let allowed: Vec<&str> = self
            .string("scope")
            .map(|scope| scope.split(' ').collect())
            .unwrap_or_default();
        let scopes: Vec<String> = requested.split(' ').map(str::to_string).collect();
        for scope in &scopes {
            if !allowed.contains(&scope.as_str()) {
                return Err(format!("Client was not registered with scope {scope}"));
            }
        }
        Ok(Some(scopes))
    }

    fn validate_redirect_uri(&self, redirect_uri: Option<&str>) -> Result<String, String> {
        let registered = self.redirect_uris();
        match redirect_uri {
            Some(uri) if registered.iter().any(|known| known == uri) => Ok(uri.to_string()),
            Some(uri) => Err(format!("Redirect URI '{uri}' not registered for client")),
            None if registered.len() == 1 => Ok(registered[0].clone()),
            None => Err("redirect_uri must be specified when client has multiple registered URIs".into()),
        }
    }
}

pub fn display_name(client_name: Option<&str>) -> String {
    let name = client_name
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = crate::pyjson::clip(&name, 80);
    if name.is_empty() { "MCP client".into() } else { name }
}

/// Normalize a URL as pydantic's `AnyUrl` (the WHATWG URL standard) does, or explain why it is not one.
fn normalize_url(text: &str) -> Result<String, String> {
    url::Url::parse(text)
        .map(|url| url.to_string())
        .map_err(|error| format!("Input should be a valid URL, {error}"))
}

/// Agents may return to a loopback address on the user's own computer, without fragments or embedded credentials.
pub fn is_loopback(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri) else { return false };
    url.scheme() == "http"
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && match url.host() {
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(address)) => address == std::net::Ipv4Addr::LOCALHOST,
            Some(url::Host::Ipv6(address)) => address == std::net::Ipv6Addr::LOCALHOST,
            None => false,
        }
}

/// Hosted or tailnet connectors may also return to an `https://` callback without fragments or embedded credentials.
pub fn is_https_redirect(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri) else { return false };
    url.scheme() == "https"
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host().is_some()
}

pub fn is_allowed_redirect(uri: &str) -> bool {
    is_loopback(uri) || is_https_redirect(uri)
}

/// `scheme://host:port` of a redirect, as the approval page shows where the browser returns.
fn netloc(uri: &str) -> String {
    let rest = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default().to_string()
}

/// Add query parameters to a redirect URI, keeping any it already has (`construct_redirect_uri`).
pub fn redirect_with(base: &str, params: &[(&str, Option<&str>)]) -> String {
    let (without_fragment, fragment) = match base.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (base, None),
    };
    let (path, query) = without_fragment.split_once('?').unwrap_or((without_fragment, ""));
    let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    for (key, value) in params {
        if let Some(value) = value {
            pairs.push(((*key).to_string(), (*value).to_string()));
        }
    }
    let borrowed: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let mut out = format!("{path}?{}", urlencode(&borrowed));
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// RFC 7636 §4.1: 43 to 128 unreserved characters (`[A-Za-z0-9\-._~]`).
fn valid_pkce_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

fn no_store_headers(response: &mut Response, pragma: bool) {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if pragma {
        response
            .headers_mut()
            .insert(PRAGMA, HeaderValue::from_static("no-cache"));
    }
}

fn oauth_error(status: StatusCode, error: &str, description: Option<&str>) -> Response {
    let mut body = Map::new();
    body.insert("error".into(), json!(error));
    body.insert("error_description".into(), json!(description));
    json_response(status, &Value::Object(body))
}

fn token_error(status: StatusCode, error: &str, description: &str) -> Response {
    let mut response = oauth_error(status, error, Some(description));
    no_store_headers(&mut response, true);
    response
}

fn redirect(location: &str) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(LOCATION, value);
    }
    no_store_headers(&mut response, false);
    response
}

/// Allow browser-based MCP clients to call the OAuth endpoints, as the MCP SDK does.
pub fn with_cors(headers: &HeaderMap, mut response: Response) -> Response {
    if headers.contains_key(ORIGIN) {
        response
            .headers_mut()
            .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    response
}

pub fn preflight(methods: &'static str) -> Response {
    let mut response = StatusCode::OK.into_response();
    let headers = response.headers_mut();
    headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static(methods));
    headers.insert(
        ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(MCP_PROTOCOL_VERSION_HEADER),
    );
    headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    response
}

/// Who called `/mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The static MCP token.
    StaticToken,
    /// An approved agent.
    Agent(Grant),
}

impl OAuth {
    pub fn new(public_url: &str, static_token: &str, store: Arc<Store>) -> OAuth {
        OAuth {
            public_url: public_url.to_string(),
            resource: format!("{public_url}/mcp"),
            static_token: static_token.as_bytes().to_vec(),
            store,
            requests: Mutex::new(Requests::default()),
        }
    }

    pub fn public_url(&self) -> &str {
        &self.public_url
    }

    pub fn resource_metadata_url(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource/mcp", self.public_url)
    }

    fn lock(&self) -> MutexGuard<'_, Requests> {
        // A panic while holding the lock cannot leave these maps inconsistent, so keep serving.
        self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn prune(&self, requests: &mut Requests) {
        let now = self.store.now();
        requests.pending.retain(|_, request| request.expires_at >= now);
        requests.codes.retain(|_, code| code.expires_at >= now);
        requests.handoffs.retain(|_, handoff| handoff.expires_at >= now);
    }

    fn client(&self, client_id: &str) -> Option<Client> {
        let metadata = self.store.oauth_client(client_id).ok().flatten()?;
        match serde_json::from_str::<Value>(&metadata) {
            Ok(Value::Object(metadata)) => Some(Client {
                client_id: client_id.to_string(),
                metadata,
            }),
            _ => None,
        }
    }

    /// What the approval page shows: the agent's own name, where the browser returns, and whether it is remote HTTPS.
    pub fn pending(&self, request_id: &str) -> Option<Value> {
        let mut requests = self.lock();
        self.prune(&mut requests);
        let request = requests.pending.get(request_id)?;
        let expires_in = request.expires_at.duration_since(self.store.now()).as_secs();
        Some(json!({
            "name": request.name,
            "returns_to": netloc(&request.redirect_uri),
            "remote": !is_loopback(&request.redirect_uri),
            "expires_in": expires_in,
        }))
    }

    /// Register a browser-to-desktop handoff for a pending request. Returns a 192-bit capability token.
    pub fn register_desktop_handoff(&self, request_id: &str) -> Option<String> {
        let handoff_id = secrets::token_urlsafe24().ok()?;
        let mut requests = self.lock();
        self.prune(&mut requests);
        let (name, returns_to, expires_at) = {
            let request = requests.pending.get(request_id)?;
            (request.name.clone(), netloc(&request.redirect_uri), request.expires_at)
        };
        let now = self.store.now();
        while requests.handoffs.len() >= MAX_PENDING {
            requests.handoffs.shift_remove_index(0);
        }
        requests.handoffs.insert(
            handoff_id.clone(),
            DesktopHandoff {
                request_id: request_id.to_string(),
                name,
                returns_to,
                created_at: now,
                expires_at,
                last_poll_at: None,
                redirect: None,
            },
        );
        Some(handoff_id)
    }

    /// Poll a browser handoff: returns pending details, or consumes and returns the final redirect once answered.
    pub fn handoff_status(&self, handoff_id: &str) -> Option<Value> {
        let mut requests = self.lock();
        self.prune(&mut requests);
        let now = self.store.now();
        if let Some(handoff) = requests.handoffs.get(handoff_id)
            && handoff.redirect.is_some()
        {
            let completed = requests.handoffs.shift_remove(handoff_id)?;
            return Some(json!({
                "status": "done",
                "redirect": completed.redirect?,
            }));
        }
        let request_id = requests.handoffs.get(handoff_id)?.request_id.clone();
        if !requests.pending.contains_key(&request_id) {
            requests.handoffs.shift_remove(handoff_id);
            return None;
        }
        let handoff = requests.handoffs.get_mut(handoff_id)?;
        handoff.last_poll_at = Some(now);
        Some(json!({
            "status": "pending",
            "name": handoff.name,
            "returns_to": handoff.returns_to,
        }))
    }

    /// The pending OAuth request behind a handoff, so the browser can ask Relay Hub to come to the front.
    pub fn handoff_request_id(&self, handoff_id: &str) -> Option<String> {
        let mut requests = self.lock();
        self.prune(&mut requests);
        let request_id = requests.handoffs.get(handoff_id)?.request_id.clone();
        requests.pending.contains_key(&request_id).then_some(request_id)
    }

    /// Approve or deny a request once. Returns where to send the browser: back to the agent.
    pub fn decide(&self, request_id: &str, allow: bool) -> Result<Option<Decision>, secrets::RandomUnavailable> {
        let mut requests = self.lock();
        self.prune(&mut requests);
        let Some(request) = requests.pending.shift_remove(request_id) else {
            return Ok(None);
        };
        let redirect_url = if !allow {
            redirect_with(
                &request.redirect_uri,
                &[
                    ("error", Some("access_denied")),
                    ("error_description", Some("Denied on the Relay Hub.")),
                    ("state", request.state.as_deref()),
                ],
            )
        } else {
            let code = secrets::token_urlsafe32()?;
            requests.codes.insert(
                hash_secret(&code),
                AuthorizationCode {
                    client_id: request.client_id,
                    scopes: request.scopes.unwrap_or_else(|| vec![SCOPE.into()]),
                    expires_at: add_seconds(self.store.now(), CODE_SECONDS),
                    code_challenge: request.code_challenge,
                    redirect_uri: request.redirect_uri.clone(),
                    redirect_uri_provided_explicitly: request.redirect_uri_provided_explicitly,
                    resource: request.resource,
                },
            );
            redirect_with(
                &request.redirect_uri,
                &[("code", Some(code.as_str())), ("state", request.state.as_deref())],
            )
        };
        let now = self.store.now();
        let mut handed_off = false;
        let handoff_key = requests
            .handoffs
            .iter()
            .find(|(_, handoff)| handoff.request_id == request_id)
            .map(|(key, _)| key.clone());
        if let Some(key) = handoff_key
            && let Some(handoff) = requests.handoffs.get_mut(&key)
        {
            let active = handoff
                .last_poll_at
                .is_some_and(|seen| now.duration_since(seen).as_secs() <= 5)
                || now.duration_since(handoff.created_at).as_secs() <= 8;
            if active {
                handoff.redirect = Some(redirect_url.clone());
                handoff.expires_at = add_seconds(now, 60);
                handed_off = true;
            } else {
                requests.handoffs.shift_remove(&key);
            }
        }
        Ok(Some(Decision {
            redirect: redirect_url,
            handed_off,
        }))
    }

    /// Check an access token for `/mcp`: the static token, or an approved agent's current access token.
    pub fn verify(&self, token: &str) -> Result<Option<Caller>, crate::store::StoreError> {
        if !self.static_token.is_empty() && constant_time_eq(token.as_bytes(), &self.static_token) {
            return Ok(Some(Caller::StaticToken));
        }
        if !token.starts_with("rha_") {
            return Ok(None);
        }
        Ok(self.store.authenticate_agent(token)?.map(Caller::Agent))
    }
}

// Metadata

pub fn authorization_server_metadata(public_url: &str) -> Value {
    json!({
        "issuer": format!("{public_url}/"),
        "authorization_endpoint": format!("{public_url}/authorize"),
        "token_endpoint": format!("{public_url}/token"),
        "registration_endpoint": format!("{public_url}/register"),
        "scopes_supported": [SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"],
        "revocation_endpoint": format!("{public_url}/revoke"),
        "revocation_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"],
        "code_challenge_methods_supported": ["S256"],
    })
}

pub fn protected_resource_metadata(public_url: &str) -> Value {
    json!({
        "resource": format!("{public_url}/mcp"),
        "authorization_servers": [format!("{public_url}/")],
        "scopes_supported": [SCOPE],
        "bearer_methods_supported": ["header"],
    })
}

fn oauth_state(state: &AppState) -> Option<Arc<OAuth>> {
    state.oauth.clone()
}

fn metadata_response(headers: &HeaderMap, value: &Value) -> Response {
    let mut response = json_response(StatusCode::OK, value);
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));
    with_cors(headers, response)
}

pub async fn authorization_server(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match oauth_state(&state) {
        Some(oauth) => metadata_response(&headers, &authorization_server_metadata(oauth.public_url())),
        None => crate::http::not_found(),
    }
}

pub async fn protected_resource(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match oauth_state(&state) {
        Some(oauth) => metadata_response(&headers, &protected_resource_metadata(oauth.public_url())),
        None => crate::http::not_found(),
    }
}

// Registration

const AUTH_METHODS: [&str; 4] = ["none", "client_secret_post", "client_secret_basic", "private_key_jwt"];
const URL_FIELDS: [&str; 5] = ["client_uri", "logo_uri", "tos_uri", "policy_uri", "jwks_uri"];

fn registration_error(error: &str, description: &str) -> Response {
    oauth_error(StatusCode::BAD_REQUEST, error, Some(description))
}

/// Validate client metadata like the MCP SDK's `OAuthClientMetadata`, returning the problems pydantic would list.
fn validate_metadata(body: &Value) -> Result<Map<String, Value>, String> {
    let Value::Object(object) = body else {
        return Err(": Input should be a valid dictionary or instance of OAuthClientMetadata".into());
    };
    let mut problems: Vec<String> = Vec::new();
    let mut clean = Map::new();
    match object.get("redirect_uris") {
        None => problems.push("redirect_uris: Field required".into()),
        Some(Value::Null) => {
            clean.insert("redirect_uris".into(), Value::Null);
        }
        Some(Value::Array(items)) if items.is_empty() => {
            problems.push("redirect_uris: List should have at least 1 item after validation, not 0".into());
        }
        Some(Value::Array(items)) => {
            let mut uris = Vec::new();
            for (index, item) in items.iter().enumerate() {
                match item.as_str().map(normalize_url) {
                    Some(Ok(uri)) => uris.push(json!(uri)),
                    Some(Err(message)) => problems.push(format!("redirect_uris.{index}: {message}")),
                    None => problems.push(format!("redirect_uris.{index}: URL input should be a string or URL")),
                }
            }
            clean.insert("redirect_uris".into(), Value::Array(uris));
        }
        Some(_) => problems.push("redirect_uris: Input should be a valid list".into()),
    }
    match object.get("token_endpoint_auth_method") {
        None | Some(Value::Null) => {}
        Some(Value::String(method)) if AUTH_METHODS.contains(&method.as_str()) => {
            clean.insert("token_endpoint_auth_method".into(), json!(method));
        }
        Some(_) => problems.push(format!(
            "token_endpoint_auth_method: Input should be {}",
            crate::ingest::quote_choices(&AUTH_METHODS)
        )),
    }
    for (key, default) in [
        ("grant_types", json!(["authorization_code", "refresh_token"])),
        ("response_types", json!(["code"])),
    ] {
        match object.get(key) {
            None => {
                clean.insert(key.into(), default);
            }
            Some(Value::Array(items)) if items.iter().all(Value::is_string) => {
                clean.insert(key.into(), Value::Array(items.clone()));
            }
            Some(_) => problems.push(format!("{key}: Input should be a valid list of strings")),
        }
    }
    for key in ["scope", "client_name", "software_id", "software_version"] {
        match object.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => {
                clean.insert(key.into(), json!(text));
            }
            Some(_) => problems.push(format!("{key}: Input should be a valid string")),
        }
    }
    for key in URL_FIELDS {
        match object.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if text.is_empty() => {}
            Some(Value::String(text)) => match url::Url::parse(text) {
                Ok(url) if matches!(url.scheme(), "http" | "https") => {
                    clean.insert(key.into(), json!(url.to_string()));
                }
                _ => problems.push(format!("{key}: Input should be a valid URL")),
            },
            Some(_) => problems.push(format!("{key}: URL input should be a string or URL")),
        }
    }
    match object.get("contacts") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.iter().all(Value::is_string) => {
            clean.insert("contacts".into(), Value::Array(items.clone()));
        }
        Some(_) => problems.push("contacts: Input should be a valid list of strings".into()),
    }
    if let Some(jwks) = object.get("jwks").filter(|value| !value.is_null()) {
        clean.insert("jwks".into(), jwks.clone());
    }
    if problems.is_empty() {
        Ok(clean)
    } else {
        Err(problems.join("\n"))
    }
}

/// The registration response and stored metadata, in the SDK's field order and without empty fields.
fn client_information(
    metadata: &Map<String, Value>,
    client_id: &str,
    secret: Option<&str>,
    issued_at: i64,
) -> Map<String, Value> {
    let mut out = Map::new();
    for key in [
        "redirect_uris",
        "token_endpoint_auth_method",
        "grant_types",
        "response_types",
        "scope",
        "client_name",
        "client_uri",
        "logo_uri",
        "contacts",
        "tos_uri",
        "policy_uri",
        "jwks_uri",
        "jwks",
        "software_id",
        "software_version",
    ] {
        if let Some(value) = metadata.get(key).filter(|value| !value.is_null()) {
            out.insert(key.into(), value.clone());
        }
    }
    out.insert("client_id".into(), json!(client_id));
    if let Some(secret) = secret {
        out.insert("client_secret".into(), json!(secret));
    }
    out.insert("client_id_issued_at".into(), json!(issued_at));
    out
}

pub async fn register(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Some(oauth) = oauth_state(&state) else {
        return crate::http::not_found();
    };
    let response = register_inner(oauth, &headers, body).await;
    with_cors(&headers, response)
}

async fn register_inner(oauth: Arc<OAuth>, headers: &HeaderMap, body: Body) -> Response {
    let body = match read_body(headers, body, FORM_LIMIT).await {
        Ok(bytes) => bytes,
        Err(BodyError::TooLarge) => return registration_error("invalid_client_metadata", "Request body is too large"),
        Err(BodyError::Unreadable) => {
            return registration_error("invalid_client_metadata", "Request body must be JSON");
        }
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return registration_error("invalid_client_metadata", "Request body must be JSON");
    };
    let mut metadata = match validate_metadata(&body) {
        Ok(metadata) => metadata,
        Err(description) => return registration_error("invalid_client_metadata", &description),
    };
    let method = metadata
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .unwrap_or("client_secret_post")
        .to_string();
    metadata.insert("token_endpoint_auth_method".into(), json!(method));
    let secret = if method == "none" {
        None
    } else {
        match secrets::token_hex32() {
            Ok(secret) => Some(secret),
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    };
    match metadata.get("scope").and_then(Value::as_str) {
        None => {
            metadata.insert("scope".into(), json!(SCOPE));
        }
        Some(scope) => {
            let invalid: Vec<&str> = scope
                .split_whitespace()
                .filter(|requested| *requested != SCOPE)
                .collect();
            if !invalid.is_empty() {
                return registration_error(
                    "invalid_client_metadata",
                    &format!("Requested scopes are not valid: {}", invalid.join(", ")),
                );
            }
        }
    }
    let list = |key: &str| -> Vec<String> {
        metadata
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let grant_types = list("grant_types");
    if !grant_types.iter().any(|grant| grant == "authorization_code")
        || !grant_types.iter().any(|grant| grant == "refresh_token")
    {
        return registration_error(
            "invalid_client_metadata",
            "grant_types must be authorization_code and refresh_token",
        );
    }
    if !list("response_types")
        .iter()
        .any(|response_type| response_type == "code")
    {
        return registration_error(
            "invalid_client_metadata",
            "response_types must include 'code' for authorization_code grant",
        );
    }
    // Prefer loopback URIs when a desktop app advertises both local and web fallbacks (such as Cursor); otherwise
    // allow `https://` callbacks for remote/tailnet connectors while still blocking plain non-localhost HTTP or custom schemes.
    let submitted = list("redirect_uris");
    let loopback: Vec<Value> = submitted
        .iter()
        .filter(|uri| is_loopback(uri))
        .cloned()
        .map(Value::String)
        .collect();
    let accepted: Vec<Value> = if !loopback.is_empty() {
        loopback
    } else {
        submitted
            .into_iter()
            .filter(|uri| is_https_redirect(uri))
            .map(Value::String)
            .collect()
    };
    if accepted.is_empty() {
        return registration_error(
            "invalid_redirect_uri",
            "Relay Hub accepts http://localhost, http://127.0.0.1, or https:// redirect URIs only.",
        );
    }
    metadata.insert("redirect_uris".into(), Value::Array(accepted));
    let Ok(client_id) = secrets::uuid4() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let issued_at = Timestamp::now().as_second();
    let information = client_information(&metadata, &client_id, secret.as_deref(), issued_at);
    let name = display_name(metadata.get("client_name").and_then(Value::as_str));
    let stored = serde_json::to_string(&information).unwrap_or_default();
    let store = oauth.store.clone();
    let id = client_id.clone();
    match blocking(move || store.save_oauth_client(&id, &name, &stored)).await {
        Ok(Ok(())) => json_response(StatusCode::CREATED, &Value::Object(information)),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

// Authorization

fn authorize_error_json(error: &str, description: &str, state: Option<&str>) -> Response {
    let mut body = Map::new();
    body.insert("error".into(), json!(error));
    body.insert("error_description".into(), json!(description));
    if let Some(state) = state {
        body.insert("state".into(), json!(state));
    }
    let mut response = json_response(StatusCode::BAD_REQUEST, &Value::Object(body));
    no_store_headers(&mut response, false);
    response
}

pub async fn authorize_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Vec<(String, String)>>,
) -> Response {
    let fields: IndexMap<String, String> = params.into_iter().collect();
    authorize(state, headers, fields).await
}

pub async fn authorize_post(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    match read_body(&headers, body, FORM_LIMIT).await {
        Ok(bytes) => authorize(state, headers, form_fields(&bytes)).await,
        Err(_) => authorize_error_json("invalid_request", "Request body is too large", None),
    }
}

async fn authorize(state: AppState, headers: HeaderMap, params: IndexMap<String, String>) -> Response {
    let Some(oauth) = oauth_state(&state) else {
        return crate::http::not_found();
    };
    let worker = oauth.clone();
    let request_id = match blocking(move || authorize_blocking(&worker, &params)).await {
        Ok(Ok(request_id)) => request_id,
        Ok(Err(response)) => return response,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if let Some(backend) = state.desktop.as_ref().map(|mode| mode.backend().clone())
        && !crate::web::has_viewer(&state, &headers).await
    {
        let page = format!("#/connect/{request_id}");
        let opened = blocking(move || backend.open_page(&page))
            .await
            .ok()
            .and_then(Result::ok)
            .is_some();
        if opened {
            let oauth_for_handoff = oauth.clone();
            let id_for_handoff = request_id.clone();
            if let Ok(Some(handoff_id)) =
                blocking(move || oauth_for_handoff.register_desktop_handoff(&id_for_handoff)).await
            {
                return redirect(&format!("{}/#/approve/{handoff_id}", oauth.public_url));
            }
        }
    }
    redirect(&format!("{}/#/connect/{request_id}", oauth.public_url))
}

fn authorize_blocking(oauth: &OAuth, params: &IndexMap<String, String>) -> Result<String, Response> {
    let get = |key: &str| params.get(key).map(String::as_str);
    let state = get("state");
    // Errors go back to the agent when its client and redirect URI are known; otherwise to the browser as JSON.
    let error_response = |error: &str, description: &str, client: Option<&Client>| -> Response {
        let client = client
            .cloned()
            .or_else(|| get("client_id").and_then(|id| oauth.client(id)));
        let redirect_uri = client.as_ref().and_then(|client| {
            let raw = match get("redirect_uri") {
                None => None,
                Some(uri) => Some(normalize_url(uri).ok()?),
            };
            client.validate_redirect_uri(raw.as_deref()).ok()
        });
        match redirect_uri {
            Some(uri) => redirect(&redirect_with(
                &uri,
                &[
                    ("error", Some(error)),
                    ("error_description", Some(description)),
                    ("state", state),
                ],
            )),
            None => authorize_error_json(error, description, state),
        }
    };

    // Validate the request as the SDK's AuthorizationRequest model does, listing every problem.
    let mut problems: Vec<String> = Vec::new();
    let mut unsupported_response_type = false;
    if get("client_id").is_none() {
        problems.push("client_id: Field required".into());
    }
    let redirect_uri = match get("redirect_uri") {
        None => None,
        Some(uri) => match normalize_url(uri) {
            Ok(uri) => Some(uri),
            Err(message) => {
                problems.push(format!("redirect_uri: {message}"));
                None
            }
        },
    };
    match get("response_type") {
        None => problems.push("response_type: Field required".into()),
        Some("code") => {}
        Some(_) => {
            problems.push("response_type: Input should be 'code'".into());
            unsupported_response_type = true;
        }
    }
    if get("code_challenge").is_none() {
        problems.push("code_challenge: Field required".into());
    }
    if let Some(method) = get("code_challenge_method")
        && method != "S256"
    {
        problems.push("code_challenge_method: Input should be 'S256'".into());
    }
    if !problems.is_empty() {
        let error = if unsupported_response_type {
            "unsupported_response_type"
        } else {
            "invalid_request"
        };
        return Err(error_response(error, &problems.join("\n"), None));
    }
    let (Some(client_id), Some(code_challenge)) = (get("client_id"), get("code_challenge")) else {
        return Err(error_response("invalid_request", "client_id: Field required", None));
    };
    let Some(client) = oauth.client(client_id) else {
        return Err(authorize_error_json(
            "invalid_request",
            &format!("Client ID '{client_id}' not found"),
            state,
        ));
    };
    let redirect_uri = match client.validate_redirect_uri(redirect_uri.as_deref()) {
        Ok(uri) => uri,
        Err(message) => return Err(authorize_error_json("invalid_request", &message, state)),
    };
    let scopes = match client.validate_scope(get("scope")) {
        Ok(scopes) => scopes,
        Err(message) => return Err(error_response("invalid_scope", &message, Some(&client))),
    };
    let resource = get("resource");
    if let Some(resource) = resource
        && ![oauth.resource.as_str(), oauth.public_url.as_str()].contains(&resource.trim_end_matches('/'))
    {
        return Err(error_response(
            "invalid_request",
            "This Relay Hub only issues tokens for its own MCP endpoint.",
            Some(&client),
        ));
    }
    if !is_allowed_redirect(&redirect_uri) {
        return Err(error_response(
            "invalid_request",
            "Redirect URI must be http://localhost, http://127.0.0.1, or https://.",
            Some(&client),
        ));
    }
    let Ok(request_id) = secrets::token_urlsafe24() else {
        return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
    };
    let mut requests = oauth.lock();
    oauth.prune(&mut requests);
    while requests.pending.len() >= MAX_PENDING {
        requests.pending.shift_remove_index(0);
    }
    requests.pending.insert(
        request_id.clone(),
        Pending {
            client_id: client.client_id.clone(),
            name: client.display_name(),
            redirect_uri,
            redirect_uri_provided_explicitly: get("redirect_uri").is_some(),
            scopes,
            code_challenge: code_challenge.to_string(),
            state: state.map(str::to_string),
            resource: resource.map(str::to_string),
            expires_at: add_seconds(oauth.store.now(), REQUEST_SECONDS),
        },
    );
    Ok(request_id)
}

// Client authentication for /token and /revoke

fn decode_basic_auth(headers: &HeaderMap) -> Result<Option<(String, String)>, String> {
    let Some(value) = header(headers, AUTHORIZATION.as_str()) else {
        return Ok(None);
    };
    let Some(encoded) = value.strip_prefix("Basic ") else {
        return Err("Missing or invalid Basic authentication in Authorization header".into());
    };
    let decoded = STANDARD
        .decode(encoded)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or("Invalid Basic authentication header")?;
    let (basic_id, secret) = decoded.split_once(':').ok_or("Invalid Basic authentication header")?;
    Ok(Some((percent_decode(basic_id), percent_decode(secret))))
}

fn authenticate_client(oauth: &OAuth, headers: &HeaderMap, form: &IndexMap<String, String>) -> Result<Client, String> {
    let form_client_id = form.get("client_id").filter(|id| !id.is_empty()).cloned();
    // RFC 6749 §2.3.1: clients using `client_secret_basic` may send `client_id` only in the Basic header.
    let basic = if headers.contains_key(AUTHORIZATION) {
        Some(decode_basic_auth(headers)?)
    } else {
        None
    };
    let client_id = match (&form_client_id, &basic) {
        (Some(id), _) => id.clone(),
        (None, Some(Some((basic_id, _)))) if !basic_id.is_empty() => basic_id.clone(),
        _ => return Err("Missing client_id".into()),
    };
    let client = oauth.client(&client_id).ok_or("Invalid client_id")?;
    let method = client
        .string("token_endpoint_auth_method")
        .unwrap_or("client_secret_post");
    let provided: Option<String> = match method {
        "client_secret_basic" => {
            let (basic_id, secret) = basic
                .flatten()
                .ok_or("Missing or invalid Basic authentication in Authorization header")?;
            if basic_id != client_id {
                return Err("Client ID mismatch in Basic auth".into());
            }
            Some(secret)
        }
        "client_secret_post" => form.get("client_secret").cloned(),
        "none" => None,
        other => return Err(format!("Unsupported auth method: {other}")),
    };
    if let Some(expected) = client.string("client_secret").filter(|secret| !secret.is_empty()) {
        let provided = provided
            .filter(|secret| !secret.is_empty())
            .ok_or("Client secret is required")?;
        if !constant_time_eq(expected.as_bytes(), provided.as_bytes()) {
            return Err("Invalid client_secret".into());
        }
    }
    Ok(client)
}

fn percent_decode(text: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", text.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

// Tokens

fn token_success(tokens: &crate::store::AgentTokens, scopes: &[String]) -> Response {
    let body = json!({
        "access_token": tokens.access_token,
        "token_type": "Bearer",
        "expires_in": AGENT_ACCESS_LIFETIME_SECONDS,
        "scope": scopes.join(" "),
        "refresh_token": tokens.refresh_token,
    });
    let mut response = json_response(StatusCode::OK, &body);
    no_store_headers(&mut response, true);
    response
}

/// MCP requires 401 for invalid or expired grants, and RFC 6749 calls failed client authentication invalid_client.
fn grant_error(description: &str) -> Response {
    token_error(StatusCode::UNAUTHORIZED, "invalid_grant", description)
}

pub async fn token(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Some(oauth) = oauth_state(&state) else {
        return crate::http::not_found();
    };
    let form = match read_body(&headers, body, FORM_LIMIT).await {
        Ok(bytes) => form_fields(&bytes),
        Err(_) => {
            return with_cors(
                &headers,
                token_error(StatusCode::BAD_REQUEST, "invalid_request", "Request body is too large"),
            );
        }
    };
    let request_headers = headers.clone();
    let response = blocking(move || token_blocking(&oauth, &request_headers, &form))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    with_cors(&headers, response)
}

fn token_blocking(oauth: &OAuth, headers: &HeaderMap, form: &IndexMap<String, String>) -> Response {
    let client = match authenticate_client(oauth, headers, form) {
        Ok(client) => client,
        Err(message) => return token_error(StatusCode::UNAUTHORIZED, "invalid_client", &message),
    };
    let get = |key: &str| form.get(key).map(String::as_str);
    let grant_type = get("grant_type");
    let required: &[&str] = match grant_type {
        Some("authorization_code") => &["code", "code_verifier"],
        Some("refresh_token") => &["refresh_token"],
        Some(other) => {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                &format!(
                    ": Input tag '{other}' found using 'grant_type' does not match any of the expected tags: \
                     'authorization_code', 'refresh_token'"
                ),
            );
        }
        None => {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                ": Unable to extract tag using discriminator 'grant_type'",
            );
        }
    };
    let tag = grant_type.unwrap_or_default();
    let missing: Vec<String> = required
        .iter()
        .filter(|key| get(key).is_none())
        .map(|key| format!("{tag}.{key}: Field required"))
        .collect();
    if !missing.is_empty() {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request", &missing.join("\n"));
    }
    if !client.grant_types().iter().any(|grant| grant == tag) {
        return token_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            &format!(
                "Unsupported grant type (supported grant types are [{}])",
                client
                    .grant_types()
                    .iter()
                    .map(|grant| format!("'{grant}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    let request_client = get("client_id").unwrap_or(&client.client_id);
    if tag == "authorization_code" {
        let (Some(code), Some(verifier)) = (get("code"), get("code_verifier")) else {
            return token_error(StatusCode::BAD_REQUEST, "invalid_request", "code: Field required");
        };
        let redirect_uri = match get("redirect_uri") {
            None => None,
            Some(uri) => match normalize_url(uri) {
                Ok(uri) => Some(uri),
                Err(message) => {
                    return token_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        &format!("{tag}.redirect_uri: {message}"),
                    );
                }
            },
        };
        let stored = {
            let mut requests = oauth.lock();
            oauth.prune(&mut requests);
            requests.codes.get(&hash_secret(code)).cloned()
        };
        let Some(stored) =
            stored.filter(|stored| stored.client_id == client.client_id && stored.client_id == request_client)
        else {
            // A code that belongs to another client is treated as one that does not exist.
            return grant_error("authorization code does not exist");
        };
        if stored.expires_at < oauth.store.now() {
            return grant_error("authorization code has expired");
        }
        let expected_redirect = stored
            .redirect_uri_provided_explicitly
            .then_some(stored.redirect_uri.as_str());
        if redirect_uri.as_deref() != expected_redirect {
            return token_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "redirect_uri did not match the one used when creating auth code",
            );
        }
        if !valid_pkce_verifier(verifier)
            || !constant_time_eq(pkce_challenge(verifier).as_bytes(), stored.code_challenge.as_bytes())
        {
            return grant_error("incorrect code_verifier");
        }
        // Single use: the code is spent by the first successful exchange.
        if oauth.lock().codes.remove(&hash_secret(code)).is_none() {
            return grant_error("This sign-in code was already used.");
        }
        return match oauth.store.create_agent_grant(
            &stored.client_id,
            &client.display_name(),
            &stored.scopes,
            stored.resource.as_deref(),
        ) {
            Ok(tokens) => token_success(&tokens, &stored.scopes),
            Err(error) => {
                tracing::error!("could not create an agent grant: {error}");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        };
    }
    let Some(refresh_token) = get("refresh_token") else {
        return token_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token.refresh_token: Field required",
        );
    };
    let grant = match oauth.store.agent_grant_for_refresh(refresh_token) {
        Ok(grant) => grant,
        Err(error) => {
            tracing::error!("could not load an agent grant: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Some(grant) = grant.filter(|grant| grant.client_id == client.client_id && grant.client_id == request_client)
    else {
        return grant_error("refresh token does not exist");
    };
    let scopes: Vec<String> = match get("scope").filter(|scope| !scope.is_empty()) {
        Some(scope) => scope.split(' ').map(str::to_string).collect(),
        None => grant.scopes.clone(),
    };
    if let Some(scope) = scopes.iter().find(|scope| !grant.scopes.contains(scope)) {
        return token_error(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            &format!("cannot request scope `{scope}` not provided by refresh token"),
        );
    }
    match oauth.store.rotate_agent_grant(refresh_token) {
        Ok(Some(tokens)) => token_success(&tokens, &scopes),
        Ok(None) => grant_error("This agent was disconnected. Sign in again."),
        Err(error) => {
            tracing::error!("could not rotate an agent grant: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

// Revocation

pub async fn revoke(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Some(oauth) = oauth_state(&state) else {
        return crate::http::not_found();
    };
    let form = match read_body(&headers, body, FORM_LIMIT).await {
        Ok(bytes) => form_fields(&bytes),
        Err(_) => {
            return with_cors(
                &headers,
                oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    Some("Request body is too large"),
                ),
            );
        }
    };
    let request_headers = headers.clone();
    let response = blocking(move || revoke_blocking(&oauth, &request_headers, &form))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    with_cors(&headers, response)
}

fn revoke_blocking(oauth: &OAuth, headers: &HeaderMap, form: &IndexMap<String, String>) -> Response {
    let client = match authenticate_client(oauth, headers, form) {
        Ok(client) => client,
        Err(message) => return oauth_error(StatusCode::UNAUTHORIZED, "unauthorized_client", Some(&message)),
    };
    let mut problems = Vec::new();
    if !form.contains_key("token") {
        problems.push("token: Field required".to_string());
    }
    let hint = form.get("token_type_hint").map(String::as_str);
    if let Some(hint) = hint
        && !matches!(hint, "access_token" | "refresh_token")
    {
        problems.push("token_type_hint: Input should be 'access_token' or 'refresh_token'".into());
    }
    // The SDK's revocation form requires client_secret in the body unless the client used HTTP Basic auth.
    if client.string("token_endpoint_auth_method") != Some("client_secret_basic") && !form.contains_key("client_secret")
    {
        problems.push("client_secret: Field required".into());
    }
    if !problems.is_empty() {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", Some(&problems.join("\n")));
    }
    let token = form.get("token").map(String::as_str).unwrap_or_default();
    let access = || match oauth.verify(token) {
        Ok(Some(Caller::Agent(grant))) => Some(grant.client_id),
        // The static token belongs to no registered client, so it can never be revoked here.
        Ok(Some(Caller::StaticToken)) => Some("mcp-client".into()),
        _ => None,
    };
    let refresh = || {
        oauth
            .store
            .agent_grant_for_refresh(token)
            .ok()
            .flatten()
            .map(|grant| grant.client_id)
    };
    let owner = if hint == Some("refresh_token") {
        refresh().or_else(access)
    } else {
        access().or_else(refresh)
    };
    if owner.as_deref() == Some(client.client_id.as_str())
        && let Err(error) = oauth.store.revoke_agent_token(token)
    {
        tracing::error!("could not revoke an agent token: {error}");
    }
    let mut response = StatusCode::OK.into_response();
    no_store_headers(&mut response, true);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris_must_be_loopback_or_https() {
        assert!(is_loopback("http://127.0.0.1:43123/callback"));
        assert!(is_loopback("http://localhost:5555/callback"));
        assert!(is_loopback("http://[::1]:5555/cb"));
        assert!(!is_loopback("https://127.0.0.1/cb"));
        assert!(is_https_redirect("https://connector.example.com/oauth/callback"));
        assert!(is_https_redirect("https://grok.com/connectors-oauth-exchange-code/"));
        assert!(!is_https_redirect("https://connector.example.com/cb#frag"));
        assert!(!is_https_redirect("https://user:pass@connector.example.com/cb"));
        assert!(is_allowed_redirect("https://connector.example.com/oauth/callback"));
        assert!(!is_allowed_redirect("http://127.0.0.1:43123/cb#frag"));
        assert!(!is_allowed_redirect("http://user:pass@127.0.0.1:43123/cb"));
        assert!(!is_allowed_redirect("http://hub.tailnet.ts.net/callback"));
        assert!(!is_allowed_redirect("myapp://callback"));
        assert!(valid_pkce_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
        assert!(!valid_pkce_verifier("short"));
        assert!(!valid_pkce_verifier(&"a".repeat(129)));
        assert!(!valid_pkce_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjX!"));
    }

    #[test]
    fn redirects_keep_existing_parameters() {
        assert_eq!(
            redirect_with("http://127.0.0.1:1/cb?x=1", &[("code", Some("abc")), ("state", None)]),
            "http://127.0.0.1:1/cb?x=1&code=abc"
        );
        assert_eq!(netloc("http://127.0.0.1:43123/callback"), "127.0.0.1:43123");
        assert_eq!(display_name(Some("  Claude   Code  ")), "Claude Code");
        assert_eq!(display_name(None), "MCP client");
    }

    #[test]
    fn pkce_uses_s256() {
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
