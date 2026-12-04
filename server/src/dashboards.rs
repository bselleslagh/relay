//! Agent-created dashboards, typed custom trackers, published analysis datasets and live snapshot evaluation.
//!
//! Dashboards are saved as versioned declarative JSON specs in SQLite. Relay Hub validates every spec and evaluates
//! its queries into a render-ready snapshot that both the Desktop/Web UI (`server/web`) and the native iOS app
//! (`Relay`) draw without duplicating query or aggregation logic.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::nutrients::NUTRIENTS;
use crate::pyjson::{self, round_to};
use crate::secrets;
use crate::store::{Store, StoreError};
use crate::summaries;
use crate::time::{add_days, day_number, format_date, iso_utc, parse_date};
use crate::tools::{ToolContext, ToolError};

pub const SPEC_VERSION: i64 = 1;
pub const SNAPSHOT_VERSION: i64 = 1;
pub const MAX_SPEC_BYTES: usize = 128 * 1024;
pub const MAX_WIDGETS: usize = 24;
pub const MAX_QUERIES: usize = 24;
pub const MAX_WINDOW_DAYS: i64 = 730;
pub const MAX_SERIES_POINTS: usize = 400;
pub const MAX_TABLE_ROWS: usize = 100;
pub const MAX_TRACKER_BATCH: usize = 200;

pub const WIDGET_KINDS: [&str; 10] = [
    "brief",
    "kpi_grid",
    "progress",
    "series_chart",
    "horizontal_bar",
    "sparkline_grid",
    "status_strip",
    "comparison_bar",
    "table",
    "countdown",
];

pub const QUERY_SOURCES: [&str; 6] = ["daily_stats", "samples", "workouts", "sleep", "nutrition", "tracker"];

pub const TRACKER_FIELD_TYPES: [&str; 5] = ["number", "integer", "boolean", "text", "date"];

pub const DATASET_KINDS: [&str; 8] = [
    "brief",
    "table",
    "series",
    "kpi_grid",
    "comparison",
    "status_strip",
    "horizontal_bar",
    "sparkline_grid",
];

/// Validate a lowercase identifier slug (dashboard id, tracker id, dataset key, widget id).
pub fn is_valid_slug(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-'))
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn fingerprint(value: &Value) -> String {
    sha256_hex(&pyjson::dumps(value, true))
}

fn validation_error(tool: &str, problems: Vec<(String, String)>) -> ToolError {
    ToolError::Invalid {
        tool: tool.to_string(),
        problems,
    }
}

/// Capabilities advertised to MCP agents so they discover valid widget kinds, sources, transforms and trackers.
pub fn capabilities(context: &ToolContext, source_filter: Option<&str>) -> Result<Value, ToolError> {
    let trackers = list_trackers_raw(&context.store, false)?;
    let data_types = summaries::data_types(&context.store)?;
    let activities: Vec<String> = context.store.read(|connection| {
        let mut stmt =
            connection.prepare("SELECT DISTINCT activity FROM workouts WHERE deleted_at IS NULL ORDER BY activity")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect()
    })?;

    let mut sources = json!({
        "daily_stats": {
            "description": "HealthKit daily statistics (merged across iPhone & Watch). Use metric key/title/ID and stat: sum|average|minimum|maximum|auto.",
            "available_metrics": data_types.len(),
        },
        "samples": {
            "description": "Individual HealthKit quantity readings (e.g. body_mass, heart_rate_variability_sdnn). Supports reduce: latest|average|min|max|sum|count.",
        },
        "workouts": {
            "description": "Full-precision live workouts table. Fields: distance_m, duration_s, energy_kcal, avg_heart_rate, max_heart_rate, pace_s_per_km, count. Supports where.activity and rows mode.",
            "observed_activities": activities,
        },
        "sleep": {
            "description": "Sessionized nightly sleep (dated by wake-up day). Fields: asleep_min, deep_min, rem_min, core_min, awake_min, in_bed_min, efficiency_pct, bedtime_hour (midnight-wrapped hours from 18:00).",
        },
        "nutrition": {
            "description": "Daily nutrition totals (energy_kcal, protein_g, carbohydrates_g, fat_g, fiber_g, sugar_g, water_ml, caffeine_mg).",
        },
        "tracker": {
            "description": "User/agent-defined typed trackers (e.g. lift_sets, running_plan, daily_journal). Supports where filters, group_by, rows mode, and derived expressions: volume (load*reps) and e1rm (Epley 1RM).",
            "trackers": trackers,
        },
    });

    if let Some(filter) = source_filter {
        let single = sources.as_object().and_then(|map| map.get(filter)).cloned();
        match single {
            Some(detail) => {
                sources = json!({ filter: detail });
            }
            None => {
                return Err(validation_error(
                    "get_dashboard_capabilities",
                    vec![(
                        "source".into(),
                        format!("Unknown source '{filter}'. Choose one of: {}", QUERY_SOURCES.join(", ")),
                    )],
                ));
            }
        }
    }

    Ok(json!({
        "spec_version": SPEC_VERSION,
        "snapshot_version": SNAPSHOT_VERSION,
        "widget_kinds": WIDGET_KINDS,
        "dataset_kinds": DATASET_KINDS,
        "transforms": [
            {"kind": "rolling_avg", "params": {"window": "integer days/buckets (e.g. 7)"}},
            {"kind": "rolling_band", "params": {"window": "integer (e.g. 30)", "sigma": "float default 1.0"}},
            {"kind": "ewma", "params": {"alpha": "float 0..1 default 0.25"}},
            {"kind": "acwr", "params": {"acute": "int default 7", "chronic": "int default 28"}},
            {"kind": "rolling_shortfall", "params": {"window": "int default 7", "target": "float daily target"}},
            {"kind": "baseline", "params": {}},
            {"kind": "scale", "params": {"factor": "float multiplier"}},
        ],
        "tones": ["accent", "good", "warn", "alert", "muted", "blue", "purple", "coral"],
        "limits": {
            "max_spec_bytes": MAX_SPEC_BYTES,
            "max_widgets": MAX_WIDGETS,
            "max_queries": MAX_QUERIES,
            "max_window_days": MAX_WINDOW_DAYS,
            "max_series_points": MAX_SERIES_POINTS,
            "max_table_rows": MAX_TABLE_ROWS,
        },
        "sources": sources,
        "time_zone": context.settings.timezone,
        "synced_at": context.store.last_upload()?,
    }))
}

// ============================================================================
// Trackers (user/agent-defined typed collections)
// ============================================================================

pub fn list_trackers_raw(store: &Store, include_archived: bool) -> Result<Vec<Value>, StoreError> {
    store.read(|connection| {
        let sql = if include_archived {
            "SELECT t.id, t.title, t.description, t.fields_json, t.created_by, t.created_at, t.updated_at, t.archived_at,
                    (SELECT COUNT(*) FROM tracker_records r WHERE r.tracker_id = t.id AND r.deleted_at IS NULL) AS records,
                    (SELECT MAX(local_date) FROM tracker_records r WHERE r.tracker_id = t.id AND r.deleted_at IS NULL) AS last_date
             FROM trackers t ORDER BY t.id"
        } else {
            "SELECT t.id, t.title, t.description, t.fields_json, t.created_by, t.created_at, t.updated_at, t.archived_at,
                    (SELECT COUNT(*) FROM tracker_records r WHERE r.tracker_id = t.id AND r.deleted_at IS NULL) AS records,
                    (SELECT MAX(local_date) FROM tracker_records r WHERE r.tracker_id = t.id AND r.deleted_at IS NULL) AS last_date
             FROM trackers t WHERE t.archived_at IS NULL ORDER BY t.id"
        };
        let mut stmt = connection.prepare(sql)?;
        let rows = stmt.query_map([], |row| {
            let fields_str: String = row.get(3)?;
            let fields: Value = serde_json::from_str(&fields_str).unwrap_or_else(|_| json!([]));
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "title": row.get::<_, String>(1)?,
                "description": row.get::<_, Option<String>>(2)?,
                "fields": fields,
                "created_by": row.get::<_, String>(4)?,
                "created_at": row.get::<_, String>(5)?,
                "updated_at": row.get::<_, String>(6)?,
                "archived_at": row.get::<_, Option<String>>(7)?,
                "records": row.get::<_, i64>(8)?,
                "last_date": row.get::<_, Option<String>>(9)?,
            }))
        })?;
        rows.collect()
    })
}

#[derive(Clone, Debug)]
struct FieldDef {
    name: String,
    kind: String,
    unit: Option<String>,
    required: bool,
}

fn parse_tracker_fields(value: &Value) -> Result<Vec<FieldDef>, Vec<(String, String)>> {
    let mut problems = Vec::new();
    let Some(items) = value.as_array() else {
        return Err(vec![(
            "fields".into(),
            "fields must be a non-empty array of field definitions".into(),
        )]);
    };
    if items.is_empty() || items.len() > 32 {
        return Err(vec![(
            "fields".into(),
            "Provide between 1 and 32 field definitions".into(),
        )]);
    }
    let mut seen = BTreeSet::new();
    let mut defs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let path = format!("fields[{index}]");
        let Some(obj) = item.as_object() else {
            problems.push((path, "Field definition must be an object".into()));
            continue;
        };
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();
        if !is_valid_slug(name) {
            problems.push((
                format!("{path}.name"),
                "Field name must be lowercase alphanumeric/underscore starting with a letter".into(),
            ));
        } else if !seen.insert(name.to_string()) {
            problems.push((format!("{path}.name"), format!("Duplicate field '{name}'")));
        }
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if !TRACKER_FIELD_TYPES.contains(&kind) {
            problems.push((
                format!("{path}.type"),
                format!("type must be one of: {}", TRACKER_FIELD_TYPES.join(", ")),
            ));
        }
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let required = obj.get("required").and_then(Value::as_bool).unwrap_or(false);
        defs.push(FieldDef {
            name: name.to_string(),
            kind: kind.to_string(),
            unit,
            required,
        });
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(defs)
}

