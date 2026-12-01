//! Validation of health data uploaded by Relay. Records are checked one by one, so one bad record cannot block the
//! rest of a HealthKit page. Over-long optional text is shortened rather than rejected.
//!
//! Field rules, their order and the rejection reasons follow the Python implementation's pydantic models: a record
//! is rejected with the first failing field, as `field: message`.

use indexmap::IndexMap;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use crate::pyjson::{self, char_len, clip};
use crate::store::{
    CategoryRow, Common, DailyRow, MealRow, QuantityRow, Records, TypeEntry, TypeRegistration, WorkoutRow,
};
use crate::time::{Moment, format_date, iso_utc, parse_aware, parse_date, parse_offset_text, zone};

pub const QUANTITY_LIMIT: usize = 2_000;
pub const CATEGORY_LIMIT: usize = 2_000;
pub const WORKOUT_LIMIT: usize = 500;
pub const MEAL_LIMIT: usize = 500;
pub const DELETED_LIMIT: usize = 2_000;
pub const DAILY_LIMIT: usize = 2_000;
pub const METADATA_LIMIT: usize = 4_000;
const COLLECTIONS: [(&str, usize); 6] = [
    ("quantities", QUANTITY_LIMIT),
    ("categories", CATEGORY_LIMIT),
    ("workouts", WORKOUT_LIMIT),
    ("meals", MEAL_LIMIT),
    ("deleted", DELETED_LIMIT),
    ("daily", DAILY_LIMIT),
];

/// The whole upload was refused (HTTP 422).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidBatch(pub String);

/// A rejected record: where it was and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub collection: String,
    pub index: usize,
    pub reason: String,
}

impl Rejection {
    pub fn to_json(&self) -> Value {
        json!({"collection": self.collection, "index": self.index, "reason": self.reason})
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Batch {
    pub batch_id: String,
    pub records: Records,
    pub deleted: Vec<String>,
    pub daily: Vec<DailyRow>,
    pub rejected: Vec<Rejection>,
    pub complete: bool,
}

pub type Registry = IndexMap<String, TypeEntry>;

type Check<T> = Result<T, String>;

fn fail<T>(location: &str, message: impl AsRef<str>) -> Check<T> {
    Err(format!("{location}: {}", message.as_ref()))
}

/// One object's fields, read in the order the models declare them.
struct Fields<'a> {
    object: &'a Map<String, Value>,
    prefix: &'static str,
}

impl<'a> Fields<'a> {
    fn of(value: &'a Value, model: &str) -> Check<Fields<'a>> {
        match value {
            Value::Object(object) => Ok(Fields { object, prefix: "" }),
            _ => fail("", format!("Input should be a valid dictionary or instance of {model}")),
        }
    }

    fn location(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    fn get(&self, name: &str) -> Option<&'a Value> {
        self.object.get(name)
    }

    /// A present, non-null value.
    fn present(&self, name: &str) -> Option<&'a Value> {
        self.get(name).filter(|value| !value.is_null())
    }

    fn required(&self, name: &str) -> Check<&'a Value> {
        self.get(name)
            .ok_or_else(|| format!("{}: Field required", self.location(name)))
    }

