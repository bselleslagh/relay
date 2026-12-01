//! Nutrition views over uploaded Apple Health data: daily intake totals and a food log.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use jiff::civil::Date;
use rusqlite::params_from_iter;
use serde_json::{Map, Value, json};

use crate::nutrients::{NUTRIENTS, by_identifier};
use crate::pyjson::round_to;
use crate::store::{Result, Store};
use crate::time::{days, format_date, local};

/// Every nutrient key with its unit, in catalog order.
pub fn units() -> Value {
    Value::Object(NUTRIENTS.iter().map(|n| (n.key.to_string(), json!(n.unit))).collect())
}

/// A live dietary sample on one of the requested local days.
#[derive(Clone, Debug)]
pub struct Sample {
    pub uuid: String,
    pub type_id: String,
    pub value: f64,
    pub start_at: String,
    pub utc_offset: String,
    pub local_date: String,
    pub source_name: Option<String>,
    pub source_bundle_id: Option<String>,
    pub food_name: Option<String>,
    pub meal_type: Option<String>,
    pub write_id: Option<String>,
}

/// A HealthKit food entry (correlation) and the samples it groups.
#[derive(Clone, Debug)]
pub struct FoodEntry {
    pub start_at: String,
    pub utc_offset: String,
    pub food_name: Option<String>,
    pub meal_type: Option<String>,
    pub write_id: Option<String>,
    pub source_name: Option<String>,
    pub source_bundle_id: Option<String>,
    pub sample_uuids: Vec<String>,
}

pub fn samples(store: &Store, start: Date, end: Date) -> Result<Vec<Sample>> {
    store.read(|connection| samples_on(connection, start, end))
}

pub fn samples_on(connection: &rusqlite::Connection, start: Date, end: Date) -> rusqlite::Result<Vec<Sample>> {
    let identifiers: Vec<String> = NUTRIENTS.iter().map(|n| n.identifier.to_string()).collect();
    let mut statement = connection.prepare(&format!(
        "SELECT uuid, type, value, start_at, utc_offset, local_date, source_name, source_bundle_id, food_name, \
         meal_type, write_id FROM samples WHERE deleted_at IS NULL AND local_date BETWEEN ? AND ? \
         AND type IN ({}) ORDER BY start_at",
        vec!["?"; identifiers.len()].join(",")
    ))?;
    let mut parameters = vec![format_date(start), format_date(end)];
    parameters.extend(identifiers);
    let rows = statement.query_map(params_from_iter(parameters), |row| {
        Ok(Sample {
            uuid: row.get(0)?,
            type_id: row.get(1)?,
            value: row.get(2)?,
            start_at: row.get(3)?,
            utc_offset: row.get(4)?,
            local_date: row.get(5)?,
            source_name: row.get(6)?,
            source_bundle_id: row.get(7)?,
            food_name: row.get(8)?,
            meal_type: row.get(9)?,
            write_id: row.get(10)?,
        })
    })?;
    rows.collect()
}

pub fn food_entries(store: &Store, start: Date, end: Date) -> Result<Vec<FoodEntry>> {
    store.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT start_at, utc_offset, food_name, meal_type, write_id, source_name, source_bundle_id, sample_uuids \
             FROM food_entries WHERE deleted_at IS NULL AND local_date BETWEEN ? AND ? ORDER BY start_at",
        )?;
        let rows = statement.query_map(params_from_iter([format_date(start), format_date(end)]), |row| {
            let uuids: String = row.get(7)?;
            Ok(FoodEntry {
                start_at: row.get(0)?,
                utc_offset: row.get(1)?,
                food_name: row.get(2)?,
                meal_type: row.get(3)?,
                write_id: row.get(4)?,
                source_name: row.get(5)?,
                source_bundle_id: row.get(6)?,
                sample_uuids: serde_json::from_str(&uuids).unwrap_or_default(),
            })
        })?;
        rows.collect()
    })
}