fn load_tracker_fields(connection: &Connection, tracker_id: &str) -> rusqlite::Result<Option<Vec<FieldDef>>> {
    let fields_json: Option<String> = connection
        .query_row(
            "SELECT fields_json FROM trackers WHERE id = ? AND archived_at IS NULL",
            params![tracker_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(fields_json) = fields_json else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&fields_json).unwrap_or_else(|_| json!([]));
    Ok(Some(parse_tracker_fields(&parsed).unwrap_or_default()))
}

pub fn save_tracker(
    context: &ToolContext,
    id: &str,
    title: &str,
    description: Option<&str>,
    fields: &Value,
) -> Result<Value, ToolError> {
    let mut problems = Vec::new();
    if !is_valid_slug(id) {
        problems.push((
            "id".into(),
            "Tracker id must be lowercase letters, digits, underscores or hyphens starting with a letter".into(),
        ));
    }
    if title.trim().is_empty() || title.len() > 120 {
        problems.push(("title".into(), "title must be 1 to 120 characters".into()));
    }
    let defs = match parse_tracker_fields(fields) {
        Ok(defs) => defs,
        Err(mut field_problems) => {
            problems.append(&mut field_problems);
            Vec::new()
        }
    };
    if !problems.is_empty() {
        return Err(validation_error("save_tracker", problems));
    }
    let normalized_fields: Vec<Value> = defs
        .iter()
        .map(|def| {
            let mut obj = Map::new();
            obj.insert("name".into(), json!(def.name));
            obj.insert("type".into(), json!(def.kind));
            if let Some(unit) = &def.unit {
                obj.insert("unit".into(), json!(unit));
            }
            if def.required {
                obj.insert("required".into(), json!(true));
            }
            Value::Object(obj)
        })
        .collect();
    let fields_json = serde_json::to_string(&normalized_fields).unwrap_or_else(|_| "[]".into());
    let now = iso_utc(context.store.now());
    let actor = context.actor_label();
    context.store.write(|tx| {
        let existing: Option<String> = tx
            .query_row("SELECT fields_json FROM trackers WHERE id = ?", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        if existing.is_some() {
            tx.execute(
                "UPDATE trackers SET title = ?, description = ?, fields_json = ?, updated_at = ?, archived_at = NULL WHERE id = ?",
                params![title.trim(), description, fields_json, now, id],
            )?;
        } else {
            tx.execute(
                "INSERT INTO trackers (id, title, description, fields_json, created_by, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![id, title.trim(), description, fields_json, actor, now, now],
            )?;
        }
        Ok(())
    })?;
    Ok(json!({
        "id": id,
        "title": title.trim(),
        "description": description,
        "fields": normalized_fields,
        "updated_at": now,
    }))
}

pub fn write_tracker_records(
    context: &ToolContext,
    tracker_id: &str,
    records: &[Value],
    delete_ids: &[String],
) -> Result<Value, ToolError> {
    if records.len() + delete_ids.len() > MAX_TRACKER_BATCH {
        return Err(ToolError::Failed(format!(
            "Send at most {MAX_TRACKER_BATCH} records per call"
        )));
    }
    let fields = context
        .store
        .read(|conn| load_tracker_fields(conn, tracker_id))?
        .ok_or_else(|| {
            ToolError::Failed(format!(
                "Unknown tracker '{tracker_id}'. Create it first with save_tracker."
            ))
        })?;

    let field_map: BTreeMap<&str, &FieldDef> = fields.iter().map(|def| (def.name.as_str(), def)).collect();
    let mut problems = Vec::new();
    struct PreparedRecord {
        id: String,
        local_date: String,
        recorded_at: String,
        end_date: Option<String>,
        values_json: String,
        note: Option<String>,
        idempotency_key: Option<String>,
        fingerprint: String,
    }
    let now_ts = context.store.now();
    let now_iso = iso_utc(now_ts);
    let default_date = format_date(context.today());
    let mut prepared = Vec::with_capacity(records.len());

    for (index, item) in records.iter().enumerate() {
        let base = format!("records[{index}]");
        let Some(obj) = item.as_object() else {
            problems.push((base, "Record must be an object".into()));
            continue;
        };
        let local_date = match obj
            .get("date")
            .or_else(|| obj.get("local_date"))
            .and_then(Value::as_str)
        {
            Some(raw) => match parse_date(raw) {
                Some(parsed) => format_date(parsed),
                None => {
                    problems.push((format!("{base}.date"), "Expected YYYY-MM-DD".into()));
                    continue;
                }
            },
            None => default_date.clone(),
        };
        let end_date = match obj.get("end_date") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => match parse_date(raw) {
                Some(parsed) => Some(format_date(parsed)),
                None => {
                    problems.push((format!("{base}.end_date"), "Expected YYYY-MM-DD".into()));
                    None
                }
            },
            Some(_) => {
                problems.push((format!("{base}.end_date"), "Expected YYYY-MM-DD string".into()));
                None
            }
        };
        let recorded_at = obj
            .get("recorded_at")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| now_iso.clone());
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(500).collect());
        let idempotency_key = obj
            .get("idempotency_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| secrets::uuid4().unwrap_or_else(|_| format!("rec-{index}")));

        let Some(values) = obj.get("values").and_then(Value::as_object) else {
            problems.push((format!("{base}.values"), "values must be a JSON object".into()));
            continue;
        };
        for def in &fields {
            if def.required && !values.contains_key(&def.name) {
                problems.push((
                    format!("{base}.values.{}", def.name),
                    format!("Missing required field '{}'", def.name),
                ));
            }
        }
        let mut clean_values = Map::new();
        for (key, value) in values {
            let Some(def) = field_map.get(key.as_str()) else {
                problems.push((
                    format!("{base}.values.{key}"),
                    format!("Unknown field '{key}' for tracker '{tracker_id}'"),
                ));
                continue;
            };
            if value.is_null() {
                if def.required {
                    problems.push((
                        format!("{base}.values.{key}"),
                        format!("Required field '{key}' cannot be null"),
                    ));
                }
                continue;
            }
            let valid = match def.kind.as_str() {
                "number" => value.as_f64().is_some_and(f64::is_finite),
                "integer" => value.as_i64().is_some(),
                "boolean" => value.is_boolean(),
                "text" => value.is_string(),
                "date" => value.as_str().is_some_and(|raw| parse_date(raw).is_some()),
                _ => false,
            };
            if !valid {
                problems.push((
                    format!("{base}.values.{key}"),
                    format!("Field '{key}' must be a valid {}", def.kind),
                ));
                continue;
            }
            clean_values.insert(key.clone(), value.clone());
        }
        let values_val = Value::Object(clean_values);
        let fp = fingerprint(&json!({
            "tracker_id": tracker_id,
            "local_date": local_date,
            "end_date": end_date,
            "values": values_val,
            "note": note,
        }));
        prepared.push(PreparedRecord {
            id,
            local_date,
            recorded_at,
            end_date,
            values_json: serde_json::to_string(&values_val).unwrap_or_else(|_| "{}".into()),
            note,
            idempotency_key,
            fingerprint: fp,
        });
    }

    if !problems.is_empty() {
        return Err(validation_error("write_tracker_records", problems));
    }

    let actor = context.actor_label();
    let mut written_ids = Vec::with_capacity(prepared.len());
    let mut deleted_count = 0usize;

    context.store.write(|tx| {
        for rec in prepared {
            if let Some(key) = &rec.idempotency_key
                && let Some((existing_id, existing_fp)) = tx
                    .query_row(
                        "SELECT id, fingerprint FROM tracker_records WHERE idempotency_key = ?",
                        params![key],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()?
            {
                if existing_fp != rec.fingerprint {
                    return Err(StoreError::Conflict(format!(
                        "idempotency_key '{key}' was already used with different values"
                    )));
                }
                written_ids.push(existing_id);
                continue;
            }
            tx.execute(
                "INSERT INTO tracker_records
                    (id, tracker_id, local_date, recorded_at, end_date, values_json, note, idempotency_key, fingerprint, created_by, created_at, updated_at, deleted_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(id) DO UPDATE SET
                    local_date = excluded.local_date,
                    recorded_at = excluded.recorded_at,
                    end_date = excluded.end_date,
                    values_json = excluded.values_json,
                    note = excluded.note,
                    fingerprint = excluded.fingerprint,
                    updated_at = excluded.updated_at,
                    deleted_at = NULL",
                params![
                    rec.id,
                    tracker_id,
                    rec.local_date,
                    rec.recorded_at,
                    rec.end_date,
                    rec.values_json,
                    rec.note,
                    rec.idempotency_key,
                    rec.fingerprint,
                    actor,
                    now_iso,
                    now_iso
                ],
            )?;
            written_ids.push(rec.id);
        }
        for delete_id in delete_ids {
            deleted_count += tx.execute(
                "UPDATE tracker_records SET deleted_at = ?, updated_at = ? WHERE id = ? AND tracker_id = ? AND deleted_at IS NULL",
                params![now_iso, now_iso, delete_id, tracker_id],
            )?;
        }
        Ok(())
    })?;

    Ok(json!({
        "tracker_id": tracker_id,
        "written": written_ids.len(),
        "ids": written_ids,
        "deleted": deleted_count,
    }))
}

pub fn list_tracker_records(
    context: &ToolContext,
    tracker_id: &str,
    start: Option<Date>,
    end: Option<Date>,
    limit: usize,
) -> Result<Value, ToolError> {
    let exists = context
        .store
        .read(|conn| load_tracker_fields(conn, tracker_id))?
        .is_some();
    if !exists {
        return Err(ToolError::Failed(format!("Unknown tracker '{tracker_id}'")));
    }
    let rows = context.store.read(|conn| {
        let mut sql = String::from(
            "SELECT id, local_date, recorded_at, end_date, values_json, note, created_by, updated_at
             FROM tracker_records WHERE tracker_id = ? AND deleted_at IS NULL",
        );
        let mut args: Vec<String> = vec![tracker_id.to_string()];
        if let Some(start) = start {
            sql.push_str(" AND local_date >= ?");
            args.push(format_date(start));
        }
        if let Some(end) = end {
            sql.push_str(" AND local_date <= ?");
            args.push(format_date(end));
        }
        sql.push_str(" ORDER BY local_date DESC, recorded_at DESC LIMIT ?");
        let mut params_vec: Vec<rusqlite::types::Value> = args.into_iter().map(rusqlite::types::Value::Text).collect();
        params_vec.push(rusqlite::types::Value::Integer(limit as i64));
        let mut stmt = conn.prepare(&sql)?;
        let iter = stmt.query_map(params_from_iter(params_vec), |row| {
            let values_str: String = row.get(4)?;
            let values: Value = serde_json::from_str(&values_str).unwrap_or_else(|_| json!({}));
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "date": row.get::<_, String>(1)?,
                "recorded_at": row.get::<_, String>(2)?,
                "end_date": row.get::<_, Option<String>>(3)?,
                "values": values,
                "note": row.get::<_, Option<String>>(5)?,
                "created_by": row.get::<_, String>(6)?,
                "updated_at": row.get::<_, String>(7)?,
            }))
        })?;
        iter.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    Ok(json!({
        "tracker_id": tracker_id,
        "count": rows.len(),
        "records": rows,
    }))
}

// ============================================================================
// Published Datasets & AI Coach Briefs
// ============================================================================

pub fn publish_dashboard_data(
    context: &ToolContext,
    dashboard_id: &str,
    key: &str,
    kind: &str,
    payload: &Value,
    computed_at: Option<&str>,
) -> Result<Value, ToolError> {
    let mut problems = Vec::new();
    if dashboard_id != "*" && !is_valid_slug(dashboard_id) {
        problems.push(("dashboard_id".into(), "dashboard_id must be a valid slug or '*'".into()));
    }
    if !is_valid_slug(key) {
        problems.push(("key".into(), "key must be a valid lowercase slug".into()));
    }
    if !DATASET_KINDS.contains(&kind) {
        problems.push((
            "kind".into(),
            format!("kind must be one of: {}", DATASET_KINDS.join(", ")),
        ));
    }
    if !payload.is_object() {
        problems.push(("payload".into(), "payload must be a JSON object".into()));
    }
    let payload_str = serde_json::to_string(payload).unwrap_or_default();
    if payload_str.len() > MAX_SPEC_BYTES {
        problems.push(("payload".into(), format!("payload exceeds {MAX_SPEC_BYTES} bytes")));
    }
    if !problems.is_empty() {
        return Err(validation_error("publish_dashboard_data", problems));
    }
    let now = iso_utc(context.store.now());
    let computed = computed_at.unwrap_or(&now).to_string();
    let actor = context.actor_label();
    context.store.write(|tx| {
        tx.execute(
            "INSERT INTO dashboard_datasets (dashboard_id, key, kind, payload_json, computed_at, actor, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(dashboard_id, key) DO UPDATE SET
                kind = excluded.kind,
                payload_json = excluded.payload_json,
                computed_at = excluded.computed_at,
                actor = excluded.actor,
                updated_at = excluded.updated_at",
            params![dashboard_id, key, kind, payload_str, computed, actor, now],
        )?;
        Ok(())
    })?;
    Ok(json!({
        "dashboard_id": dashboard_id,
        "key": key,
        "kind": kind,
        "computed_at": computed,
        "actor": actor,
        "updated_at": now,
    }))
}

#[derive(Clone, Debug)]
struct DatasetEntry {
    payload: Value,
    computed_at: String,
    actor: String,
}

fn load_datasets(conn: &Connection, dashboard_id: &str) -> rusqlite::Result<BTreeMap<String, DatasetEntry>> {
    let mut stmt = conn.prepare(
        "SELECT dashboard_id, key, payload_json, computed_at, actor
         FROM dashboard_datasets
         WHERE dashboard_id = '*' OR dashboard_id = ?
         ORDER BY CASE WHEN dashboard_id = '*' THEN 0 ELSE 1 END",
    )?;
    let rows = stmt.query_map(params![dashboard_id], |row| {
        let payload_str: String = row.get(2)?;
        let payload: Value = serde_json::from_str(&payload_str).unwrap_or_else(|_| json!({}));
        Ok((
            row.get::<_, String>(1)?,
            DatasetEntry {
                payload,
                computed_at: row.get(3)?,
                actor: row.get(4)?,
            },
        ))
    })?;
    let mut map = BTreeMap::new();
    for row in rows {
        let (key, entry) = row?;
        map.insert(key, entry);
    }
    Ok(map)
}

// ============================================================================
// Dashboard Validation & Storage
// ============================================================================

pub fn validate_spec(spec: &Value, known_trackers: &BTreeSet<String>) -> Vec<(String, String)> {
    let mut problems = Vec::new();
    let encoded = serde_json::to_string(spec).unwrap_or_default();
    if encoded.len() > MAX_SPEC_BYTES {
        problems.push((
            "spec".into(),
            format!("Spec exceeds maximum size of {MAX_SPEC_BYTES} bytes"),
        ));
        return problems;
    }
    let Some(root) = spec.as_object() else {
        problems.push(("spec".into(), "Dashboard spec must be a JSON object".into()));
        return problems;
    };
    if let Some(version) = root.get("schema_version").and_then(Value::as_i64)
        && version != SPEC_VERSION
    {
        problems.push((
            "spec.schema_version".into(),
            format!("Unsupported schema_version {version}; expected {SPEC_VERSION}"),
        ));
    }
    let title = root.get("title").and_then(Value::as_str).unwrap_or("").trim();
    if title.is_empty() || title.len() > 100 {
        problems.push(("spec.title".into(), "title must be 1 to 100 characters".into()));
    }
    if let Some(week_start) = root.get("week_starts_on").and_then(Value::as_str)
        && !matches!(week_start, "monday" | "sunday")
    {
        problems.push((
            "spec.week_starts_on".into(),
            "week_starts_on must be 'monday' or 'sunday'".into(),
        ));
    }

    let mut query_names = BTreeSet::new();
    if let Some(queries_val) = root.get("queries") {
        if let Some(queries) = queries_val.as_object() {
            if queries.len() > MAX_QUERIES {
                problems.push(("spec.queries".into(), format!("At most {MAX_QUERIES} queries allowed")));
            }
            for (qname, qdef) in queries {
                let qpath = format!("spec.queries.{qname}");
                if !is_valid_slug(qname) {
                    problems.push((qpath.clone(), "Query name must be a valid lowercase slug".into()));
                }
                query_names.insert(qname.clone());
                let Some(qobj) = qdef.as_object() else {
                    problems.push((qpath, "Query definition must be an object".into()));
                    continue;
                };
                let source = qobj.get("source").and_then(Value::as_str).unwrap_or("");
                if !QUERY_SOURCES.contains(&source) {
                    problems.push((
                        format!("{qpath}.source"),
                        format!("source must be one of: {}", QUERY_SOURCES.join(", ")),
                    ));
                    continue;
                }
                match source {
                    "daily_stats" | "samples" => {
                        if qobj
                            .get("metric")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .is_empty()
                        {
                            problems.push((
                                format!("{qpath}.metric"),
                                "metric is required (e.g. 'step_count' or 'heart_rate_variability_sdnn')".into(),
                            ));
                        }
                    }
                    "tracker" => {
                        let tid = qobj.get("tracker").and_then(Value::as_str).unwrap_or("").trim();
                        if tid.is_empty() {
                            problems.push((format!("{qpath}.tracker"), "tracker id is required".into()));
                        } else if !known_trackers.contains(tid) {
                            problems.push((
                                format!("{qpath}.tracker"),
                                format!("Unknown tracker '{tid}'. Define it first with save_tracker."),
                            ));
                        }
                    }
                    "nutrition" => {
                        let nutrient = qobj
                            .get("nutrient")
                            .or_else(|| qobj.get("field"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !NUTRIENTS.iter().any(|n| n.key == nutrient) {
                            let keys: Vec<&str> = NUTRIENTS.iter().map(|n| n.key).collect();
                            problems.push((
                                format!("{qpath}.nutrient"),
                                format!("Unknown nutrient '{nutrient}'. Choose one of: {}", keys.join(", ")),
                            ));
                        }
                    }
                    _ => {}
                }
                if let Some(days) = qobj.get("window").and_then(|w| w.get("days")).and_then(Value::as_i64)
                    && !(1..=MAX_WINDOW_DAYS).contains(&days)
                {
                    problems.push((
                        format!("{qpath}.window.days"),
                        format!("window.days must be between 1 and {MAX_WINDOW_DAYS}"),
                    ));
                }
            }
        } else {
            problems.push(("spec.queries".into(), "queries must be an object".into()));
        }
    }

    let Some(widgets) = root.get("widgets").and_then(Value::as_array) else {
        problems.push(("spec.widgets".into(), "widgets must be a non-empty array".into()));
        return problems;
    };
    if widgets.is_empty() || widgets.len() > MAX_WIDGETS {
        problems.push((
            "spec.widgets".into(),
            format!("Provide between 1 and {MAX_WIDGETS} widgets"),
        ));
    }
    let mut widget_ids = BTreeSet::new();
    for (index, widget) in widgets.iter().enumerate() {
        let wpath = format!("spec.widgets[{index}]");
        let Some(wobj) = widget.as_object() else {
            problems.push((wpath, "Widget must be an object".into()));
            continue;
        };
        let wid = wobj.get("id").and_then(Value::as_str).unwrap_or("").trim();
        if !is_valid_slug(wid) {
            problems.push((format!("{wpath}.id"), "Widget id must be a valid lowercase slug".into()));
        } else if !widget_ids.insert(wid.to_string()) {
            problems.push((format!("{wpath}.id"), format!("Duplicate widget id '{wid}'")));
        }
        let kind = wobj.get("kind").and_then(Value::as_str).unwrap_or("");
        if !WIDGET_KINDS.contains(&kind) {
            problems.push((
                format!("{wpath}.kind"),
                format!("kind must be one of: {}", WIDGET_KINDS.join(", ")),
            ));
            continue;
        }
        if wobj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            problems.push((format!("{wpath}.title"), "Widget title is required".into()));
        }
        if let Some(qref) = wobj.get("query").and_then(Value::as_str)
            && !query_names.contains(qref)
        {
            problems.push((format!("{wpath}.query"), format!("Unknown query '{qref}'")));
        }
        if let Some(layers) = wobj.get("layers").and_then(Value::as_array) {
            for (lidx, layer) in layers.iter().enumerate() {
                if let Some(qref) = layer.get("query").and_then(Value::as_str)
                    && !query_names.contains(qref)
                {
                    problems.push((
                        format!("{wpath}.layers[{lidx}].query"),
                        format!("Unknown query '{qref}'"),
                    ));
                }
            }
        }
        if kind == "countdown"
            && let Some(date_str) = wobj.get("date").and_then(Value::as_str)
            && parse_date(date_str).is_none()
        {
            problems.push((format!("{wpath}.date"), "date must be YYYY-MM-DD".into()));
        }
    }
    problems
}

pub fn list_dashboards(store: &Store, include_archived: bool) -> Result<Vec<Value>, StoreError> {
    store.read(|conn| {
        let sql = if include_archived {
            "SELECT id, title, subtitle, icon, position, spec_version, revision, created_by, updated_by, created_at, updated_at, archived_at
             FROM dashboards ORDER BY position ASC, title ASC"
        } else {
            "SELECT id, title, subtitle, icon, position, spec_version, revision, created_by, updated_by, created_at, updated_at, archived_at
             FROM dashboards WHERE archived_at IS NULL ORDER BY position ASC, title ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "title": row.get::<_, String>(1)?,
                "subtitle": row.get::<_, Option<String>>(2)?,
                "icon": row.get::<_, String>(3)?,
                "position": row.get::<_, i64>(4)?,
                "spec_version": row.get::<_, i64>(5)?,
                "revision": row.get::<_, i64>(6)?,
                "created_by": row.get::<_, String>(7)?,
                "updated_by": row.get::<_, String>(8)?,
                "created_at": row.get::<_, String>(9)?,
                "updated_at": row.get::<_, String>(10)?,
                "archived_at": row.get::<_, Option<String>>(11)?,
            }))
        })?;
        rows.collect()
    })
}

