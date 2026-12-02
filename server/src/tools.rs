//! The twelve tools an MCP client and the web UI share: read the Apple Health data Relay uploaded, and queue Apple
//! Health writes. Arguments are validated like the Python hub's pydantic signatures (lax numbers, exact strings),
//! and failures are reported per argument.

use std::sync::Arc;

use jiff::civil::Date;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::config::Settings;
use crate::ingest::{lax_float, lax_int, quote_choices};
use crate::meals::{self, MealInput};
use crate::nutrients::MEAL_TYPES;
use crate::nutrition;
use crate::pyjson;
use crate::store::{ACTIONABLE, Entry, Store, StoreError, WriteStatus};
use crate::summaries;
use crate::time::{Moment, add_days, day_number, parse_date, parse_fromisoformat};

pub const MAX_RANGE_DAYS: i64 = 92;

/// What a tool needs: the database and the hub's settings.
#[derive(Clone, Debug)]
pub struct ToolContext {
    pub store: Arc<Store>,
    pub settings: Arc<Settings>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ToolError {
    /// No tool has this name.
    #[error("Unknown tool: '{0}'")]
    Unknown(String),
    /// The arguments do not fit the tool's signature: (argument, problem) pairs.
    #[error("invalid arguments for {tool}: {problems:?}")]
    Invalid {
        tool: String,
        problems: Vec<(String, String)>,
    },
    /// The tool refused the request with a message meant for the caller.
    #[error("{0}")]
    Failed(String),
    /// Something went wrong inside the hub; details are logged, not returned.
    #[error("internal error: {0}")]
    Internal(String),
}

impl ToolError {
    /// The text an MCP client sees.
    pub fn mcp_text(&self, tool: &str) -> String {
        match self {
            ToolError::Unknown(name) => format!("Unknown tool: '{name}'"),
            ToolError::Invalid { tool, problems } => {
                let count = problems.len();
                let mut text = format!(
                    "{count} validation error{} for call[{tool}]",
                    if count == 1 { "" } else { "s" }
                );
                for (location, message) in problems {
                    text.push_str(&format!("\n{location}\n  {message}"));
                }
                text
            }
            ToolError::Failed(message) => message.clone(),
            ToolError::Internal(_) => format!("Error calling tool '{tool}'"),
        }
    }

    /// `argument: problem; argument: problem`, as the web UI shows argument errors.
    pub fn explanation(&self) -> String {
        match self {
            ToolError::Invalid { problems, .. } => problems
                .iter()
                .map(|(location, message)| format!("{location}: {message}"))
                .collect::<Vec<_>>()
                .join("; "),
            ToolError::Failed(message) => message.clone(),
            _ => "Check the values and try again.".into(),
        }
    }
}

impl From<StoreError> for ToolError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound(message) | StoreError::Conflict(message) => ToolError::Failed(message),
            other => ToolError::Internal(other.to_string()),
        }
    }
}

type ToolResult = Result<Value, ToolError>;

/// Collects argument problems in signature order, like pydantic's call validation.
struct Args<'a> {
    map: &'a Map<String, Value>,
    known: Vec<&'static str>,
    problems: Vec<(String, String)>,
}