    fn string(&self, name: &str, value: &'a Value) -> Check<&'a str> {
        value
            .as_str()
            .ok_or_else(|| format!("{}: Input should be a valid string", self.location(name)))
    }

    fn required_string(&self, name: &str, max_length: Option<usize>) -> Check<String> {
        let text = self.string(name, self.required(name)?)?;
        if let Some(limit) = max_length
            && char_len(text) > limit
        {
            return fail(
                &self.location(name),
                format!("String should have at most {limit} characters"),
            );
        }
        Ok(text.to_string())
    }

    /// Optional text, shortened to `limit` characters instead of being rejected.
    fn clipped(&self, name: &str, limit: usize) -> Check<Option<String>> {
        match self.present(name) {
            None => Ok(None),
            Some(value) => Ok(Some(clip(self.string(name, value)?, limit))),
        }
    }

    fn required_clipped(&self, name: &str, limit: usize) -> Check<String> {
        let text = self.string(name, self.required(name)?)?;
        Ok(clip(text, limit))
    }

    fn type_id(&self, name: &str) -> Check<String> {
        let text = self.required_string(name, Some(100))?;
        let valid =
            text.len() > 2 && text.starts_with("HK") && text[2..].bytes().all(|byte| byte.is_ascii_alphanumeric());
        if !valid {
            return fail(&self.location(name), "String should match pattern '^HK[A-Za-z0-9]+$'");
        }
        Ok(text)
    }

    fn uuid(&self, name: &str, value: &Value) -> Check<String> {
        let text = value.as_str().ok_or_else(|| {
            format!(
                "{}: UUID input should be a string, bytes or UUID object",
                self.location(name)
            )
        })?;
        uuid::Uuid::parse_str(text)
            .map(|id| id.hyphenated().to_string())
            .map_err(|error| format!("{}: Input should be a valid UUID, {error}", self.location(name)))
    }

    fn optional_uuid(&self, name: &str) -> Check<Option<String>> {
        self.present(name).map(|value| self.uuid(name, value)).transpose()
    }

    fn aware(&self, name: &str) -> Check<Moment> {
        match self.required(name)? {
            Value::String(text) => parse_aware(text).map_err(|message| format!("{}: {message}", self.location(name))),
            Value::Number(number) => {
                let seconds = number.as_f64().unwrap_or(f64::NAN);
                // Pydantic reads large numbers as milliseconds.
                let seconds = if seconds.abs() > 2e10 {
                    seconds / 1000.0
                } else {
                    seconds
                };
                jiff::Timestamp::from_duration(jiff::SignedDuration::try_from_secs_f64(seconds).map_err(|_| {
                    format!(
                        "{}: Input should be a valid datetime, out of range",
                        self.location(name)
                    )
                })?)
                .map(Moment::utc)
                .map_err(|_| {
                    format!(
                        "{}: Input should be a valid datetime, out of range",
                        self.location(name)
                    )
                })
            }
            _ => fail(&self.location(name), "Input should be a valid datetime"),
        }
    }

    fn number(&self, name: &str, value: &Value) -> Check<f64> {
        lax_float(value).map_err(|message| format!("{}: {message}", self.location(name)))
    }

    fn required_number(&self, name: &str) -> Check<f64> {
        self.number(name, self.required(name)?)
    }

    fn optional_number(&self, name: &str) -> Check<Option<f64>> {
        self.present(name).map(|value| self.number(name, value)).transpose()
    }

    fn required_integer(&self, name: &str) -> Check<i64> {
        lax_int(self.required(name)?).map_err(|message| format!("{}: {message}", self.location(name)))
    }

    /// Optional text matching `±HH:MM`; anything else is dropped.
    fn offset(&self, name: &str) -> Option<String> {
        self.present(name)
            .and_then(Value::as_str)
            .filter(|text| parse_offset_text(text).is_some())
            .map(str::to_string)
    }

    /// String metadata that fits; anything else is dropped rather than costing the record.
    fn metadata(&self, name: &str) -> Option<String> {
        let Some(Value::Object(map)) = self.present(name) else {
            return None;
        };
        let mut clean = Map::new();
        for (key, item) in map {
            clean.insert(clip(key, 100), Value::String(clip(&pyjson::py_str(item), 500)));
        }
        if clean.is_empty() {
            return None;
        }
        let clean = Value::Object(clean);
        (pyjson::dumps_len(&clean) <= METADATA_LIMIT).then(|| pyjson::dumps(&clean, true))
    }

    fn literal(&self, name: &str, value: &'a Value, choices: &[&str]) -> Check<String> {
        match value.as_str() {
            Some(text) if choices.contains(&text) => Ok(text.to_string()),
            _ => fail(
                &self.location(name),
                format!("Input should be {}", quote_choices(choices)),
            ),
        }
    }
}

/// `'a', 'b' or 'c'`, as pydantic lists literal choices.
pub fn quote_choices(choices: &[&str]) -> String {
    let quoted: Vec<String> = choices.iter().map(|choice| format!("'{choice}'")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// Pydantic's lax float: numbers, booleans and numeric strings.
pub fn lax_float(value: &Value) -> Result<f64, &'static str> {
    match value {
        Value::Number(number) => number.as_f64().ok_or("Input should be a valid number"),
        Value::Bool(flag) => Ok(if *flag { 1.0 } else { 0.0 }),
        Value::String(text) => {
            let trimmed = text.trim();
            let lowered = trimmed.to_ascii_lowercase();
            let special = match lowered.trim_start_matches(['+', '-']) {
                "inf" | "infinity" => Some(f64::INFINITY),
                "nan" => Some(f64::NAN),
                _ => None,
            };
            if let Some(special) = special {
                return Ok(if lowered.starts_with('-') { -special } else { special });
            }
            let numeric = !trimmed.is_empty()
                && trimmed
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'+' | b'e' | b'E'));
            numeric
                .then(|| trimmed.parse::<f64>().ok())
                .flatten()
                .ok_or("Input should be a valid number, unable to parse string as a number")
        }
        _ => Err("Input should be a valid number"),
    }
}