/// A compact fingerprint that changes whenever dashboards, datasets, trackers, or health data change.
pub fn dashboards_revision(store: &Store) -> Result<String, StoreError> {
    let raw = store.read(|conn| {
        let d_sum: String = conn
            .query_row(
                "SELECT COALESCE(GROUP_CONCAT(id || ':' || revision || ':' || COALESCE(archived_at, '')), '')
                 FROM (SELECT id, revision, archived_at FROM dashboards ORDER BY id)",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let ds_max: String = conn
            .query_row(
                "SELECT COALESCE(MAX(updated_at), '') FROM dashboard_datasets",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let tr_max: String = conn
            .query_row("SELECT COALESCE(MAX(updated_at), '') FROM tracker_records", [], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        let up_max: String = conn
            .query_row("SELECT COALESCE(MAX(received_at), '') FROM uploads", [], |row| {
                row.get(0)
            })
            .unwrap_or_default();
        Ok(format!("{d_sum}|{ds_max}|{tr_max}|{up_max}"))
    })?;
    Ok(sha256_hex(&raw)[..16].to_string())
}

pub fn get_dashboard(
    context: &ToolContext,
    id: &str,
    revision: Option<i64>,
    include_snapshot: bool,
) -> Result<Value, ToolError> {
    let record = context.store.read(|conn| {
        conn.query_row(
            "SELECT id, title, subtitle, icon, position, spec_version, revision, spec_json, created_by, updated_by, created_at, updated_at, archived_at
             FROM dashboards WHERE id = ?",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<String>>(12)?,
                ))
            },
        )
        .optional()
    })?;
    let Some((
        id,
        title,
        subtitle,
        icon,
        position,
        spec_version,
        current_rev,
        mut spec_json,
        created_by,
        updated_by,
        created_at,
        updated_at,
        archived_at,
    )) = record
    else {
        return Err(ToolError::Failed(format!("Dashboard '{id}' not found")));
    };
    let returned_rev = if let Some(wanted) = revision {
        let hist: Option<String> = context.store.read(|conn| {
            conn.query_row(
                "SELECT spec_json FROM dashboard_revisions WHERE dashboard_id = ? AND revision = ?",
                params![id, wanted],
                |row| row.get(0),
            )
            .optional()
        })?;
        let Some(hist) = hist else {
            return Err(ToolError::Failed(format!(
                "Revision {wanted} not found for dashboard '{id}'"
            )));
        };
        spec_json = hist;
        wanted
    } else {
        current_rev
    };
    let spec: Value = serde_json::from_str(&spec_json).unwrap_or_else(|_| json!({}));
    let mut result = json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "icon": icon,
        "position": position,
        "spec_version": spec_version,
        "revision": returned_rev,
        "current_revision": current_rev,
        "spec": spec,
        "created_by": created_by,
        "updated_by": updated_by,
        "created_at": created_at,
        "updated_at": updated_at,
        "archived_at": archived_at,
    });
    if include_snapshot {
        let snapshot = evaluate_spec(context, &id, &spec, returned_rev, &updated_at, &updated_by, None)?;
        result["snapshot"] = snapshot;
    }
    Ok(result)
}

pub fn save_dashboard(
    context: &ToolContext,
    id: &str,
    spec: &Value,
    expected_revision: Option<i64>,
    position: Option<i64>,
    idempotency_key: Option<&str>,
) -> Result<Value, ToolError> {
    if !is_valid_slug(id) {
        return Err(validation_error(
            "save_dashboard",
            vec![(
                "id".into(),
                "Dashboard id must be lowercase letters, digits, underscores or hyphens starting with a letter".into(),
            )],
        ));
    }
    let trackers: BTreeSet<String> = list_trackers_raw(&context.store, false)?
        .into_iter()
        .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let problems = validate_spec(spec, &trackers);
    if !problems.is_empty() {
        return Err(validation_error("save_dashboard", problems));
    }

    let title = spec
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .trim()
        .to_string();
    let subtitle = spec
        .get("subtitle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let icon = spec
        .get("icon")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("wave")
        .to_string();
    let spec_json = serde_json::to_string(spec).unwrap_or_else(|_| "{}".into());
    let fp = fingerprint(&json!({"id": id, "spec": spec}));
    let now = iso_utc(context.store.now());
    let actor = context.actor_label();

    let committed_rev = context.store.write(|tx| {
        if let Some(key) = idempotency_key
            && let Some((existing_id, existing_rev, existing_fp)) = tx
                .query_row(
                    "SELECT id, revision, fingerprint FROM dashboards WHERE idempotency_key = ?",
                    params![key],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
                )
                .optional()?
        {
            if existing_id != id || existing_fp != fp {
                return Err(StoreError::Conflict(format!(
                    "idempotency_key '{key}' was already used with a different dashboard spec"
                )));
            }
            return Ok(existing_rev);
        }

        let current: Option<(i64, i64)> = tx
            .query_row(
                "SELECT revision, position FROM dashboards WHERE id = ?",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let (next_rev, next_pos) = match current {
            Some((rev, existing_pos)) => {
                if let Some(expected) = expected_revision
                    && expected != rev
                {
                    return Err(StoreError::Conflict(format!(
                        "Revision conflict for dashboard '{id}': expected {expected}, current is {rev}. Call get_dashboard first."
                    )));
                }
                let next_rev = rev + 1;
                let next_pos = position.unwrap_or(existing_pos);
                tx.execute(
                    "UPDATE dashboards
                     SET title = ?, subtitle = ?, icon = ?, position = ?, spec_version = ?, revision = ?, spec_json = ?,
                         fingerprint = ?, updated_by = ?, updated_at = ?, archived_at = NULL
                     WHERE id = ?",
                    params![
                        title, subtitle, icon, next_pos, SPEC_VERSION, next_rev, spec_json, fp, actor, now, id
                    ],
                )?;
                (next_rev, next_pos)
            }
            None => {
                if let Some(expected) = expected_revision
                    && expected != 0
                {
                    return Err(StoreError::Conflict(format!(
                        "Dashboard '{id}' does not exist yet (expected revision {expected})"
                    )));
                }
                let next_pos = match position {
                    Some(pos) => pos,
                    None => tx
                        .query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM dashboards", [], |row| {
                            row.get::<_, i64>(0)
                        })
                        .unwrap_or(0),
                };
                tx.execute(
                    "INSERT INTO dashboards
                        (id, title, subtitle, icon, position, spec_version, revision, spec_json, idempotency_key, fingerprint, created_by, updated_by, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        id,
                        title,
                        subtitle,
                        icon,
                        next_pos,
                        SPEC_VERSION,
                        spec_json,
                        idempotency_key,
                        fp,
                        actor,
                        actor,
                        now,
                        now
                    ],
                )?;
                (1, next_pos)
            }
        };
        let _ = next_pos;
        tx.execute(
            "INSERT INTO dashboard_revisions (dashboard_id, revision, spec_json, actor, created_at)
             VALUES (?, ?, ?, ?, ?)",
            params![id, next_rev, spec_json, actor, now],
        )?;
        Ok(next_rev)
    })?;

    let snapshot = evaluate_spec(context, id, spec, committed_rev, &now, &actor, None)?;
    let summary = compact_snapshot_summary(&snapshot);
    let url = context
        .settings
        .public_url
        .as_deref()
        .map(|base| format!("{base}/#/dashboards/{id}"))
        .unwrap_or_else(|| format!("#/dashboards/{id}"));

    Ok(json!({
        "id": id,
        "title": title,
        "revision": committed_rev,
        "url": url,
        "updated_at": now,
        "updated_by": actor,
        "summary": summary,
    }))
}

pub fn apply_patch_operations(spec: &Value, operations: &[Value]) -> Result<Value, ToolError> {
    let mut next = spec.clone();
    let Some(root) = next.as_object_mut() else {
        return Err(ToolError::Failed("Current spec is not a JSON object".into()));
    };
    for (index, op_val) in operations.iter().enumerate() {
        let path = format!("operations[{index}]");
        let Some(op) = op_val.as_object() else {
            return Err(validation_error(
                "patch_dashboard",
                vec![(path, "Operation must be an object".into())],
            ));
        };
        let action = op.get("op").and_then(Value::as_str).unwrap_or("");
        match action {
            "set_title" => {
                let Some(val) = op.get("title").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "title is required".into())],
                    ));
                };
                root.insert("title".into(), json!(val));
            }
            "set_subtitle" => {
                root.insert("subtitle".into(), op.get("subtitle").cloned().unwrap_or(Value::Null));
            }
            "set_icon" => {
                let Some(val) = op.get("icon").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "icon is required".into())],
                    ));
                };
                root.insert("icon".into(), json!(val));
            }
            "put_query" => {
                let Some(name) = op.get("name").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "name is required".into())],
                    ));
                };
                let Some(query) = op.get("query") else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "query is required".into())],
                    ));
                };
                let queries = root
                    .entry("queries")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| ToolError::Failed("spec.queries is not an object".into()))?;
                queries.insert(name.to_string(), query.clone());
            }
            "remove_query" => {
                let Some(name) = op.get("name").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "name is required".into())],
                    ));
                };
                if let Some(queries) = root.get_mut("queries").and_then(Value::as_object_mut) {
                    queries.shift_remove(name);
                }
            }
            "put_widget" => {
                let Some(widget) = op.get("widget") else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "widget is required".into())],
                    ));
                };
                let wid = widget.get("id").and_then(Value::as_str).unwrap_or("");
                let widgets = root
                    .entry("widgets")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or_else(|| ToolError::Failed("spec.widgets is not an array".into()))?;
                if let Some(pos) = widgets
                    .iter()
                    .position(|w| w.get("id").and_then(Value::as_str) == Some(wid))
                {
                    widgets[pos] = widget.clone();
                } else if let Some(after) = op.get("after").and_then(Value::as_str)
                    && let Some(pos) = widgets
                        .iter()
                        .position(|w| w.get("id").and_then(Value::as_str) == Some(after))
                {
                    widgets.insert(pos + 1, widget.clone());
                } else {
                    widgets.push(widget.clone());
                }
            }
            "remove_widget" => {
                let Some(wid) = op.get("widget_id").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "widget_id is required".into())],
                    ));
                };
                if let Some(widgets) = root.get_mut("widgets").and_then(Value::as_array_mut) {
                    widgets.retain(|w| w.get("id").and_then(Value::as_str) != Some(wid));
                }
            }
            "move_widget" => {
                let Some(wid) = op.get("widget_id").and_then(Value::as_str) else {
                    return Err(validation_error(
                        "patch_dashboard",
                        vec![(path, "widget_id is required".into())],
                    ));
                };
                let widgets = root
                    .get_mut("widgets")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| ToolError::Failed("spec.widgets is not an array".into()))?;
                let Some(from) = widgets
                    .iter()
                    .position(|w| w.get("id").and_then(Value::as_str) == Some(wid))
                else {
                    return Err(ToolError::Failed(format!("Widget '{wid}' not found")));
                };
                let item = widgets.remove(from);
                if let Some(after) = op.get("after").and_then(Value::as_str) {
                    if let Some(target) = widgets
                        .iter()
                        .position(|w| w.get("id").and_then(Value::as_str) == Some(after))
                    {
                        widgets.insert(target + 1, item);
                    } else {
                        widgets.push(item);
                    }
                } else if let Some(index_to) = op.get("index").and_then(Value::as_u64) {
                    let clamped = (index_to as usize).min(widgets.len());
                    widgets.insert(clamped, item);
                } else {
                    widgets.insert(0, item);
                }
            }
            other => {
                return Err(validation_error(
                    "patch_dashboard",
                    vec![(
                        format!("{path}.op"),
                        format!(
                            "Unknown op '{other}'. Use set_title, set_subtitle, set_icon, put_query, remove_query, put_widget, remove_widget, or move_widget."
                        ),
                    )],
                ));
            }
        }
    }
    Ok(next)
}

