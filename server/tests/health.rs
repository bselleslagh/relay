//! Uploaded health data: the type registry, deletions, daily statistics, raw samples, sleep and workouts.

mod common;

use common::{Env, TestResult, as_f64, uid, upload};
use relay_hub::summaries::{daily_summary, data_types, key, raw_samples, resolve, sleep_nights, workouts};
use relay_hub::time::parse_date;
use relay_hub::tools::ToolError;
use serde_json::{Value, json};

const STEPS: &str = "HKQuantityTypeIdentifierStepCount";
const HEART: &str = "HKQuantityTypeIdentifierHeartRate";
const SLEEP: &str = "HKCategoryTypeIdentifierSleepAnalysis";

fn date(text: &str) -> jiff::civil::Date {
    parse_date(text).unwrap_or_else(|| panic!("date {text}"))
}

fn quantity(number: u64, type_id: &str, value: f64, unit: &str, start: &str, end: Option<&str>, extra: Value) -> Value {
    common::merged(
        json!({
            "uuid": uid(number),
            "type": type_id,
            "value": value,
            "unit": unit,
            "start": start,
            "end": end.unwrap_or(start),
            "time_zone": "Europe/Brussels",
            "source": {"name": "Apple Watch", "bundle_id": "com.apple.health", "device": "Watch"},
        }),
        extra,
    )
}

fn stage(number: u64, label: &str, start: &str, end: &str, source: &str) -> Value {
    let value = match label {
        "in_bed" => 0,
        "asleep" => 1,
        "awake" => 2,
        "core" => 3,
        "deep" => 4,
        _ => 5,
    };
    json!({
        "uuid": uid(number),
        "type": SLEEP,
        "value": value,
        "label": label,
        "start": start,
        "end": end,
        "time_zone": "Europe/Brussels",
        "source": {"name": source},
    })
}

#[test]
fn type_keys_and_lookup() -> TestResult {
    let env = Env::new();
    assert_eq!(
        key("HKQuantityTypeIdentifierHeartRateVariabilitySDNN"),
        "heart_rate_variability_sdnn"
    );
    assert_eq!(key("HKQuantityTypeIdentifierVO2Max"), "vo2_max");
    assert_eq!(key("HKCategoryTypeIdentifierSleepAnalysis"), "sleep_analysis");
    assert_eq!(key("HKWorkoutTypeIdentifier"), "workouts");
    assert_eq!(key("HKCorrelationTypeIdentifierFood"), "food");
    for name in ["step_count", STEPS, "Step Count", " STEP_COUNT "] {
        assert_eq!(
            resolve(&env.store, name)?.map(|entry| entry.id).as_deref(),
            Some(STEPS),
            "{name}"
        );
    }
    assert_eq!(resolve(&env.store, "nope")?, None);
    Ok(())
}

#[test]
fn registry_validates_types_units_and_kinds() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let (counts, batch) = upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "quantities": [
                quantity(1, STEPS, 1200.0, "count", "2026-10-21T08:00:00Z", Some("2026-10-21T08:30:00Z"), json!({})),
                quantity(2, STEPS, 1200.0, "steps", "2026-10-21T08:00:00Z", None, json!({})),
                quantity(3, SLEEP, 1.0, "count", "2026-10-21T08:00:00Z", None, json!({})),
                quantity(4, "HKQuantityTypeIdentifierUnknown", 1.0, "count", "2026-10-21T08:00:00Z", None, json!({})),
                quantity(5, "HKQuantityTypeIdentifierBodyMass", 82.4, "kg", "2026-10-21T06:00:00Z", None, json!({"metadata": {"k": "v"}})),
            ],
            "daily": [{"type": SLEEP, "date": "2026-10-21", "sum": 1}],
        }),
    );
    assert_eq!(counts.counts["quantities"], 2);
    assert_eq!(counts.counts["rejected"], 4);
    let reasons: Vec<&str> = batch.rejected.iter().map(|item| item.reason.as_str()).collect();
    assert!(reasons[0].contains("count"));
    assert!(reasons[1].contains("not a registered quantity type"));
    assert!(reasons[2].contains("not a registered"));
    let collections: Vec<&str> = batch.rejected.iter().map(|item| item.collection.as_str()).collect();
    assert_eq!(collections, ["quantities", "quantities", "quantities", "daily"]);
    let metadata: Option<String> = env
        .store
        .read(|c| c.query_row("SELECT metadata FROM samples WHERE uuid = ?", [uid(5)], |r| r.get(0)))?;
    assert_eq!(metadata.as_deref(), Some("{\"k\": \"v\"}"));
    Ok(())
}