/// Pydantic's lax integer: integers, whole floats, booleans and integer strings.
pub fn lax_int(value: &Value) -> Result<i64, &'static str> {
    match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                return Ok(integer);
            }
            let float = number.as_f64().ok_or("Input should be a valid integer")?;
            if float.fract() != 0.0 {
                return Err("Input should be a valid integer, got a number with a fractional part");
            }
            if float.abs() > 9.2e18 {
                return Err("Input should be a valid integer");
            }
            Ok(float as i64)
        }
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::String(text) => {
            let trimmed = text.trim();
            if let Ok(integer) = trimmed.parse::<i64>() {
                return Ok(integer);
            }
            // Match Pydantic's lax coercion for whole-number decimal strings such as "10.0".
            if let Some((whole, frac)) = trimmed.split_once('.')
                && !frac.is_empty()
                && frac.bytes().all(|byte| byte == b'0')
                && !whole.is_empty()
                && let Ok(integer) = whole.parse::<i64>()
            {
                return Ok(integer);
            }
            Err("Input should be a valid integer, unable to parse string as an integer")
        }
        _ => Err("Input should be a valid integer"),
    }
}

/// Local time from the record's IANA zone, else its UTC offset, else the hub's zone.
fn local(moment: Moment, time_zone: Option<&str>, utc_offset: Option<&str>, fallback: &TimeZone) -> Moment {
    if let Some(found) = time_zone.and_then(zone) {
        return Moment::in_zone(moment.instant, &found);
    }
    if let Some(offset) = utc_offset.and_then(parse_offset_text) {
        return Moment::new(moment.instant, offset);
    }
    Moment::in_zone(moment.instant, fallback)
}

struct Source {
    name: Option<String>,
    bundle_id: Option<String>,
    device: Option<String>,
}

/// The fields every record shares, in the models' order: uuid, start, end, time_zone, utc_offset, source.
struct RecordHead {
    uuid: String,
    start: Moment,
    end: Moment,
    time_zone: Option<String>,
    utc_offset: Option<String>,
    source: Source,
}

fn head(fields: &Fields<'_>) -> Check<RecordHead> {
    let uuid = fields.uuid("uuid", fields.required("uuid")?)?;
    let start = fields.aware("start")?;
    let end = fields.aware("end")?;
    let time_zone = fields.clipped("time_zone", 64)?;
    let utc_offset = fields.offset("utc_offset");
    let source = match fields.present("source") {
        None => Source {
            name: None,
            bundle_id: None,
            device: None,
        },
        Some(value @ Value::Object(_)) => {
            let mut nested = Fields::of(value, "SourceIn")?;
            nested.prefix = "source.";
            Source {
                name: nested.clipped("name", 200)?,
                bundle_id: nested.clipped("bundle_id", 200)?,
                device: nested.clipped("device", 200)?,
            }
        }
        Some(_) => return fail("source", "Input should be a valid dictionary or instance of SourceIn"),
    };
    Ok(RecordHead {
        uuid,
        start,
        end,
        time_zone,
        utc_offset,
        source,
    })
}

fn common(record: &RecordHead, fallback: &TimeZone) -> Check<Common> {
    if record.end < record.start {
        return Err("end: before start".into());
    }
    let moment = local(
        record.start,
        record.time_zone.as_deref(),
        record.utc_offset.as_deref(),
        fallback,
    );
    Ok(Common {
        uuid: record.uuid.clone(),
        start_at: iso_utc(record.start.instant),
        end_at: iso_utc(record.end.instant),
        utc_offset: moment.offset_text(),
        local_date: format_date(moment.date()),
        source_name: record.source.name.clone(),
        source_bundle_id: record.source.bundle_id.clone(),
    })
}