/// Totals rounded to 0.1, in catalog order so responses read the same every time.
fn rounded(values: &HashMap<&'static str, f64>) -> Value {
    let mut out = Map::new();
    for nutrient in NUTRIENTS {
        if let Some(value) = values.get(nutrient.key) {
            out.insert(nutrient.key.into(), json!(round_to(*value, 1)));
        }
    }
    Value::Object(out)
}

fn nutrient_key(type_id: &str) -> Option<&'static str> {
    by_identifier(type_id).map(|nutrient| nutrient.key)
}

/// Sum every live sample per local day. Days without samples are listed as empty, not zero.
pub fn daily_totals(rows: &[Sample], start: Date, end: Date) -> Vec<Value> {
    let mut sums: HashMap<&str, HashMap<&'static str, f64>> = HashMap::new();
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for sample in rows {
        let Some(key) = nutrient_key(&sample.type_id) else {
            continue;
        };
        *sums.entry(&sample.local_date).or_default().entry(key).or_default() += sample.value;
        *counts.entry(&sample.local_date).or_default() += 1;
    }
    let empty = HashMap::new();
    days(start, end)
        .into_iter()
        .map(|day| {
            let date = format_date(day);
            json!({
                "date": date,
                "samples": counts.get(date.as_str()).copied().unwrap_or(0),
                "nutrients": rounded(sums.get(date.as_str()).unwrap_or(&empty)),
            })
        })
        .collect()
}

pub fn local_time(start_at: &str, utc_offset: &str) -> Option<String> {
    local(start_at, utc_offset).map(|moment| moment.iso_minutes())
}

fn source(name: &Option<String>, bundle: &Option<String>) -> Option<String> {
    name.clone().filter(|name| !name.is_empty()).or_else(|| bundle.clone())
}

/// Group samples into what was eaten: HealthKit food entries first, then loose samples.
pub fn food_log(rows: &[Sample], entries: &[FoodEntry], limit: usize) -> Vec<Value> {
    let by_uuid: HashMap<&str, &Sample> = rows.iter().map(|sample| (sample.uuid.as_str(), sample)).collect();
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut log: Vec<(String, Value)> = Vec::new();
    let totals = |members: &[&Sample]| {
        let mut sums: HashMap<&'static str, f64> = HashMap::new();
        for member in members {
            if let Some(key) = nutrient_key(&member.type_id) {
                *sums.entry(key).or_default() += member.value;
            }
        }
        rounded(&sums)
    };
    for food in entries {
        let members: Vec<&Sample> = food
            .sample_uuids
            .iter()
            .filter_map(|uuid| by_uuid.get(uuid.as_str()).copied())
            .collect();
        claimed.extend(members.iter().map(|member| member.uuid.as_str()));
        log.push((
            food.start_at.clone(),
            json!({
                "time": local_time(&food.start_at, &food.utc_offset),
                "name": food.food_name,
                "meal_type": food.meal_type,
                "source": source(&food.source_name, &food.source_bundle_id),
                "relay_entry_id": food.write_id,
                "nutrients": totals(&members),
            }),
        ));
    }
    type GroupKey<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let mut groups: IndexMap<GroupKey<'_>, Vec<&Sample>> = IndexMap::new();
    for sample in rows {
        if !claimed.contains(sample.uuid.as_str()) {
            let key = (
                sample.start_at.as_str(),
                sample.source_bundle_id.as_deref(),
                sample.food_name.as_deref(),
                sample.write_id.as_deref(),
            );
            groups.entry(key).or_default().push(sample);
        }
    }
    for members in groups.values() {
        let Some(first) = members.first() else { continue };
        log.push((
            first.start_at.clone(),
            json!({
                "time": local_time(&first.start_at, &first.utc_offset),
                "name": first.food_name,
                "meal_type": first.meal_type,
                "source": source(&first.source_name, &first.source_bundle_id),
                "relay_entry_id": first.write_id,
                "nutrients": totals(members),
            }),
        ));
    }
    // Newest first; entries at the same time keep their order, as Python's stable reverse sort does.
    log.sort_by(|left, right| right.0.cmp(&left.0));
    log.into_iter().take(limit).map(|(_, item)| item).collect()
}