#[test]
fn deletions_reach_every_record_kind() -> TestResult {
    let env = Env::new();
    let device = env.device();
    upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "quantities": [quantity(1, HEART, 61.0, "count/min", "2026-10-21T06:00:00Z", None, json!({}))],
            "categories": [stage(2, "core", "2026-10-20T22:00:00Z", "2026-10-21T05:00:00Z", "Apple Watch")],
            "workouts": [{
                "uuid": uid(3),
                "activity": "running",
                "start": "2026-10-21T17:00:00Z",
                "end": "2026-10-21T17:30:00Z",
                "duration_s": 1800,
            }],
        }),
    );
    let keys: std::collections::BTreeSet<String> = data_types(&env.store)?
        .iter()
        .filter_map(|item| item["key"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        keys,
        ["heart_rate", "sleep_analysis", "workouts"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    let (counts, _) = upload(
        &env.store,
        &device,
        json!({"batch_id": "d", "deleted": [uid(1), uid(2), uid(3), uid(99)]}),
    );
    assert_eq!(counts.counts["deleted"], 3);
    // The app recomputes statistics for these days.
    assert_eq!(
        serde_json::to_value(&counts.deleted_days)?,
        json!({HEART: ["2026-10-21"]})
    );
    assert!(data_types(&env.store)?.is_empty());
    Ok(())
}

#[test]
fn resent_records_are_upserted_and_undeleted() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let body = json!({"batch_id": "b", "quantities": [quantity(1, HEART, 61.0, "count/min", "2026-10-21T06:00:00Z", None, json!({}))]});
    upload(&env.store, &device, body.clone());
    upload(&env.store, &device, json!({"batch_id": "d", "deleted": [uid(1)]}));
    assert!(data_types(&env.store)?.is_empty());
    upload(&env.store, &device, body);
    assert_eq!(data_types(&env.store)?[0]["records"], 1);
    let uploads: i64 = env
        .store
        .read(|c| c.query_row("SELECT COUNT(*) FROM uploads", [], |r| r.get(0)))?;
    assert_eq!(uploads, 2, "the resent batch replaces its upload record");
    Ok(())
}

#[test]
fn daily_statistics_are_upserted_and_summarised() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let daily = json!([
        {"type": STEPS, "date": "2026-10-20", "sum": 8000, "time_zone": "Europe/Brussels"},
        {"type": STEPS, "date": "2026-10-21", "sum": 4000},
        {"type": HEART, "date": "2026-10-21", "average": 64.123, "minimum": 48, "maximum": 151},
    ]);
    upload(&env.store, &device, json!({"batch_id": "b", "daily": daily}));
    upload(
        &env.store,
        &device,
        json!({"batch_id": "c", "daily": [{"type": STEPS, "date": "2026-10-21", "sum": 9500}]}),
    );
    let days = daily_summary(&env.store, date("2026-10-20"), date("2026-10-22"), None)?;
    assert_eq!(
        Value::Array(days),
        json!([
            {"date": "2026-10-20", "values": {"step_count": {"sum": 8000.0}}},
            {"date": "2026-10-21", "values": {"heart_rate": {"average": 64.12, "min": 48.0, "max": 151.0}, "step_count": {"sum": 9500.0}}},
            {"date": "2026-10-22", "values": {}},
        ])
    );
    let only = daily_summary(
        &env.store,
        date("2026-10-21"),
        date("2026-10-21"),
        Some(&[HEART.to_string()]),
    )?;
    assert_eq!(
        only[0]["values"]
            .as_object()
            .map(|values| values.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["heart_rate".into()])
    );
    // A day whose samples were all deleted comes back empty.
    upload(
        &env.store,
        &device,
        json!({"batch_id": "e", "daily": [{"type": STEPS, "date": "2026-10-20"}]}),
    );
    assert_eq!(
        daily_summary(&env.store, date("2026-10-20"), date("2026-10-20"), None)?[0]["values"],
        json!({})
    );
    Ok(())
}

