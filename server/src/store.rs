//! SQLite persistence for paired devices, web sessions, connected agents, the Apple Health write queue and uploaded
//! health data.
//!
//! The schema, migrations and stored text are identical to the Python implementation's (`PRAGMA user_version = 4`),
//! so an existing `relay-hub.sqlite3` keeps working. Every operation opens its own connection; writes run in
//! `BEGIN IMMEDIATE` transactions, and the database is in WAL mode so readers never block the writer.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params, params_from_iter};
use serde_json::{Map, Value, json};

use crate::pyjson;
use crate::secrets::{self, RandomUnavailable, hash_secret, normalize_code};
use crate::time::{DAY, MINUTE, add_seconds, iso_utc};

pub const SCHEMA_VERSION: i64 = 5;

pub const SCHEMA: &str = "
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    last_seen_at TEXT,
    last_pull_at TEXT,
    last_upload_at TEXT,
    app_version TEXT,
    write_access TEXT,
    revoked_at TEXT
);
CREATE TABLE pairing_codes (
    code_hash TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_at TEXT,
    device_id TEXT
);
CREATE TABLE pairing_failures (at TEXT NOT NULL);
CREATE TABLE writes (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    data TEXT NOT NULL,
    summary TEXT NOT NULL,
    idempotency_key TEXT UNIQUE,
    fingerprint TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    delivered_at TEXT,
    completed_at TEXT,
    device_id TEXT,
    error TEXT,
    healthkit_ids TEXT
);
CREATE INDEX writes_by_status ON writes (status, created_at);
";

/// Browser sign-in for the web UI, added in version 3. Existing codes are device pairing codes.
pub const WEB_SCHEMA: &str = "
ALTER TABLE pairing_codes ADD COLUMN kind TEXT NOT NULL DEFAULT 'device';
CREATE TABLE web_sessions (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    revoked_at TEXT
);
";

