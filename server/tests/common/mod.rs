//! Test harness: a hub on a temporary database with a controllable clock, called in-process.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use jiff::Timestamp;
use relay_hub::app::Hub;
use relay_hub::config::Settings;
use relay_hub::ingest::{Batch, parse_batch};
use relay_hub::nutrients::NUTRIENTS;
use relay_hub::store::{CodeKind, IngestResult, Store, TypeRegistration};
use relay_hub::time::{parse_stored, zone};
use relay_hub::tools::{self, ToolContext, ToolError};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

pub const MCP_TOKEN: &str = "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";
pub const PUBLIC: &str = "https://hub.tailnet.ts.net:8443";
pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A clock tests can move: 2026-10-21T10:30:00Z to start, as in the Python suite.
#[derive(Clone)]
pub struct Clock(Arc<Mutex<Timestamp>>);

impl Clock {
    pub fn new() -> Clock {
        Clock(Arc::new(Mutex::new(
            parse_stored("2026-10-21T10:30:00Z").unwrap_or(Timestamp::UNIX_EPOCH),
        )))
    }

    pub fn now(&self) -> Timestamp {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn advance_seconds(&self, seconds: i64) {
        let mut now = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *now = relay_hub::time::add_seconds(*now, seconds);
    }

    pub fn advance_minutes(&self, minutes: i64) {
        self.advance_seconds(minutes * 60);
    }

    pub fn advance_days(&self, days: i64) {
        self.advance_seconds(days * 86_400);
    }

    pub fn as_store_clock(&self) -> relay_hub::store::Clock {
        let clock = self.clone();
        Arc::new(move || clock.now())
    }
}

fn kind(
    id: &str,
    kind: &str,
    title: &str,
    group: &str,
    unit: Option<&str>,
    aggregation: Option<&str>,
) -> TypeRegistration {
    TypeRegistration {
        id: id.into(),
        kind: kind.into(),
        title: title.into(),
        group: group.into(),
        unit: unit.map(str::to_string),
        aggregation: aggregation.map(str::to_string),
    }
}

pub fn types() -> Vec<TypeRegistration> {
    let mut types: Vec<TypeRegistration> = NUTRIENTS
        .iter()
        .map(|n| {
            kind(
                n.identifier,
                "quantity",
                n.title,
                "nutrition",
                Some(n.unit),
                Some("cumulative"),
            )
        })
        .collect();
    types.extend([
        kind(
            "HKQuantityTypeIdentifierStepCount",
            "quantity",
            "Step Count",
            "activity",
            Some("count"),
            Some("cumulative"),
        ),
        kind(
            "HKQuantityTypeIdentifierHeartRate",
            "quantity",
            "Heart Rate",
            "vitals",
            Some("count/min"),
            Some("discrete"),
        ),
        kind(
            "HKQuantityTypeIdentifierBodyMass",
            "quantity",
            "Body Mass",
            "body",
            Some("kg"),
            Some("discrete"),
        ),
        kind(
            "HKCategoryTypeIdentifierSleepAnalysis",
            "category",
            "Sleep stages",
            "sleep",
            None,
            None,
        ),
        kind("HKWorkoutTypeIdentifier", "workout", "Workouts", "workouts", None, None),
        kind(
            "HKCorrelationTypeIdentifierFood",
            "correlation",
            "Food",
            "nutrition",
            None,
            None,
        ),
    ]);
    types
}

/// A temporary hub: its database, clock and settings.
pub struct Env {
    pub dir: tempfile::TempDir,
    pub clock: Clock,
    pub store: Arc<Store>,
    pub settings: Settings,
}

impl Env {
    pub fn new() -> Env {
        Env::with_public_url(None)
    }

    pub fn with_public_url(public_url: Option<&str>) -> Env {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("temporary folder: {error}"));
        let clock = Clock::new();
        let path = dir.path().join("hub.sqlite3");
        let store = Arc::new(
            Store::open_with_clock(&path, clock.as_store_clock()).unwrap_or_else(|error| panic!("store: {error}")),
        );
        store
            .register_types(&types())
            .unwrap_or_else(|error| panic!("types: {error}"));
        let settings = Settings::new(&path, MCP_TOKEN, "Europe/Brussels")
            .and_then(|settings| settings.with_public_url(public_url))
            .unwrap_or_else(|error| panic!("settings: {error}"));
        Env {
            dir,
            clock,
            store,
            settings,
        }
    }

    pub fn tools(&self) -> ToolContext {
        ToolContext {
            store: self.store.clone(),
            settings: Arc::new(self.settings.clone()),
            actor: Some("Test agent".into()),
        }
    }

