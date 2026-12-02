//! The SQLite store: pairing, the write queue state machine and schema migrations from every earlier version.

mod common;

use common::{Env, TestResult};
use relay_hub::store::{
    AGENT_SCHEMA, AckResult, CodeKind, Entry, HEALTH_SCHEMA, PAIRING_FAILURE_LIMIT, SCHEMA, SCHEMA_VERSION, Store,
    StoreError, WEB_SCHEMA, WriteStatus,
};
use serde_json::{Value, json};

fn meal() -> Value {
    json!({"consumed_at": "2026-10-21T12:00:00+02:00", "nutrients": {"energy_kcal": 500.0}})
}

fn queue(store: &Store, key: Option<&str>, fingerprint: &str) -> Entry {
    store
        .create_write("meal", &meal(), "Meal", fingerprint, key)
        .map(|(entry, _)| entry)
        .unwrap_or_else(|error| panic!("{error}"))
}

fn device(store: &Store) -> String {
    let (code, _) = store
        .create_pairing_code("iPhone", 10, CodeKind::Device)
        .unwrap_or_else(|error| panic!("{error}"));
    store
        .redeem_pairing_code(&code, Some("Ben's iPhone"))
        .unwrap_or_else(|error| panic!("{error}"))
        .device_id
}

fn pull(store: &Store, device_id: &str, kinds: &[&str]) -> Vec<Value> {
    let kinds: Vec<String> = kinds.iter().map(|kind| kind.to_string()).collect();
    store
        .pull_writes(device_id, &kinds, Some(&json!({"meal": "authorized"})), Some("1.1"))
        .unwrap_or_else(|error| panic!("{error}"))
}

#[test]
fn pairing_code_works_once_and_only_its_hash_is_stored() -> TestResult {
    let env = Env::new();
    let (code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    let typed = format!("{}-{}", code[..4].to_lowercase(), &code[4..]);
    let paired = env.store.redeem_pairing_code(&typed, Some("Ben's iPhone"))?;
    assert_eq!(paired.name, "Ben's iPhone");
    assert_eq!(
        env.store.authenticate_device(&paired.token)?.map(|device| device.id),
        Some(paired.device_id.clone())
    );
    assert!(matches!(
        env.store.redeem_pairing_code(&code, None),
        Err(StoreError::NotFound(_))
    ));
    let connection = rusqlite::Connection::open(env.store.path())?;
    let mut dump = String::new();
    for table in ["pairing_codes", "devices"] {
        let mut statement = connection.prepare(&format!("SELECT * FROM {table}"))?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            for index in 0..columns {
                if let Ok(Some(value)) = row.get::<_, Option<String>>(index) {
                    dump.push_str(&value);
                }
            }
        }
    }
    assert!(!dump.contains(&code) && !dump.contains(&paired.token));
    Ok(())
}