impl<'a> Args<'a> {
    fn new(map: &'a Map<String, Value>) -> Args<'a> {
        Args {
            map,
            known: Vec::new(),
            problems: Vec::new(),
        }
    }

    fn take(&mut self, name: &'static str) -> Option<&'a Value> {
        self.known.push(name);
        self.map.get(name)
    }

    fn problem(&mut self, name: &str, message: impl Into<String>) {
        self.problems.push((name.to_string(), message.into()));
    }

    fn float(&mut self, name: &'static str) -> Option<f64> {
        match self.take(name) {
            None => {
                self.problem(name, "Missing required argument");
                None
            }
            Some(value) => match lax_float(value) {
                Ok(number) => Some(number),
                Err(message) => {
                    self.problem(name, message);
                    None
                }
            },
        }
    }

    fn optional_float(&mut self, name: &'static str) -> Option<f64> {
        match self.take(name) {
            None | Some(Value::Null) => None,
            Some(value) => match lax_float(value) {
                Ok(number) => Some(number),
                Err(message) => {
                    self.problem(name, message);
                    None
                }
            },
        }
    }

    fn integer(&mut self, name: &'static str, default: i64, minimum: i64, maximum: i64) -> i64 {
        let Some(value) = self.take(name) else { return default };
        match lax_int(value) {
            Ok(number) if number < minimum => {
                self.problem(name, format!("Input should be greater than or equal to {minimum}"));
                default
            }
            Ok(number) if number > maximum => {
                self.problem(name, format!("Input should be less than or equal to {maximum}"));
                default
            }
            Ok(number) => number,
            Err(message) => {
                self.problem(name, message);
                default
            }
        }
    }

    fn string(&mut self, name: &'static str) -> Option<String> {
        match self.take(name) {
            None => {
                self.problem(name, "Missing required argument");
                None
            }
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => {
                self.problem(name, "Input should be a valid string");
                None
            }
        }
    }

    fn optional_string(&mut self, name: &'static str, max_length: Option<usize>) -> Option<String> {
        match self.take(name) {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                if let Some(limit) = max_length
                    && pyjson::char_len(text) > limit
                {
                    self.problem(name, format!("String should have at most {limit} characters"));
                    return None;
                }
                Some(text.clone())
            }
            Some(_) => {
                self.problem(name, "Input should be a valid string");
                None
            }
        }
    }

    fn optional_choice(&mut self, name: &'static str, choices: &[&str]) -> Option<String> {
        match self.take(name) {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if choices.contains(&text.as_str()) => Some(text.clone()),
            Some(_) => {
                self.problem(name, format!("Input should be {}", quote_choices(choices)));
                None
            }
        }
    }

    fn optional_date(&mut self, name: &'static str) -> Option<Date> {
        match self.take(name) {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => match parse_date(text).or_else(|| midnight(text)) {
                Some(date) => Some(date),
                None => {
                    self.problem(name, "Input should be a valid date or datetime, expected YYYY-MM-DD");
                    None
                }
            },
            Some(_) => {
                self.problem(name, "Input should be a valid date");
                None
            }
        }
    }

    fn optional_strings(&mut self, name: &'static str) -> Option<Vec<String>> {
        match self.take(name) {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                let mut values = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(text) => values.push(text.to_string()),
                        None => self.problem(&format!("{name}.{index}"), "Input should be a valid string"),
                    }
                }
                Some(values)
            }
            Some(_) => {
                self.problem(name, "Input should be a valid list");
                None
            }
        }
    }

    /// Fail with every problem found, including arguments the tool does not take.
    fn finish(mut self, tool: &str) -> Result<(), ToolError> {
        let unexpected: Vec<String> = self
            .map
            .keys()
            .filter(|key| !self.known.contains(&key.as_str()))
            .cloned()
            .collect();
        for key in unexpected {
            self.problem(&key, "Unexpected keyword argument");
        }
        if self.problems.is_empty() {
            Ok(())
        } else {
            Err(ToolError::Invalid {
                tool: tool.into(),
                problems: self.problems,
            })
        }
    }
}

/// Pydantic also accepts a datetime at exactly midnight for a date.
fn midnight(text: &str) -> Option<Date> {
    let parsed = parse_fromisoformat(text)?;
    let civil = parsed.civil;
    (civil.hour() == 0 && civil.minute() == 0 && civil.second() == 0 && civil.subsec_nanosecond() == 0)
        .then(|| civil.date())
}

fn invalid_after_validation() -> ToolError {
    ToolError::Internal("validated arguments went missing".into())
}