fn registered<'r>(type_id: &str, kind: &str, registry: &'r Registry) -> Check<&'r TypeEntry> {
    registry
        .get(type_id)
        .filter(|entry| entry.kind == kind)
        .ok_or_else(|| format!("type: {type_id} is not a registered {kind} type"))
}

fn finite(value: Option<f64>, name: &str) -> Check<Option<f64>> {
    match value {
        Some(number) if !number.is_finite() => fail(name, "must be a finite number"),
        other => Ok(other),
    }
}

fn trimmed(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

fn quantity(item: &Value, fallback: &TimeZone, registry: &Registry) -> Check<QuantityRow> {
    let fields = Fields::of(item, "QuantityIn")?;
    let record = head(&fields)?;
    let type_id = fields.type_id("type")?;
    let value = fields.required_number("value")?;
    let unit = fields.required_string("unit", Some(32))?;
    let food_name = fields.clipped("food_name", 200)?;
    let meal_type = fields.clipped("meal_type", 64)?;
    let write_id = fields.optional_uuid("write_id")?;
    let metadata = fields.metadata("metadata");
    let entry = registered(&type_id, "quantity", registry)?;
    if Some(unit.as_str()) != entry.unit.as_deref() {
        return fail(
            "unit",
            format!("{type_id} must be sent in {}", entry.unit.as_deref().unwrap_or("None")),
        );
    }
    if !value.is_finite() {
        return fail("value", "must be a finite number");
    }
    Ok(QuantityRow {
        common: common(&record, fallback)?,
        type_id,
        value,
        unit,
        device_name: record.source.device.clone(),
        food_name: trimmed(food_name),
        meal_type,
        write_id,
        metadata,
    })
}

fn category(item: &Value, fallback: &TimeZone, registry: &Registry) -> Check<CategoryRow> {
    let fields = Fields::of(item, "CategoryIn")?;
    let record = head(&fields)?;
    let type_id = fields.type_id("type")?;
    let value = fields.required_integer("value")?;
    let label = fields.clipped("label", 64)?;
    let metadata = fields.metadata("metadata");
    registered(&type_id, "category", registry)?;
    Ok(CategoryRow {
        common: common(&record, fallback)?,
        type_id,
        value,
        label,
        device_name: record.source.device.clone(),
        metadata,
    })
}

fn workout(item: &Value, fallback: &TimeZone) -> Check<WorkoutRow> {
    let fields = Fields::of(item, "WorkoutIn")?;
    let record = head(&fields)?;
    let activity = fields.required_clipped("activity", 64)?;
    let duration_s = fields.required_number("duration_s")?;
    let energy_kcal = fields.optional_number("energy_kcal")?;
    let distance_m = fields.optional_number("distance_m")?;
    let avg_heart_rate = fields.optional_number("avg_heart_rate")?;
    let min_heart_rate = fields.optional_number("min_heart_rate")?;
    let max_heart_rate = fields.optional_number("max_heart_rate")?;
    let metadata = fields.metadata("metadata");
    // Long event lists are cut rather than costing the whole workout.
    let events = match fields.present("events") {
        None => None,
        Some(Value::Array(items)) => {
            let kept: Vec<Value> = items.iter().take(1_000).cloned().collect();
            if let Some(index) = kept.iter().position(|event| !event.is_object()) {
                return fail(&format!("events.{index}"), "Input should be a valid dictionary");
            }
            Some(kept)
        }
        Some(_) => return fail("events", "Input should be a valid list"),
    };
    if !duration_s.is_finite() || duration_s < 0.0 {
        return fail("duration_s", "must be a finite, non-negative number");
    }
    let events = events
        .filter(|events| !events.is_empty())
        .map(|events| pyjson::dumps(&Value::Array(events), false))
        .filter(|text| text.len() <= 200_000);
    let common = common(&record, fallback)?;
    Ok(WorkoutRow {
        common,
        activity,
        duration_s,
        energy_kcal: finite(energy_kcal, "energy_kcal")?,
        distance_m: finite(distance_m, "distance_m")?,
        avg_heart_rate: finite(avg_heart_rate, "avg_heart_rate")?,
        min_heart_rate: finite(min_heart_rate, "min_heart_rate")?,
        max_heart_rate: finite(max_heart_rate, "max_heart_rate")?,
        device_name: record.source.device.clone(),
        metadata,
        events,
    })
}

fn meal(item: &Value, fallback: &TimeZone) -> Check<MealRow> {
    let fields = Fields::of(item, "MealIn")?;
    let record = head(&fields)?;
    let food_name = fields.clipped("food_name", 200)?;
    let meal_type = fields.clipped("meal_type", 64)?;
    let write_id = fields.optional_uuid("write_id")?;
    let sample_uuids = match fields.get("sample_uuids") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 200 {
                return fail(
                    "sample_uuids",
                    format!(
                        "List should have at most 200 items after validation, not {}",
                        items.len()
                    ),
                );
            }
            let mut ids = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                ids.push(Value::String(fields.uuid(&format!("sample_uuids.{index}"), item)?));
            }
            ids
        }
        Some(_) => return fail("sample_uuids", "Input should be a valid list"),
    };
    Ok(MealRow {
        common: common(&record, fallback)?,
        food_name: trimmed(food_name),
        meal_type,
        write_id,
        sample_uuids: pyjson::dumps(&Value::Array(sample_uuids), false),
    })
}

