//! Nutrition uploads: per-record validation, local days, daily totals and the food log.

mod common;

use common::{Env, TestResult, uid, upload};
use relay_hub::ingest::parse_batch;
use relay_hub::nutrition::{daily_totals, food_entries, food_log, samples};
use relay_hub::pyjson::char_len;
use relay_hub::time::{parse_date, zone};
use serde_json::{Value, json};

const ENERGY: &str = "HKQuantityTypeIdentifierDietaryEnergyConsumed";
const PROTEIN: &str = "HKQuantityTypeIdentifierDietaryProtein";

fn sample(uuid: &str, kind: &str, value: f64, unit: &str, extra: Value) -> Value {
    common::merged(
        json!({
            "uuid": uuid,
            "type": kind,
            "value": value,
            "unit": unit,
            "start": "2026-10-21T10:00:00Z",
            "end": "2026-10-21T10:00:00Z",
            "time_zone": "Europe/Brussels",
            "source": {"name": "Relay", "bundle_id": "com.example.relay"},
        }),
        extra,
    )
}

fn energy(uuid: &str, value: f64) -> Value {
    sample(uuid, ENERGY, value, "kcal", json!({}))
}

fn brussels() -> jiff::tz::TimeZone {
    zone("Europe/Brussels").unwrap_or(jiff::tz::TimeZone::UTC)
}

fn date(text: &str) -> jiff::civil::Date {
    parse_date(text).unwrap_or_else(|| panic!("date {text}"))
}

#[test]
fn invalid_items_are_reported_without_blocking_the_rest() -> TestResult {
    let env = Env::new();
    let batch = json!({
        "batch_id": "b1",
        "quantities": [
            energy(&uid(1), 500.0),
            sample(&uid(2), ENERGY, 500.0, "cal", json!({})),
            sample(&uid(3), "HKQuantityTypeIdentifierBloodGlucose", 500.0, "mg/dL", json!({})),
            energy("not-a-uuid", 500.0),
            energy(&uid(4), -1.0),
        ],
        "meals": [{"uuid": uid(9), "start": "2026-10-21T10:00:00Z", "end": "2026-10-21T09:00:00Z"}],
        "deleted": [uid(5), "nope"],
    });
    let parsed = parse_batch(&batch, &brussels(), &env.store.types()?)?;
    assert_eq!(parsed.batch_id, "b1");
    assert_eq!(
        parsed
            .records
            .quantities
            .iter()
            .map(|row| row.common.uuid.clone())
            .collect::<Vec<_>>(),
        [uid(1), uid(4)]
    );
    assert!(parsed.records.meals.is_empty());
    assert_eq!(parsed.deleted, [uid(5)]);
    let positions: Vec<(String, usize)> = parsed
        .rejected
        .iter()
        .map(|item| (item.collection.clone(), item.index))
        .collect();
    assert_eq!(
        positions,
        [
            ("quantities", 1),
            ("quantities", 2),
            ("quantities", 3),
            ("meals", 0),
            ("deleted", 1)
        ]
        .map(|(c, i)| (c.to_string(), i))
    );
    assert!(parsed.rejected[0].reason.contains("kcal"));
    assert!(parsed.rejected[1].reason.contains("not a registered"));
    assert!(parsed.rejected[2].reason.starts_with("uuid: "));
    assert_eq!(parsed.rejected[3].reason, "end: before start");
    assert_eq!(parsed.rejected[4].reason, "not a UUID");
    Ok(())
}

#[test]
fn malformed_envelopes_are_refused() -> TestResult {
    let env = Env::new();
    let registry = env.store.types()?;
    let deleted: Vec<Value> = vec![json!("x"); 2001];
    for body in [
        json!([]),
        json!({"quantities": []}),
        json!({"batch_id": "x".repeat(65)}),
        json!({"batch_id": "b", "quantities": {}}),
        json!({"batch_id": "b", "deleted": deleted}),
        json!({"batch_id": "b", "quantities": null}),
        json!({"batch_id": ""}),
    ] {
        assert!(parse_batch(&body, &brussels(), &registry).is_err(), "{body}");
    }
    Ok(())
}