/// An entry as tools present it.
pub fn present(entry: &Entry) -> Value {
    let status = entry.write_status();
    let mut shown = Map::new();
    shown.insert("id".into(), json!(entry.id));
    shown.insert("kind".into(), json!(entry.kind));
    shown.insert("status".into(), json!(entry.status));
    shown.insert("status_meaning".into(), json!(status.map(WriteStatus::meaning)));
    shown.insert("summary".into(), json!(entry.summary));
    shown.insert("created_at".into(), json!(entry.created_at));
    if entry.kind == "meal" {
        let data = &entry.data;
        shown.insert(
            "consumed_at".into(),
            data.get("consumed_at").cloned().unwrap_or(Value::Null),
        );
        shown.insert("name".into(), data.get("name").cloned().unwrap_or(Value::Null));
        shown.insert(
            "meal_type".into(),
            data.get("meal_type").cloned().unwrap_or(Value::Null),
        );
        shown.insert(
            "nutrients".into(),
            data.get("nutrients").cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(completed) = entry.completed_at.as_ref().filter(|value| !value.is_empty()) {
        shown.insert("completed_at".into(), json!(completed));
    }
    if let Some(error) = entry.error.as_ref().filter(|value| !value.is_empty()) {
        shown.insert("error".into(), json!(error));
    }
    Value::Object(shown)
}

impl ToolContext {
    fn today(&self) -> Date {
        Moment::in_zone(self.store.now(), self.settings.zone()).date()
    }

    fn date_range(&self, start: Option<Date>, end: Option<Date>, default_days: i64) -> Result<(Date, Date), ToolError> {
        let end = end.unwrap_or_else(|| self.today());
        let start = match start {
            Some(start) => start,
            None => add_days(end, -(default_days - 1))
                .ok_or_else(|| ToolError::Failed("start_date is out of range".into()))?,
        };
        if start > end {
            return Err(ToolError::Failed("start_date must be on or before end_date".into()));
        }
        if day_number(end) - day_number(start) >= MAX_RANGE_DAYS {
            return Err(ToolError::Failed(format!(
                "Request at most {MAX_RANGE_DAYS} days at a time"
            )));
        }
        Ok((start, end))
    }

    fn synced_at(&self) -> Result<Value, ToolError> {
        Ok(json!(self.store.last_upload()?))
    }
}

/// Every tool name, in the order `tools/list` returns them.
pub const TOOL_NAMES: [&str; 12] = [
    "log_meal",
    "list_pending",
    "list_recent",
    "cancel_entry",
    "get_nutrition_totals",
    "list_food_log",
    "get_sync_status",
    "list_data_types",
    "get_daily_summary",
    "get_samples",
    "get_sleep",
    "get_workouts",
];

/// Run a tool. Callers run this off the async runtime: it reads and writes SQLite.
pub fn call(context: &ToolContext, name: &str, arguments: &Map<String, Value>) -> ToolResult {
    match name {
        "log_meal" => log_meal(context, arguments),
        "list_pending" => list_pending(context, arguments),
        "list_recent" => list_recent(context, arguments),
        "cancel_entry" => cancel_entry(context, arguments),
        "get_nutrition_totals" => get_nutrition_totals(context, arguments),
        "list_food_log" => list_food_log(context, arguments),
        "get_sync_status" => get_sync_status(context, arguments),
        "list_data_types" => list_data_types(context, arguments),
        "get_daily_summary" => get_daily_summary(context, arguments),
        "get_samples" => get_samples(context, arguments),
        "get_sleep" => get_sleep(context, arguments),
        "get_workouts" => get_workouts(context, arguments),
        other => Err(ToolError::Unknown(other.to_string())),
    }
}

/// The deterministic fingerprint of a `log_meal` request, identical to the Python hub's, so a retry with the same
/// idempotency key is recognised whichever implementation queued the original.
pub fn meal_fingerprint(
    values: &[(&str, Option<f64>)],
    consumed_at: Option<&str>,
    name: Option<&str>,
    meal_type: Option<&str>,
) -> String {
    let values: Map<String, Value> = values
        .iter()
        .map(|(key, value)| (key.to_string(), value.map_or(Value::Null, |number| json!(number))))
        .collect();
    let request = json!({"values": values, "consumed_at": consumed_at, "name": name, "meal_type": meal_type});
    hex::encode(Sha256::digest(pyjson::dumps(&request, true).as_bytes()))
}

fn log_meal(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let energy = args.float("energy_kcal");
    let protein = args.float("protein_g");
    let carbohydrates = args.float("carbohydrates_g");
    let fat = args.float("fat_g");
    let consumed_at = args.optional_string("consumed_at", None);
    let name = args.optional_string("name", None);
    let meal_type = args.optional_choice("meal_type", &MEAL_TYPES);
    let fiber = args.optional_float("fiber_g");
    let sugar = args.optional_float("sugar_g");
    let idempotency_key = args.optional_string("idempotency_key", Some(128));
    args.finish("log_meal")?;
    let (Some(energy), Some(protein), Some(carbohydrates), Some(fat)) = (energy, protein, carbohydrates, fat) else {
        return Err(invalid_after_validation());
    };
    let values = [
        ("energy_kcal", Some(energy)),
        ("protein_g", Some(protein)),
        ("carbohydrates_g", Some(carbohydrates)),
        ("fat_g", Some(fat)),
        ("fiber_g", fiber),
        ("sugar_g", sugar),
    ];
    let input = MealInput {
        nutrients: &values,
        consumed_at: consumed_at.as_deref(),
        name: name.as_deref(),
        meal_type: meal_type.as_deref(),
    };
    let settings = &context.settings;
    let meal = meals::build_meal(&input, settings.zone(), &settings.timezone, context.store.now())
        .map_err(|error| ToolError::Failed(error.0))?;
    let fingerprint = meal_fingerprint(&values, consumed_at.as_deref(), name.as_deref(), meal_type.as_deref());
    let (entry, created) = context.store.create_write(
        "meal",
        &meal.data,
        &meals::summary(&meal.data),
        &fingerprint,
        idempotency_key.as_deref(),
    )?;
    let mut result = json!({"entry": present(&entry), "created": created});
    if !meal.warnings.is_empty() {
        result["warnings"] = json!(meal.warnings);
    }
    Ok(result)
}

fn list_pending(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    Args::new(arguments).finish("list_pending")?;
    let entries = context.store.list_writes(Some(&ACTIONABLE), 200)?;
    Ok(json!({
        "count": entries.len(),
        "entries": entries.iter().rev().map(present).collect::<Vec<_>>(),
    }))
}

fn list_recent(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let limit = args.integer("limit", 20, 1, 100);
    let statuses: Vec<&str> = WriteStatus::ALL.iter().map(|status| status.as_str()).collect();
    let status = args.optional_choice("status", &statuses);
    args.finish("list_recent")?;
    let filter: Option<Vec<WriteStatus>> = status
        .as_deref()
        .and_then(WriteStatus::parse)
        .map(|status| vec![status]);
    let entries = context.store.list_writes(filter.as_deref(), limit)?;
    Ok(json!({"entries": entries.iter().map(present).collect::<Vec<_>>()}))
}

fn cancel_entry(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let entry_id = args.string("entry_id");
    args.finish("cancel_entry")?;
    let entry_id = entry_id.ok_or_else(invalid_after_validation)?;
    let (entry, message) = context.store.cancel_write(entry_id.trim())?;
    Ok(json!({"entry": present(&entry), "message": message}))
}

fn get_nutrition_totals(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    args.finish("get_nutrition_totals")?;
    let (start, end) = context.date_range(start_date, end_date, 7)?;
    let statuses = [WriteStatus::Pending, WriteStatus::Written, WriteStatus::DeleteRequested];
    // Read the queue, upload markers and samples in one SQLite snapshot so an in-flight upload cannot place a meal in
    // both `days` and `not_in_totals_yet`. Filter by date before capping so older entries in range stay visible.
    let (entries, ever, live, samples, synced_at) = context.store.snapshot(|connection| {
        let entries: Vec<Entry> = Store::list_writes_on(connection, Some(&statuses), None)?
            .into_iter()
            .filter(|entry| {
                entry.kind == "meal"
                    && entry
                        .data
                        .get("consumed_at")
                        .and_then(Value::as_str)
                        .and_then(parse_fromisoformat)
                        .map(|consumed| consumed.civil.date())
                        .is_some_and(|day| start <= day && day <= end)
            })
            .take(500)
            .collect();
        let ids: Vec<String> = entries.iter().map(|entry| entry.id.clone()).collect();
        // Ever uploaded: a meal later deleted in Apple Health must not be suggested as missing.
        let ever = Store::uploaded_write_ids_on(connection, &ids, false)?;
        let live = Store::uploaded_write_ids_on(connection, &ids, true)?;
        let samples = nutrition::samples_on(connection, start, end)?;
        let synced_at = Store::last_upload_on(connection)?;
        Ok((entries, ever, live, samples, synced_at))
    })?;
    let delete_requested = WriteStatus::DeleteRequested.as_str();
    Ok(json!({
        "time_zone": context.settings.timezone,
        "units": nutrition::units(),
        "synced_at": synced_at,
        "days": nutrition::daily_totals(&samples, start, end),
        // Queued, or saved to Apple Health but not uploaded back yet: add these for an up-to-the-minute estimate.
        "not_in_totals_yet": entries
            .iter()
            .filter(|entry| entry.status != delete_requested && !ever.contains(&entry.id))
            .map(present)
            .collect::<Vec<_>>(),
        // Cancelled after delivery: still counted until Relay removes them and uploads the deletion.
        "removal_pending": entries
            .iter()
            .filter(|entry| entry.status == delete_requested && live.contains(&entry.id))
            .map(present)
            .collect::<Vec<_>>(),
    }))
}

fn list_food_log(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    let limit = args.integer("limit", 50, 1, 200);
    args.finish("list_food_log")?;
    let end = end_date.unwrap_or_else(|| context.today());
    let (start, end) = context.date_range(Some(start_date.unwrap_or(end)), Some(end), 1)?;
    let entries = nutrition::food_log(
        &nutrition::samples(&context.store, start, end)?,
        &nutrition::food_entries(&context.store, start, end)?,
        usize::try_from(limit).unwrap_or(50),
    );
    Ok(json!({"units": nutrition::units(), "synced_at": context.synced_at()?, "entries": entries}))
}

fn get_sync_status(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    Args::new(arguments).finish("get_sync_status")?;
    let devices: Vec<Value> = context
        .store
        .list_devices(false)?
        .into_iter()
        .map(|device| {
            json!({
                "name": device.name,
                "last_pull_at": device.last_pull_at,
                "synced_at": device.last_upload_at,
                "write_access": device.write_access,
                "app_version": device.app_version,
            })
        })
        .collect();
    Ok(json!({
        "server_time": Moment::in_zone(context.store.now(), context.settings.zone()).iso_seconds(),
        "time_zone": context.settings.timezone,
        "devices": devices,
        "queue": context.store.queue_counts()?,
        "synced_at": context.synced_at()?,
    }))
}

fn resolve(context: &ToolContext, name: &str) -> Result<crate::store::TypeEntry, ToolError> {
    summaries::resolve(&context.store, name)?.ok_or_else(|| {
        ToolError::Failed(format!(
            "Unknown data type '{name}'. Call list_data_types for the available types."
        ))
    })
}

fn list_data_types(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    Args::new(arguments).finish("list_data_types")?;
    Ok(json!({
        "time_zone": context.settings.timezone,
        "synced_at": context.synced_at()?,
        "types": summaries::data_types(&context.store)?,
    }))
}

fn get_daily_summary(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let types = args.optional_strings("types");
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    args.finish("get_daily_summary")?;
    let (start, end) = context.date_range(start_date, end_date, 7)?;
    let type_ids: Option<Vec<String>> = match types.filter(|types| !types.is_empty()) {
        Some(names) => Some(
            names
                .iter()
                .map(|name| resolve(context, name).map(|entry| entry.id))
                .collect::<Result<_, _>>()?,
        ),
        None => None,
    };
    let units: std::collections::BTreeMap<String, String> = context
        .store
        .types()?
        .into_values()
        .filter_map(|entry| {
            entry
                .unit
                .filter(|unit| !unit.is_empty())
                .map(|unit| (summaries::key(&entry.id), unit))
        })
        .collect();
    let days = summaries::daily_summary(&context.store, start, end, type_ids.as_deref())?;
    let present_keys: std::collections::BTreeSet<String> = days
        .iter()
        .filter_map(|day| day.get("values").and_then(Value::as_object))
        .flat_map(|values| values.keys().cloned())
        .collect();
    let units: Map<String, Value> = units
        .into_iter()
        .filter(|(key, _)| present_keys.contains(key))
        .map(|(key, unit)| (key, json!(unit)))
        .collect();
    Ok(json!({
        "time_zone": context.settings.timezone,
        "synced_at": context.synced_at()?,
        "units": units,
        "days": days,
    }))
}

fn get_samples(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let type_name = args.string("type");
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    let limit = args.integer("limit", 500, 1, 5_000);
    args.finish("get_samples")?;
    let entry = resolve(context, &type_name.ok_or_else(invalid_after_validation)?)?;
    if entry.kind == "workout" || entry.kind == "correlation" {
        return Err(ToolError::Failed(
            "Use get_workouts for workouts and list_food_log for food entries.".into(),
        ));
    }
    let (start, end) = context.date_range(start_date, end_date, 7)?;
    let (samples, truncated) = summaries::raw_samples(&context.store, &entry, start, end, limit)?;
    Ok(json!({
        "type": summaries::key(&entry.id),
        "unit": entry.unit,
        "samples": samples,
        "truncated": truncated,
        "synced_at": context.synced_at()?,
    }))
}

fn get_sleep(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    args.finish("get_sleep")?;
    let (start, end) = context.date_range(start_date, end_date, 7)?;
    Ok(json!({"synced_at": context.synced_at()?, "nights": summaries::sleep_nights(&context.store, start, end)?}))
}

fn get_workouts(context: &ToolContext, arguments: &Map<String, Value>) -> ToolResult {
    let mut args = Args::new(arguments);
    let start_date = args.optional_date("start_date");
    let end_date = args.optional_date("end_date");
    let activity = args.optional_string("activity", None);
    let limit = args.integer("limit", 100, 1, 500);
    args.finish("get_workouts")?;
    let (start, end) = context.date_range(start_date, end_date, 30)?;
    Ok(json!({
        "synced_at": context.synced_at()?,
        "workouts": summaries::workouts(&context.store, start, end, activity.as_deref(), limit)?,
    }))
}

// Tool definitions for tools/list, as the Python hub's FastMCP server describes them.

fn nullable(schema: Value) -> Value {
    json!({"anyOf": [schema, {"type": "null"}], "default": null})
}

fn described(mut schema: Value, description: &str) -> Value {
    if let Value::Object(map) = &mut schema {
        map.insert("description".into(), json!(description));
    }
    schema
}

fn date_param(description: &str) -> Value {
    described(nullable(json!({"format": "date", "type": "string"})), description)
}

fn object(properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({"additionalProperties": false, "properties": properties});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema["type"] = json!("object");
    schema
}

fn tool(name: &str, title: &str, description: &str, input: Value, annotations: Value) -> Value {
    let mut annotations_with_title = json!({"title": title});
    if let (Value::Object(target), Value::Object(source)) = (&mut annotations_with_title, annotations) {
        target.extend(source);
    }
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input,
        "outputSchema": {"additionalProperties": true, "type": "object"},
        "annotations": annotations_with_title,
    })
}