pub fn patch_dashboard(
    context: &ToolContext,
    id: &str,
    expected_revision: i64,
    operations: &[Value],
) -> Result<Value, ToolError> {
    let existing = get_dashboard(context, id, None, false)?;
    let current_rev = existing.get("revision").and_then(Value::as_i64).unwrap_or(0);
    if current_rev != expected_revision {
        return Err(ToolError::Failed(format!(
            "Revision conflict for dashboard '{id}': expected {expected_revision}, current is {current_rev}"
        )));
    }
    let next_spec = apply_patch_operations(&existing["spec"], operations)?;
    save_dashboard(context, id, &next_spec, Some(expected_revision), None, None)
}

pub fn delete_dashboard(context: &ToolContext, id: &str, expected_revision: Option<i64>) -> Result<Value, ToolError> {
    let now = iso_utc(context.store.now());
    let actor = context.actor_label();
    let rev = context.store.write(|tx| {
        let current: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT revision, archived_at FROM dashboards WHERE id = ?",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((rev, archived_at)) = current else {
            return Err(StoreError::NotFound(format!("Dashboard '{id}' not found")));
        };
        if let Some(expected) = expected_revision
            && expected != rev
        {
            return Err(StoreError::Conflict(format!(
                "Revision conflict for dashboard '{id}': expected {expected}, current is {rev}"
            )));
        }
        if archived_at.is_some() {
            return Ok(rev);
        }
        let next_rev = rev + 1;
        tx.execute(
            "UPDATE dashboards SET archived_at = ?, revision = ?, updated_by = ?, updated_at = ? WHERE id = ?",
            params![now, next_rev, actor, now, id],
        )?;
        Ok(next_rev)
    })?;
    Ok(json!({
        "id": id,
        "archived": true,
        "revision": rev,
        "archived_at": now,
    }))
}

pub fn restore_dashboard(context: &ToolContext, id: &str, from_revision: Option<i64>) -> Result<Value, ToolError> {
    let existing = get_dashboard(context, id, from_revision, false)?;
    let current_rev = existing.get("current_revision").and_then(Value::as_i64).unwrap_or(0);
    save_dashboard(context, id, &existing["spec"], Some(current_rev), None, None)
}

pub fn preview_dashboard(
    context: &ToolContext,
    id: Option<&str>,
    spec: Option<&Value>,
    operations: Option<&[Value]>,
    as_of: Option<Date>,
    include_snapshot: bool,
) -> Result<Value, ToolError> {
    let effective_id = id.unwrap_or("preview");
    let effective_spec = match (spec, id, operations) {
        (Some(spec), _, None) => spec.clone(),
        (Some(spec), _, Some(ops)) => apply_patch_operations(spec, ops)?,
        (None, Some(id), Some(ops)) => {
            let existing = get_dashboard(context, id, None, false)?;
            apply_patch_operations(&existing["spec"], ops)?
        }
        (None, Some(id), None) => get_dashboard(context, id, None, false)?["spec"].clone(),
        (None, None, _) => {
            return Err(validation_error(
                "preview_dashboard",
                vec![("spec".into(), "Provide spec or an existing dashboard id".into())],
            ));
        }
    };

    let trackers: BTreeSet<String> = list_trackers_raw(&context.store, false)?
        .into_iter()
        .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let problems = validate_spec(&effective_spec, &trackers);
    if !problems.is_empty() {
        return Err(validation_error("preview_dashboard", problems));
    }

    let now = iso_utc(context.store.now());
    let actor = context.actor_label();
    let snapshot = evaluate_spec(context, effective_id, &effective_spec, 0, &now, &actor, as_of)?;
    let summary = compact_snapshot_summary(&snapshot);
    let mut out = json!({
        "valid": true,
        "id": effective_id,
        "summary": summary,
    });
    if include_snapshot {
        out["snapshot"] = snapshot;
    }
    Ok(out)
}

fn compact_snapshot_summary(snapshot: &Value) -> Value {
    let widgets: Vec<Value> = snapshot
        .get("widgets")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|w| {
                    json!({
                        "id": w.get("id"),
                        "kind": w.get("kind"),
                        "title": w.get("title"),
                        "status": w.get("status"),
                        "coverage": w.get("coverage"),
                        "warnings": w.get("warnings"),
                        "fallback_summary": w.get("fallback_summary"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "evaluated_at": snapshot.get("evaluated_at"),
        "synced_at": snapshot.get("synced_at"),
        "warnings": snapshot.get("warnings"),
        "widgets": widgets,
    })
}

/// Evaluate a saved dashboard by ID into a render-ready snapshot (used by Web UI and Device API).
pub fn evaluate_saved(context: &ToolContext, id: &str) -> Result<Value, ToolError> {
    let row = context.store.read(|conn| {
        conn.query_row(
            "SELECT spec_json, revision, updated_at, updated_by FROM dashboards WHERE id = ? AND archived_at IS NULL",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
    })?;
    let Some((spec_json, revision, updated_at, updated_by)) = row else {
        return Err(ToolError::Failed(format!("Dashboard '{id}' not found")));
    };
    let spec: Value = serde_json::from_str(&spec_json).unwrap_or_else(|_| json!({}));
    evaluate_spec(context, id, &spec, revision, &updated_at, &updated_by, None)
}

// ============================================================================
// Query Evaluation Engine
// ============================================================================

#[derive(Clone, Debug)]
struct SeriesPoint {
    x: String,
    label: String,
    value: Option<f64>,
    low: Option<f64>,
    high: Option<f64>,
    components: Option<BTreeMap<String, f64>>,
    partial: bool,
}

#[derive(Clone, Debug, Default)]
struct QueryResult {
    unit: Option<String>,
    scalar: Option<f64>,
    previous_scalar: Option<f64>,
    points: Vec<SeriesPoint>,
    groups: Vec<(String, f64, Option<String>)>,
    grouped_series: BTreeMap<String, Vec<SeriesPoint>>,
    rows: Vec<Value>,
    matched: usize,
    included: usize,
    baseline: Option<f64>,
    warnings: Vec<String>,
    resolved_start: String,
    resolved_end: String,
}

fn shift_days(date: Date, delta: i64) -> Date {
    add_days(date, delta).unwrap_or(date)
}

fn week_start_date(date: Date, monday: bool) -> Date {
    let offset = if monday {
        i64::from(date.weekday().to_monday_zero_offset())
    } else {
        i64::from(date.weekday().to_sunday_zero_offset())
    };
    shift_days(date, -offset)
}

fn bucket_key(date: Date, bucket: &str, monday: bool) -> (String, String) {
    match bucket {
        "week" => {
            let start = week_start_date(date, monday);
            let key = format_date(start);
            let label = short_day_label(start);
            (key, label)
        }
        "month" => {
            let key = format!("{:04}-{:02}", date.year(), date.month());
            let label = format!("{} {}", month_short(date.month()), date.year() % 100);
            (key, label)
        }
        _ => (format_date(date), short_day_label(date)),
    }
}

fn month_short(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn short_day_label(date: Date) -> String {
    format!("{} {}", date.day(), month_short(date.month()))
}

fn resolve_window(qobj: &Map<String, Value>, today: Date, monday: bool) -> (Date, Date) {
    let Some(window) = qobj.get("window").and_then(Value::as_object) else {
        return (shift_days(today, -29), today);
    };
    if let (Some(s), Some(e)) = (
        window.get("start").and_then(Value::as_str).and_then(parse_date),
        window.get("end").and_then(Value::as_str).and_then(parse_date),
    ) {
        return if s <= e { (s, e) } else { (e, s) };
    }
    if let Some(cal) = window.get("calendar").and_then(Value::as_str) {
        let count = window.get("count").and_then(Value::as_i64).unwrap_or(1).clamp(1, 104);
        return match cal {
            "week" => {
                let this_week = week_start_date(today, monday);
                (shift_days(this_week, -(count - 1) * 7), today)
            }
            "month" => {
                let approx_days = (count * 31).min(MAX_WINDOW_DAYS);
                (shift_days(today, -(approx_days - 1)), today)
            }
            _ => (shift_days(today, -(count.min(MAX_WINDOW_DAYS) - 1)), today),
        };
    }
    let days = window
        .get("days")
        .and_then(Value::as_i64)
        .unwrap_or(30)
        .clamp(1, MAX_WINDOW_DAYS);
    (shift_days(today, -(days - 1)), today)
}

fn reduce_values(values: &[f64], reducer: &str) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    match reducer {
        "sum" => Some(values.iter().sum()),
        "average" | "avg" | "mean" => Some(values.iter().sum::<f64>() / values.len() as f64),
        "min" => values.iter().copied().reduce(f64::min),
        "max" => values.iter().copied().reduce(f64::max),
        "count" => Some(values.len() as f64),
        "latest" | "last" => values.last().copied(),
        _ => Some(values.iter().sum::<f64>() / values.len() as f64),
    }
}

fn build_bucket_axis(start: Date, end: Date, bucket: &str, monday: bool) -> Vec<(String, String, bool)> {
    let mut keys = Vec::new();
    let mut seen = BTreeSet::new();
    let total_days = (day_number(end) - day_number(start) + 1).clamp(1, MAX_WINDOW_DAYS);
    let current_bucket = bucket_key(end, bucket, monday).0;
    for offset in 0..total_days {
        let day = shift_days(start, offset);
        let (k, label) = bucket_key(day, bucket, monday);
        if seen.insert(k.clone()) {
            let partial = bucket != "day" && k == current_bucket;
            keys.push((k, label, partial));
        }
    }
    if keys.len() > MAX_SERIES_POINTS {
        keys = keys.split_off(keys.len() - MAX_SERIES_POINTS);
    }
    keys
}

fn apply_transforms(result: &mut QueryResult, transforms: &[Value]) {
    for tr in transforms {
        let Some(kind) = tr.get("kind").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "scale" => {
                let factor = tr.get("factor").and_then(Value::as_f64).unwrap_or(1.0);
                for p in &mut result.points {
                    if let Some(v) = p.value {
                        p.value = Some(v * factor);
                    }
                    if let Some(l) = p.low {
                        p.low = Some(l * factor);
                    }
                    if let Some(h) = p.high {
                        p.high = Some(h * factor);
                    }
                }
                if let Some(s) = result.scalar {
                    result.scalar = Some(s * factor);
                }
                if let Some(p) = result.previous_scalar {
                    result.previous_scalar = Some(p * factor);
                }
            }
            "rolling_avg" => {
                let window = tr.get("window").and_then(Value::as_u64).unwrap_or(7).clamp(1, 90) as usize;
                let raw: Vec<Option<f64>> = result.points.iter().map(|p| p.value).collect();
                for (i, p) in result.points.iter_mut().enumerate() {
                    let lo = i.saturating_sub(window - 1);
                    let slice: Vec<f64> = raw[lo..=i].iter().filter_map(|v| *v).collect();
                    p.value = if slice.is_empty() {
                        None
                    } else {
                        Some(slice.iter().sum::<f64>() / slice.len() as f64)
                    };
                }
                result.scalar = result.points.iter().rev().find_map(|p| p.value);
            }
            "rolling_band" => {
                let window = tr.get("window").and_then(Value::as_u64).unwrap_or(30).clamp(3, 180) as usize;
                let sigma = tr.get("sigma").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.25, 3.0);
                let raw: Vec<Option<f64>> = result.points.iter().map(|p| p.value).collect();
                for (i, p) in result.points.iter_mut().enumerate() {
                    let lo = i.saturating_sub(window - 1);
                    let slice: Vec<f64> = raw[lo..=i].iter().filter_map(|v| *v).collect();
                    if slice.len() >= 3 {
                        let mean = slice.iter().sum::<f64>() / slice.len() as f64;
                        let var = slice.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / slice.len() as f64;
                        let sd = var.sqrt();
                        p.low = Some((mean - sigma * sd).max(0.0));
                        p.high = Some(mean + sigma * sd);
                    }
                }
            }
            "ewma" => {
                let alpha = tr
                    .get("alpha")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.25)
                    .clamp(0.02, 0.95);
                let mut current: Option<f64> = None;
                for p in &mut result.points {
                    if let Some(v) = p.value {
                        let next = match current {
                            Some(prev) => alpha * v + (1.0 - alpha) * prev,
                            None => v,
                        };
                        current = Some(next);
                        p.value = Some(next);
                    } else {
                        p.value = current;
                    }
                }
                result.scalar = current;
            }
            "acwr" => {
                let acute_w = tr.get("acute").and_then(Value::as_u64).unwrap_or(7).clamp(2, 30) as usize;
                let chronic_w = tr.get("chronic").and_then(Value::as_u64).unwrap_or(28).clamp(7, 90) as usize;
                let raw: Vec<f64> = result.points.iter().map(|p| p.value.unwrap_or(0.0)).collect();
                for (i, p) in result.points.iter_mut().enumerate() {
                    let a_lo = i.saturating_sub(acute_w - 1);
                    let c_lo = i.saturating_sub(chronic_w - 1);
                    let acute = raw[a_lo..=i].iter().sum::<f64>() / (i - a_lo + 1) as f64;
                    let chronic = raw[c_lo..=i].iter().sum::<f64>() / (i - c_lo + 1) as f64;
                    p.value = if chronic > 1e-6 && i + 1 >= acute_w {
                        Some(acute / chronic)
                    } else {
                        None
                    };
                    p.low = Some(acute);
                    p.high = Some(chronic);
                }
                result.unit = Some("ratio".into());
                result.scalar = result.points.iter().rev().find_map(|p| p.value);
            }
            "rolling_shortfall" => {
                let window = tr.get("window").and_then(Value::as_u64).unwrap_or(7).clamp(1, 30) as usize;
                let target = tr.get("target").and_then(Value::as_f64).unwrap_or(450.0);
                let raw: Vec<Option<f64>> = result.points.iter().map(|p| p.value).collect();
                for (i, p) in result.points.iter_mut().enumerate() {
                    let lo = i.saturating_sub(window - 1);
                    let mut debt = 0.0;
                    let mut any = false;
                    for val in raw[lo..=i].iter().flatten() {
                        any = true;
                        debt += (target - val).max(0.0);
                    }
                    p.value = any.then_some(debt);
                }
                result.scalar = result.points.iter().rev().find_map(|p| p.value);
            }
            "baseline" => {
                let vals: Vec<f64> = result.points.iter().filter_map(|p| p.value).collect();
                if !vals.is_empty() {
                    result.baseline = Some(vals.iter().sum::<f64>() / vals.len() as f64);
                }
            }
            _ => {}
        }
    }
}

