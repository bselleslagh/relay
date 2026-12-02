//! The nutrition types Relay Hub understands. Keys carry their unit so values are never ambiguous.
//!
//! Relay uploads HealthKit samples converted to `unit`. Only `writable` nutrients can be queued for Apple Health
//! writes; the app requests HealthKit write access for exactly those types. `RelayTests/HubTests.swift` reads the
//! table below to check that the iPhone app agrees, so keep one `Nutrient::writable(...)` or
//! `Nutrient::read_only(...)` entry per line.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nutrient {
    pub key: &'static str,
    pub identifier: &'static str,
    pub unit: &'static str,
    pub title: &'static str,
    pub writable: bool,
}

impl Nutrient {
    const fn writable(key: &'static str, identifier: &'static str, unit: &'static str, title: &'static str) -> Self {
        Nutrient {
            key,
            identifier,
            unit,
            title,
            writable: true,
        }
    }

    const fn read_only(key: &'static str, identifier: &'static str, unit: &'static str, title: &'static str) -> Self {
        Nutrient {
            key,
            identifier,
            unit,
            title,
            writable: false,
        }
    }
}

#[rustfmt::skip]
pub const NUTRIENTS: &[Nutrient] = &[
    Nutrient::writable("energy_kcal", "HKQuantityTypeIdentifierDietaryEnergyConsumed", "kcal", "Energy"),
    Nutrient::writable("protein_g", "HKQuantityTypeIdentifierDietaryProtein", "g", "Protein"),
    Nutrient::writable("carbohydrates_g", "HKQuantityTypeIdentifierDietaryCarbohydrates", "g", "Carbohydrates"),
    Nutrient::writable("fat_g", "HKQuantityTypeIdentifierDietaryFatTotal", "g", "Total fat"),
    Nutrient::writable("fiber_g", "HKQuantityTypeIdentifierDietaryFiber", "g", "Fiber"),
    Nutrient::writable("sugar_g", "HKQuantityTypeIdentifierDietarySugar", "g", "Sugar"),
    Nutrient::read_only("saturated_fat_g", "HKQuantityTypeIdentifierDietaryFatSaturated", "g", "Saturated fat"),
    Nutrient::read_only("sodium_mg", "HKQuantityTypeIdentifierDietarySodium", "mg", "Sodium"),
    Nutrient::read_only("cholesterol_mg", "HKQuantityTypeIdentifierDietaryCholesterol", "mg", "Cholesterol"),
    Nutrient::read_only("caffeine_mg", "HKQuantityTypeIdentifierDietaryCaffeine", "mg", "Caffeine"),
    Nutrient::read_only("water_ml", "HKQuantityTypeIdentifierDietaryWater", "mL", "Water"),
];

pub const MEAL_TYPES: [&str; 4] = ["breakfast", "lunch", "dinner", "snack"];

pub fn by_key(key: &str) -> Option<&'static Nutrient> {
    NUTRIENTS.iter().find(|nutrient| nutrient.key == key)
}

pub fn by_identifier(identifier: &str) -> Option<&'static Nutrient> {
    NUTRIENTS.iter().find(|nutrient| nutrient.identifier == identifier)
}

pub fn writable_keys() -> impl Iterator<Item = &'static str> {
    NUTRIENTS
        .iter()
        .filter(|nutrient| nutrient.writable)
        .map(|nutrient| nutrient.key)
}

pub fn is_writable(key: &str) -> bool {
    by_key(key).is_some_and(|nutrient| nutrient.writable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_matches_the_iphone_app() {
        assert_eq!(NUTRIENTS.len(), 11);
        assert_eq!(
            writable_keys().collect::<Vec<_>>(),
            [
                "energy_kcal",
                "protein_g",
                "carbohydrates_g",
                "fat_g",
                "fiber_g",
                "sugar_g"
            ]
        );
        assert_eq!(
            by_identifier("HKQuantityTypeIdentifierDietaryWater").map(|n| n.unit),
            Some("mL")
        );
        assert!(!is_writable("sodium_mg") && is_writable("fat_g") && !is_writable("nope"));
    }

    /// The same pattern `RelayTests/HubTests.swift` uses to read this file.
    #[test]
    fn every_entry_is_on_one_line_for_the_swift_test() {
        let source = include_str!("nutrients.rs");
        let pattern = regex_lite::Regex::new(
            r#"Nutrient::(writable|read_only)\(\s*"(\w+)",\s*"(\w+)",\s*"(\w+)",\s*"[^"]+"\s*,?\s*\)"#,
        )
        .ok();
        let rows: Vec<(bool, String, String, String)> = pattern
            .iter()
            .flat_map(|pattern| pattern.captures_iter(source))
            .map(|captures| {
                (
                    &captures[1] == "writable",
                    captures[2].into(),
                    captures[3].into(),
                    captures[4].into(),
                )
            })
            .collect();
        let expected: Vec<(bool, String, String, String)> = NUTRIENTS
            .iter()
            .map(|n| (n.writable, n.key.into(), n.identifier.into(), n.unit.into()))
            .collect();
        assert_eq!(rows, expected);
    }
}