#[test]
fn data_types_and_raw_samples() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let readings: Vec<Value> = (1..=5)
        .map(|index| {
            quantity(
                index,
                HEART,
                60.0 + index as f64,
                "count/min",
                &format!("2026-10-21T0{index}:00:00Z"),
                None,
                json!({}),
            )
        })
        .collect();
    upload(
        &env.store,
        &device,
        json!({"batch_id": "b", "quantities": readings, "daily": [{"type": HEART, "date": "2026-10-21", "average": 62}]}),
    );
    let listed = data_types(&env.store)?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["key"], "heart_rate");
    assert_eq!(listed[0]["records"], 5);
    assert_eq!(listed[0]["unit"], "count/min");
    assert_eq!(listed[0]["daily_stats_through"], "2026-10-21");
    assert_eq!(listed[0]["group"], "vitals");
    let entry = resolve(&env.store, "heart_rate")?.ok_or("heart rate")?;
    let (samples, truncated) = raw_samples(&env.store, &entry, date("2026-10-21"), date("2026-10-21"), 3)?;
    assert!(truncated);
    assert_eq!(
        samples
            .iter()
            .map(|sample| as_f64(&sample["value"]))
            .collect::<Vec<_>>(),
        [65.0, 64.0, 63.0]
    );
    assert_eq!(
        samples[0],
        json!({"start": "2026-10-21T07:00+02:00", "value": 65.0, "source": "Apple Watch"})
    );
    Ok(())
}

#[test]
fn sleep_nights_pick_one_source_and_date_by_wake_up() -> TestResult {
    let env = Env::new();
    let device = env.device();
    upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "categories": [
                // Watch: Monday night into Tuesday (local +02:00), with stages.
                stage(1, "in_bed", "2026-10-19T21:00:00Z", "2026-10-20T05:00:00Z", "Apple Watch"),
                stage(2, "core", "2026-10-19T21:30:00Z", "2026-10-20T01:30:00Z", "Apple Watch"),
                stage(3, "deep", "2026-10-20T01:30:00Z", "2026-10-20T02:30:00Z", "Apple Watch"),
                stage(4, "rem", "2026-10-20T02:30:00Z", "2026-10-20T04:30:00Z", "Apple Watch"),
                stage(5, "awake", "2026-10-20T04:30:00Z", "2026-10-20T04:45:00Z", "Apple Watch"),
                // An app that writes an overall "asleep" sample next to stages must not be counted twice.
                stage(8, "asleep", "2026-10-19T21:30:00Z", "2026-10-20T04:30:00Z", "Apple Watch"),
                // iPhone overlaps with a coarse in-bed estimate; it must not be added on top.
                stage(6, "in_bed", "2026-10-19T20:30:00Z", "2026-10-20T05:15:00Z", "iPhone"),
                // Tuesday afternoon nap counts for Tuesday.
                stage(7, "asleep", "2026-10-20T13:00:00Z", "2026-10-20T13:30:00Z", "Apple Watch"),
            ],
        }),
    );
    let nights = sleep_nights(&env.store, date("2026-10-20"), date("2026-10-21"))?;
    assert_eq!(
        Value::Array(nights),
        json!([{
            "date": "2026-10-20",
            "source": "Apple Watch",
            "bedtime": "2026-10-19T23:00+02:00",
            "wake_time": "2026-10-20T07:00+02:00",
            "asleep_min": 420,
            "in_bed_min": 480,
            "awake_min": 15,
            "stages_min": {"core": 240, "deep": 60, "rem": 120, "asleep": 420},
            "naps": [{"start": "2026-10-20T15:00+02:00", "end": "2026-10-20T15:30+02:00", "asleep_min": 30}],
            "other_sources": ["iPhone"],
        }])
    );
    Ok(())
}

#[test]
fn watch_stages_borrow_time_in_bed_from_an_overlapping_iphone() -> TestResult {
    let env = Env::new();
    let device = env.device();
    upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "categories": [
                stage(1, "core", "2026-10-19T21:30:00Z", "2026-10-20T04:30:00Z", "Apple Watch"),
                stage(2, "in_bed", "2026-10-19T21:00:00Z", "2026-10-20T05:00:00Z", "iPhone"),
            ],
        }),
    );
    let nights = sleep_nights(&env.store, date("2026-10-20"), date("2026-10-20"))?;
    assert_eq!(nights.len(), 1);
    assert_eq!(nights[0]["source"], "Apple Watch");
    assert_eq!(nights[0]["asleep_min"], 420);
    assert_eq!(nights[0]["in_bed_min"], 480);
    Ok(())
}