fn display_unit_factor(from_unit: Option<&str>, to_unit: Option<&str>) -> (f64, Option<String>) {
    let Some(to) = to_unit else {
        return (1.0, from_unit.map(str::to_string));
    };
    match (from_unit, to) {
        (Some("m"), "km") => (0.001, Some("km".into())),
        (Some("m"), "mi") => (1.0 / 1609.344, Some("mi".into())),
        (Some("s"), "min") => (1.0 / 60.0, Some("min".into())),
        (Some("s"), "h") => (1.0 / 3600.0, Some("h".into())),
        (Some("min"), "h") => (1.0 / 60.0, Some("h".into())),
        (Some("kg"), "lb") => (2.20462262, Some("lb".into())),
        (Some("s/km"), "min/km") => (1.0 / 60.0, Some("min/km".into())),
        _ => (1.0, Some(to.to_string())),
    }
}

fn evaluate_query(
    context: &ToolContext,
    conn: &Connection,
    qobj: &Map<String, Value>,
    today: Date,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let source = qobj.get("source").and_then(Value::as_str).unwrap_or("");
    let (start, end) = resolve_window(qobj, today, monday);
    let bucket = qobj.get("bucket").and_then(Value::as_str).unwrap_or("day");
    let display_unit = qobj.get("display_unit").and_then(Value::as_str);

    let mut result = match source {
        "daily_stats" => evaluate_daily_stats(context, conn, qobj, start, end, bucket, monday)?,
        "samples" => evaluate_samples(context, conn, qobj, start, end, bucket, monday)?,
        "workouts" => evaluate_workouts(conn, qobj, start, end, bucket, monday)?,
        "sleep" => evaluate_sleep(context, qobj, start, end, bucket, monday)?,
        "nutrition" => evaluate_nutrition(context, conn, qobj, start, end, bucket, monday)?,
        "tracker" => evaluate_tracker(conn, qobj, start, end, bucket, monday)?,
        other => {
            return Err(ToolError::Failed(format!("Unsupported query source '{other}'")));
        }
    };

    result.resolved_start = format_date(start);
    result.resolved_end = format_date(end);

    let (factor, next_unit) = display_unit_factor(result.unit.as_deref(), display_unit);
    if (factor - 1.0).abs() > 1e-12 {
        apply_transforms(&mut result, &[json!({"kind": "scale", "factor": factor})]);
        for item in &mut result.groups {
            item.1 *= factor;
        }
    }
    if next_unit.is_some() {
        result.unit = next_unit;
    }

    if let Some(transforms) = qobj.get("transforms").and_then(Value::as_array) {
        apply_transforms(&mut result, transforms);
    }

    if result.baseline.is_none() {
        let vals: Vec<f64> = result.points.iter().filter_map(|p| p.value).collect();
        if !vals.is_empty() {
            result.baseline = Some(vals.iter().sum::<f64>() / vals.len() as f64);
        }
    }

    Ok(result)
}

fn evaluate_daily_stats(
    context: &ToolContext,
    conn: &Connection,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let metric_name = qobj.get("metric").and_then(Value::as_str).unwrap_or("");
    let Some(entry) = summaries::resolve(&context.store, metric_name)? else {
        return Ok(QueryResult {
            warnings: vec![format!("No HealthKit data found for '{metric_name}' yet.")],
            ..Default::default()
        });
    };
    let stat = qobj.get("stat").and_then(Value::as_str).unwrap_or("auto");
    let reducer =
        qobj.get("reduce")
            .and_then(Value::as_str)
            .unwrap_or(if entry.aggregation.as_deref() == Some("cumulative") {
                "sum"
            } else {
                "average"
            });

    let mut stmt = conn.prepare(
        "SELECT date, sum, average, minimum, maximum FROM daily_stats
         WHERE type = ? AND date BETWEEN ? AND ? ORDER BY date ASC",
    )?;
    let rows = stmt.query_map(params![entry.id, format_date(start), format_date(end)], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<f64>>(1)?,
            row.get::<_, Option<f64>>(2)?,
            row.get::<_, Option<f64>>(3)?,
            row.get::<_, Option<f64>>(4)?,
        ))
    })?;

    #[derive(Default)]
    struct BucketValues {
        values: Vec<f64>,
        mins: Vec<f64>,
        maxs: Vec<f64>,
    }
    let mut by_bucket: BTreeMap<String, BucketValues> = BTreeMap::new();
    let mut matched = 0usize;
    let mut included = 0usize;
    for row in rows {
        let (date_str, sum, avg, min, max) = row?;
        matched += 1;
        let Some(d) = parse_date(&date_str) else { continue };
        let val = match stat {
            "sum" => sum,
            "average" => avg,
            "minimum" | "min" => min,
            "maximum" | "max" => max,
            _ => sum.or(avg).or(max).or(min),
        };
        if let Some(v) = val {
            included += 1;
            let (bk, _) = bucket_key(d, bucket, monday);
            let slot = by_bucket.entry(bk).or_default();
            slot.values.push(v);
            if let Some(mn) = min {
                slot.mins.push(mn);
            }
            if let Some(mx) = max {
                slot.maxs.push(mx);
            }
        }
    }

    let axis = build_bucket_axis(start, end, bucket, monday);
    let mut points = Vec::with_capacity(axis.len());
    let mut all_vals = Vec::new();
    for (k, label, partial) in axis {
        let (val, low, high) = if let Some(slot) = by_bucket.get(&k) {
            let v = reduce_values(&slot.values, reducer);
            if let Some(num) = v {
                all_vals.push(num);
            }
            (
                v,
                slot.mins.iter().copied().reduce(f64::min),
                slot.maxs.iter().copied().reduce(f64::max),
            )
        } else {
            (None, None, None)
        };
        points.push(SeriesPoint {
            x: k,
            label,
            value: val,
            low,
            high,
            components: None,
            partial,
        });
    }

    let scalar = reduce_values(&all_vals, reducer);
    Ok(QueryResult {
        unit: entry.unit,
        scalar,
        points,
        matched,
        included,
        ..Default::default()
    })
}

fn evaluate_samples(
    context: &ToolContext,
    conn: &Connection,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let metric_name = qobj.get("metric").and_then(Value::as_str).unwrap_or("");
    let Some(entry) = summaries::resolve(&context.store, metric_name)? else {
        return Ok(QueryResult {
            warnings: vec![format!("No HealthKit data found for '{metric_name}' yet.")],
            ..Default::default()
        });
    };
    let reducer = qobj.get("reduce").and_then(Value::as_str).unwrap_or("average");
    let mut stmt = conn.prepare(
        "SELECT local_date, value FROM samples
         WHERE type = ? AND deleted_at IS NULL AND local_date BETWEEN ? AND ?
         ORDER BY start_at ASC",
    )?;
    let rows = stmt.query_map(params![entry.id, format_date(start), format_date(end)], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
    })?;
    let mut by_bucket: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut all_raw = Vec::new();
    for row in rows {
        let (date_str, val) = row?;
        all_raw.push(val);
        if let Some(d) = parse_date(&date_str) {
            let (bk, _) = bucket_key(d, bucket, monday);
            by_bucket.entry(bk).or_default().push(val);
        }
    }
    let axis = build_bucket_axis(start, end, bucket, monday);
    let points: Vec<SeriesPoint> = axis
        .into_iter()
        .map(|(k, label, partial)| {
            let vals = by_bucket.get(&k);
            let value = vals.and_then(|v| reduce_values(v, reducer));
            let low = vals.and_then(|v| v.iter().copied().reduce(f64::min));
            let high = vals.and_then(|v| v.iter().copied().reduce(f64::max));
            SeriesPoint {
                x: k,
                label,
                value,
                low,
                high,
                components: None,
                partial,
            }
        })
        .collect();
    let matched = all_raw.len();
    let scalar = reduce_values(&all_raw, reducer);
    Ok(QueryResult {
        unit: entry.unit,
        scalar,
        points,
        matched,
        included: matched,
        ..Default::default()
    })
}

fn evaluate_workouts(
    conn: &Connection,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let activity = qobj
        .get("where")
        .and_then(|w| w.get("activity"))
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let field = qobj.get("field").and_then(Value::as_str).unwrap_or("distance_m");
    let reducer = qobj.get("reduce").and_then(Value::as_str).unwrap_or("sum");
    let mode = qobj.get("mode").and_then(Value::as_str).unwrap_or("series");

    let mut sql = String::from(
        "SELECT local_date, activity, duration_s, energy_kcal, distance_m, avg_heart_rate, max_heart_rate
         FROM workouts WHERE deleted_at IS NULL AND local_date BETWEEN ? AND ?",
    );
    let mut args = vec![format_date(start), format_date(end)];
    if let Some(act) = &activity {
        sql.push_str(" AND LOWER(activity) = ?");
        args.push(act.clone());
    }
    sql.push_str(" ORDER BY start_at ASC");

    let mut stmt = conn.prepare(&sql)?;
    #[allow(clippy::type_complexity)]
    let raw_rows: Vec<(String, String, f64, Option<f64>, Option<f64>, Option<f64>, Option<f64>)> = stmt
        .query_map(params_from_iter(args), |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let matched = raw_rows.len();
    if mode == "rows" {
        let limit = qobj
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, MAX_TABLE_ROWS as u64) as usize;
        let rows: Vec<Value> = raw_rows
            .iter()
            .rev()
            .take(limit)
            .map(|(date, act, dur, kcal, dist, avg_hr, max_hr)| {
                let pace = dist
                    .filter(|d| *d > 0.0)
                    .map(|d| round_to(*dur / (d / 1000.0) / 60.0, 2));
                json!({
                    "date": date,
                    "activity": act,
                    "duration_min": round_to(*dur / 60.0, 1),
                    "distance_km": dist.map(|d| round_to(d / 1000.0, 2)),
                    "energy_kcal": kcal.map(|k| round_to(k, 0)),
                    "avg_heart_rate": avg_hr.map(|h| round_to(h, 0)),
                    "max_heart_rate": max_hr.map(|h| round_to(h, 0)),
                    "pace_min_per_km": pace,
                })
            })
            .collect();
        return Ok(QueryResult {
            rows,
            matched,
            included: matched,
            ..Default::default()
        });
    }

    let unit = match field {
        "distance_m" => Some("m".into()),
        "duration_s" => Some("s".into()),
        "energy_kcal" => Some("kcal".into()),
        "avg_heart_rate" | "max_heart_rate" => Some("bpm".into()),
        "pace_s_per_km" => Some("s/km".into()),
        "count" => Some("sessions".into()),
        _ => None,
    };

    let mut by_bucket: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut pace_buckets: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut total_dur_for_pace = 0.0;
    let mut total_dist_for_pace = 0.0;
    let mut all_vals = Vec::new();
    let mut included = 0usize;

    for (date_str, _act, dur, kcal, dist, avg_hr, max_hr) in &raw_rows {
        let Some(d) = parse_date(date_str) else { continue };
        let (bk, _) = bucket_key(d, bucket, monday);
        if field == "pace_s_per_km" {
            if let Some(distance) = dist
                && *distance > 0.0
            {
                included += 1;
                total_dur_for_pace += *dur;
                total_dist_for_pace += *distance;
                let slot = pace_buckets.entry(bk).or_insert((0.0, 0.0));
                slot.0 += *dur;
                slot.1 += *distance;
            }
            continue;
        }
        let val = match field {
            "distance_m" => *dist,
            "duration_s" => Some(*dur),
            "energy_kcal" => *kcal,
            "avg_heart_rate" => *avg_hr,
            "max_heart_rate" => *max_hr,
            "count" => Some(1.0),
            _ => None,
        };
        if let Some(v) = val {
            included += 1;
            all_vals.push(v);
            by_bucket.entry(bk).or_default().push(v);
        }
    }

    let axis = build_bucket_axis(start, end, bucket, monday);
    let points: Vec<SeriesPoint> = axis
        .into_iter()
        .map(|(k, label, partial)| {
            let value = if field == "pace_s_per_km" {
                pace_buckets
                    .get(&k)
                    .filter(|(_, dist)| *dist > 0.0)
                    .map(|(dur, dist)| dur / (dist / 1000.0))
            } else {
                by_bucket.get(&k).and_then(|v| reduce_values(v, reducer))
            };
            SeriesPoint {
                x: k,
                label,
                value,
                low: None,
                high: None,
                components: None,
                partial,
            }
        })
        .collect();

    let scalar = if field == "pace_s_per_km" {
        (total_dist_for_pace > 0.0).then_some(total_dur_for_pace / (total_dist_for_pace / 1000.0))
    } else if reducer == "count" || field == "count" {
        Some(included as f64)
    } else {
        reduce_values(&all_vals, reducer)
    };

    let mut warnings = Vec::new();
    if matched > 0 && included < matched {
        warnings.push(format!(
            "{field} available for {included} of {matched} matching workouts"
        ));
    }

    Ok(QueryResult {
        unit,
        scalar,
        points,
        matched,
        included,
        warnings,
        ..Default::default()
    })
}