#[test]
fn expired_code_is_rejected() -> TestResult {
    let env = Env::new();
    let (code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    env.clock.advance_minutes(11);
    assert!(matches!(
        env.store.redeem_pairing_code(&code, None),
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[test]
fn repeated_wrong_codes_revoke_open_codes_without_locking_out_new_ones() -> TestResult {
    let env = Env::new();
    let (code, _) = env.store.create_pairing_code("iPhone", 30, CodeKind::Device)?;
    for _ in 0..PAIRING_FAILURE_LIMIT - 1 {
        assert!(matches!(
            env.store.redeem_pairing_code("AAAAAAAA", None),
            Err(StoreError::NotFound(_))
        ));
    }
    assert!(matches!(
        env.store.redeem_pairing_code("AAAAAAAA", None),
        Err(StoreError::RateLimited(_))
    ));
    assert!(matches!(
        env.store.redeem_pairing_code(&code, None),
        Err(StoreError::NotFound(_))
    ));
    let (fresh, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    assert!(env.store.redeem_pairing_code(&fresh, None)?.token.starts_with("rh_"));
    Ok(())
}

#[test]
fn failures_outside_the_window_do_not_count() -> TestResult {
    let env = Env::new();
    for _ in 0..PAIRING_FAILURE_LIMIT - 1 {
        let _ = env.store.redeem_pairing_code("AAAAAAAA", None);
    }
    env.clock.advance_minutes(16);
    assert!(matches!(
        env.store.redeem_pairing_code("AAAAAAAA", None),
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[test]
fn revoked_device_cannot_authenticate() -> TestResult {
    let env = Env::new();
    let (code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    let paired = env.store.redeem_pairing_code(&code, None)?;
    assert_eq!(paired.name, "iPhone");
    assert!(env.store.revoke_device(&paired.device_id)?);
    assert!(!env.store.revoke_device(&paired.device_id)?);
    assert_eq!(env.store.authenticate_device(&paired.token)?, None);
    assert!(env.store.list_devices(false)?.is_empty());
    assert_eq!(env.store.list_devices(true)?.len(), 1);
    Ok(())
}

#[test]
fn device_names_are_trimmed_and_shortened() -> TestResult {
    let env = Env::new();
    let (code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    let long = format!("  {}  ", "n".repeat(100));
    assert_eq!(env.store.redeem_pairing_code(&code, Some(&long))?.name.len(), 80);
    let (code, _) = env.store.create_pairing_code("Fallback", 10, CodeKind::Device)?;
    assert_eq!(env.store.redeem_pairing_code(&code, Some("   "))?.name, "Fallback");
    Ok(())
}

#[test]
fn write_is_delivered_written_and_acknowledged_idempotently() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let entry = queue(&env.store, None, "a");
    let delivered = pull(&env.store, &device_id, &["meal"]);
    assert_eq!(
        delivered,
        vec![
            json!({"id": entry.id, "kind": "meal", "action": "write", "revision": 1, "created_at": entry.created_at, "data": meal()})
        ]
    );
    assert!(env.store.get_write(&entry.id)?.delivered_at.is_some());
    let mut written = None;
    for _ in 0..2 {
        written = Some(
            env.store
                .ack_write(&entry.id, &device_id, AckResult::Written, &["HK-1".into()], None)?,
        );
    }
    let written = written.ok_or("no ack")?;
    assert_eq!(written.status, "written");
    assert_eq!(written.healthkit_ids, ["HK-1"]);
    assert!(pull(&env.store, &device_id, &["meal"]).is_empty());
    Ok(())
}

#[test]
fn cancel_before_delivery_never_reaches_the_phone() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let entry = queue(&env.store, None, "a");
    let (cancelled, message) = env.store.cancel_write(&entry.id)?;
    assert_eq!(cancelled.status, "cancelled");
    assert!(message.contains("never written"));
    assert!(pull(&env.store, &device_id, &["meal"]).is_empty());
    assert!(matches!(
        env.store
            .ack_write(&entry.id, &device_id, AckResult::Written, &[], None),
        Err(StoreError::Conflict(_))
    ));
    Ok(())
}

#[test]
fn cancel_racing_a_write_removes_it_from_apple_health() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let entry = queue(&env.store, None, "a");
    pull(&env.store, &device_id, &["meal"]);
    assert_eq!(env.store.cancel_write(&entry.id)?.0.status, "delete_requested");
    // The phone finishes the write it already started; the cancellation still wins.
    let raced = env
        .store
        .ack_write(&entry.id, &device_id, AckResult::Written, &["HK".into()], None)?;
    assert_eq!(raced.status, "delete_requested");
    assert_eq!(raced.healthkit_ids, ["HK"]);
    let removal = pull(&env.store, &device_id, &["meal"]);
    assert_eq!(removal.len(), 1);
    assert_eq!(removal[0]["action"], "delete");
    let done = env
        .store
        .ack_write(&entry.id, &device_id, AckResult::Deleted, &[], None)?;
    assert_eq!(done.status, "deleted");
    assert!(done.completed_at.is_some());
    assert_eq!(env.store.cancel_write(&entry.id)?.0.status, "deleted");
    Ok(())
}

#[test]
fn cancelling_a_failed_write_still_verifies_removal() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let entry = queue(&env.store, None, "a");
    pull(&env.store, &device_id, &["meal"]);
    let failed = env
        .store
        .ack_write(&entry.id, &device_id, AckResult::Failed, &[], Some("Invalid"))?;
    assert_eq!(failed.status, "failed");
    assert_eq!(failed.error.as_deref(), Some("Invalid"));
    // A failure report can follow a save whose earlier ack was lost, so the phone checks Apple Health.
    assert_eq!(env.store.cancel_write(&entry.id)?.0.status, "delete_requested");
    let actions: Vec<Value> = pull(&env.store, &device_id, &["meal"])
        .iter()
        .map(|write| write["action"].clone())
        .collect();
    assert_eq!(actions, [json!("delete")]);
    Ok(())
}

#[test]
fn invalid_acknowledgements_are_rejected() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let entry = queue(&env.store, None, "a");
    assert!(matches!(
        env.store
            .ack_write(&entry.id, &device_id, AckResult::Deleted, &[], None),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        env.store
            .ack_write("missing", &device_id, AckResult::Written, &[], None),
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[test]
fn idempotency_key_returns_the_original_entry() -> TestResult {
    let env = Env::new();
    let first = queue(&env.store, Some("lunch-1"), "a");
    let (again, created) = env.store.create_write("meal", &meal(), "Meal", "a", Some("lunch-1"))?;
    assert_eq!(again.id, first.id);
    assert!(!created);
    assert!(matches!(
        env.store
            .create_write("meal", &meal(), "Meal", "different", Some("lunch-1")),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(env.store.list_writes(None, 50)?.len(), 1);
    Ok(())
}

#[test]
fn removals_are_delivered_before_older_writes() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    let older = queue(&env.store, Some("a"), "a");
    let newer = queue(&env.store, Some("b"), "b");
    pull(&env.store, &device_id, &["meal"]);
    env.store.cancel_write(&newer.id)?;
    let order: Vec<(Value, Value)> = pull(&env.store, &device_id, &["meal"])
        .iter()
        .map(|write| (write["id"].clone(), write["action"].clone()))
        .collect();
    assert_eq!(
        order,
        vec![(json!(newer.id), json!("delete")), (json!(older.id), json!("write"))]
    );
    Ok(())
}

#[test]
fn pull_only_returns_kinds_the_app_supports() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    queue(&env.store, None, "a");
    assert!(pull(&env.store, &device_id, &[]).is_empty());
    assert!(pull(&env.store, &device_id, &["workout"]).is_empty());
    assert_eq!(pull(&env.store, &device_id, &["meal"]).len(), 1);
    assert_eq!(
        env.store.list_devices(false)?[0].write_access,
        Some(json!({"meal": "authorized"}))
    );
    Ok(())
}

#[test]
fn pulls_deliver_at_most_two_hundred_entries() -> TestResult {
    let env = Env::new();
    let device_id = device(&env.store);
    for index in 0..205 {
        queue(&env.store, Some(&format!("k{index}")), &format!("f{index}"));
    }
    assert_eq!(pull(&env.store, &device_id, &["meal"]).len(), 200);
    Ok(())
}

#[test]
fn preview_database_keeps_pairing_and_gains_health_tables() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("preview.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute_batch(&format!(
            "{SCHEMA} CREATE TABLE nutrition_samples (uuid TEXT); PRAGMA user_version = 1;"
        ))?;
        connection.execute(
            "INSERT INTO devices (id, name, token_hash, created_at) VALUES ('d', 'iPhone', 'h', 'now')",
            [],
        )?;
    }
    let store = Store::open(&path)?;
    assert_eq!(
        store
            .list_devices(false)?
            .iter()
            .map(|device| device.id.as_str())
            .collect::<Vec<_>>(),
        ["d"]
    );
    assert!(store.types()?.is_empty());
    let leftover: i64 = store.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'nutrition_samples'",
            [],
            |r| r.get(0),
        )
    })?;
    assert_eq!(leftover, 0);
    let version: i64 = store.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
    assert_eq!(version, SCHEMA_VERSION);
    Ok(())
}

#[test]
fn existing_database_gains_web_sign_in_and_keeps_devices() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("v2.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute_batch(&format!("{SCHEMA} {HEALTH_SCHEMA} PRAGMA user_version = 2;"))?;
        connection.execute(
            "INSERT INTO devices (id, name, token_hash, created_at) VALUES ('d', 'iPhone', 'h', 'now')",
            [],
        )?;
        connection.execute(
            "INSERT INTO pairing_codes (code_hash, name, created_at, expires_at) VALUES ('c', 'iPhone', 'now', 'later')",
            [],
        )?;
    }
    let store = Store::open(&path)?;
    assert_eq!(store.list_devices(false)?.len(), 1);
    let kind: String = store.read(|c| c.query_row("SELECT kind FROM pairing_codes", [], |r| r.get(0)))?;
    assert_eq!(kind, "device");
    let version: i64 = store.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
    assert_eq!(version, SCHEMA_VERSION);
    assert!(store.list_web_sessions(false)?.is_empty());
    Ok(())
}

#[test]
fn existing_database_gains_agent_tables() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("v3.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute_batch(&format!(
            "{SCHEMA} {HEALTH_SCHEMA} {WEB_SCHEMA} PRAGMA user_version = 3;"
        ))?;
        connection.execute(
            "INSERT INTO web_sessions (id, name, token_hash, created_at, last_seen_at, expires_at) \
             VALUES ('s', 'Laptop', 'h', 'now', 'now', '9999')",
            [],
        )?;
    }
    let store = Store::open(&path)?;
    assert_eq!(
        store
            .list_web_sessions(false)?
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["s"]
    );
    let version: i64 = store.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
    assert_eq!(version, SCHEMA_VERSION);
    assert!(store.list_agent_grants(false)?.is_empty());
    assert!(AGENT_SCHEMA.contains("agent_grants"));
    Ok(())
}

