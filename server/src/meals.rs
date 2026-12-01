//! Validation for meals queued by a model (or the web UI) before Relay writes them to Apple Health.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use crate::nutrients::{self, MEAL_TYPES};
use crate::pyjson::{char_len, format_fixed0, format_g, round_to};
use crate::time::{DAY, MINUTE, Moment, parse_fromisoformat};

pub const MAX_FUTURE_SECONDS: i64 = 15 * MINUTE;
/// Relay's shortest import window is 30 days, so older entries might never be uploaded back.
pub const MAX_PAST_SECONDS: i64 = 30 * DAY;
pub const NAME_LENGTH: usize = 120;

/// Upper bounds per writable nutrient, in its unit.
pub fn limit(key: &str) -> Option<u32> {
    match key {
        "energy_kcal" => Some(10_000),
        "protein_g" | "carbohydrates_g" | "fat_g" | "sugar_g" => Some(1_000),
        "fiber_g" => Some(200),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidMeal(pub String);

fn invalid(message: impl Into<String>) -> InvalidMeal {
    InvalidMeal(message.into())
}

/// An aware time and, when known, the IANA zone that produced its offset.
pub fn parse_time(
    value: Option<&str>,
    zone: &TimeZone,
    zone_name: &str,
    now: Timestamp,
) -> Result<(Moment, Option<String>), InvalidMeal> {
    let text = value.map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Ok((Moment::in_zone(now, zone), Some(zone_name.to_string())));
    }
    let wrong = || invalid("consumed_at must be ISO 8601, for example 2026-10-21T12:30:00+02:00");
    let parsed = parse_fromisoformat(text).ok_or_else(wrong)?;
    let moment = parsed.resolve(zone).ok_or_else(wrong)?;
    if parsed.offset.is_none() {
        return Ok((moment, Some(zone_name.to_string())));
    }
    // An explicit offset that matches the hub's zone at that instant is that zone; otherwise keep only the offset.
    let local = Moment::in_zone(moment.instant, zone);
    let name = (local.offset == moment.offset).then(|| zone_name.to_string());
    Ok((moment, name))
}

/// A validated meal: its queued data and non-blocking plausibility warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct Meal {
    pub data: Value,
    pub warnings: Vec<String>,
}

pub struct MealInput<'a> {
    /// Nutrient keys with their values, in the order they were given.
    pub nutrients: &'a [(&'a str, Option<f64>)],
    pub consumed_at: Option<&'a str>,
    pub name: Option<&'a str>,
    pub meal_type: Option<&'a str>,
}

pub fn build_meal(
    input: &MealInput<'_>,
    zone: &TimeZone,
    zone_name: &str,
    now: Timestamp,
) -> Result<Meal, InvalidMeal> {
    let (moment, time_zone) = parse_time(input.consumed_at, zone, zone_name, now)?;
    let instant = moment.instant;
    if instant > crate::time::add_seconds(now, MAX_FUTURE_SECONDS) {
        return Err(invalid("consumed_at is in the future. Log meals after they are eaten."));
    }
    if instant < crate::time::add_seconds(now, -MAX_PAST_SECONDS) {
        return Err(invalid("consumed_at is more than 30 days ago."));
    }
    let mut values = Map::new();
    for &(key, value) in input.nutrients {
        let (Some(nutrient), Some(maximum)) = (nutrients::by_key(key).filter(|n| n.writable), limit(key)) else {
            return Err(invalid(format!("{key} cannot be written to Apple Health")));
        };
        let Some(value) = value else { continue };
        if !value.is_finite() || value < 0.0 || value > f64::from(maximum) {
            return Err(invalid(format!(
                "{key} must be between 0 and {maximum} {}",
                nutrient.unit
            )));
        }
        values.insert(key.to_string(), json!(round_to(value, 2)));
    }
    if !values.contains_key("energy_kcal") {
        return Err(invalid("energy_kcal is required"));
    }
    let title = input.name.map(str::trim).filter(|name| !name.is_empty());
    if title.is_some_and(|title| char_len(title) > NAME_LENGTH) {
        return Err(invalid(format!("name must be at most {NAME_LENGTH} characters")));
    }
    if let Some(meal_type) = input.meal_type
        && !MEAL_TYPES.contains(&meal_type)
    {
        return Err(invalid(format!("meal_type must be one of {}", MEAL_TYPES.join(", "))));
    }
    let warnings = warnings(&values);
    let data = json!({
        "consumed_at": moment.iso_seconds(),
        "utc_offset": moment.offset_text(),
        "time_zone": time_zone,
        "name": title,
        "meal_type": input.meal_type,
        "nutrients": Value::Object(values),
    });
    Ok(Meal { data, warnings })
}