fn parse_bedtime_hour(bedtime_iso: &str) -> Option<f64> {
    let time_part = bedtime_iso.split('T').nth(1)?;
    let hh: f64 = time_part.get(0..2)?.parse().ok()?;
    let mm: f64 = time_part.get(3..5)?.parse().ok()?;
    let mut hour = hh + mm / 60.0;
    // Wrap around 18:00 so 22:30 -> 22.5 and 01:15 -> 25.25 for continuous bedtime scatter plots.
    if hour < 18.0 {
        hour += 24.0;
    }
    Some(hour)
}

fn evaluate_sleep(
    context: &ToolContext,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let nights = summaries::sleep_nights(&context.store, start, end)?;
    let field = qobj.get("field").and_then(Value::as_str).unwrap_or("asleep_min");
    let reducer = qobj.get("reduce").and_then(Value::as_str).unwrap_or("average");
    let stacked = qobj
        .get("stacked")
        .and_then(Value::as_bool)
        .unwrap_or(field == "stages");

    let mut by_bucket: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut stage_buckets: BTreeMap<String, (f64, f64, f64, usize)> = BTreeMap::new();
    let mut all_vals = Vec::new();
    let matched = nights.len();
    let mut included = 0usize;

    for night in &nights {
        let Some(date_str) = night.get("date").and_then(Value::as_str) else {
            continue;
        };
        let Some(d) = parse_date(date_str) else { continue };
        let (bk, _) = bucket_key(d, bucket, monday);
        let stages = night.get("stages_min").and_then(Value::as_object);
        let deep = stages
            .and_then(|s| s.get("deep"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let rem = stages.and_then(|s| s.get("rem")).and_then(Value::as_f64).unwrap_or(0.0);
        let core = stages
            .and_then(|s| s.get("core").or_else(|| s.get("asleep")))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let asleep = night.get("asleep_min").and_then(Value::as_f64);
        let in_bed = night.get("in_bed_min").and_then(Value::as_f64);
        let awake = night.get("awake_min").and_then(Value::as_f64);
        let bedtime = night
            .get("bedtime")
            .and_then(Value::as_str)
            .and_then(parse_bedtime_hour);

        if stacked {
            let slot = stage_buckets.entry(bk.clone()).or_insert((0.0, 0.0, 0.0, 0));
            slot.0 += deep;
            slot.1 += rem;
            slot.2 += core;
            slot.3 += 1;
        }
        let val = match field {
            "asleep_min" | "stages" => asleep,
            "deep_min" => Some(deep),
            "rem_min" => Some(rem),
            "core_min" => Some(core),
            "awake_min" => awake,
            "in_bed_min" => in_bed,
            "efficiency_pct" => match (asleep, in_bed) {
                (Some(a), Some(b)) if b > 0.0 => Some((a / b) * 100.0),
                _ => None,
            },
            "bedtime_hour" => bedtime,
            _ => asleep,
        };
        if let Some(v) = val {
            included += 1;
            all_vals.push(v);
            by_bucket.entry(bk).or_default().push(v);
        }
    }

    let axis = build_bucket_axis(start, end, bucket, monday);
    let points: Vec<SeriesPoint> = axis
        .into_iter()
        .map(|(k, label, partial)| {
            let value = by_bucket.get(&k).and_then(|v| reduce_values(v, reducer));
            let components = if stacked {
                stage_buckets.get(&k).map(|(deep, rem, core, count)| {
                    let denom = (*count).max(1) as f64;
                    let mut map = BTreeMap::new();
                    map.insert("deep".into(), round_to(deep / denom, 1));
                    map.insert("rem".into(), round_to(rem / denom, 1));
                    map.insert("light".into(), round_to(core / denom, 1));
                    map
                })
            } else {
                None
            };
            SeriesPoint {
                x: k,
                label,
                value,
                low: None,
                high: None,
                components,
                partial,
            }
        })
        .collect();

    let unit = match field {
        "efficiency_pct" => Some("%".into()),
        "bedtime_hour" => Some("clock".into()),
        _ => Some("min".into()),
    };
    Ok(QueryResult {
        unit,
        scalar: reduce_values(&all_vals, reducer),
        points,
        matched,
        included,
        ..Default::default()
    })
}

fn evaluate_nutrition(
    context: &ToolContext,
    conn: &Connection,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let key = qobj
        .get("nutrient")
        .or_else(|| qobj.get("field"))
        .and_then(Value::as_str)
        .unwrap_or("energy_kcal");
    let Some(nutrient) = NUTRIENTS.iter().find(|n| n.key == key) else {
        return Err(ToolError::Failed(format!("Unknown nutrient '{key}'")));
    };
    let mut synthetic = qobj.clone();
    synthetic.insert("metric".into(), json!(nutrient.identifier));
    synthetic.insert("stat".into(), json!("sum"));
    evaluate_daily_stats(context, conn, &synthetic, start, end, bucket, monday)
}

fn extract_tracker_number(values: &Map<String, Value>, field: &str) -> Option<f64> {
    match field {
        "volume" => {
            let load = values
                .get("load_kg")
                .or_else(|| values.get("weight_kg"))
                .or_else(|| values.get("weight"))
                .or_else(|| values.get("load"))
                .and_then(Value::as_f64)?;
            let reps = values.get("reps").and_then(Value::as_f64)?;
            Some(load * reps)
        }
        "e1rm" => {
            let load = values
                .get("load_kg")
                .or_else(|| values.get("weight_kg"))
                .or_else(|| values.get("weight"))
                .or_else(|| values.get("load"))
                .and_then(Value::as_f64)?;
            let reps = values.get("reps").and_then(Value::as_f64)?;
            if reps <= 1.0 {
                Some(load)
            } else {
                Some(load * (1.0 + reps / 30.0))
            }
        }
        "count" => Some(1.0),
        other => values
            .get(other)
            .and_then(|v| v.as_f64().or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 }))),
    }
}

fn matches_where(values: &Map<String, Value>, where_clause: Option<&Map<String, Value>>) -> bool {
    let Some(filters) = where_clause else {
        return true;
    };
    for (k, expected) in filters {
        match values.get(k) {
            Some(actual) if actual == expected => {}
            Some(Value::String(a)) if expected.as_str().is_some_and(|e| a.eq_ignore_ascii_case(e)) => {}
            _ => return false,
        }
    }
    true
}

fn evaluate_tracker(
    conn: &Connection,
    qobj: &Map<String, Value>,
    start: Date,
    end: Date,
    bucket: &str,
    monday: bool,
) -> Result<QueryResult, ToolError> {
    let tracker_id = qobj.get("tracker").and_then(Value::as_str).unwrap_or("");
    let fields = load_tracker_fields(conn, tracker_id)?;
    let field = qobj.get("field").and_then(Value::as_str).unwrap_or("count");
    let reducer = qobj.get("reduce").and_then(Value::as_str).unwrap_or("sum");
    let mode = qobj.get("mode").and_then(Value::as_str).unwrap_or("series");
    let group_by = qobj.get("group_by").and_then(Value::as_str);
    let color_group_by = qobj.get("group_category_field").and_then(Value::as_str);
    let where_clause = qobj.get("where").and_then(Value::as_object);

    let unit = fields
        .as_ref()
        .and_then(|defs| defs.iter().find(|d| d.name == field))
        .and_then(|d| d.unit.clone())
        .or_else(|| match field {
            "volume" | "e1rm" => Some("kg".into()),
            "count" => Some("sets".into()),
            _ => None,
        });

    let mut stmt = conn.prepare(
        "SELECT id, local_date, recorded_at, values_json, note FROM tracker_records
         WHERE tracker_id = ? AND deleted_at IS NULL AND local_date BETWEEN ? AND ?
         ORDER BY local_date ASC, recorded_at ASC",
    )?;
    let raw = stmt
        .query_map(params![tracker_id, format_date(start), format_date(end)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut filtered = Vec::new();
    for (id, date, recorded_at, values_str, note) in raw {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&values_str) else {
            continue;
        };
        if matches_where(&map, where_clause) {
            filtered.push((id, date, recorded_at, map, note));
        }
    }

    let matched = filtered.len();
    if mode == "rows" {
        let limit = qobj
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, MAX_TABLE_ROWS as u64) as usize;
        let rows: Vec<Value> = filtered
            .iter()
            .rev()
            .take(limit)
            .map(|(id, date, _, map, note)| {
                let mut row = map.clone();
                row.insert("id".into(), json!(id));
                row.insert("date".into(), json!(date));
                if let Some(note) = note {
                    row.insert("note".into(), json!(note));
                }
                if let Some(e1rm) = extract_tracker_number(map, "e1rm") {
                    row.insert("e1rm".into(), json!(round_to(e1rm, 1)));
                }
                if let Some(vol) = extract_tracker_number(map, "volume") {
                    row.insert("volume".into(), json!(round_to(vol, 0)));
                }
                Value::Object(row)
            })
            .collect();
        return Ok(QueryResult {
            unit,
            rows,
            matched,
            included: matched,
            ..Default::default()
        });
    }

    if let Some(gfield) = group_by {
        let mut by_group: BTreeMap<String, (Vec<f64>, Option<String>)> = BTreeMap::new();
        let mut by_group_bucket: BTreeMap<String, BTreeMap<String, Vec<f64>>> = BTreeMap::new();
        for (_, date_str, _, map, _) in &filtered {
            let Some(gname) = map.get(gfield).and_then(Value::as_str) else {
                continue;
            };
            let Some(val) = extract_tracker_number(map, field) else {
                continue;
            };
            let cat = color_group_by
                .and_then(|cf| map.get(cf))
                .and_then(Value::as_str)
                .map(str::to_string);
            let slot = by_group
                .entry(gname.to_string())
                .or_insert_with(|| (Vec::new(), cat.clone()));
            slot.0.push(val);
            if slot.1.is_none() {
                slot.1 = cat;
            }
            if let Some(d) = parse_date(date_str) {
                let (bk, _) = bucket_key(d, bucket, monday);
                by_group_bucket
                    .entry(gname.to_string())
                    .or_default()
                    .entry(bk)
                    .or_default()
                    .push(val);
            }
        }
        let mut groups: Vec<(String, f64, Option<String>)> = by_group
            .into_iter()
            .filter_map(|(name, (vals, cat))| reduce_values(&vals, reducer).map(|v| (name, v, cat)))
            .collect();
        groups.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut grouped_series = BTreeMap::new();
        for (name, buckets) in by_group_bucket {
            let pts: Vec<SeriesPoint> = buckets
                .into_iter()
                .map(|(x, vals)| {
                    let label = parse_date(&x).map(short_day_label).unwrap_or_else(|| x.clone());
                    SeriesPoint {
                        x,
                        label,
                        value: reduce_values(&vals, reducer),
                        low: None,
                        high: None,
                        components: None,
                        partial: false,
                    }
                })
                .collect();
            grouped_series.insert(name, pts);
        }

        return Ok(QueryResult {
            unit,
            groups,
            grouped_series,
            matched,
            included: matched,
            ..Default::default()
        });
    }

    let mut by_bucket: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut all_vals = Vec::new();
    let mut included = 0usize;
    for (_, date_str, _, map, _) in &filtered {
        let Some(val) = extract_tracker_number(map, field) else {
            continue;
        };
        included += 1;
        all_vals.push(val);
        if let Some(d) = parse_date(date_str) {
            let (bk, _) = bucket_key(d, bucket, monday);
            by_bucket.entry(bk).or_default().push(val);
        }
    }

    let axis = build_bucket_axis(start, end, bucket, monday);
    let points: Vec<SeriesPoint> = axis
        .into_iter()
        .map(|(k, label, partial)| SeriesPoint {
            x: k.clone(),
            label,
            value: by_bucket.get(&k).and_then(|v| reduce_values(v, reducer)),
            low: None,
            high: None,
            components: None,
            partial,
        })
        .collect();

    Ok(QueryResult {
        unit,
        scalar: reduce_values(&all_vals, reducer),
        points,
        matched,
        included,
        ..Default::default()
    })
}

// ============================================================================
// Formatting & Widget Snapshot Evaluation
// ============================================================================