fn read_only() -> Value {
    json!({"readOnlyHint": true, "openWorldHint": false})
}

pub fn definitions() -> Vec<Value> {
    let six_days = "First local day, YYYY-MM-DD. Default: 6 days ago.";
    let today = "Last local day, YYYY-MM-DD. Default: today.";
    vec![
        tool(
            "log_meal",
            "Log a meal",
            "Queue a meal for Apple Health. Relay writes it as one food entry with these nutrients on its next sync.",
            object(
                json!({
                    "energy_kcal": {"description": "Energy for the whole portion, in kilocalories (kcal).", "type": "number"},
                    "protein_g": {"description": "Protein in grams.", "type": "number"},
                    "carbohydrates_g": {"description": "Total carbohydrates in grams.", "type": "number"},
                    "fat_g": {"description": "Total fat in grams.", "type": "number"},
                    "consumed_at": described(
                        nullable(json!({"type": "string"})),
                        "When it was eaten, ISO 8601 with UTC offset, e.g. 2026-10-21T12:30:00+02:00. Without an offset \
                         the hub's time zone is used. Defaults to now.",
                    ),
                    "name": described(nullable(json!({"type": "string"})), "Short food or meal name, e.g. 'Chicken salad'."),
                    "meal_type": nullable(json!({"enum": MEAL_TYPES, "type": "string"})),
                    "fiber_g": described(nullable(json!({"type": "number"})), "Dietary fiber in grams."),
                    "sugar_g": described(nullable(json!({"type": "number"})), "Sugars in grams."),
                    "idempotency_key": described(
                        nullable(json!({"maxLength": 128, "type": "string"})),
                        "Optional key. Retrying with the same key never logs twice.",
                    ),
                }),
                &["energy_kcal", "protein_g", "carbohydrates_g", "fat_g"],
            ),
            json!({"destructiveHint": false, "openWorldHint": false}),
        ),
        tool(
            "list_pending",
            "List pending entries",
            "Entries Relay has not finished: queued writes and removals it still has to make in Apple Health.",
            object(json!({}), &[]),
            read_only(),
        ),
        tool(
            "list_recent",
            "List recent entries",
            "Entries created through this hub, newest first, with their Apple Health status.",
            object(
                json!({
                    "limit": {"default": 20, "maximum": 100, "minimum": 1, "type": "integer"},
                    "status": nullable(json!({
                        "enum": ["pending", "written", "failed", "cancelled", "delete_requested", "deleted"],
                        "type": "string",
                    })),
                }),
                &[],
            ),
            read_only(),
        ),
        tool(
            "cancel_entry",
            "Cancel an entry",
            "Cancel a queued entry. If Relay may already have saved it, Relay removes it from Apple Health instead.",
            object(
                json!({"entry_id": {"description": "The id returned by log_meal or list_recent.", "type": "string"}}),
                &["entry_id"],
            ),
            json!({"destructiveHint": true, "idempotentHint": true, "openWorldHint": false}),
        ),
        tool(
            "get_nutrition_totals",
            "Daily nutrition totals",
            "Daily intake totals from Apple Health nutrition uploaded by Relay, plus entries not reflected yet.",
            object(
                json!({"start_date": date_param(six_days), "end_date": date_param(today)}),
                &[],
            ),
            read_only(),
        ),
        tool(
            "list_food_log",
            "Food log",
            "What was eaten, newest first: Apple Health food entries with their nutrients and source app.",
            object(
                json!({
                    "start_date": date_param("First local day, YYYY-MM-DD. Default: today."),
                    "end_date": date_param(today),
                    "limit": {"default": 50, "maximum": 200, "minimum": 1, "type": "integer"},
                }),
                &[],
            ),
            read_only(),
        ),
        tool(
            "get_sync_status",
            "Sync status",
            "When each paired iPhone last synced, whether it may write meals to Apple Health, and queue counts.",
            object(json!({}), &[]),
            read_only(),
        ),
        tool(
            "list_data_types",
            "Available data types",
            "Every Apple Health type with uploaded data: key, unit, record count, first and last record, and freshness.",
            object(json!({}), &[]),
            read_only(),
        ),
        tool(
            "get_daily_summary",
            "Daily summary",
            "HealthKit daily statistics per day: sum for cumulative types, average/min/max for others.",
            object(
                json!({
                    "types": described(
                        nullable(json!({"items": {"type": "string"}, "type": "array"})),
                        "Type keys or identifiers from list_data_types, e.g. ['step_count', 'resting_heart_rate']. \
                         Default: every type with daily statistics.",
                    ),
                    "start_date": date_param(six_days),
                    "end_date": date_param(today),
                }),
                &[],
            ),
            read_only(),
        ),
        tool(
            "get_samples",
            "Raw samples",
            "Raw readings for one type, newest first, in local time with their source app or device.",
            object(
                json!({
                    "type": {"description": "Type key or identifier from list_data_types, e.g. 'body_mass'.", "type": "string"},
                    "start_date": date_param(six_days),
                    "end_date": date_param(today),
                    "limit": {"default": 500, "maximum": 5000, "minimum": 1, "type": "integer"},
                }),
                &["type"],
            ),
            read_only(),
        ),
        tool(
            "get_sleep",
            "Sleep",
            "One summary per night: bedtime, wake time, minutes asleep, in bed, awake and per sleep stage.",
            object(
                json!({
                    "start_date": date_param("First night (wake-up day), YYYY-MM-DD. Default: 6 days ago."),
                    "end_date": date_param("Last night (wake-up day), YYYY-MM-DD. Default: today."),
                }),
                &[],
            ),
            read_only(),
        ),
        tool(
            "get_workouts",
            "Workouts",
            "Workouts newest first, with duration, energy, distance and heart rate.",
            object(
                json!({
                    "start_date": date_param("First local day, YYYY-MM-DD. Default: 29 days ago."),
                    "end_date": date_param(today),
                    "activity": described(
                        nullable(json!({"type": "string"})),
                        "Optional activity filter, e.g. 'running' or 'cycling'.",
                    ),
                    "limit": {"default": 100, "maximum": 500, "minimum": 1, "type": "integer"},
                }),
                &[],
            ),
            read_only(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_match_the_python_hub() {
        let values = [
            ("energy_kcal", Some(610.0)),
            ("protein_g", Some(42.0)),
            ("carbohydrates_g", Some(12.0)),
            ("fat_g", Some(44.0)),
            ("fiber_g", None),
            ("sugar_g", None),
        ];
        assert_eq!(
            meal_fingerprint(&values, None, Some("Café"), Some("lunch")),
            "7623dc65f2df44d60489577d925becab5633546a2c149dd937763404225cbd14"
        );
    }

    #[test]
    fn definitions_cover_every_tool_in_order() {
        let names: Vec<String> = definitions()
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(names, TOOL_NAMES);
    }

    #[test]
    fn errors_read_like_pydantic() {
        let error = ToolError::Invalid {
            tool: "log_meal".into(),
            problems: vec![
                (
                    "energy_kcal".into(),
                    "Input should be a valid number, unable to parse string as a number".into(),
                ),
                ("protein_g".into(), "Missing required argument".into()),
            ],
        };
        assert_eq!(
            error.explanation(),
            "energy_kcal: Input should be a valid number, unable to parse string as a number; protein_g: Missing required argument"
        );
        assert!(
            error
                .mcp_text("log_meal")
                .starts_with("2 validation errors for call[log_meal]\nenergy_kcal\n  ")
        );
        assert_eq!(
            ToolError::Unknown("nope".into()).mcp_text("nope"),
            "Unknown tool: 'nope'"
        );
    }
}