/// Coding agents that sign in with OAuth, added in version 4. A grant is one approval: it holds the current access
/// and refresh token hashes, which rotate on every refresh.
pub const AGENT_SCHEMA: &str = "
CREATE TABLE oauth_clients (
    client_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    metadata TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE agent_grants (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    name TEXT NOT NULL,
    scopes TEXT NOT NULL,
    resource TEXT,
    access_hash TEXT NOT NULL UNIQUE,
    access_expires_at TEXT NOT NULL,
    refresh_hash TEXT NOT NULL UNIQUE,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL,
    revoked_at TEXT
);
";

pub const HEALTH_SCHEMA: &str = "
CREATE TABLE types (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    group_name TEXT NOT NULL,
    unit TEXT,
    aggregation TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE samples (
    uuid TEXT PRIMARY KEY,
    type TEXT NOT NULL,
    value REAL NOT NULL,
    unit TEXT NOT NULL,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    utc_offset TEXT NOT NULL,
    local_date TEXT NOT NULL,
    source_name TEXT,
    source_bundle_id TEXT,
    device_name TEXT,
    food_name TEXT,
    meal_type TEXT,
    write_id TEXT,
    metadata TEXT,
    device_id TEXT NOT NULL,
    received_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX samples_by_type_time ON samples (type, start_at);
CREATE INDEX samples_by_day ON samples (local_date, type);
CREATE INDEX samples_by_write ON samples (write_id) WHERE write_id IS NOT NULL;
CREATE TABLE categories (
    uuid TEXT PRIMARY KEY,
    type TEXT NOT NULL,
    value INTEGER NOT NULL,
    label TEXT,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    utc_offset TEXT NOT NULL,
    local_date TEXT NOT NULL,
    source_name TEXT,
    source_bundle_id TEXT,
    device_name TEXT,
    metadata TEXT,
    device_id TEXT NOT NULL,
    received_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX categories_by_type_time ON categories (type, end_at);
CREATE TABLE workouts (
    uuid TEXT PRIMARY KEY,
    activity TEXT NOT NULL,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    utc_offset TEXT NOT NULL,
    local_date TEXT NOT NULL,
    duration_s REAL NOT NULL,
    energy_kcal REAL,
    distance_m REAL,
    avg_heart_rate REAL,
    min_heart_rate REAL,
    max_heart_rate REAL,
    source_name TEXT,
    source_bundle_id TEXT,
    device_name TEXT,
    metadata TEXT,
    events TEXT,
    device_id TEXT NOT NULL,
    received_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX workouts_by_time ON workouts (start_at);
CREATE TABLE food_entries (
    uuid TEXT PRIMARY KEY,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL,
    utc_offset TEXT NOT NULL,
    local_date TEXT NOT NULL,
    food_name TEXT,
    meal_type TEXT,
    write_id TEXT,
    source_name TEXT,
    source_bundle_id TEXT,
    sample_uuids TEXT NOT NULL,
    device_id TEXT NOT NULL,
    received_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX food_entries_by_day ON food_entries (local_date);
-- Daily statistics computed by HealthKit, which merges overlapping sources (for example iPhone and Watch steps).
CREATE TABLE daily_stats (
    type TEXT NOT NULL,
    date TEXT NOT NULL,
    sum REAL,
    average REAL,
    minimum REAL,
    maximum REAL,
    time_zone TEXT,
    device_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (type, date)
);
CREATE TABLE uploads (
    batch_id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    received_at TEXT NOT NULL,
    counts TEXT NOT NULL
);
";

/// Agent-created dashboards, typed trackers and published analysis datasets, added in version 5.
pub const DASHBOARDS_SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS workouts_by_local_date ON workouts (local_date, activity);
CREATE TABLE trackers (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT,
    fields_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    archived_at TEXT
);
CREATE TABLE tracker_records (
    id TEXT PRIMARY KEY,
    tracker_id TEXT NOT NULL,
    local_date TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    end_date TEXT,
    values_json TEXT NOT NULL,
    note TEXT,
    idempotency_key TEXT UNIQUE,
    fingerprint TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX tracker_records_by_tracker_date ON tracker_records (tracker_id, local_date);
CREATE TABLE dashboards (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    subtitle TEXT,
    icon TEXT NOT NULL DEFAULT 'wave',
    position INTEGER NOT NULL DEFAULT 0,
    spec_version INTEGER NOT NULL DEFAULT 1,
    revision INTEGER NOT NULL DEFAULT 1,
    spec_json TEXT NOT NULL,
    idempotency_key TEXT UNIQUE,
    fingerprint TEXT NOT NULL,
    created_by TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    archived_at TEXT
);
CREATE TABLE dashboard_revisions (
    dashboard_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    spec_json TEXT NOT NULL,
    actor TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (dashboard_id, revision)
);
CREATE TABLE dashboard_datasets (
    dashboard_id TEXT NOT NULL,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    computed_at TEXT NOT NULL,
    actor TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (dashboard_id, key)
);
";

pub const PAIRING_FAILURE_LIMIT: i64 = 10;
pub const PAIRING_FAILURE_WINDOW_SECONDS: i64 = 15 * MINUTE;
/// A browser stays signed in while it is used at least this often.
pub const WEB_SESSION_IDLE_SECONDS: i64 = 30 * DAY;
/// Agents stay authenticated for at least a full year without re-signing in, and active connections slide forward.
pub const AGENT_ACCESS_LIFETIME_SECONDS: i64 = 366 * DAY;
pub const AGENT_IDLE_SECONDS: i64 = 400 * DAY;
/// Client ID for revocable long-lived bearer tokens created from the UI (never usable at OAuth `/token`).
pub const DIRECT_TOKEN_CLIENT_ID: &str = "ui-token";
/// At most this many queued entries reach the iPhone per pull.
pub const PULL_LIMIT: i64 = 200;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    Schema(String),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not create the database folder {path}: {source}")]
    Folder { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    Random(#[from] RandomUnavailable),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeKind {
    Device,
    Web,
}

impl CodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CodeKind::Device => "device",
            CodeKind::Web => "web",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteStatus {
    Pending,
    Written,
    Failed,
    Cancelled,
    DeleteRequested,
    Deleted,
}

impl WriteStatus {
    pub const ALL: [WriteStatus; 6] = [
        WriteStatus::Pending,
        WriteStatus::Written,
        WriteStatus::Failed,
        WriteStatus::Cancelled,
        WriteStatus::DeleteRequested,
        WriteStatus::Deleted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            WriteStatus::Pending => "pending",
            WriteStatus::Written => "written",
            WriteStatus::Failed => "failed",
            WriteStatus::Cancelled => "cancelled",
            WriteStatus::DeleteRequested => "delete_requested",
            WriteStatus::Deleted => "deleted",
        }
    }

    pub fn parse(text: &str) -> Option<WriteStatus> {
        WriteStatus::ALL.into_iter().find(|status| status.as_str() == text)
    }

    pub fn meaning(self) -> &'static str {
        match self {
            WriteStatus::Pending => "Queued. Relay has not written it to Apple Health yet.",
            WriteStatus::Written => "Saved in Apple Health by Relay.",
            WriteStatus::Failed => "Relay could not save it to Apple Health. See error.",
            WriteStatus::Cancelled => "Cancelled before it reached Apple Health.",
            WriteStatus::DeleteRequested => "Relay will remove it from Apple Health on its next sync.",
            WriteStatus::Deleted => "Removed from Apple Health.",
        }
    }
}

/// Entries the iPhone still has to act on: write them, or remove what it wrote.
pub const ACTIONABLE: [WriteStatus; 2] = [WriteStatus::Pending, WriteStatus::DeleteRequested];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckResult {
    Written,
    Failed,
    Deleted,
}

impl AckResult {
    pub fn parse(text: &str) -> Option<AckResult> {
        match text {
            "written" => Some(AckResult::Written),
            "failed" => Some(AckResult::Failed),
            "deleted" => Some(AckResult::Deleted),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AckResult::Written => "written",
            AckResult::Failed => "failed",
            AckResult::Deleted => "deleted",
        }
    }
}

/// (current status, device result) -> new status. Repeated acknowledgements are idempotent.
fn transition(current: WriteStatus, result: AckResult) -> Option<WriteStatus> {
    use AckResult as A;
    use WriteStatus as S;
    match (current, result) {
        (S::Pending, A::Written) | (S::Failed, A::Written) | (S::Written, A::Written) => Some(S::Written),
        (S::Pending, A::Failed) | (S::Failed, A::Failed) => Some(S::Failed),
        // A cancellation that raced a write wins; the device removes the samples on its next pull.
        (S::DeleteRequested, A::Written) | (S::DeleteRequested, A::Failed) => Some(S::DeleteRequested),
        (S::DeleteRequested, A::Deleted) | (S::Deleted, A::Deleted) => Some(S::Deleted),
        _ => None,
    }
}

/// A queue entry as MCP tools and the web UI see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub summary: String,
    pub data: Value,
    pub created_at: String,
    pub updated_at: String,
    pub delivered_at: Option<String>,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    pub healthkit_ids: Vec<String>,
}

impl Entry {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
        let data: String = row.get("data")?;
        let ids: Option<String> = row.get("healthkit_ids")?;
        Ok(Entry {
            id: row.get("id")?,
            kind: row.get("kind")?,
            status: row.get("status")?,
            summary: row.get("summary")?,
            data: serde_json::from_str(&data).unwrap_or(Value::Null),
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            delivered_at: row.get("delivered_at")?,
            completed_at: row.get("completed_at")?,
            error: row.get("error")?,
            healthkit_ids: ids
                .filter(|text| !text.is_empty())
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
        })
    }

    pub fn write_status(&self) -> Option<WriteStatus> {
        WriteStatus::parse(&self.status)
    }
}

/// What the iPhone receives when it pulls: write this entry, or delete what it wrote.
fn device_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let status: String = row.get("status")?;
    let data: String = row.get("data")?;
    Ok(json!({
        "id": row.get::<_, String>("id")?,
        "kind": row.get::<_, String>("kind")?,
        "action": if status == WriteStatus::DeleteRequested.as_str() { "delete" } else { "write" },
        "revision": row.get::<_, i64>("revision")?,
        "created_at": row.get::<_, String>("created_at")?,
        "data": serde_json::from_str::<Value>(&data).unwrap_or(Value::Null),
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paired {
    pub device_id: String,
    pub token: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSignIn {
    pub session_id: String,
    pub token: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub last_pull_at: Option<String>,
    pub last_upload_at: Option<String>,
    pub app_version: Option<String>,
    pub write_access: Option<Value>,
    pub revoked_at: Option<String>,
}

impl Device {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "created_at": self.created_at,
            "last_seen_at": self.last_seen_at,
            "last_pull_at": self.last_pull_at,
            "last_upload_at": self.last_upload_at,
            "app_version": self.app_version,
            "write_access": self.write_access,
            "revoked_at": self.revoked_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSessionRow {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub client_id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub resource: Option<String>,
    pub access_expires_at: String,
    pub expires_at: String,
}

impl Grant {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Grant> {
        let scopes: String = row.get("scopes")?;
        Ok(Grant {
            id: row.get("id")?,
            client_id: row.get("client_id")?,
            name: row.get("name")?,
            scopes: scopes.split_whitespace().map(str::to_string).collect(),
            resource: row.get("resource")?,
            access_expires_at: row.get("access_expires_at")?,
            expires_at: row.get("expires_at")?,
        })
    }
}

/// A grant's fresh tokens. Only their hashes are stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTokens {
    pub grant: Grant,
    pub access_token: String,
    pub refresh_token: String,
}

/// A revocable long-lived bearer token minted directly from the UI or desktop installer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectAgentToken {
    pub id: String,
    pub name: String,
    pub token: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantRow {
    pub id: String,
    pub client_id: String,
    pub name: String,
    pub created_at: String,
    pub last_used_at: String,
    pub expires_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeEntry {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub group_name: String,
    pub unit: Option<String>,
    pub aggregation: Option<String>,
}

/// One registered type as Relay sends it to `POST /v1/types`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeRegistration {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub group: String,
    pub unit: Option<String>,
    pub aggregation: Option<String>,
}

/// The fields every uploaded record shares.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    pub uuid: String,
    pub start_at: String,
    pub end_at: String,
    pub utc_offset: String,
    pub local_date: String,
    pub source_name: Option<String>,
    pub source_bundle_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuantityRow {
    pub common: Common,
    pub type_id: String,
    pub value: f64,
    pub unit: String,
    pub device_name: Option<String>,
    pub food_name: Option<String>,
    pub meal_type: Option<String>,
    pub write_id: Option<String>,
    pub metadata: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CategoryRow {
    pub common: Common,
    pub type_id: String,
    pub value: i64,
    pub label: Option<String>,
    pub device_name: Option<String>,
    pub metadata: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkoutRow {
    pub common: Common,
    pub activity: String,
    pub duration_s: f64,
    pub energy_kcal: Option<f64>,
    pub distance_m: Option<f64>,
    pub avg_heart_rate: Option<f64>,
    pub min_heart_rate: Option<f64>,
    pub max_heart_rate: Option<f64>,
    pub device_name: Option<String>,
    pub metadata: Option<String>,
    pub events: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MealRow {
    pub common: Common,
    pub food_name: Option<String>,
    pub meal_type: Option<String>,
    pub write_id: Option<String>,
    pub sample_uuids: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DailyRow {
    pub type_id: String,
    pub date: String,
    pub time_zone: Option<String>,
    pub sum: Option<f64>,
    pub average: Option<f64>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Records {
    pub quantities: Vec<QuantityRow>,
    pub categories: Vec<CategoryRow>,
    pub workouts: Vec<WorkoutRow>,
    pub meals: Vec<MealRow>,
}

/// What an upload changed: per-collection counts, and the days whose statistics the app must recompute.
#[derive(Clone, Debug, PartialEq)]
pub struct IngestResult {
    pub counts: IndexMap<String, i64>,
    pub deleted_days: IndexMap<String, Vec<String>>,
}

/// Record tables keyed by HealthKit UUID, in the order deletions reach them.
const RECORD_TABLES: [&str; 4] = ["samples", "categories", "workouts", "food_entries"];

pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

pub struct Store {
    path: PathBuf,
    clock: Clock,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Store")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

impl Store {
    pub fn open(path: impl Into<PathBuf>) -> Result<Store> {
        Store::open_with_clock(path, Arc::new(Timestamp::now))
    }

    pub fn open_with_clock(path: impl Into<PathBuf>, clock: Clock) -> Result<Store> {
        let path = path.into();
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|source| StoreError::Folder {
                path: parent.into(),
                source,
            })?;
        }
        let store = Store { path, clock };
        store.migrate()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn now(&self) -> Timestamp {
        (self.clock)()
    }

    fn connect(&self) -> Result<Connection> {
        let connection = Connection::open(&self.path)?;
        connection.busy_timeout(Duration::from_secs(10))?;
        Ok(connection)
    }

    /// Run `work` in a `BEGIN IMMEDIATE` transaction; it commits when `work` succeeds.
    pub(crate) fn write<T>(&self, work: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = work(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }

    /// Run read-only queries on a fresh connection.
    pub fn read<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let connection = self.connect()?;
        Ok(work(&connection)?)
    }

    /// Run multiple read queries against one consistent SQLite snapshot.
    pub fn snapshot<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let value = work(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }

    fn migrate(&self) -> Result<()> {
        let mut connection = self.connect()?;
        let _: String = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        // Read the version and migrate under one write lock so concurrent openers (the desktop app and mcp-stdio)
        // never race on the same DDL.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::Schema(format!(
                "Database schema {version} is newer than this Relay Hub ({SCHEMA_VERSION})"
            )));
        }
        if version == 0 {
            transaction.execute_batch(&format!(
                "{SCHEMA} {HEALTH_SCHEMA} {WEB_SCHEMA} {AGENT_SCHEMA} {DASHBOARDS_SCHEMA} PRAGMA user_version = {SCHEMA_VERSION};"
            ))?;
            transaction.commit()?;
            return Ok(());
        }
        if version == 1 {
            // A preview stored nutrition only. Pairing and the write queue are kept; health data re-uploads.
            transaction.execute_batch(&format!(
                "DROP TABLE IF EXISTS nutrition_samples; DROP TABLE IF EXISTS nutrition_meals; \
                 DROP TABLE IF EXISTS nutrition_uploads; {HEALTH_SCHEMA} PRAGMA user_version = 2;"
            ))?;
        }
        if version <= 2 {
            transaction.execute_batch(&format!("{WEB_SCHEMA} PRAGMA user_version = 3;"))?;
        }
        if version <= 3 {
            transaction.execute_batch(&format!("{AGENT_SCHEMA} PRAGMA user_version = 4;"))?;
        }
        if version <= 4 {
            transaction.execute_batch(&format!("{DASHBOARDS_SCHEMA} PRAGMA user_version = {SCHEMA_VERSION};"))?;
        }
        transaction.commit()?;
        Ok(())
    }

    // Devices and pairing

    /// A one-time code for an iPhone (`Device`) or a browser signing in to the web UI (`Web`).
    pub fn create_pairing_code(&self, name: &str, minutes: i64, kind: CodeKind) -> Result<(String, Timestamp)> {
        let code = secrets::one_time_code()?;
        let now = self.now();
        let expires = add_seconds(now, minutes.saturating_mul(MINUTE));
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO pairing_codes (code_hash, name, created_at, expires_at, kind) VALUES (?, ?, ?, ?, ?)",
                params![hash_secret(&code), name, iso_utc(now), iso_utc(expires), kind.as_str()],
            )?;
            Ok(())
        })?;
        Ok((code, expires))
    }

    /// Exchange a one-time code for a device token. Only the token's hash is stored.
    pub fn redeem_pairing_code(&self, code: &str, device_name: Option<&str>) -> Result<Paired> {
        let token = format!("rh_{}", secrets::token_urlsafe32()?);
        let device_id = secrets::uuid4()?;
        self.redeem(code, CodeKind::Device, &device_id, |transaction, code_name, now| {
            let chosen = pyjson::clip(device_name.unwrap_or_default().trim(), 80);
            let name = if chosen.is_empty() {
                code_name.to_string()
            } else {
                chosen
            };
            transaction.execute(
                "INSERT INTO devices (id, name, token_hash, created_at, last_seen_at) VALUES (?, ?, ?, ?, ?)",
                params![device_id, name, hash_secret(&token), iso_utc(now), iso_utc(now)],
            )?;
            Ok(Paired {
                device_id: device_id.clone(),
                token: token.clone(),
                name,
            })
        })
    }

    /// Exchange a one-time code for a browser session token. Only the token's hash is stored.
    pub fn redeem_web_code(&self, code: &str) -> Result<WebSignIn> {
        let token = format!("rhw_{}", secrets::token_urlsafe32()?);
        let session_id = secrets::uuid4()?;
        self.redeem(code, CodeKind::Web, &session_id, |transaction, code_name, now| {
            transaction.execute(
                "INSERT INTO web_sessions (id, name, token_hash, created_at, last_seen_at, expires_at) \
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![
                    session_id,
                    code_name,
                    hash_secret(&token),
                    iso_utc(now),
                    iso_utc(now),
                    iso_utc(add_seconds(now, WEB_SESSION_IDLE_SECONDS))
                ],
            )?;
            Ok(WebSignIn {
                session_id: session_id.clone(),
                token: token.clone(),
                name: code_name.to_string(),
            })
        })
    }

    /// Use a one-time code of the given kind. Wrong guesses of either kind share one rate limit.
    fn redeem<T>(
        &self,
        code: &str,
        kind: CodeKind,
        owner_id: &str,
        create: impl FnOnce(&Transaction<'_>, &str, Timestamp) -> Result<T>,
    ) -> Result<T> {
        enum Outcome<T> {
            Created(T),
            Invalid,
            Revoked,
        }
        let now = self.now();
        let window = iso_utc(add_seconds(now, -PAIRING_FAILURE_WINDOW_SECONDS));
        let outcome = self.write(|transaction| {
            transaction.execute("DELETE FROM pairing_failures WHERE at < ?", params![window])?;
            let row: Option<(String, String, String, Option<String>, String)> = transaction
                .query_row(
                    "SELECT code_hash, name, expires_at, used_at, kind FROM pairing_codes WHERE code_hash = ?",
                    params![hash_secret(&normalize_code(code))],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .optional()?;
            let valid = row.filter(|(_, _, expires_at, used_at, row_kind)| {
                row_kind == kind.as_str() && used_at.is_none() && *expires_at > iso_utc(now)
            });
            if let Some((code_hash, name, ..)) = valid {
                let created = create(transaction, &name, now)?;
                transaction.execute(
                    "UPDATE pairing_codes SET used_at = ?, device_id = ? WHERE code_hash = ?",
                    params![iso_utc(now), owner_id, code_hash],
                )?;
                return Ok(Outcome::Created(created));
            }
            // Committed with the transaction so failed guesses count even though we reject them.
            transaction.execute("INSERT INTO pairing_failures (at) VALUES (?)", params![iso_utc(now)])?;
            let failures: i64 = transaction.query_row("SELECT COUNT(*) FROM pairing_failures", [], |row| row.get(0))?;
            if failures >= PAIRING_FAILURE_LIMIT {
                // Bound guesses per code without locking out the owner: open codes die, new ones work at once.
                transaction.execute(
                    "UPDATE pairing_codes SET expires_at = ? WHERE used_at IS NULL AND expires_at > ?",
                    params![iso_utc(now), iso_utc(now)],
                )?;
                transaction.execute("DELETE FROM pairing_failures", [])?;
                return Ok(Outcome::Revoked);
            }
            Ok(Outcome::Invalid)
        })?;
        match outcome {
            Outcome::Created(created) => Ok(created),
            Outcome::Revoked => Err(StoreError::RateLimited(
                "Too many invalid codes. Open codes were revoked; create a new one.".into(),
            )),
            Outcome::Invalid => Err(StoreError::NotFound(format!(
                "This {} code is invalid, expired or already used.",
                if kind == CodeKind::Device { "pairing" } else { "sign-in" }
            ))),
        }
    }

    pub fn authenticate_device(&self, token: &str) -> Result<Option<AuthenticatedDevice>> {
        let now = self.now();
        self.write(|transaction| {
            let device = transaction
                .query_row(
                    "SELECT id, name FROM devices WHERE token_hash = ? AND revoked_at IS NULL",
                    params![hash_secret(token)],
                    |row| {
                        Ok(AuthenticatedDevice {
                            id: row.get(0)?,
                            name: row.get(1)?,
                        })
                    },
                )
                .optional()?;
            if let Some(device) = &device {
                transaction.execute(
                    "UPDATE devices SET last_seen_at = ? WHERE id = ?",
                    params![iso_utc(now), device.id],
                )?;
            }
            Ok(device)
        })
    }

    pub fn list_devices(&self, include_revoked: bool) -> Result<Vec<Device>> {
        let filter = if include_revoked {
            ""
        } else {
            " WHERE revoked_at IS NULL"
        };
        self.read(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT id, name, created_at, last_seen_at, last_pull_at, last_upload_at, app_version, write_access, \
                 revoked_at FROM devices{filter} ORDER BY created_at"
            ))?;
            let rows = statement.query_map([], |row| {
                let access: Option<String> = row.get(7)?;
                Ok(Device {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    last_seen_at: row.get(3)?,
                    last_pull_at: row.get(4)?,
                    last_upload_at: row.get(5)?,
                    app_version: row.get(6)?,
                    write_access: access
                        .filter(|text| !text.is_empty())
                        .and_then(|text| serde_json::from_str(&text).ok()),
                    revoked_at: row.get(8)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn revoke_device(&self, device_id: &str) -> Result<bool> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE devices SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                params![now, device_id],
            )? == 1)
        })
    }

    // Browser sessions for the web UI

    /// A live session, kept alive by use: it expires after 30 days without requests.
    pub fn authenticate_web_session(&self, token: &str) -> Result<Option<Session>> {
        let now = self.now();
        self.write(|transaction| {
            let session = transaction
                .query_row(
                    "SELECT id, name, created_at FROM web_sessions WHERE token_hash = ? AND revoked_at IS NULL \
                     AND expires_at > ?",
                    params![hash_secret(token), iso_utc(now)],
                    |row| {
                        Ok(Session {
                            id: row.get(0)?,
                            name: row.get(1)?,
                            created_at: row.get(2)?,
                        })
                    },
                )
                .optional()?;
            if let Some(session) = &session {
                transaction.execute(
                    "UPDATE web_sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?",
                    params![
                        iso_utc(now),
                        iso_utc(add_seconds(now, WEB_SESSION_IDLE_SECONDS)),
                        session.id
                    ],
                )?;
            }
            Ok(session)
        })
    }

    pub fn list_web_sessions(&self, include_ended: bool) -> Result<Vec<WebSessionRow>> {
        let now = iso_utc(self.now());
        self.read(|connection| {
            let mut query =
                String::from("SELECT id, name, created_at, last_seen_at, expires_at, revoked_at FROM web_sessions");
            let mut parameters: Vec<String> = Vec::new();
            if !include_ended {
                query.push_str(" WHERE revoked_at IS NULL AND expires_at > ?");
                parameters.push(now);
            }
            query.push_str(" ORDER BY created_at");
            let mut statement = connection.prepare(&query)?;
            let rows = statement.query_map(params_from_iter(parameters), |row| {
                Ok(WebSessionRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    last_seen_at: row.get(3)?,
                    expires_at: row.get(4)?,
                    revoked_at: row.get(5)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn revoke_web_session(&self, session_id: &str) -> Result<bool> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE web_sessions SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                params![now, session_id],
            )? == 1)
        })
    }

    // Coding agents (OAuth clients and the grants the user approved)

    pub fn save_oauth_client(&self, client_id: &str, name: &str, metadata: &str) -> Result<()> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            transaction.execute(
                "INSERT OR REPLACE INTO oauth_clients (client_id, name, metadata, created_at) VALUES (?, ?, ?, ?)",
                params![client_id, name, metadata, now],
            )?;
            Ok(())
        })
    }

    /// The client's registration metadata as JSON.
    pub fn oauth_client(&self, client_id: &str) -> Result<Option<String>> {
        self.read(|connection| {
            connection
                .query_row(
                    "SELECT metadata FROM oauth_clients WHERE client_id = ?",
                    params![client_id],
                    |row| row.get(0),
                )
                .optional()
        })
    }

    fn agent_tokens() -> Result<(String, String)> {
        Ok((
            format!("rha_{}", secrets::token_urlsafe32()?),
            format!("rhr_{}", secrets::token_urlsafe32()?),
        ))
    }

    /// Connect an agent the user approved. Returns its tokens; only their hashes are stored.
    pub fn create_agent_grant(
        &self,
        client_id: &str,
        name: &str,
        scopes: &[String],
        resource: Option<&str>,
    ) -> Result<AgentTokens> {
        let now = self.now();
        let grant_id = secrets::uuid4()?;
        let (access_token, refresh_token) = Store::agent_tokens()?;
        let access_expires_at = iso_utc(add_seconds(now, AGENT_ACCESS_LIFETIME_SECONDS));
        let expires_at = iso_utc(add_seconds(now, AGENT_IDLE_SECONDS));
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO agent_grants (id, client_id, name, scopes, resource, access_hash, access_expires_at, \
                 refresh_hash, expires_at, created_at, last_used_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    grant_id,
                    client_id,
                    name,
                    scopes.join(" "),
                    resource,
                    hash_secret(&access_token),
                    access_expires_at,
                    hash_secret(&refresh_token),
                    expires_at,
                    iso_utc(now),
                    iso_utc(now)
                ],
            )?;
            Ok(())
        })?;
        Ok(AgentTokens {
            grant: Grant {
                id: grant_id,
                client_id: client_id.into(),
                name: name.into(),
                scopes: scopes.to_vec(),
                resource: resource.map(str::to_string),
                access_expires_at,
                expires_at,
            },
            access_token,
            refresh_token,
        })
    }

    /// Mint a revocable long-lived bearer token (valid for at least a year, sliding on use) for an AI app.
    pub fn create_direct_agent_token(&self, name: &str) -> Result<DirectAgentToken> {
        let now = self.now();
        let grant_id = secrets::uuid4()?;
        let (access_token, unused_refresh) = Store::agent_tokens()?;
        let expires_at = iso_utc(add_seconds(now, AGENT_IDLE_SECONDS));
        let clipped = pyjson::clip(name.trim(), 80);
        let display_name = if clipped.is_empty() {
            "MCP client".to_string()
        } else {
            clipped
        };
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO agent_grants (id, client_id, name, scopes, resource, access_hash, access_expires_at, \
                 refresh_hash, expires_at, created_at, last_used_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    grant_id,
                    DIRECT_TOKEN_CLIENT_ID,
                    display_name,
                    "relay",
                    Option::<&str>::None,
                    hash_secret(&access_token),
                    expires_at,
                    hash_secret(&unused_refresh),
                    expires_at,
                    iso_utc(now),
                    iso_utc(now)
                ],
            )?;
            Ok(())
        })?;
        Ok(DirectAgentToken {
            id: grant_id,
            name: display_name,
            token: access_token,
            expires_at,
        })
    }

    /// Revoke superseded UI-minted tokens with the same name after a client's config has been updated.
    pub fn revoke_other_direct_tokens(&self, name: &str, keep_id: &str) -> Result<usize> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE agent_grants SET revoked_at = ? WHERE client_id = ? AND name = ? AND id != ? \
                 AND revoked_at IS NULL",
                params![now, DIRECT_TOKEN_CLIENT_ID, name, keep_id],
            )?)
        })
    }

    pub fn authenticate_agent(&self, access_token: &str) -> Result<Option<Grant>> {
        let now_ts = self.now();
        let now = iso_utc(now_ts);
        let next_idle = iso_utc(add_seconds(now_ts, AGENT_IDLE_SECONDS));
        self.write(|transaction| {
            let grant = transaction
                .query_row(
                    "SELECT * FROM agent_grants WHERE access_hash = ? AND revoked_at IS NULL \
                     AND access_expires_at > ? AND expires_at > ?",
                    params![hash_secret(access_token), now, now],
                    Grant::from_row,
                )
                .optional()?;
            if let Some(grant) = &grant {
                if grant.client_id == DIRECT_TOKEN_CLIENT_ID {
                    transaction.execute(
                        "UPDATE agent_grants SET last_used_at = ?, access_expires_at = ?, expires_at = ? WHERE id = ?",
                        params![now, next_idle, next_idle, grant.id],
                    )?;
                } else {
                    transaction.execute(
                        "UPDATE agent_grants SET last_used_at = ?, expires_at = ? WHERE id = ?",
                        params![now, next_idle, grant.id],
                    )?;
                }
            }
            Ok(grant)
        })
    }

    pub fn agent_grant_for_refresh(&self, refresh_token: &str) -> Result<Option<Grant>> {
        let now = iso_utc(self.now());
        self.read(|connection| {
            connection
                .query_row(
                    "SELECT * FROM agent_grants WHERE refresh_hash = ? AND client_id != ? \
                     AND revoked_at IS NULL AND expires_at > ?",
                    params![hash_secret(refresh_token), DIRECT_TOKEN_CLIENT_ID, now],
                    Grant::from_row,
                )
                .optional()
        })
    }

    /// Exchange a refresh token for new tokens. The old pair stops working, and the grant stays alive.
    pub fn rotate_agent_grant(&self, refresh_token: &str) -> Result<Option<AgentTokens>> {
        let now = self.now();
        let (access_token, new_refresh) = Store::agent_tokens()?;
        let access_expires_at = iso_utc(add_seconds(now, AGENT_ACCESS_LIFETIME_SECONDS));
        let expires_at = iso_utc(add_seconds(now, AGENT_IDLE_SECONDS));
        self.write(|transaction| {
            let Some(grant) = transaction
                .query_row(
                    "SELECT * FROM agent_grants WHERE refresh_hash = ? AND client_id != ? \
                     AND revoked_at IS NULL AND expires_at > ?",
                    params![hash_secret(refresh_token), DIRECT_TOKEN_CLIENT_ID, iso_utc(now)],
                    Grant::from_row,
                )
                .optional()?
            else {
                return Ok(None);
            };
            transaction.execute(
                "UPDATE agent_grants SET access_hash = ?, access_expires_at = ?, refresh_hash = ?, expires_at = ?, \
                 last_used_at = ? WHERE id = ?",
                params![
                    hash_secret(&access_token),
                    access_expires_at,
                    hash_secret(&new_refresh),
                    expires_at,
                    iso_utc(now),
                    grant.id
                ],
            )?;
            Ok(Some(AgentTokens {
                grant: Grant {
                    access_expires_at: access_expires_at.clone(),
                    expires_at: expires_at.clone(),
                    ..grant
                },
                access_token: access_token.clone(),
                refresh_token: new_refresh.clone(),
            }))
        })
    }

    pub fn list_agent_grants(&self, include_ended: bool) -> Result<Vec<GrantRow>> {
        let now = iso_utc(self.now());
        self.read(|connection| {
            let mut query = String::from(
                "SELECT id, client_id, name, created_at, last_used_at, expires_at, revoked_at FROM agent_grants",
            );
            let mut parameters: Vec<String> = Vec::new();
            if !include_ended {
                query.push_str(" WHERE revoked_at IS NULL AND expires_at > ?");
                parameters.push(now);
            }
            query.push_str(" ORDER BY created_at");
            let mut statement = connection.prepare(&query)?;
            let rows = statement.query_map(params_from_iter(parameters), |row| {
                Ok(GrantRow {
                    id: row.get(0)?,
                    client_id: row.get(1)?,
                    name: row.get(2)?,
                    created_at: row.get(3)?,
                    last_used_at: row.get(4)?,
                    expires_at: row.get(5)?,
                    revoked_at: row.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    pub fn revoke_agent_grant(&self, grant_id: &str) -> Result<bool> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE agent_grants SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                params![now, grant_id],
            )? == 1)
        })
    }

    /// Disconnect the agent holding this access or refresh token (OAuth token revocation).
    pub fn revoke_agent_token(&self, token: &str) -> Result<bool> {
        let hashed = hash_secret(token);
        let now = iso_utc(self.now());
        self.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE agent_grants SET revoked_at = ? WHERE (access_hash = ? OR refresh_hash = ?) \
                 AND revoked_at IS NULL",
                params![now, hashed, hashed],
            )? == 1)
        })
    }

    // Apple Health write queue

    /// Queue an entry. Retrying with the same idempotency key returns the original entry.
    pub fn create_write(
        &self,
        kind: &str,
        data: &Value,
        summary: &str,
        fingerprint: &str,
        idempotency_key: Option<&str>,
    ) -> Result<(Entry, bool)> {
        let now = iso_utc(self.now());
        let write_id = secrets::uuid4()?;
        self.write(|transaction| {
            if let Some(key) = idempotency_key.filter(|key| !key.is_empty()) {
                let existing = transaction
                    .query_row("SELECT * FROM writes WHERE idempotency_key = ?", params![key], |row| {
                        Ok((
                            row.get::<_, String>("fingerprint")?,
                            row.get::<_, String>("kind")?,
                            Entry::from_row(row)?,
                        ))
                    })
                    .optional()?;
                if let Some((stored_fingerprint, stored_kind, entry)) = existing {
                    if stored_fingerprint != fingerprint || stored_kind != kind {
                        return Err(StoreError::Conflict(
                            "idempotency_key was already used for a different entry".into(),
                        ));
                    }
                    return Ok((entry, false));
                }
            }
            transaction.execute(
                "INSERT INTO writes (id, kind, status, data, summary, idempotency_key, fingerprint, created_at, \
                 updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    write_id,
                    kind,
                    WriteStatus::Pending.as_str(),
                    pyjson::dumps(data, false),
                    summary,
                    idempotency_key,
                    fingerprint,
                    now,
                    now
                ],
            )?;
            let entry =
                transaction.query_row("SELECT * FROM writes WHERE id = ?", params![write_id], Entry::from_row)?;
            Ok((entry, true))
        })
    }

    pub fn get_write(&self, write_id: &str) -> Result<Entry> {
        self.read(|connection| {
            connection
                .query_row("SELECT * FROM writes WHERE id = ?", params![write_id], Entry::from_row)
                .optional()
        })?
        .ok_or_else(|| StoreError::NotFound(format!("No entry with id {write_id}")))
    }

    pub fn list_writes(&self, statuses: Option<&[WriteStatus]>, limit: i64) -> Result<Vec<Entry>> {
        self.read(|connection| Self::list_writes_on(connection, statuses, Some(limit)))
    }

    pub fn list_writes_on(
        connection: &Connection,
        statuses: Option<&[WriteStatus]>,
        limit: Option<i64>,
    ) -> rusqlite::Result<Vec<Entry>> {
        let mut query = String::from("SELECT * FROM writes");
        let mut parameters: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(statuses) = statuses {
            query.push_str(&format!(" WHERE status IN ({})", placeholders(statuses.len())));
            parameters.extend(statuses.iter().map(|status| status.as_str().to_string().into()));
        }
        query.push_str(" ORDER BY created_at DESC, rowid DESC");
        if let Some(limit) = limit {
            query.push_str(" LIMIT ?");
            parameters.push(limit.into());
        }
        let mut statement = connection.prepare(&query)?;
        let rows = statement.query_map(params_from_iter(parameters), Entry::from_row)?;
        rows.collect()
    }

    pub fn queue_counts(&self) -> Result<IndexMap<String, i64>> {
        self.read(|connection| {
            let mut statement = connection.prepare("SELECT status, COUNT(*) FROM writes GROUP BY status")?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
            rows.collect()
        })
    }

    /// Return entries the device must act on, removals first, then oldest first, and mark them delivered.
    pub fn pull_writes(
        &self,
        device_id: &str,
        kinds: &[String],
        write_access: Option<&Value>,
        app_version: Option<&str>,
    ) -> Result<Vec<Value>> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            transaction.execute(
                "UPDATE devices SET last_pull_at = ?, app_version = ?, write_access = ? WHERE id = ?",
                params![
                    now,
                    app_version,
                    write_access
                        .filter(|access| !access.is_null())
                        .map(|access| pyjson::dumps(access, false)),
                    device_id
                ],
            )?;
            if kinds.is_empty() {
                return Ok(Vec::new());
            }
            let mut parameters: Vec<rusqlite::types::Value> = ACTIONABLE
                .iter()
                .map(|status| status.as_str().to_string().into())
                .collect();
            parameters.extend(kinds.iter().map(|kind| kind.clone().into()));
            parameters.push(WriteStatus::DeleteRequested.as_str().to_string().into());
            parameters.push(PULL_LIMIT.into());
            let (ids, entries) = {
                let mut statement = transaction.prepare(&format!(
                    "SELECT * FROM writes WHERE status IN (?, ?) AND kind IN ({}) \
                     ORDER BY status = ? DESC, created_at, rowid LIMIT ?",
                    placeholders(kinds.len())
                ))?;
                let rows = statement.query_map(params_from_iter(parameters), |row| {
                    Ok((row.get::<_, String>("id")?, device_entry(row)?))
                })?;
                let rows: Vec<(String, Value)> = rows.collect::<rusqlite::Result<_>>()?;
                rows.into_iter().unzip::<_, _, Vec<_>, Vec<_>>()
            };
            for id in ids {
                transaction.execute(
                    "UPDATE writes SET delivered_at = ? WHERE id = ? AND delivered_at IS NULL",
                    params![now, id],
                )?;
            }
            Ok(entries)
        })
    }

    pub fn ack_write(
        &self,
        write_id: &str,
        device_id: &str,
        result: AckResult,
        healthkit_ids: &[String],
        error: Option<&str>,
    ) -> Result<Entry> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            let row = transaction
                .query_row(
                    "SELECT status, healthkit_ids FROM writes WHERE id = ?",
                    params![write_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()?;
            let Some((status, stored_ids)) = row else {
                return Err(StoreError::NotFound(format!("No entry with id {write_id}")));
            };
            let current = WriteStatus::parse(&status).ok_or_else(|| {
                StoreError::Conflict(format!(
                    "Cannot record {} for an entry that is {status}",
                    result.as_str()
                ))
            })?;
            let Some(target) = transition(current, result) else {
                return Err(StoreError::Conflict(format!(
                    "Cannot record {} for an entry that is {}",
                    result.as_str(),
                    current.as_str()
                )));
            };
            let ids_json = || pyjson::dumps(&json!(healthkit_ids), false);
            if target != current {
                let completed = matches!(
                    target,
                    WriteStatus::Written | WriteStatus::Failed | WriteStatus::Deleted
                )
                .then(|| now.clone());
                let ids = if result == AckResult::Written {
                    Some(ids_json())
                } else {
                    stored_ids
                };
                transaction.execute(
                    "UPDATE writes SET status = ?, updated_at = ?, completed_at = COALESCE(?, completed_at), \
                     device_id = ?, error = ?, healthkit_ids = ? WHERE id = ?",
                    params![
                        target.as_str(),
                        now,
                        completed,
                        device_id,
                        if target == WriteStatus::Failed { error } else { None },
                        ids,
                        write_id
                    ],
                )?;
            } else if result == AckResult::Written
                && current == WriteStatus::DeleteRequested
                && !healthkit_ids.is_empty()
            {
                transaction.execute(
                    "UPDATE writes SET healthkit_ids = ?, device_id = ? WHERE id = ?",
                    params![ids_json(), device_id, write_id],
                )?;
            }
            Ok(transaction.query_row("SELECT * FROM writes WHERE id = ?", params![write_id], Entry::from_row)?)
        })
    }

    /// Cancel an entry, or ask the iPhone to remove it from Apple Health if it may already be there.
    pub fn cancel_write(&self, write_id: &str) -> Result<(Entry, String)> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            let row = transaction
                .query_row(
                    "SELECT status, delivered_at FROM writes WHERE id = ?",
                    params![write_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()?;
            let Some((status_text, delivered_at)) = row else {
                return Err(StoreError::NotFound(format!("No entry with id {write_id}")));
            };
            let status = WriteStatus::parse(&status_text);
            let (target, message) = match status {
                Some(WriteStatus::Pending) if delivered_at.is_none() => (
                    WriteStatus::Cancelled.as_str().to_string(),
                    "Cancelled. It was never written to Apple Health.".to_string(),
                ),
                Some(WriteStatus::Pending | WriteStatus::Written | WriteStatus::Failed) => (
                    WriteStatus::DeleteRequested.as_str().to_string(),
                    "Relay will remove it from Apple Health on its next sync.".to_string(),
                ),
                _ => (
                    status_text.clone(),
                    format!("Nothing to do: the entry is already {status_text}."),
                ),
            };
            if target != status_text {
                transaction.execute(
                    "UPDATE writes SET status = ?, updated_at = ? WHERE id = ?",
                    params![target, now, write_id],
                )?;
            }
            let entry =
                transaction.query_row("SELECT * FROM writes WHERE id = ?", params![write_id], Entry::from_row)?;
            Ok((entry, message))
        })
    }

    // Health data uploaded from Apple Health

    pub fn register_types(&self, types: &[TypeRegistration]) -> Result<()> {
        let now = iso_utc(self.now());
        self.write(|transaction| {
            let mut statement = transaction.prepare(
                "INSERT INTO types (id, kind, title, group_name, unit, aggregation, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (id) DO UPDATE SET kind = excluded.kind, title = excluded.title, \
                 group_name = excluded.group_name, unit = excluded.unit, aggregation = excluded.aggregation, \
                 updated_at = excluded.updated_at",
            )?;
            for entry in types {
                statement.execute(params![
                    entry.id,
                    entry.kind,
                    entry.title,
                    entry.group,
                    entry.unit,
                    entry.aggregation,
                    now
                ])?;
            }
            Ok(())
        })
    }

    /// Every registered type by id, in registration order.
    pub fn types(&self) -> Result<IndexMap<String, TypeEntry>> {
        self.read(|connection| {
            let mut statement =
                connection.prepare("SELECT id, kind, title, group_name, unit, aggregation FROM types")?;
            let rows = statement.query_map([], |row| {
                Ok(TypeEntry {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    title: row.get(2)?,
                    group_name: row.get(3)?,
                    unit: row.get(4)?,
                    aggregation: row.get(5)?,
                })
            })?;
            rows.map(|row| row.map(|entry| (entry.id.clone(), entry))).collect()
        })
    }

    /// Upsert by HealthKit UUID, so a resent batch changes nothing. `complete` means the device has read every type
    /// to the end, so the data is current.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest(
        &self,
        device_id: &str,
        batch_id: &str,
        records: &Records,
        deleted: &[String],
        daily: &[DailyRow],
        rejected: usize,
        complete: bool,
    ) -> Result<IngestResult> {
        let now = iso_utc(self.now());
        let mut counts: IndexMap<String, i64> = IndexMap::new();
        counts.insert("quantities".into(), records.quantities.len() as i64);
        counts.insert("categories".into(), records.categories.len() as i64);
        counts.insert("workouts".into(), records.workouts.len() as i64);
        counts.insert("meals".into(), records.meals.len() as i64);
        self.write(|transaction| {
            upsert_records(transaction, records, device_id, &now)?;
            let mut removed = 0i64;
            let mut deleted_days: IndexMap<String, Vec<String>> = IndexMap::new();
            for table in RECORD_TABLES {
                for chunk in deleted.chunks(500) {
                    if table == "samples" {
                        // The app recomputes HealthKit statistics for the days these samples belonged to.
                        let mut statement = transaction.prepare(&format!(
                            "SELECT type, local_date FROM samples WHERE deleted_at IS NULL AND uuid IN ({})",
                            placeholders(chunk.len())
                        ))?;
                        let rows = statement.query_map(params_from_iter(chunk), |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?;
                        for row in rows {
                            let (type_id, day) = row?;
                            let days = deleted_days.entry(type_id).or_default();
                            if !days.contains(&day) {
                                days.push(day);
                            }
                        }
                    }
                    let mut parameters: Vec<&str> = vec![now.as_str()];
                    parameters.extend(chunk.iter().map(String::as_str));
                    removed += transaction.execute(
                        &format!(
                            "UPDATE {table} SET deleted_at = ? WHERE deleted_at IS NULL AND uuid IN ({})",
                            placeholders(chunk.len())
                        ),
                        params_from_iter(parameters),
                    )? as i64;
                }
            }
            for stat in daily {
                if stat.sum.is_none() && stat.average.is_none() && stat.minimum.is_none() && stat.maximum.is_none() {
                    transaction.execute(
                        "DELETE FROM daily_stats WHERE type = ? AND date = ?",
                        params![stat.type_id, stat.date],
                    )?;
                    continue;
                }
                transaction.execute(
                    "INSERT INTO daily_stats (type, date, sum, average, minimum, maximum, time_zone, device_id, \
                     updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT (type, date) DO UPDATE SET \
                     sum = excluded.sum, average = excluded.average, minimum = excluded.minimum, \
                     maximum = excluded.maximum, time_zone = excluded.time_zone, device_id = excluded.device_id, \
                     updated_at = excluded.updated_at",
                    params![
                        stat.type_id,
                        stat.date,
                        stat.sum,
                        stat.average,
                        stat.minimum,
                        stat.maximum,
                        stat.time_zone,
                        device_id,
                        now
                    ],
                )?;
            }
            counts.insert("deleted".into(), removed);
            counts.insert("daily".into(), daily.len() as i64);
            counts.insert("rejected".into(), rejected as i64);
            for days in deleted_days.values_mut() {
                days.sort();
            }
            if counts.values().any(|count| *count != 0) {
                let counts_json: Map<String, Value> =
                    counts.iter().map(|(key, count)| (key.clone(), json!(count))).collect();
                transaction.execute(
                    "INSERT OR REPLACE INTO uploads (batch_id, device_id, received_at, counts) VALUES (?, ?, ?, ?)",
                    params![
                        batch_id,
                        device_id,
                        now,
                        pyjson::dumps(&Value::Object(counts_json), false)
                    ],
                )?;
            }
            if complete {
                transaction.execute(
                    "UPDATE devices SET last_upload_at = ? WHERE id = ?",
                    params![now, device_id],
                )?;
            }
            Ok(IngestResult {
                counts: counts.clone(),
                deleted_days,
            })
        })
    }

    /// Queue entries whose Apple Health samples Relay has uploaded (and, with `live`, not deleted since).
    pub fn uploaded_write_ids(&self, write_ids: &[String], live: bool) -> Result<Vec<String>> {
        self.read(|connection| Self::uploaded_write_ids_on(connection, write_ids, live))
    }

    pub fn uploaded_write_ids_on(
        connection: &Connection,
        write_ids: &[String],
        live: bool,
    ) -> rusqlite::Result<Vec<String>> {
        if write_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = connection.prepare(&format!(
            "SELECT DISTINCT write_id FROM samples WHERE {}write_id IN ({})",
            if live { "deleted_at IS NULL AND " } else { "" },
            placeholders(write_ids.len())
        ))?;
        let rows = statement.query_map(params_from_iter(write_ids), |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    /// When a paired device last finished reading all of Apple Health, even if nothing had changed.
    pub fn last_upload(&self) -> Result<Option<String>> {
        self.read(Self::last_upload_on)
    }

    pub fn last_upload_on(connection: &Connection) -> rusqlite::Result<Option<String>> {
        connection.query_row(
            "SELECT MAX(last_upload_at) FROM devices WHERE revoked_at IS NULL",
            [],
            |row| row.get(0),
        )
    }

    /// A consistent, compacted copy of the database (the desktop app's Backup button). `destination` must not exist.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        let connection = self.connect()?;
        connection.execute("VACUUM INTO ?", params![destination.to_string_lossy()])?;
        Ok(())
    }

    /// Lightweight database record and connection counts for the Server statistics screen.
    pub fn stats(&self) -> Result<StoreStats> {
        let now = iso_utc(self.now());
        self.snapshot(|connection| {
            let count = |sql: &str| -> rusqlite::Result<u64> {
                let value: i64 = connection.query_row(sql, [], |row| row.get(0))?;
                Ok(u64::try_from(value).unwrap_or(0))
            };
            let count_active = |sql: &str| -> rusqlite::Result<u64> {
                let value: i64 = connection.query_row(sql, params![&now], |row| row.get(0))?;
                Ok(u64::try_from(value).unwrap_or(0))
            };
            let samples = count("SELECT COUNT(*) FROM samples WHERE deleted_at IS NULL")?;
            let categories = count("SELECT COUNT(*) FROM categories WHERE deleted_at IS NULL")?;
            let workouts = count("SELECT COUNT(*) FROM workouts WHERE deleted_at IS NULL")?;
            let food_entries = count("SELECT COUNT(*) FROM food_entries WHERE deleted_at IS NULL")?;
            let daily_stats = count("SELECT COUNT(*) FROM daily_stats")?;
            let data_types = count("SELECT COUNT(*) FROM types")?;
            let uploads = count("SELECT COUNT(*) FROM uploads")?;
            let devices = count("SELECT COUNT(*) FROM devices WHERE revoked_at IS NULL")?;
            let agents =
                count_active("SELECT COUNT(*) FROM agent_grants WHERE revoked_at IS NULL AND expires_at > ?1")?;
            let web_sessions =
                count_active("SELECT COUNT(*) FROM web_sessions WHERE revoked_at IS NULL AND expires_at > ?1")?;
            let pending_writes = count("SELECT COUNT(*) FROM writes WHERE status IN ('pending', 'delete_requested')")?;
            let total_writes = count("SELECT COUNT(*) FROM writes")?;
            let last_upload_at = Self::last_upload_on(connection)?;
            Ok(StoreStats {
                samples,
                categories,
                workouts,
                food_entries,
                daily_stats,
                data_types,
                uploads,
                devices,
                agents,
                web_sessions,
                pending_writes,
                total_writes,
                last_upload_at,
            })
        })
    }
}

/// Summary counts from SQLite for the Server statistics screen.
#[derive(Debug, Clone, Default)]
pub struct StoreStats {
    pub samples: u64,
    pub categories: u64,
    pub workouts: u64,
    pub food_entries: u64,
    pub daily_stats: u64,
    pub data_types: u64,
    pub uploads: u64,
    pub devices: u64,
    pub agents: u64,
    pub web_sessions: u64,
    pub pending_writes: u64,
    pub total_writes: u64,
    pub last_upload_at: Option<String>,
}

impl StoreStats {
    pub fn total_records(&self) -> u64 {
        self.samples + self.categories + self.workouts + self.food_entries + self.daily_stats
    }
}

fn upsert_records(transaction: &Transaction<'_>, records: &Records, device_id: &str, now: &str) -> Result<()> {
    const COMMON: &str = "uuid, start_at, end_at, utc_offset, local_date, source_name, source_bundle_id";
    const COMMON_UPDATES: &str = "start_at = excluded.start_at, end_at = excluded.end_at, \
         utc_offset = excluded.utc_offset, local_date = excluded.local_date, source_name = excluded.source_name, \
         source_bundle_id = excluded.source_bundle_id";
    let statement = |table: &str, extra: &[&str]| {
        let columns = format!("{COMMON}, {}, device_id, received_at", extra.join(", "));
        let count = 7 + extra.len() + 2;
        let updates: Vec<String> = extra
            .iter()
            .map(|column| format!("{column} = excluded.{column}"))
            .collect();
        format!(
            "INSERT INTO {table} ({columns}) VALUES ({}) ON CONFLICT (uuid) DO UPDATE SET {COMMON_UPDATES}, {}, \
             device_id = excluded.device_id, received_at = excluded.received_at, deleted_at = NULL",
            placeholders(count),
            updates.join(", ")
        )
    };
    if !records.quantities.is_empty() {
        let sql = statement(
            "samples",
            &[
                "type",
                "value",
                "unit",
                "device_name",
                "food_name",
                "meal_type",
                "write_id",
                "metadata",
            ],
        );
        let mut insert = transaction.prepare(&sql)?;
        for row in &records.quantities {
            let c = &row.common;
            insert.execute(params![
                c.uuid,
                c.start_at,
                c.end_at,
                c.utc_offset,
                c.local_date,
                c.source_name,
                c.source_bundle_id,
                row.type_id,
                row.value,
                row.unit,
                row.device_name,
                row.food_name,
                row.meal_type,
                row.write_id,
                row.metadata,
                device_id,
                now
            ])?;
        }
    }
    if !records.categories.is_empty() {
        let sql = statement("categories", &["type", "value", "label", "device_name", "metadata"]);
        let mut insert = transaction.prepare(&sql)?;
        for row in &records.categories {
            let c = &row.common;
            insert.execute(params![
                c.uuid,
                c.start_at,
                c.end_at,
                c.utc_offset,
                c.local_date,
                c.source_name,
                c.source_bundle_id,
                row.type_id,
                row.value,
                row.label,
                row.device_name,
                row.metadata,
                device_id,
                now
            ])?;
        }
    }
    if !records.workouts.is_empty() {
        let sql = statement(
            "workouts",
            &[
                "activity",
                "duration_s",
                "energy_kcal",
                "distance_m",
                "avg_heart_rate",
                "min_heart_rate",
                "max_heart_rate",
                "device_name",
                "metadata",
                "events",
            ],
        );
        let mut insert = transaction.prepare(&sql)?;
        for row in &records.workouts {
            let c = &row.common;
            insert.execute(params![
                c.uuid,
                c.start_at,
                c.end_at,
                c.utc_offset,
                c.local_date,
                c.source_name,
                c.source_bundle_id,
                row.activity,
                row.duration_s,
                row.energy_kcal,
                row.distance_m,
                row.avg_heart_rate,
                row.min_heart_rate,
                row.max_heart_rate,
                row.device_name,
                row.metadata,
                row.events,
                device_id,
                now
            ])?;
        }
    }
    if !records.meals.is_empty() {
        let sql = statement("food_entries", &["food_name", "meal_type", "write_id", "sample_uuids"]);
        let mut insert = transaction.prepare(&sql)?;
        for row in &records.meals {
            let c = &row.common;
            insert.execute(params![
                c.uuid,
                c.start_at,
                c.end_at,
                c.utc_offset,
                c.local_date,
                c.source_name,
                c.source_bundle_id,
                row.food_name,
                row.meal_type,
                row.write_id,
                row.sample_uuids,
                device_id,
                now
            ])?;
        }
    }
    Ok(())
}