fn format_value(value: f64, unit: Option<&str>, format_hint: Option<&str>) -> String {
    match format_hint {
        Some("duration_min") => {
            let total = value.round() as i64;
            let h = total / 60;
            let m = (total % 60).abs();
            if h > 0 {
                format!("{h}h{m:02}")
            } else {
                format!("{m} min")
            }
        }
        Some("clock_hour") => {
            let wrapped = value.rem_euclid(24.0);
            let total_min = (wrapped * 60.0).round() as i64;
            let hh = (total_min / 60) % 24;
            let mm = total_min % 60;
            format!("{hh:02}:{mm:02}")
        }
        Some("pace_min_per_km") => {
            let total_s = (value * 60.0).round() as i64;
            let m = total_s / 60;
            let s = total_s % 60;
            format!("{m}:{s:02} /km")
        }
        Some("percent") => format!("{}%", round_to(value, 0)),
        _ => {
            let digits = if value.abs() >= 100.0 {
                0
            } else if value.abs() >= 10.0 {
                1
            } else {
                2
            };
            let rounded = round_to(value, digits);
            let base = if (rounded - rounded.round()).abs() < 1e-9 && digits == 0 {
                format!("{}", rounded as i64)
            } else {
                format!("{rounded}")
            };
            match unit {
                Some(u) if !u.is_empty() && u != "ratio" && u != "clock" => format!("{base} {u}"),
                _ => base,
            }
        }
    }
}

fn evaluate_spec(
    context: &ToolContext,
    id: &str,
    spec: &Value,
    revision: i64,
    updated_at: &str,
    updated_by: &str,
    as_of: Option<Date>,
) -> Result<Value, ToolError> {
    let today = as_of.unwrap_or_else(|| context.today());
    let monday = spec.get("week_starts_on").and_then(Value::as_str) != Some("sunday");
    let evaluated_at = iso_utc(context.store.now());
    let synced_at = context.store.last_upload()?;

    let (query_results, datasets) = context.store.snapshot(|conn| {
        let mut results = BTreeMap::new();
        if let Some(queries) = spec.get("queries").and_then(Value::as_object) {
            for (qname, qdef) in queries {
                if let Some(qobj) = qdef.as_object() {
                    match evaluate_query(context, conn, qobj, today, monday) {
                        Ok(qr) => {
                            results.insert(qname.clone(), qr);
                        }
                        Err(err) => {
                            results.insert(
                                qname.clone(),
                                QueryResult {
                                    warnings: vec![err.to_string()],
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
            }
        }
        let datasets = load_datasets(conn, id)?;
        Ok((results, datasets))
    })?;

    let mut top_warnings = Vec::new();
    let mut evaluated_widgets = Vec::new();
    if let Some(widgets) = spec.get("widgets").and_then(Value::as_array) {
        for widget in widgets {
            if let Some(wobj) = widget.as_object() {
                let eval = evaluate_widget(wobj, &query_results, &datasets, today);
                if let Some(ws) = eval.get("warnings").and_then(Value::as_array) {
                    for w in ws {
                        if let Some(s) = w.as_str() {
                            top_warnings.push(s.to_string());
                        }
                    }
                }
                evaluated_widgets.push(eval);
            }
        }
    }

    let mut snapshot = json!({
        "id": id,
        "title": spec.get("title").and_then(Value::as_str).unwrap_or(id),
        "subtitle": spec.get("subtitle").cloned().unwrap_or(Value::Null),
        "icon": spec.get("icon").and_then(Value::as_str).unwrap_or("wave"),
        "spec_version": SPEC_VERSION,
        "snapshot_version": SNAPSHOT_VERSION,
        "revision": revision,
        "evaluated_at": evaluated_at,
        "synced_at": synced_at,
        "time_zone": context.settings.timezone,
        "updated_at": updated_at,
        "updated_by": updated_by,
        "warnings": top_warnings,
        "widgets": evaluated_widgets,
    });
    let etag = format!("\"{}\"", &fingerprint(&snapshot)[..16]);
    snapshot["etag"] = json!(etag);
    Ok(snapshot)
}

fn evaluate_widget(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
    today: Date,
) -> Value {
    let id = wobj.get("id").and_then(Value::as_str).unwrap_or("widget");
    let kind = wobj.get("kind").and_then(Value::as_str).unwrap_or("kpi_grid");
    let title = wobj.get("title").and_then(Value::as_str).unwrap_or(id);
    let subtitle = wobj.get("subtitle").and_then(Value::as_str);
    let span = wobj.get("span").and_then(Value::as_str).unwrap_or(match kind {
        "brief" | "table" | "sparkline_grid" => "full",
        _ => "half",
    });

    let mut warnings = Vec::new();
    let mut coverage: Option<String> = None;

    let (status, data, fallback) = match kind {
        "brief" => eval_brief(wobj, datasets),
        "kpi_grid" => eval_kpi_grid(wobj, queries, datasets, &mut warnings),
        "progress" => eval_progress(wobj, queries, datasets, &mut warnings, &mut coverage),
        "series_chart" => eval_series_chart(wobj, queries, datasets, &mut warnings, &mut coverage),
        "horizontal_bar" => eval_horizontal_bar(wobj, queries, datasets),
        "sparkline_grid" => eval_sparkline_grid(wobj, queries, datasets),
        "status_strip" => eval_status_strip(wobj, queries, datasets),
        "comparison_bar" => eval_comparison_bar(wobj, datasets),
        "table" => eval_table(wobj, queries, datasets),
        "countdown" => eval_countdown(wobj, today),
        _ => ("empty", json!({}), "Unsupported widget".into()),
    };

    json!({
        "id": id,
        "kind": kind,
        "title": title,
        "subtitle": subtitle,
        "span": span,
        "status": status,
        "coverage": coverage,
        "warnings": warnings,
        "data": data,
        "fallback_summary": fallback,
    })
}

fn eval_brief(wobj: &Map<String, Value>, datasets: &BTreeMap<String, DatasetEntry>) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let mut payload = ds.payload.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.entry("updated_at").or_insert_with(|| json!(ds.computed_at));
                obj.entry("actor").or_insert_with(|| json!(ds.actor));
            }
            let headline = payload
                .get("headline")
                .and_then(Value::as_str)
                .unwrap_or("AI brief ready")
                .to_string();
            return ("ok", payload, headline);
        }
        return (
            "empty",
            json!({
                "status": "neutral",
                "headline": "Waiting for your AI assistant to publish an analysis.",
                "bullets": [],
            }),
            "No AI brief published yet.".into(),
        );
    }
    let headline = wobj.get("headline").and_then(Value::as_str).unwrap_or("");
    let data = json!({
        "status": wobj.get("status").and_then(Value::as_str).unwrap_or("neutral"),
        "headline": headline,
        "bullets": wobj.get("bullets").cloned().unwrap_or_else(|| json!([])),
        "next_step": wobj.get("next_step").cloned().unwrap_or(Value::Null),
        "links": wobj.get("links").cloned().unwrap_or_else(|| json!([])),
        "updated_at": wobj.get("updated_at").cloned().unwrap_or(Value::Null),
        "actor": wobj.get("actor").cloned().unwrap_or(Value::Null),
    });
    ("ok", data, headline.to_string())
}

fn eval_kpi_grid(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
    warnings: &mut Vec<String>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let count = ds.payload.get("items").and_then(Value::as_array).map_or(0, Vec::len);
            return ("ok", ds.payload.clone(), format!("{count} metrics"));
        }
        return ("empty", json!({"items": []}), "No data published yet.".into());
    }
    let mut items_out = Vec::new();
    let mut summary_parts = Vec::new();
    if let Some(items) = wobj.get("items").and_then(Value::as_array) {
        for item in items {
            let Some(iobj) = item.as_object() else { continue };
            let label = iobj.get("label").and_then(Value::as_str).unwrap_or("");
            let fmt = iobj.get("format").and_then(Value::as_str);
            let unit_override = iobj.get("unit").and_then(Value::as_str);
            let (value, unit, caption) = if let Some(qref) = iobj.get("query").and_then(Value::as_str) {
                if let Some(qr) = queries.get(qref) {
                    warnings.extend(qr.warnings.clone());
                    (
                        qr.scalar,
                        unit_override.or(qr.unit.as_deref()).map(str::to_string),
                        iobj.get("caption").and_then(Value::as_str).map(str::to_string),
                    )
                } else {
                    (None, unit_override.map(str::to_string), None)
                }
            } else {
                (
                    iobj.get("value").and_then(Value::as_f64),
                    unit_override.map(str::to_string),
                    iobj.get("caption").and_then(Value::as_str).map(str::to_string),
                )
            };
            let formatted = match (iobj.get("formatted").and_then(Value::as_str), value) {
                (Some(text), _) => text.to_string(),
                (None, Some(v)) => format_value(v, unit.as_deref(), fmt),
                (None, None) => "—".into(),
            };
            summary_parts.push(format!("{label}: {formatted}"));
            items_out.push(json!({
                "label": label,
                "value": value.map(|v| round_to(v, 2)),
                "formatted": formatted,
                "unit": unit,
                "caption": caption,
                "delta": iobj.get("delta").cloned().unwrap_or(Value::Null),
                "tone": iobj.get("tone").and_then(Value::as_str).unwrap_or("accent"),
            }));
        }
    }
    let status = if items_out.is_empty() { "empty" } else { "ok" };
    (status, json!({"items": items_out}), summary_parts.join(" · "))
}

fn eval_progress(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
    warnings: &mut Vec<String>,
    coverage: &mut Option<String>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let badge = ds.payload.get("badge").and_then(Value::as_str).unwrap_or("");
            return ("ok", ds.payload.clone(), badge.to_string());
        }
        return ("empty", json!({}), "No progress data yet.".into());
    }
    let qref = wobj.get("query").and_then(Value::as_str);
    let qr = qref.and_then(|q| queries.get(q));
    if let Some(qr) = qr {
        warnings.extend(qr.warnings.clone());
        if qr.matched > 0 && qr.included < qr.matched {
            *coverage = Some(format!("{} of {} records", qr.included, qr.matched));
        }
    }
    let value = qr
        .and_then(|q| q.scalar)
        .or_else(|| wobj.get("value").and_then(Value::as_f64));
    let target_obj = wobj.get("target").and_then(Value::as_object);
    let target_val = target_obj
        .and_then(|t| {
            t.get("query")
                .and_then(Value::as_str)
                .and_then(|q| queries.get(q))
                .and_then(|qr| qr.scalar)
                .or_else(|| t.get("value").and_then(Value::as_f64))
        })
        .or_else(|| wobj.get("target").and_then(Value::as_f64));
    let direction = target_obj
        .and_then(|t| t.get("direction"))
        .and_then(Value::as_str)
        .unwrap_or("at_least");
    let unit = wobj
        .get("display_unit")
        .or_else(|| target_obj.and_then(|t| t.get("unit")))
        .and_then(Value::as_str)
        .or_else(|| qr.and_then(|q| q.unit.as_deref()));
    let fmt = wobj.get("format").and_then(Value::as_str);

    let Some(val) = value else {
        return (
            "empty",
            json!({"value": null, "target": target_val, "ratio": 0.0, "unit": unit}),
            "No data in this period.".into(),
        );
    };
    let ratio = match target_val {
        Some(t) if t > 0.0 => (val / t).clamp(0.0, 1.5),
        _ => 0.0,
    };
    let (tone, badge) = match target_val {
        Some(t) if direction == "at_most" => {
            if val <= t {
                ("good", "On track".into())
            } else {
                ("alert", format!("{} over", format_value(val - t, unit, fmt)))
            }
        }
        Some(t) => {
            if val >= t {
                ("good", "Target hit".into())
            } else if ratio >= 0.7 {
                ("warn", format!("{} short", format_value(t - val, unit, fmt)))
            } else {
                ("alert", format!("{} short", format_value(t - val, unit, fmt)))
            }
        }
        None => ("accent", String::new()),
    };
    let formatted_value = format_value(val, unit, fmt);
    let formatted_target = target_val.map(|t| format_value(t, unit, fmt));
    let summary = match &formatted_target {
        Some(ft) => format!("{formatted_value} / {ft} ({badge})"),
        None => formatted_value.clone(),
    };
    (
        "ok",
        json!({
            "value": round_to(val, 2),
            "target": target_val.map(|t| round_to(t, 2)),
            "ratio": round_to(ratio, 3),
            "formatted_value": formatted_value,
            "formatted_target": formatted_target,
            "unit": unit,
            "tone": tone,
            "badge": wobj.get("badge").and_then(Value::as_str).unwrap_or(&badge),
            "caption": wobj.get("caption").and_then(Value::as_str),
        }),
        summary,
    )
}