#[test]
fn workouts_are_listed_newest_first_with_filters() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let workout = |number: u64, activity: &str, start: &str, stats: Value| {
        common::merged(
            json!({
                "uuid": uid(number),
                "activity": activity,
                "start": start,
                "end": start.replace("T17", "T18"),
                "duration_s": 3600,
                "time_zone": "Europe/Brussels",
                "source": {"name": "Apple Watch"},
            }),
            stats,
        )
    };
    upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "workouts": [
                workout(1, "running", "2026-10-20T17:00:00Z", json!({"energy_kcal": 612.4, "distance_m": 10234, "avg_heart_rate": 151.2})),
                workout(2, "cycling", "2026-10-21T17:00:00Z", json!({"events": [{"type": 1}]})),
            ],
        }),
    );
    let listed = workouts(&env.store, date("2026-10-01"), date("2026-10-21"), None, 10)?;
    assert_eq!(
        listed.iter().map(|item| item["activity"].clone()).collect::<Vec<_>>(),
        [json!("cycling"), json!("running")]
    );
    assert_eq!(
        listed[1],
        json!({
            "start": "2026-10-20T19:00+02:00",
            "end": "2026-10-20T20:00+02:00",
            "activity": "running",
            "duration_min": 60.0,
            "energy_kcal": 612.0,
            "distance_km": 10.23,
            "avg_heart_rate": 151.0,
            "max_heart_rate": null,
            "source": "Apple Watch",
        })
    );
    let filtered = workouts(&env.store, date("2026-10-01"), date("2026-10-21"), Some("Running"), 10)?;
    assert_eq!(
        filtered.iter().map(|item| item["activity"].clone()).collect::<Vec<_>>(),
        [json!("running")]
    );
    let events: Option<String> = env
        .store
        .read(|c| c.query_row("SELECT events FROM workouts WHERE uuid = ?", [uid(2)], |r| r.get(0)))?;
    assert_eq!(events.as_deref(), Some("[{\"type\": 1}]"));
    Ok(())
}

#[test]
fn read_tools() -> TestResult {
    let env = Env::new();
    let device = env.device();
    upload(
        &env.store,
        &device,
        json!({
            "batch_id": "b",
            "quantities": [quantity(1, "HKQuantityTypeIdentifierBodyMass", 82.4, "kg", "2026-10-21T06:00:00Z", None, json!({}))],
            "daily": [{"type": STEPS, "date": "2026-10-21", "sum": 9500}],
            "complete": true,
        }),
    );
    let listed = env.call("list_data_types", json!({}))?;
    assert_eq!(
        listed["types"]
            .as_array()
            .map(|types| types.iter().map(|t| t["key"].clone()).collect::<Vec<_>>()),
        Some(vec![json!("body_mass")])
    );
    assert!(listed["synced_at"].is_string());
    let summary = env.call(
        "get_daily_summary",
        json!({"types": ["step_count"], "start_date": "2026-10-21"}),
    )?;
    assert_eq!(
        summary["days"],
        json!([{"date": "2026-10-21", "values": {"step_count": {"sum": 9500.0}}}])
    );
    assert_eq!(summary["units"], json!({"step_count": "count"}));
    let weights = env.call("get_samples", json!({"type": "body_mass"}))?;
    assert_eq!(weights["unit"], "kg");
    assert_eq!(weights["samples"][0]["value"], 82.4);
    assert_eq!(weights["truncated"], false);
    assert_eq!(env.call("get_sleep", json!({}))?["nights"], json!([]));
    assert_eq!(env.call("get_workouts", json!({}))?["workouts"], json!([]));
    match env.call("get_samples", json!({"type": "blood_unicorns"})) {
        Err(ToolError::Failed(message)) => assert!(message.contains("list_data_types")),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    match env.call("get_samples", json!({"type": "workouts"})) {
        Err(ToolError::Failed(message)) => assert!(message.contains("get_workouts")),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

#[test]
fn date_ranges_are_checked() -> TestResult {
    let env = Env::new();
    match env.call(
        "get_sleep",
        json!({"start_date": "2026-10-22", "end_date": "2026-10-21"}),
    ) {
        Err(ToolError::Failed(message)) => assert_eq!(message, "start_date must be on or before end_date"),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    match env.call("get_workouts", json!({"start_date": "2026-01-01"})) {
        Err(ToolError::Failed(message)) => assert_eq!(message, "Request at most 92 days at a time"),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    assert!(matches!(
        env.call("get_sleep", json!({"start_date": "2026-13-01"})),
        Err(ToolError::Invalid { .. })
    ));
    // Pydantic also takes a datetime at midnight as a date.
    assert!(
        env.call("get_sleep", json!({"start_date": "2026-10-20T00:00:00"}))
            .is_ok()
    );
    Ok(())
}