#[test]
fn local_day_follows_the_sample_time_zone_then_its_offset() -> TestResult {
    let env = Env::new();
    let late = energy(&uid(1), 500.0);
    let late = common::merged(
        late,
        json!({"start": "2026-10-21T22:30:00Z", "end": "2026-10-21T22:30:00Z"}),
    );
    let without_zone = common::merged(late.clone(), json!({"uuid": uid(2), "time_zone": null}));
    let new_york = common::merged(late.clone(), json!({"uuid": uid(3), "time_zone": "America/New_York"}));
    // HealthKit stores offset-only zones as "GMT-0400", which is not an IANA name; Relay also sends the offset.
    let offset_only = common::merged(
        late.clone(),
        json!({"uuid": uid(4), "time_zone": "GMT-0400", "utc_offset": "-04:00"}),
    );
    let garbled = common::merged(
        late.clone(),
        json!({"uuid": uid(5), "time_zone": null, "utc_offset": "4 hours"}),
    );
    let parsed = parse_batch(
        &json!({"batch_id": "b", "quantities": [late, without_zone, new_york, offset_only, garbled]}),
        &brussels(),
        &env.store.types()?,
    )?;
    let days: Vec<(String, String)> = parsed
        .records
        .quantities
        .iter()
        .map(|row| (row.common.local_date.clone(), row.common.utc_offset.clone()))
        .collect();
    assert_eq!(
        days,
        [
            ("2026-10-22", "+02:00"),
            ("2026-10-22", "+02:00"),
            ("2026-10-21", "-04:00"),
            ("2026-10-21", "-04:00"),
            ("2026-10-22", "+02:00"),
        ]
        .map(|(day, offset)| (day.to_string(), offset.to_string()))
    );
    Ok(())
}

#[test]
fn over_long_metadata_is_shortened_not_rejected() -> TestResult {
    let env = Env::new();
    let noisy = sample(
        &uid(1),
        ENERGY,
        500.0,
        "kcal",
        json!({
            "food_name": "🇧🇪".repeat(200),
            "meal_type": "x".repeat(100),
            "time_zone": "Z".repeat(100),
            "source": {"name": "n".repeat(500)},
            "metadata": {"big": "v".repeat(5000)},
        }),
    );
    let parsed = parse_batch(
        &json!({"batch_id": "b", "quantities": [noisy]}),
        &brussels(),
        &env.store.types()?,
    )?;
    assert!(parsed.rejected.is_empty());
    let row = &parsed.records.quantities[0];
    assert_eq!(row.food_name.as_deref().map(char_len), Some(200));
    assert_eq!(row.meal_type.as_deref().map(char_len), Some(64));
    assert_eq!(row.common.source_name.as_deref().map(char_len), Some(200));
    assert_eq!(
        row.metadata.as_deref(),
        Some(format!("{{\"big\": \"{}\"}}", "v".repeat(500)).as_str())
    );
    // Metadata that would not fit is dropped rather than costing the record.
    let pairs: serde_json::Map<String, Value> = (0..40)
        .map(|index| (format!("key{index}"), json!("v".repeat(200))))
        .collect();
    let crowded = sample(&uid(2), ENERGY, 500.0, "kcal", json!({"metadata": pairs}));
    let parsed = parse_batch(
        &json!({"batch_id": "b", "quantities": [crowded]}),
        &brussels(),
        &env.store.types()?,
    )?;
    assert!(parsed.rejected.is_empty());
    assert_eq!(parsed.records.quantities[0].metadata, None);
    Ok(())
}

#[test]
fn lax_values_and_wrong_types_follow_the_models() -> TestResult {
    let env = Env::new();
    let registry = env.store.types()?;
    let parsed = parse_batch(
        &json!({
            "batch_id": "b",
            "quantities": [
                common::merged(energy(&uid(1), 1.0), json!({"value": "610"})),
                common::merged(energy(&uid(2), 1.0), json!({"value": "lots"})),
                common::merged(energy(&uid(3), 1.0), json!({"food_name": 5})),
                common::merged(energy(&uid(4), 1.0), json!({"start": "2026-10-21T10:00:00"})),
                common::merged(energy(&uid(5), 1.0), json!({"type": "not a type"})),
                "not an object",
            ],
        }),
        &brussels(),
        &registry,
    )?;
    assert_eq!(parsed.records.quantities.len(), 1);
    assert_eq!(parsed.records.quantities[0].value, 610.0);
    let reasons: Vec<&str> = parsed.rejected.iter().map(|item| item.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "value: Input should be a valid number, unable to parse string as a number",
            "food_name: Input should be a valid string",
            "start: Input should have timezone info",
            "type: String should match pattern '^HK[A-Za-z0-9]+$'",
            ": Input should be a valid dictionary or instance of QuantityIn",
        ]
    );
    Ok(())
}