fn daily(item: &Value, registry: &Registry) -> Check<DailyRow> {
    let fields = Fields::of(item, "DailyIn")?;
    let type_id = fields.type_id("type")?;
    let date = match fields.required("date")? {
        Value::String(text) => {
            parse_date(text).ok_or_else(|| "date: Input should be a valid date in the format YYYY-MM-DD".to_string())?
        }
        _ => return fail("date", "Input should be a valid date"),
    };
    let time_zone = fields.clipped("time_zone", 64)?;
    let sum = fields.optional_number("sum")?;
    let average = fields.optional_number("average")?;
    let minimum = fields.optional_number("minimum")?;
    let maximum = fields.optional_number("maximum")?;
    registered(&type_id, "quantity", registry)?;
    Ok(DailyRow {
        type_id,
        date: format_date(date),
        time_zone,
        sum: finite(sum, "sum")?,
        average: finite(average, "average")?,
        minimum: finite(minimum, "minimum")?,
        maximum: finite(maximum, "maximum")?,
    })
}

fn type_registration(item: &Value) -> Check<TypeRegistration> {
    let fields = Fields::of(item, "TypeIn")?;
    let id = fields.type_id("id")?;
    let kind = fields.literal(
        "kind",
        fields.required("kind")?,
        &["quantity", "category", "workout", "correlation"],
    )?;
    let title = fields.required_clipped("title", 100)?;
    let group = fields.required_clipped("group", 40)?;
    let unit = match fields.present("unit") {
        None => None,
        Some(value) => {
            let text = fields.string("unit", value)?;
            if char_len(text) > 32 {
                return fail("unit", "String should have at most 32 characters");
            }
            Some(text.to_string())
        }
    };
    let aggregation = fields
        .present("aggregation")
        .map(|value| fields.literal("aggregation", value, &["cumulative", "discrete"]))
        .transpose()?;
    Ok(TypeRegistration {
        id,
        kind,
        title,
        group,
        unit,
        aggregation,
    })
}

/// Parse `POST /v1/types`: the types to register and the entries that were rejected.
pub fn parse_types(body: &Value) -> Result<(Vec<TypeRegistration>, Vec<Rejection>), InvalidBatch> {
    let entries = match body.get("types") {
        Some(Value::Array(entries)) if entries.len() <= 500 => entries,
        _ => return Err(InvalidBatch("types must be an array of at most 500 entries".into())),
    };
    let mut types = Vec::new();
    let mut rejected = Vec::new();
    for (index, item) in entries.iter().enumerate() {
        match type_registration(item) {
            Ok(entry) => types.push(entry),
            Err(reason) => rejected.push(Rejection {
                collection: "types".into(),
                index,
                reason,
            }),
        }
    }
    Ok((types, rejected))
}

/// Python's `str(UUID(str(item)))`: braces, `urn:uuid:` and dashes anywhere are accepted.
fn lenient_uuid(item: &Value) -> Option<String> {
    let text = item.as_str()?;
    let cleaned: String = text
        .replace("urn:", "")
        .replace("uuid:", "")
        .trim_matches(['{', '}'])
        .replace('-', "");
    if cleaned.len() != 32 || !cleaned.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    uuid::Uuid::parse_str(&cleaned)
        .ok()
        .map(|id| id.hyphenated().to_string())
}