fn number(values: &Map<String, Value>, key: &str) -> Option<f64> {
    values.get(key).and_then(Value::as_f64)
}

pub fn warnings(values: &Map<String, Value>) -> Vec<String> {
    let mut notes = Vec::new();
    let energy = number(values, "energy_kcal").unwrap_or(0.0);
    let macro_value = |key: &str| number(values, key).unwrap_or(0.0);
    let macros = 4.0 * macro_value("protein_g") + 4.0 * macro_value("carbohydrates_g") + 9.0 * macro_value("fat_g");
    if (macros - energy).abs() > f64::max(100.0, 0.35 * energy) {
        notes.push(format!(
            "energy_kcal ({}) differs from the macro estimate 4P+4C+9F ({} kcal). \
             Double-check the values; cancel_entry and log again if they are wrong.",
            format_g(energy),
            format_fixed0(macros)
        ));
    }
    let sugar = number(values, "sugar_g").unwrap_or(0.0);
    if sugar > number(values, "carbohydrates_g").unwrap_or(f64::INFINITY) {
        notes.push("sugar_g is greater than carbohydrates_g.".into());
    }
    notes
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// `Chicken salad · 610 kcal · P 42 g · C 12 g · F 44 g`.
pub fn summary(data: &Value) -> String {
    let nutrients = data.get("nutrients").and_then(Value::as_object);
    let value = |key: &str| nutrients.and_then(|map| map.get(key)).and_then(Value::as_f64);
    let label = data
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            capitalize(
                data.get("meal_type")
                    .and_then(Value::as_str)
                    .filter(|meal_type| !meal_type.is_empty())
                    .unwrap_or("meal"),
            )
        });
    let mut parts = vec![label, format!("{} kcal", format_g(value("energy_kcal").unwrap_or(0.0)))];
    for (key, short) in [("protein_g", "P"), ("carbohydrates_g", "C"), ("fat_g", "F")] {
        if let Some(amount) = value(key) {
            parts.push(format!("{short} {} g", format_g(amount)));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::parse_stored;

    const MACROS: [(&str, Option<f64>); 6] = [
        ("energy_kcal", Some(610.0)),
        ("protein_g", Some(42.0)),
        ("carbohydrates_g", Some(12.0)),
        ("fat_g", Some(44.0)),
        ("fiber_g", None),
        ("sugar_g", None),
    ];

    fn now() -> Timestamp {
        parse_stored("2026-10-21T10:30:00Z").unwrap_or(Timestamp::UNIX_EPOCH)
    }

    fn brussels() -> TimeZone {
        crate::time::zone("Europe/Brussels").unwrap_or(TimeZone::UTC)
    }

    fn meal(
        nutrients: &[(&str, Option<f64>)],
        consumed_at: Option<&str>,
        name: Option<&str>,
        meal_type: Option<&str>,
    ) -> Result<Meal, InvalidMeal> {
        let input = MealInput {
            nutrients,
            consumed_at,
            name,
            meal_type,
        };
        build_meal(&input, &brussels(), "Europe/Brussels", now())
    }

    fn with(key: &str, value: Option<f64>) -> Vec<(&'static str, Option<f64>)> {
        let mut values: Vec<(&'static str, Option<f64>)> = MACROS.to_vec();
        match values.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = value,
            None => values.push((Box::leak(key.to_string().into_boxed_str()), value)),
        }
        values
    }

    #[test]
    fn defaults_to_now_in_the_hub_time_zone_and_drops_missing_nutrients() -> Result<(), InvalidMeal> {
        let result = meal(&MACROS, None, Some("  Chicken salad "), Some("lunch"))?;
        assert_eq!(
            result.data,
            json!({
                "consumed_at": "2026-10-21T12:30:00+02:00",
                "utc_offset": "+02:00",
                "time_zone": "Europe/Brussels",
                "name": "Chicken salad",
                "meal_type": "lunch",
                "nutrients": {"energy_kcal": 610.0, "protein_g": 42.0, "carbohydrates_g": 12.0, "fat_g": 44.0},
            })
        );
        assert!(result.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn time_zone_is_kept_only_when_the_offset_matches() -> Result<(), InvalidMeal> {
        assert_eq!(
            meal(&MACROS, Some("2026-10-21T08:00:00"), None, None)?.data["consumed_at"],
            "2026-10-21T08:00:00+02:00"
        );
        assert_eq!(
            meal(&MACROS, Some("2026-10-21T08:00:00+02:00"), None, None)?.data["time_zone"],
            "Europe/Brussels"
        );
        let travelling = meal(&MACROS, Some("2026-10-21T03:00:00-04:00"), None, None)?.data;
        assert_eq!(travelling["time_zone"], Value::Null);
        assert_eq!(travelling["utc_offset"], "-04:00");
        Ok(())
    }

    #[test]
    fn invalid_meals_are_rejected() {
        let long_name = "x".repeat(121);
        type Case<'a> = (
            Vec<(&'a str, Option<f64>)>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            &'a str,
        );
        let cases: Vec<Case<'_>> = vec![
            (MACROS.to_vec(), Some("yesterday"), None, None, "ISO 8601"),
            (MACROS.to_vec(), Some("2026-10-21T13:00:00+02:00"), None, None, "future"),
            (
                MACROS.to_vec(),
                Some("2026-09-20T12:00:00+02:00"),
                None,
                None,
                "30 days",
            ),
            (with("protein_g", Some(-1.0)), None, None, None, "protein_g"),
            (with("energy_kcal", Some(f64::NAN)), None, None, None, "energy_kcal"),
            (with("energy_kcal", None), None, None, None, "energy_kcal is required"),
            (with("sodium_mg", Some(10.0)), None, None, None, "cannot be written"),
            (MACROS.to_vec(), None, Some(long_name.as_str()), None, "120"),
            (MACROS.to_vec(), None, None, Some("brunch"), "meal_type"),
        ];
        for (nutrients, consumed_at, name, meal_type, message) in cases {
            match meal(&nutrients, consumed_at, name, meal_type) {
                Err(InvalidMeal(text)) => assert!(text.contains(message), "{text} lacks {message}"),
                Ok(_) => panic!("expected {message}"),
            }
        }
    }

    #[test]
    fn implausible_values_produce_warnings_not_errors() -> Result<(), InvalidMeal> {
        let mut values = with("energy_kcal", Some(1500.0));
        values.retain(|(key, _)| *key != "sugar_g");
        values.push(("sugar_g", Some(20.0)));
        let result = meal(&values, None, None, None)?;
        assert_eq!(result.data["nutrients"]["energy_kcal"], 1500.0);
        assert!(result.warnings.iter().any(|warning| warning.contains("macro estimate")));
        assert!(result.warnings.iter().any(|warning| warning.contains("sugar_g")));
        assert_eq!(
            result.warnings[0],
            "energy_kcal (1500) differs from the macro estimate 4P+4C+9F (612 kcal). \
             Double-check the values; cancel_entry and log again if they are wrong."
        );
        Ok(())
    }

    #[test]
    fn summary_is_readable() -> Result<(), InvalidMeal> {
        assert_eq!(
            summary(&meal(&MACROS, None, Some("Chicken salad"), None)?.data),
            "Chicken salad · 610 kcal · P 42 g · C 12 g · F 44 g"
        );
        assert!(summary(&meal(&MACROS, None, None, Some("snack"))?.data).starts_with("Snack · 610 kcal"));
        Ok(())
    }
}