#[test]
fn database_from_a_newer_version_is_refused() -> TestResult {
    let env = Env::new();
    rusqlite::Connection::open(env.store.path())?.execute_batch("PRAGMA user_version = 99")?;
    assert!(matches!(Store::open(env.store.path()), Err(StoreError::Schema(_))));
    Ok(())
}

#[test]
fn new_databases_use_wal_and_the_current_schema() -> TestResult {
    let env = Env::new();
    let mode: String = env
        .store
        .read(|c| c.query_row("PRAGMA journal_mode", [], |r| r.get(0)))?;
    assert_eq!(mode, "wal");
    let tables: Vec<String> = env.store.read(|c| {
        let mut statement = c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
        let rows = statement.query_map([], |r| r.get(0))?;
        rows.collect()
    })?;
    for table in [
        "agent_grants",
        "categories",
        "daily_stats",
        "devices",
        "food_entries",
        "oauth_clients",
        "pairing_codes",
        "pairing_failures",
        "samples",
        "types",
        "uploads",
        "web_sessions",
        "workouts",
        "writes",
    ] {
        assert!(tables.iter().any(|name| name == table), "{table}");
    }
    Ok(())
}

#[test]
fn backups_are_complete_copies() -> TestResult {
    let env = Env::new();
    queue(&env.store, None, "a");
    let copy = env.dir.path().join("backup.sqlite3");
    env.store.backup_to(&copy)?;
    let restored = Store::open(&copy)?;
    assert_eq!(restored.list_writes(Some(&[WriteStatus::Pending]), 10)?.len(), 1);
    Ok(())
}

#[test]
fn concurrent_opens_migrate_a_v2_database_without_racing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("race.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute_batch(&format!("{SCHEMA} {HEALTH_SCHEMA} PRAGMA user_version = 2;"))?;
    }
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                Store::open(&path)
            })
        })
        .collect();
    for handle in handles {
        let store = handle.join().map_err(|_| "thread panicked")??;
        let version: i64 = store.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
        assert_eq!(version, SCHEMA_VERSION);
    }
    Ok(())
}
