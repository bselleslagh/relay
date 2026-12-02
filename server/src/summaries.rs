//! Read models for MCP tools: available data types, HealthKit daily statistics, raw samples, sleep and workouts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use indexmap::IndexMap;
use jiff::civil::Date;
use regex_lite::Regex;
use rusqlite::{params, params_from_iter};
use serde_json::{Map, Value, json};

use crate::pyjson::{round_int, round_to};
use crate::store::{Result, Store, TypeEntry};
use crate::time::{HOUR, Moment, add_days, days, format_date, local};

pub const SLEEP: &str = "HKCategoryTypeIdentifierSleepAnalysis";
const ASLEEP: [&str; 4] = ["asleep", "core", "deep", "rem"];
const SESSION_GAP_SECONDS: i64 = HOUR;

static PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^HK(Quantity|Category|Correlation|Workout)TypeIdentifier").ok());
static ACRONYM: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"([A-Z]+)([A-Z][a-z])").ok());
static CAMEL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"([a-z0-9])([A-Z])").ok());

fn substitute(pattern: &LazyLock<Option<Regex>>, text: &str, replacement: &str) -> String {
    match pattern.as_ref() {
        Some(regex) => regex.replace_all(text, replacement).into_owned(),
        None => text.to_string(),
    }
}

/// `HKQuantityTypeIdentifierHeartRateVariabilitySDNN` -> `heart_rate_variability_sdnn`.
pub fn key(type_id: &str) -> String {
    let name = substitute(&PREFIX, type_id, "");
    let name = if name.is_empty() { "workouts".to_string() } else { name };
    let name = substitute(&ACRONYM, &name, "${1}_${2}");
    substitute(&CAMEL, &name, "${1}_${2}").to_lowercase()
}

/// Accept a HealthKit identifier, a snake_case key or a title.
pub fn resolve(store: &Store, name: &str) -> Result<Option<TypeEntry>> {
    let wanted = name.trim().to_lowercase();
    Ok(store.types()?.into_values().find(|entry| {
        wanted == entry.id.to_lowercase() || wanted == key(&entry.id) || wanted == entry.title.to_lowercase()
    }))
}

fn minutes(moment: &Moment) -> String {
    moment.iso_minutes()
}

fn round2(value: Option<f64>) -> Value {
    value.map_or(Value::Null, |number| json!(round_to(number, 2)))
}

fn stored_local(start: &str, offset: &str) -> Option<Moment> {
    local(start, offset)
}

struct Stats {
    records: i64,
    first_at: Option<String>,
    last_at: Option<String>,
}

pub fn data_types(store: &Store) -> Result<Vec<Value>> {
    let (stats, latest) = store.read(|connection| {
        let mut stats: IndexMap<String, Stats> = IndexMap::new();
        for table in ["samples", "categories"] {
            let mut statement = connection.prepare(&format!(
                "SELECT type, COUNT(*), MIN(start_at), MAX(end_at) FROM {table} WHERE deleted_at IS NULL GROUP BY type"
            ))?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    Stats {
                        records: row.get(1)?,
                        first_at: row.get(2)?,
                        last_at: row.get(3)?,
                    },
                ))
            })?;
            for row in rows {
                let (type_id, row_stats) = row?;
                stats.insert(type_id, row_stats);
            }
        }
        for (type_id, table) in [
            ("HKWorkoutTypeIdentifier", "workouts"),
            ("HKCorrelationTypeIdentifierFood", "food_entries"),
        ] {
            let row = connection.query_row(
                &format!("SELECT COUNT(*), MIN(start_at), MAX(end_at) FROM {table} WHERE deleted_at IS NULL"),
                [],
                |row| {
                    Ok(Stats {
                        records: row.get(0)?,
                        first_at: row.get(1)?,
                        last_at: row.get(2)?,
                    })
                },
            )?;
            if row.records != 0 {
                stats.insert(type_id.to_string(), row);
            }
        }
        let mut statement = connection.prepare("SELECT type, MAX(date) FROM daily_stats GROUP BY type")?;
        let latest: rusqlite::Result<BTreeMap<String, Option<String>>> = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect();
        Ok((stats, latest?))
    })?;
    let mut listed: Vec<(String, String, Value)> = Vec::new();
    for entry in store.types()?.into_values() {
        let Some(found) = stats.get(&entry.id) else { continue };
        let item = json!({
            "id": entry.id,
            "key": key(&entry.id),
            "title": entry.title,
            "group": entry.group_name,
            "unit": entry.unit,
            "aggregation": entry.aggregation,
            "records": found.records,
            "first_at": found.first_at,
            "last_at": found.last_at,
            "daily_stats_through": latest.get(&entry.id).cloned().flatten(),
        });
        listed.push((entry.group_name.clone(), entry.title.clone(), item));
    }
    listed.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
    Ok(listed.into_iter().map(|(_, _, item)| item).collect())
}