fn eval_series_chart(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
    warnings: &mut Vec<String>,
    coverage: &mut Option<String>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            return ("ok", ds.payload.clone(), "Published time-series chart".into());
        }
        return ("empty", json!({"layers": []}), "No series data published yet.".into());
    }

    let mut out_layers = Vec::new();
    let mut primary_unit: Option<String> = wobj.get("unit").and_then(Value::as_str).map(str::to_string);
    let mut point_count = 0usize;
    let mut latest_summary = String::new();
    let y_format = wobj
        .get("y_axis")
        .and_then(|y| y.get("format"))
        .and_then(Value::as_str)
        .or_else(|| wobj.get("format").and_then(Value::as_str));

    let layer_specs: Vec<Value> = if let Some(layers) = wobj.get("layers").and_then(Value::as_array) {
        layers.clone()
    } else if let Some(qref) = wobj.get("query").and_then(Value::as_str) {
        let mark = wobj.get("mark").and_then(Value::as_str).unwrap_or("bars");
        vec![json!({"kind": mark, "query": qref, "label": wobj.get("title"), "tone": "accent"})]
    } else {
        Vec::new()
    };

    for layer in &layer_specs {
        let Some(lobj) = layer.as_object() else { continue };
        let lkind = lobj.get("kind").and_then(Value::as_str).unwrap_or("bars");
        if lkind == "reference_line" {
            let value = lobj.get("value").and_then(Value::as_f64).or_else(|| {
                lobj.get("query")
                    .and_then(Value::as_str)
                    .and_then(|q| queries.get(q))
                    .and_then(|qr| qr.baseline)
            });
            if let Some(v) = value {
                out_layers.push(json!({
                    "kind": "reference_line",
                    "value": round_to(v, 3),
                    "label": lobj.get("label").and_then(Value::as_str).unwrap_or("Target"),
                    "tone": lobj.get("tone").and_then(Value::as_str).unwrap_or("muted"),
                }));
            }
            continue;
        }
        if lkind == "static_band" {
            if let (Some(min), Some(max)) = (
                lobj.get("min").and_then(Value::as_f64),
                lobj.get("max").and_then(Value::as_f64),
            ) {
                out_layers.push(json!({
                    "kind": "static_band",
                    "min": min,
                    "max": max,
                    "label": lobj.get("label").and_then(Value::as_str).unwrap_or("Target zone"),
                    "tone": lobj.get("tone").and_then(Value::as_str).unwrap_or("good"),
                }));
            }
            continue;
        }
        let Some(qref) = lobj.get("query").and_then(Value::as_str) else {
            continue;
        };
        let Some(qr) = queries.get(qref) else {
            continue;
        };
        warnings.extend(qr.warnings.clone());
        if primary_unit.is_none() {
            primary_unit = qr.unit.clone();
        }
        if coverage.is_none() && qr.matched > 0 && qr.included < qr.matched {
            *coverage = Some(format!("{} of {} records", qr.included, qr.matched));
        }

        let points_json: Vec<Value> = qr
            .points
            .iter()
            .map(|p| {
                let mut obj = Map::new();
                obj.insert("x".into(), json!(p.x));
                obj.insert("label".into(), json!(p.label));
                obj.insert("value".into(), p.value.map_or(Value::Null, |v| json!(round_to(v, 3))));
                if let Some(low) = p.low {
                    obj.insert("low".into(), json!(round_to(low, 3)));
                }
                if let Some(high) = p.high {
                    obj.insert("high".into(), json!(round_to(high, 3)));
                }
                if let Some(comp) = &p.components {
                    obj.insert("components".into(), json!(comp));
                }
                if p.partial {
                    obj.insert("partial".into(), json!(true));
                }
                Value::Object(obj)
            })
            .collect();
        let non_null = qr.points.iter().filter(|p| p.value.is_some()).count();
        point_count = point_count.max(non_null);
        if latest_summary.is_empty()
            && let Some(last) = qr.points.iter().rev().find_map(|p| p.value)
        {
            latest_summary = format!(
                "{} points · latest {}",
                non_null,
                format_value(last, primary_unit.as_deref(), y_format)
            );
        }

        let mut layer_out = json!({
            "kind": lkind,
            "label": lobj.get("label").and_then(Value::as_str).unwrap_or(qref),
            "tone": lobj.get("tone").and_then(Value::as_str).unwrap_or("accent"),
            "dashed": lobj.get("dashed").and_then(Value::as_bool).unwrap_or(false),
            "points": points_json,
            "baseline": qr.baseline.map(|b| round_to(b, 3)),
        });
        if let Some(thresholds) = lobj.get("thresholds") {
            layer_out["thresholds"] = thresholds.clone();
        }
        if let Some(stacks) = lobj.get("stacks") {
            layer_out["stacks"] = stacks.clone();
        }
        out_layers.push(layer_out);
    }

    let mut header_stats = Vec::new();
    if let Some(stats) = wobj.get("header_stats").and_then(Value::as_array) {
        for s in stats {
            let Some(sobj) = s.as_object() else { continue };
            let label = sobj.get("label").and_then(Value::as_str).unwrap_or("");
            let qref = sobj.get("query").and_then(Value::as_str);
            let qr = qref.and_then(|q| queries.get(q));
            let val = qr
                .and_then(|q| q.scalar)
                .or_else(|| sobj.get("value").and_then(Value::as_f64));
            let formatted = match (sobj.get("formatted").and_then(Value::as_str), val) {
                (Some(t), _) => t.to_string(),
                (None, Some(v)) => format_value(
                    v,
                    sobj.get("unit")
                        .and_then(Value::as_str)
                        .or_else(|| qr.and_then(|q| q.unit.as_deref()))
                        .or(primary_unit.as_deref()),
                    sobj.get("format").and_then(Value::as_str).or(y_format),
                ),
                (None, None) => "—".into(),
            };
            header_stats.push(json!({
                "label": label,
                "formatted": formatted,
                "badge": sobj.get("badge").cloned().unwrap_or(Value::Null),
                "caption": sobj.get("caption").cloned().unwrap_or(Value::Null),
                "tone": sobj.get("tone").and_then(Value::as_str).unwrap_or("accent"),
            }));
        }
    }

    let status = if point_count == 0 { "empty" } else { "ok" };
    let mut y_axis = wobj.get("y_axis").cloned().unwrap_or_else(|| json!({}));
    if let Some(obj) = y_axis.as_object_mut() {
        if !obj.contains_key("unit")
            && let Some(u) = &primary_unit
        {
            obj.insert("unit".into(), json!(u));
        }
        if !obj.contains_key("format")
            && let Some(fmt) = y_format
        {
            obj.insert("format".into(), json!(fmt));
        }
    }

    (
        status,
        json!({
            "unit": primary_unit,
            "y_axis": y_axis,
            "header_stats": header_stats,
            "layers": out_layers,
        }),
        if latest_summary.is_empty() {
            "No data in this range.".into()
        } else {
            latest_summary
        },
    )
}

fn eval_horizontal_bar(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let n = ds.payload.get("items").and_then(Value::as_array).map_or(0, Vec::len);
            return ("ok", ds.payload.clone(), format!("{n} categories"));
        }
        return ("empty", json!({"items": []}), "No category data yet.".into());
    }
    let Some(qr) = wobj.get("query").and_then(Value::as_str).and_then(|q| queries.get(q)) else {
        return ("empty", json!({"items": []}), "No category data yet.".into());
    };
    let unit = wobj.get("unit").and_then(Value::as_str).or(qr.unit.as_deref());
    let group_tones = wobj.get("group_tones").and_then(Value::as_object);
    let items: Vec<Value> = qr
        .groups
        .iter()
        .take(20)
        .map(|(label, val, cat)| {
            let tone = cat
                .as_deref()
                .and_then(|c| group_tones.and_then(|m| m.get(c)).and_then(Value::as_str))
                .unwrap_or("accent");
            json!({
                "label": label,
                "value": round_to(*val, 1),
                "formatted": format_value(*val, unit, None),
                "group": cat,
                "tone": tone,
            })
        })
        .collect();
    let status = if items.is_empty() { "empty" } else { "ok" };
    (
        status,
        json!({
            "items": items,
            "target": wobj.get("target").cloned().unwrap_or(Value::Null),
            "target_label": wobj.get("target_label").cloned().unwrap_or(Value::Null),
            "unit": unit,
        }),
        format!("{} categories", qr.groups.len()),
    )
}

fn eval_sparkline_grid(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let n = ds.payload.get("items").and_then(Value::as_array).map_or(0, Vec::len);
            return ("ok", ds.payload.clone(), format!("{n} trend series"));
        }
        return ("empty", json!({"items": []}), "No sparkline data yet.".into());
    }
    let Some(qr) = wobj.get("query").and_then(Value::as_str).and_then(|q| queries.get(q)) else {
        return ("empty", json!({"items": []}), "No sparkline data yet.".into());
    };
    let max_items = wobj.get("limit").and_then(Value::as_u64).unwrap_or(4).clamp(1, 8) as usize;
    let mut items = Vec::new();
    for (name, pts) in qr.grouped_series.iter().take(max_items) {
        let vals: Vec<f64> = pts.iter().filter_map(|p| p.value).collect();
        if vals.is_empty() {
            continue;
        }
        let first = vals[0];
        let last = *vals.last().unwrap_or(&first);
        let pct = if first.abs() > 1e-6 {
            ((last - first) / first) * 100.0
        } else {
            0.0
        };
        let delta_text = format!("{:+.1}% · {} sessions", pct, vals.len());
        let tone = if pct >= 1.0 {
            "good"
        } else if pct <= -1.0 {
            "alert"
        } else {
            "muted"
        };
        let min = vals.iter().copied().reduce(f64::min).unwrap_or(0.0);
        let max = vals.iter().copied().reduce(f64::max).unwrap_or(1.0);
        items.push(json!({
            "title": name,
            "delta_text": delta_text,
            "tone": tone,
            "latest": round_to(last, 1),
            "min": round_to(min, 1),
            "max": round_to(max, 1),
            "unit": qr.unit,
            "points": pts.iter().map(|p| json!({"x": p.x, "label": p.label, "value": p.value.map(|v| round_to(v, 2))})).collect::<Vec<_>>(),
        }));
    }
    let status = if items.is_empty() { "empty" } else { "ok" };
    (
        status,
        json!({"items": items}),
        format!("{} trend sparklines", items.len()),
    )
}

fn eval_status_strip(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let n = ds.payload.get("days").and_then(Value::as_array).map_or(0, Vec::len);
            return ("ok", ds.payload.clone(), format!("{n} days"));
        }
        return ("empty", json!({"days": []}), "No status strip data yet.".into());
    }
    let Some(qr) = wobj.get("query").and_then(Value::as_str).and_then(|q| queries.get(q)) else {
        return ("empty", json!({"days": []}), "No status strip data yet.".into());
    };
    let good_min = wobj.get("good_min").and_then(Value::as_f64).unwrap_or(67.0);
    let warn_min = wobj.get("warn_min").and_then(Value::as_f64).unwrap_or(34.0);
    let days: Vec<Value> = qr
        .points
        .iter()
        .rev()
        .take(31)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|p| {
            let tone = match p.value {
                Some(v) if v >= good_min => "good",
                Some(v) if v >= warn_min => "warn",
                Some(_) => "alert",
                None => "muted",
            };
            json!({
                "date": p.x,
                "label": p.label,
                "tone": tone,
                "marker": false,
                "tooltip": p.value.map(|v| format_value(v, qr.unit.as_deref(), None)).unwrap_or_else(|| "No data".into()),
            })
        })
        .collect();
    let status = if days.is_empty() { "empty" } else { "ok" };
    (
        status,
        json!({"days": days, "summary": [], "legend": []}),
        format!("{} days", days.len()),
    )
}

fn eval_comparison_bar(
    wobj: &Map<String, Value>,
    datasets: &BTreeMap<String, DatasetEntry>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let headline = ds
                .payload
                .get("headline")
                .and_then(Value::as_str)
                .unwrap_or("Comparison")
                .to_string();
            return ("ok", ds.payload.clone(), headline);
        }
        return ("empty", json!({}), "No comparison data published yet.".into());
    }
    let headline = wobj.get("headline").and_then(Value::as_str).unwrap_or("").to_string();
    ("ok", Value::Object(wobj.clone()), headline)
}

fn eval_table(
    wobj: &Map<String, Value>,
    queries: &BTreeMap<String, QueryResult>,
    datasets: &BTreeMap<String, DatasetEntry>,
) -> (&'static str, Value, String) {
    if let Some(ds_key) = wobj.get("dataset").and_then(Value::as_str) {
        if let Some(ds) = datasets.get(ds_key) {
            let n = ds.payload.get("rows").and_then(Value::as_array).map_or(0, Vec::len);
            return ("ok", ds.payload.clone(), format!("{n} rows"));
        }
        return (
            "empty",
            json!({"columns": [], "rows": []}),
            "No table data published yet.".into(),
        );
    }
    let Some(qr) = wobj.get("query").and_then(Value::as_str).and_then(|q| queries.get(q)) else {
        return ("empty", json!({"columns": [], "rows": []}), "No rows yet.".into());
    };
    let columns: Vec<(String, String, String)> = wobj
        .get("columns")
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .filter_map(|c| {
                    let obj = c.as_object()?;
                    let key = obj.get("key").and_then(Value::as_str)?.to_string();
                    let label = obj.get("label").and_then(Value::as_str).unwrap_or(&key).to_string();
                    let align = obj.get("align").and_then(Value::as_str).unwrap_or("left").to_string();
                    Some((key, label, align))
                })
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                ("date".into(), "Day".into(), "left".into()),
                ("activity".into(), "Activity".into(), "left".into()),
                ("duration_min".into(), "Min".into(), "right".into()),
                ("distance_km".into(), "km".into(), "right".into()),
            ]
        });

    let rows_out: Vec<Value> = qr
        .rows
        .iter()
        .take(MAX_TABLE_ROWS)
        .map(|row| {
            let cells: Vec<Value> = columns
                .iter()
                .map(|(key, _, _)| {
                    let text = match row.get(key) {
                        None | Some(Value::Null) => "—".into(),
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => other.to_string(),
                    };
                    json!({"text": text})
                })
                .collect();
            json!({"cells": cells})
        })
        .collect();
    let cols_json: Vec<Value> = columns
        .iter()
        .map(|(k, l, a)| json!({"key": k, "label": l, "align": a}))
        .collect();
    let status = if rows_out.is_empty() { "empty" } else { "ok" };
    (
        status,
        json!({"summary": [], "columns": cols_json, "rows": rows_out}),
        format!("{} rows", rows_out.len()),
    )
}

fn eval_countdown(wobj: &Map<String, Value>, today: Date) -> (&'static str, Value, String) {
    let Some(date_str) = wobj.get("date").and_then(Value::as_str) else {
        return ("empty", json!({}), "No target date configured.".into());
    };
    let Some(target) = parse_date(date_str) else {
        return ("error", json!({}), "Invalid target date.".into());
    };
    let days = day_number(target) - day_number(today);
    let status_word = if days > 0 {
        "upcoming"
    } else if days == 0 {
        "today"
    } else {
        "past"
    };
    let summary = if days > 0 {
        format!("{days} days until {date_str}")
    } else if days == 0 {
        format!("Today ({date_str})")
    } else {
        format!("{} days since {date_str}", -days)
    };
    (
        "ok",
        json!({
            "date": date_str,
            "days_remaining": days,
            "status": status_word,
            "caption": wobj.get("caption").and_then(Value::as_str),
        }),
        summary,
    )
}