/// Parse `POST /v1/health`.
pub fn parse_batch(body: &Value, fallback: &TimeZone, registry: &Registry) -> Result<Batch, InvalidBatch> {
    let Value::Object(object) = body else {
        return Err(InvalidBatch("Expected a JSON object".into()));
    };
    let batch_id = match object.get("batch_id") {
        Some(Value::String(id)) if (1..=64).contains(&char_len(id)) => id.clone(),
        _ => {
            return Err(InvalidBatch(
                "batch_id must be a string of at most 64 characters".into(),
            ));
        }
    };
    let empty = Vec::new();
    let mut collections: IndexMap<&str, &Vec<Value>> = IndexMap::new();
    for (key, limit) in COLLECTIONS {
        let values = match object.get(key) {
            None => &empty,
            Some(Value::Array(values)) => values,
            Some(_) => return Err(InvalidBatch(format!("{key} must be an array"))),
        };
        if values.len() > limit {
            return Err(InvalidBatch(format!("At most {limit} {key} per batch")));
        }
        collections.insert(key, values);
    }
    let mut batch = Batch {
        batch_id,
        complete: object.get("complete") == Some(&Value::Bool(true)),
        ..Batch::default()
    };
    let items = |key: &str| collections.get(key).map(|values| values.as_slice()).unwrap_or_default();
    let reject = |batch: &mut Batch, collection: &str, index: usize, reason: String| {
        batch.rejected.push(Rejection {
            collection: collection.into(),
            index,
            reason,
        });
    };
    for (index, item) in items("quantities").iter().enumerate() {
        match quantity(item, fallback, registry) {
            Ok(row) => batch.records.quantities.push(row),
            Err(reason) => reject(&mut batch, "quantities", index, reason),
        }
    }
    for (index, item) in items("categories").iter().enumerate() {
        match category(item, fallback, registry) {
            Ok(row) => batch.records.categories.push(row),
            Err(reason) => reject(&mut batch, "categories", index, reason),
        }
    }
    for (index, item) in items("workouts").iter().enumerate() {
        match workout(item, fallback) {
            Ok(row) => batch.records.workouts.push(row),
            Err(reason) => reject(&mut batch, "workouts", index, reason),
        }
    }
    for (index, item) in items("meals").iter().enumerate() {
        match meal(item, fallback) {
            Ok(row) => batch.records.meals.push(row),
            Err(reason) => reject(&mut batch, "meals", index, reason),
        }
    }
    for (index, item) in items("deleted").iter().enumerate() {
        match lenient_uuid(item) {
            Some(id) => batch.deleted.push(id),
            None => reject(&mut batch, "deleted", index, "not a UUID".into()),
        }
    }
    for (index, item) in items("daily").iter().enumerate() {
        match daily(item, registry) {
            Ok(row) => batch.daily.push(row),
            Err(reason) => reject(&mut batch, "daily", index, reason),
        }
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lax_numbers_follow_pydantic() {
        assert_eq!(lax_float(&json!("610")), Ok(610.0));
        assert_eq!(lax_float(&json!(true)), Ok(1.0));
        assert!(lax_float(&json!("lots")).is_err());
        assert!(lax_float(&json!(null)).is_err());
        assert!(lax_float(&json!("nan")).is_ok_and(f64::is_nan));
        assert_eq!(lax_int(&json!(5.0)), Ok(5));
        assert_eq!(lax_int(&json!("5")), Ok(5));
        assert_eq!(lax_int(&json!("10.0")), Ok(10));
        assert_eq!(lax_int(&json!("10.00")), Ok(10));
        assert!(lax_int(&json!("10.5")).is_err());
        assert!(lax_int(&json!(5.5)).is_err());
        assert_eq!(quote_choices(&["a", "b", "c"]), "'a', 'b' or 'c'");
    }

    #[test]
    fn deleted_ids_accept_python_uuid_forms() {
        let id = "00000000-0000-4000-8000-000000000001";
        assert_eq!(lenient_uuid(&json!(id)).as_deref(), Some(id));
        assert_eq!(
            lenient_uuid(&json!("{00000000000040008000000000000001}")).as_deref(),
            Some(id)
        );
        assert_eq!(lenient_uuid(&json!(id.to_uppercase())).as_deref(), Some(id));
        assert!(lenient_uuid(&json!("nope")).is_none());
        assert!(lenient_uuid(&json!(5)).is_none());
    }
}