/// HealthKit's own daily statistics: sums for cumulative types, average/min/max for the rest.
pub fn daily_summary(store: &Store, start: Date, end: Date, type_ids: Option<&[String]>) -> Result<Vec<Value>> {
    let rows = store.read(|connection| {
        let mut query = String::from(
            "SELECT type, date, sum, average, minimum, maximum FROM daily_stats WHERE date BETWEEN ? AND ?",
        );
        let mut parameters = vec![format_date(start), format_date(end)];
        if let Some(type_ids) = type_ids {
            query.push_str(&format!(" AND type IN ({})", vec!["?"; type_ids.len()].join(",")));
            parameters.extend(type_ids.iter().cloned());
        }
        let mut statement = connection.prepare(&query)?;
        let rows = statement.query_map(params_from_iter(parameters), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, Option<f64>>(3)?,
                row.get::<_, Option<f64>>(4)?,
                row.get::<_, Option<f64>>(5)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    let mut by_day: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for (type_id, date, sum, average, minimum, maximum) in rows {
        let value = match sum {
            Some(sum) => json!({"sum": round_to(sum, 2)}),
            None => json!({"average": round2(average), "min": round2(minimum), "max": round2(maximum)}),
        };
        by_day.entry(date).or_default().insert(key(&type_id), value);
    }
    Ok(days(start, end)
        .into_iter()
        .map(|day| {
            let date = format_date(day);
            let values: Map<String, Value> = by_day.remove(&date).unwrap_or_default().into_iter().collect();
            json!({"date": date, "values": values})
        })
        .collect())
}

pub fn raw_samples(store: &Store, entry: &TypeEntry, start: Date, end: Date, limit: i64) -> Result<(Vec<Value>, bool)> {
    let categories = entry.kind == "category";
    let table = if categories { "categories" } else { "samples" };
    let label_column = if categories { "label" } else { "NULL" };
    let rows = store.read(|connection| {
        let mut statement = connection.prepare(&format!(
            "SELECT start_at, end_at, utc_offset, value, {label_column}, source_name, source_bundle_id FROM {table} \
             WHERE deleted_at IS NULL AND type = ? AND local_date BETWEEN ? AND ? ORDER BY start_at DESC LIMIT ?"
        ))?;
        let rows = statement.query_map(
            params![entry.id, format_date(start), format_date(end), limit.saturating_add(1)],
            |row| {
                let value = if categories {
                    json!(row.get::<_, i64>(3)?)
                } else {
                    json!(row.get::<_, f64>(3)?)
                };
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    value,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    let truncated = rows.len() as i64 > limit;
    let samples = rows
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|(start_at, end_at, offset, value, label, source_name, bundle)| {
            let mut item = Map::new();
            item.insert(
                "start".into(),
                json!(stored_local(&start_at, &offset).map(|m| minutes(&m))),
            );
            if end_at != start_at {
                item.insert("end".into(), json!(stored_local(&end_at, &offset).map(|m| minutes(&m))));
            }
            item.insert("value".into(), value);
            if let Some(label) = label.filter(|label| !label.is_empty()) {
                item.insert("label".into(), json!(label));
            }
            item.insert(
                "source".into(),
                json!(source_name.filter(|name| !name.is_empty()).or(bundle)),
            );
            Value::Object(item)
        })
        .collect();
    Ok((samples, truncated))
}

/// One recorded interval of a sleep session, with its stage label.
struct Interval {
    began: Moment,
    ended: Moment,
    label: String,
}

struct Session {
    start: Moment,
    end: Moment,
    samples: Vec<Interval>,
}

/// Length of the union of intervals in minutes, so overlapping samples are never counted twice.
fn union_minutes(mut intervals: Vec<(Moment, Moment)>) -> f64 {
    intervals.sort();
    let mut total = 0.0;
    let mut current: Option<(Moment, Moment)> = None;
    for (began, ended) in intervals {
        current = match current {
            Some((start, end)) if began <= end => Some((start, end.max(ended))),
            Some((start, end)) => {
                total += seconds_between(start, end);
                Some((began, ended))
            }
            None => Some((began, ended)),
        };
    }
    if let Some((start, end)) = current {
        total += seconds_between(start, end);
    }
    total / 60.0
}

fn seconds_between(start: Moment, end: Moment) -> f64 {
    let duration = end.instant.duration_since(start.instant);
    duration.as_secs_f64()
}

fn minutes_for(session: &Session, labels: &[&str]) -> f64 {
    union_minutes(
        session
            .samples
            .iter()
            .filter(|interval| labels.contains(&interval.label.as_str()))
            .map(|interval| (interval.began, interval.ended))
            .collect(),
    )
}

fn sleep_rank(session: &Session) -> (f64, f64) {
    (minutes_for(session, &ASLEEP), minutes_for(session, &["in_bed"]))
}

/// One summary per night, dated by wake-up day.
///
/// Each source's samples form sessions separated by gaps of more than an hour. The longest session on a day is the
/// night; that source's other sessions are naps. Overlapping sources (an iPhone next to an Apple Watch) are never
/// added together: the source with the most recorded sleep is reported and the others are named. Time in bed comes
/// from an overlapping source when the reported one has none, as with Apple Watch stages and an iPhone bedtime
/// schedule.
pub fn sleep_nights(store: &Store, start: Date, end: Date) -> Result<Vec<Value>> {
    // Naive local midnights, compared as text with stored UTC instants, exactly as the Python hub does.
    let window = |day: Option<Date>| {
        day.map(|day| format!("{}T00:00:00", format_date(day)))
            .unwrap_or_default()
    };
    let window_start = window(add_days(start, -2));
    let window_end = window(add_days(end, 2));
    let rows = store.read(|connection| {
        let mut statement = connection.prepare(
            "SELECT start_at, end_at, utc_offset, label, source_name, source_bundle_id FROM categories \
             WHERE deleted_at IS NULL AND type = ? AND end_at BETWEEN ? AND ? ORDER BY start_at",
        )?;
        let rows = statement.query_map(params![SLEEP, window_start, window_end], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    let mut sessions: IndexMap<String, Vec<Session>> = IndexMap::new();
    for (start_at, end_at, offset, label, source_name, bundle) in rows {
        let (Some(began), Some(ended)) = (stored_local(&start_at, &offset), stored_local(&end_at, &offset)) else {
            continue;
        };
        let source = source_name
            .filter(|name| !name.is_empty())
            .or(bundle.filter(|bundle| !bundle.is_empty()))
            .unwrap_or_else(|| "unknown".to_string());
        let list = sessions.entry(source).or_default();
        let starts_new = list
            .last()
            .is_none_or(|current| began > current.end.plus_seconds(SESSION_GAP_SECONDS));
        if starts_new {
            list.push(Session {
                start: began,
                end: ended,
                samples: Vec::new(),
            });
        }
        if let Some(current) = list.last_mut() {
            if ended > current.end {
                current.end = ended;
            }
            let label = label
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "unknown".into());
            current.samples.push(Interval { began, ended, label });
        }
    }
    let mut by_day: BTreeMap<Date, Vec<(&str, &Session)>> = BTreeMap::new();
    for (source, items) in &sessions {
        for session in items {
            let day = session.end.date();
            if start <= day && day <= end {
                by_day.entry(day).or_default().push((source.as_str(), session));
            }
        }
    }
    let mut nights = Vec::new();
    for (day, candidates) in by_day {
        // The first candidate with the most sleep, then the most time in bed.
        let Some(&(source, main)) =
            candidates
                .iter()
                .fold(None, |best: Option<&(&str, &Session)>, candidate| match best {
                    Some(current) if sleep_rank(candidate.1) <= sleep_rank(current.1) => Some(current),
                    _ => Some(candidate),
                })
        else {
            continue;
        };
        let own_in_bed = minutes_for(main, &["in_bed"]);
        let in_bed = if own_in_bed != 0.0 {
            own_in_bed
        } else {
            candidates
                .iter()
                .filter(|(name, session)| *name != source && session.start < main.end && session.end > main.start)
                .map(|(_, session)| minutes_for(session, &["in_bed"]))
                .fold(0.0, f64::max)
        };
        let naps: Vec<Value> = candidates
            .iter()
            .filter(|(name, session)| *name == source && !std::ptr::eq(*session, main))
            .filter_map(|(_, session)| {
                let asleep = minutes_for(session, &ASLEEP);
                (asleep > 0.0).then(|| {
                    json!({"start": minutes(&session.start), "end": minutes(&session.end), "asleep_min": round_int(asleep)})
                })
            })
            .collect();
        let mut stages = Map::new();
        for label in ["core", "deep", "rem", "asleep"] {
            let minutes = round_int(minutes_for(main, &[label]));
            if minutes != 0 {
                stages.insert(label.into(), json!(minutes));
            }
        }
        let other_sources: BTreeSet<&str> = candidates
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| *name != source)
            .collect();
        nights.push(json!({
            "date": format_date(day),
            "source": source,
            "bedtime": minutes(&main.start),
            "wake_time": minutes(&main.end),
            "asleep_min": round_int(minutes_for(main, &ASLEEP)),
            "in_bed_min": round_int(in_bed),
            "awake_min": round_int(minutes_for(main, &["awake"])),
            "stages_min": stages,
            "naps": naps,
            "other_sources": other_sources.into_iter().collect::<Vec<_>>(),
        }));
    }
    Ok(nights)
}

pub fn workouts(store: &Store, start: Date, end: Date, activity: Option<&str>, limit: i64) -> Result<Vec<Value>> {
    let rows = store.read(|connection| {
        let mut query = String::from(
            "SELECT start_at, end_at, utc_offset, activity, duration_s, energy_kcal, distance_m, avg_heart_rate, \
             max_heart_rate, source_name, source_bundle_id FROM workouts \
             WHERE deleted_at IS NULL AND local_date BETWEEN ? AND ?",
        );
        let mut parameters: Vec<rusqlite::types::Value> = vec![format_date(start).into(), format_date(end).into()];
        if let Some(activity) = activity.filter(|activity| !activity.is_empty()) {
            query.push_str(" AND activity = ?");
            parameters.push(activity.trim().to_lowercase().into());
        }
        query.push_str(" ORDER BY start_at DESC LIMIT ?");
        parameters.push(limit.into());
        let mut statement = connection.prepare(&query)?;
        let rows = statement.query_map(params_from_iter(parameters), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, Option<f64>>(5)?,
                row.get::<_, Option<f64>>(6)?,
                row.get::<_, Option<f64>>(7)?,
                row.get::<_, Option<f64>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    let round0 = |value: Option<f64>| value.map_or(Value::Null, |number| json!(round_to(number, 0)));
    Ok(rows
        .into_iter()
        .map(
            |(start_at, end_at, offset, activity, duration, energy, distance, avg_hr, max_hr, name, bundle)| {
                json!({
                    "start": stored_local(&start_at, &offset).map(|m| minutes(&m)),
                    "end": stored_local(&end_at, &offset).map(|m| minutes(&m)),
                    "activity": activity,
                    "duration_min": round_to(duration / 60.0, 1),
                    "energy_kcal": round0(energy),
                    "distance_km": round2(distance.map(|metres| metres / 1000.0)),
                    "avg_heart_rate": round0(avg_hr),
                    "max_heart_rate": round0(max_hr),
                    "source": name.filter(|name| !name.is_empty()).or(bundle),
                })
            },
        )
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_keys() {
        assert_eq!(
            key("HKQuantityTypeIdentifierHeartRateVariabilitySDNN"),
            "heart_rate_variability_sdnn"
        );
        assert_eq!(key("HKQuantityTypeIdentifierVO2Max"), "vo2_max");
        assert_eq!(key("HKCategoryTypeIdentifierSleepAnalysis"), "sleep_analysis");
        assert_eq!(key("HKWorkoutTypeIdentifier"), "workouts");
        assert_eq!(key("HKCorrelationTypeIdentifierFood"), "food");
        assert_eq!(key("HKQuantityTypeIdentifierStepCount"), "step_count");
        assert_eq!(key("HKQuantityTypeIdentifierAppleExerciseTime"), "apple_exercise_time");
    }
}