    pub fn call(&self, tool: &str, arguments: Value) -> Result<Value, ToolError> {
        let arguments: Map<String, Value> = match arguments {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        tools::call(&self.tools(), tool, &arguments)
    }

    pub fn router(&self) -> Router {
        Hub::new(self.settings.clone(), self.store.clone()).router()
    }

    pub fn client(&self, base: &str) -> Client {
        Client::new(self.router(), base)
    }

    pub fn device(&self) -> String {
        self.pair(None).0
    }

    pub fn device_token(&self) -> String {
        self.pair(None).1
    }

    /// Pair a device; returns its id and token.
    pub fn pair(&self, name: Option<&str>) -> (String, String) {
        let (code, _) = self
            .store
            .create_pairing_code("Test iPhone", 10, CodeKind::Device)
            .unwrap_or_else(|error| panic!("code: {error}"));
        let paired = self
            .store
            .redeem_pairing_code(&code, name)
            .unwrap_or_else(|error| panic!("pair: {error}"));
        (paired.device_id, paired.token)
    }

    pub fn web_code(&self, name: &str) -> String {
        let (code, _) = self
            .store
            .create_pairing_code(name, 10, CodeKind::Web)
            .unwrap_or_else(|error| panic!("{error}"));
        format!("{}-{}", &code[..4], &code[4..]).to_lowercase()
    }
}

/// Parse and ingest an upload as the device API does, with Brussels as the hub's zone.
pub fn upload(store: &Store, device_id: &str, body: Value) -> (IngestResult, Batch) {
    let brussels = zone("Europe/Brussels").unwrap_or(jiff::tz::TimeZone::UTC);
    let registry = store.types().unwrap_or_else(|error| panic!("types: {error}"));
    let batch = parse_batch(&body, &brussels, &registry).unwrap_or_else(|error| panic!("batch: {error}"));
    let result = store
        .ingest(
            device_id,
            &batch.batch_id,
            &batch.records,
            &batch.deleted,
            &batch.daily,
            batch.rejected.len(),
            batch.complete,
        )
        .unwrap_or_else(|error| panic!("ingest: {error}"));
    (result, batch)
}

pub fn uid(number: u64) -> String {
    format!("00000000-0000-4000-8000-{number:012}")
}

pub struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl TestResponse {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    pub fn code(&self) -> u16 {
        self.status.as_u16()
    }
}

/// An HTTP client for the in-process router that keeps cookies, as a browser would.
pub struct Client {
    router: Router,
    host: String,
    https: bool,
    pub cookies: BTreeMap<String, String>,
}

pub enum Payload<'a> {
    None,
    Json(Value),
    Raw(&'a [u8], &'a str),
    Form(&'a [(&'a str, &'a str)]),
}

impl Client {
    pub fn new(router: Router, base: &str) -> Client {
        let https = base.starts_with("https://");
        let host = base
            .split_once("://")
            .map_or(base, |(_, rest)| rest)
            .trim_end_matches('/')
            .to_string();
        Client {
            router,
            host,
            https,
            cookies: BTreeMap::new(),
        }
    }

    pub async fn send(
        &mut self,
        method: Method,
        path: &str,
        payload: Payload<'_>,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        let mut builder = Request::builder().method(method).uri(path).header("host", &self.host);
        let body = match payload {
            Payload::None => Body::empty(),
            Payload::Json(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&value).unwrap_or_default())
            }
            Payload::Raw(bytes, content_type) => {
                if !content_type.is_empty() {
                    builder = builder.header("content-type", content_type);
                }
                Body::from(bytes.to_vec())
            }
            Payload::Form(fields) => {
                builder = builder.header("content-type", "application/x-www-form-urlencoded");
                let encoded: String = url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(fields.iter())
                    .finish();
                Body::from(encoded)
            }
        };
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        if !self.cookies.is_empty() {
            let cookie = self
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; ");
            builder = builder.header("cookie", cookie);
        }
        let request = builder.body(body).unwrap_or_else(|error| panic!("request: {error}"));
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|error| match error {});
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .map(|collected| collected.to_bytes().to_vec())
            .unwrap_or_default();
        for value in headers.get_all("set-cookie") {
            let Ok(text) = value.to_str() else { continue };
            let secure = text.to_ascii_lowercase().contains("secure");
            if secure && !self.https {
                continue;
            }
            let Some((name, rest)) = text.split_once('=') else {
                continue;
            };
            let value = rest.split(';').next().unwrap_or_default();
            if text.to_ascii_lowercase().contains("max-age=0") || value == "\"\"" {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_string(), value.to_string());
            }
        }
        TestResponse { status, headers, body }
    }

    pub async fn get(&mut self, path: &str) -> TestResponse {
        self.send(Method::GET, path, Payload::None, &[]).await
    }

    pub async fn get_with(&mut self, path: &str, headers: &[(&str, &str)]) -> TestResponse {
        self.send(Method::GET, path, Payload::None, headers).await
    }

    pub async fn post_json(&mut self, path: &str, body: Value, headers: &[(&str, &str)]) -> TestResponse {
        self.send(Method::POST, path, Payload::Json(body), headers).await
    }

    pub async fn post_raw(
        &mut self,
        path: &str,
        body: &[u8],
        content_type: &str,
        headers: &[(&str, &str)],
    ) -> TestResponse {
        self.send(Method::POST, path, Payload::Raw(body, content_type), headers)
            .await
    }

    pub async fn post_form(&mut self, path: &str, fields: &[(&str, &str)]) -> TestResponse {
        self.send(Method::POST, path, Payload::Form(fields), &[]).await
    }
}

pub const WEB: (&str, &str) = ("x-relay-hub", "web");

pub fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

pub fn lunch() -> Value {
    json!({"energy_kcal": 610, "protein_g": 42, "carbohydrates_g": 12, "fat_g": 44})
}

pub fn merged(base: Value, extra: Value) -> Value {
    let mut base = base;
    if let (Value::Object(target), Value::Object(source)) = (&mut base, extra) {
        target.extend(source);
    }
    base
}

pub fn as_f64(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}