#[test]
fn totals_sum_each_local_day_skip_deletions_and_ignore_resent_batches() -> TestResult {
    let env = Env::new();
    let body = json!({
        "batch_id": "b1",
        "quantities": [energy(&uid(1), 520.0), energy(&uid(2), 610.0), sample(&uid(3), PROTEIN, 42.0, "g", json!({}))],
    });
    upload(&env.store, "d", body.clone());
    upload(&env.store, "d", body);
    let (start, end) = (date("2026-10-20"), date("2026-10-21"));
    let totals = daily_totals(&samples(&env.store, start, end)?, start, end);
    assert_eq!(
        Value::Array(totals),
        json!([
            {"date": "2026-10-20", "samples": 0, "nutrients": {}},
            {"date": "2026-10-21", "samples": 3, "nutrients": {"energy_kcal": 1130.0, "protein_g": 42.0}},
        ])
    );
    assert_eq!(
        upload(&env.store, "d", json!({"batch_id": "b2", "deleted": [uid(2)]}))
            .0
            .counts["deleted"],
        1
    );
    let totals = daily_totals(&samples(&env.store, start, end)?, start, end);
    assert_eq!(totals[1]["nutrients"]["energy_kcal"], 520.0);
    Ok(())
}

#[test]
fn sync_time_moves_only_when_a_device_reports_it_is_caught_up() -> TestResult {
    let env = Env::new();
    let device = env.device();
    upload(&env.store, &device, json!({"batch_id": "b"}));
    assert_eq!(env.store.last_upload()?, None);
    upload(&env.store, &device, json!({"batch_id": "c", "complete": true}));
    assert!(env.store.last_upload()?.is_some());
    Ok(())
}

#[test]
fn food_log_groups_correlations_and_loose_entries() -> TestResult {
    let env = Env::new();
    let write_id = "11111111-1111-4111-8111-111111111111";
    let morning = json!({"start": "2026-10-21T07:00:00Z", "end": "2026-10-21T07:00:00Z", "food_name": "Banana"});
    upload(
        &env.store,
        "d",
        json!({
            "batch_id": "b1",
            "quantities": [
                sample(&uid(1), ENERGY, 610.0, "kcal", json!({"food_name": "Chicken salad", "write_id": write_id})),
                sample(&uid(2), PROTEIN, 42.0, "g", json!({"food_name": "Chicken salad", "write_id": write_id})),
                sample(&uid(3), ENERGY, 90.0, "kcal", morning.clone()),
                sample(&uid(4), PROTEIN, 1.0, "g", morning),
            ],
            "meals": [{
                "uuid": uid(10),
                "start": "2026-10-21T10:00:00Z",
                "end": "2026-10-21T10:00:00Z",
                "time_zone": "Europe/Brussels",
                "food_name": "Chicken salad",
                "meal_type": "lunch",
                "write_id": write_id,
                "source": {"name": "Relay"},
                "sample_uuids": [uid(1), uid(2)],
            }],
        }),
    );
    let day = date("2026-10-21");
    let entries = food_log(
        &samples(&env.store, day, day)?,
        &food_entries(&env.store, day, day)?,
        10,
    );
    assert_eq!(
        Value::Array(entries),
        json!([
            {
                "time": "2026-10-21T12:00+02:00",
                "name": "Chicken salad",
                "meal_type": "lunch",
                "source": "Relay",
                "relay_entry_id": write_id,
                "nutrients": {"energy_kcal": 610.0, "protein_g": 42.0},
            },
            {
                "time": "2026-10-21T09:00+02:00",
                "name": "Banana",
                "meal_type": null,
                "source": "Relay",
                "relay_entry_id": null,
                "nutrients": {"energy_kcal": 90.0, "protein_g": 1.0},
            },
        ])
    );
    assert_eq!(
        food_log(&samples(&env.store, day, day)?, &food_entries(&env.store, day, day)?, 1).len(),
        1
    );
    Ok(())
}
