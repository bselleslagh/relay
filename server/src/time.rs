//! Instants, fixed UTC offsets, IANA time zones and the ISO 8601 text forms Relay Hub stores and returns.
//!
//! Time zones come from the IANA database compiled into the binary, so Windows needs no system zoneinfo.
//! Text forms match the Python implementation: stored instants are UTC with millisecond precision
//! (`2026-10-21T10:30:00.000+00:00`), so lexical order is chronological order.

use std::cmp::Ordering;
use std::fmt::Write as _;

use jiff::civil::{Date, DateTime};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp};

pub const MINUTE: i64 = 60;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// An instant shown in a fixed UTC offset, like a Python datetime with a `timezone(offset)` tzinfo.
///
/// Comparisons look at the instant only, as Python's do for aware datetimes.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    pub instant: Timestamp,
    pub offset: Offset,
}

impl PartialEq for Moment {
    fn eq(&self, other: &Self) -> bool {
        self.instant == other.instant
    }
}

impl Eq for Moment {}

impl PartialOrd for Moment {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Moment {
    fn cmp(&self, other: &Self) -> Ordering {
        self.instant.cmp(&other.instant)
    }
}

impl Moment {
    pub fn new(instant: Timestamp, offset: Offset) -> Moment {
        Moment { instant, offset }
    }

    pub fn utc(instant: Timestamp) -> Moment {
        Moment::new(instant, Offset::UTC)
    }

    /// The instant as the wall clock of `zone` shows it.
    pub fn in_zone(instant: Timestamp, zone: &TimeZone) -> Moment {
        Moment::new(instant, zone.to_offset(instant))
    }

    pub fn civil(&self) -> DateTime {
        self.offset.to_datetime(self.instant)
    }

    pub fn date(&self) -> Date {
        self.civil().date()
    }

    pub fn plus_seconds(&self, seconds: i64) -> Moment {
        Moment::new(add_seconds(self.instant, seconds), self.offset)
    }

    /// `2026-10-19T23:00+02:00`, Python's `isoformat(timespec="minutes")`.
    pub fn iso_minutes(&self) -> String {
        let civil = self.civil();
        let mut out = format_date(civil.date());
        let _ = write!(out, "T{:02}:{:02}", civil.hour(), civil.minute());
        out.push_str(&iso_offset(self.offset));
        out
    }

    /// `2026-10-21T12:30:00+02:00`, Python's `isoformat(timespec="seconds")`.
    pub fn iso_seconds(&self) -> String {
        let civil = self.civil();
        let mut out = format_date(civil.date());
        let _ = write!(out, "T{:02}:{:02}:{:02}", civil.hour(), civil.minute(), civil.second());
        out.push_str(&iso_offset(self.offset));
        out
    }

    /// `+02:00`: the offset in hours and minutes, as Relay stores it with every record.
    pub fn offset_text(&self) -> String {
        offset_text(self.offset.seconds())
    }
}

/// `±HH:MM`, dropping any seconds.
pub fn offset_text(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let seconds = seconds.unsigned_abs();
    format!("{sign}{:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// An offset as Python's isoformat writes it: `±HH:MM`, with `:SS` only when the offset has seconds.
fn iso_offset(offset: Offset) -> String {
    let total = offset.seconds();
    let mut out = offset_text(total);
    let seconds = total.unsigned_abs() % 60;
    if seconds != 0 {
        let _ = write!(out, ":{seconds:02}");
    }
    out
}

/// Parse `±HH:MM` exactly, as Relay sends `utc_offset`.
pub fn parse_offset_text(text: &str) -> Option<Offset> {
    let bytes = text.as_bytes();
    if bytes.len() != 6 || bytes[3] != b':' || !matches!(bytes[0], b'+' | b'-') {
        return None;
    }
    let hours = two_digits(&bytes[1..3])?;
    let minutes = two_digits(&bytes[4..6])?;
    let seconds = i32::from(hours) * 3600 + i32::from(minutes) * 60;
    // Python's timezone() accepts offsets strictly within a day.
    if seconds >= 24 * 3600 {
        return None;
    }
    Offset::from_seconds(if bytes[0] == b'-' { -seconds } else { seconds }).ok()
}

fn two_digits(bytes: &[u8]) -> Option<u8> {
    match bytes {
        [tens @ b'0'..=b'9', ones @ b'0'..=b'9'] => Some((tens - b'0') * 10 + (ones - b'0')),
        _ => None,
    }
}

/// An IANA time zone from the bundled database, such as `Europe/Brussels`.
pub fn zone(name: &str) -> Option<TimeZone> {
    if name.is_empty() || name.len() > 255 || name.contains('\0') {
        return None;
    }
    TimeZone::get(name).ok()
}

/// Every IANA time zone name in the bundled database, sorted, for time zone pickers.
pub fn zone_names() -> Vec<String> {
    let mut names: Vec<String> = jiff::tz::db()
        .available()
        .map(|name| name.as_str().to_string())
        .filter(|name| name.contains('/') || name == "UTC")
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn add_seconds(instant: Timestamp, seconds: i64) -> Timestamp {
    instant
        .saturating_add(SignedDuration::from_secs(seconds))
        .unwrap_or(instant)
}

/// The UTC text form every stored instant uses: `2026-10-21T10:30:00.000+00:00`. Milliseconds are truncated, as
/// Python's `isoformat(timespec="milliseconds")` does.
pub fn iso_utc(instant: Timestamp) -> String {
    let civil = Offset::UTC.to_datetime(instant);
    let mut out = format_date(civil.date());
    let millis = civil.subsec_nanosecond() / 1_000_000;
    let _ = write!(
        out,
        "T{:02}:{:02}:{:02}.{millis:03}+00:00",
        civil.hour(),
        civil.minute(),
        civil.second()
    );
    out
}

pub fn format_date(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// Parse `YYYY-MM-DD` exactly.
pub fn parse_date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i16 = digits(&bytes[0..4])?.try_into().ok()?;
    let month: i8 = digits(&bytes[5..7])?.try_into().ok()?;
    let day: i8 = digits(&bytes[8..10])?.try_into().ok()?;
    if year < 1 {
        return None;
    }
    Date::new(year, month, day).ok()
}

fn digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        bytes
            .iter()
            .fold(0u32, |total, byte| total * 10 + u32::from(byte - b'0')),
    )
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar.
pub fn day_number(date: Date) -> i64 {
    let (year, month, day) = (i64::from(date.year()), i64::from(date.month()), i64::from(date.day()));
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub fn from_day_number(number: i64) -> Option<Date> {
    let shifted = number + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    Date::new(year.try_into().ok()?, month.try_into().ok()?, day.try_into().ok()?).ok()
}

pub fn add_days(date: Date, days: i64) -> Option<Date> {
    from_day_number(day_number(date) + days)
}

/// Every day from `start` to `end`, inclusive.
pub fn days(start: Date, end: Date) -> Vec<Date> {
    (day_number(start)..=day_number(end))
        .filter_map(from_day_number)
        .collect()
}

/// A date and time as Python's `datetime.fromisoformat` reads it, with its offset when one was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsoDateTime {
    pub civil: DateTime,
    pub offset: Option<Offset>,
}

impl IsoDateTime {
    /// The instant, reading a time without an offset as wall-clock time in `zone`.
    pub fn resolve(&self, zone: &TimeZone) -> Option<Moment> {
        match self.offset {
            Some(offset) => Some(Moment::new(offset.to_timestamp(self.civil).ok()?, offset)),
            None => {
                let zoned = self.civil.to_zoned(zone.clone()).ok()?;
                Some(Moment::new(zoned.timestamp(), zoned.offset()))
            }
        }
    }
}

/// Python 3.11+ `datetime.fromisoformat`: `YYYY-MM-DD` or `YYYYMMDD`, optionally followed by any single separator
/// character and a time (`HH`, `HH:MM`, `HH:MM:SS[.ffffff]` or their compact forms), optionally followed by `Z` or
/// an offset (`±HH`, `±HH:MM`, `±HHMM`, with optional seconds).
pub fn parse_fromisoformat(text: &str) -> Option<IsoDateTime> {
    let chars: Vec<char> = text.chars().collect();
    let (date, rest) = if chars.len() >= 10 && chars[4] == '-' && chars[7] == '-' {
        (parse_date(&chars[..10].iter().collect::<String>())?, &chars[10..])
    } else if chars.len() >= 8 && chars[..8].iter().all(char::is_ascii_digit) {
        let compact: String = chars[..8].iter().collect();
        let expanded = format!("{}-{}-{}", &compact[..4], &compact[4..6], &compact[6..8]);
        (parse_date(&expanded)?, &chars[8..])
    } else {
        return None;
    };
    if rest.is_empty() {
        let civil = DateTime::new(date.year(), date.month(), date.day(), 0, 0, 0, 0).ok()?;
        return Some(IsoDateTime { civil, offset: None });
    }
    // Any single character may separate the date from the time.
    let time: String = rest[1..].iter().collect();
    let (clock, offset) = split_offset(&time)?;
    let (hour, minute, second, nanos) = parse_clock(clock)?;
    let civil = DateTime::new(date.year(), date.month(), date.day(), hour, minute, second, nanos).ok()?;
    Some(IsoDateTime { civil, offset })
}

fn split_offset(time: &str) -> Option<(&str, Option<Offset>)> {
    if let Some(clock) = time.strip_suffix('Z').or_else(|| time.strip_suffix('z')) {
        return Some((clock, Some(Offset::UTC)));
    }
    match time.find(['+', '-']) {
        Some(index) => {
            let sign = if time.as_bytes()[index] == b'-' { -1 } else { 1 };
            let (hours, minutes, seconds, _) = parse_clock(&time[index + 1..])?;
            let total = i32::from(hours) * 3600 + i32::from(minutes) * 60 + i32::from(seconds);
            if total >= 24 * 3600 {
                return None;
            }
            Some((&time[..index], Some(Offset::from_seconds(sign * total).ok()?)))
        }
        None => Some((time, None)),
    }
}

/// `HH`, `HH:MM`, `HH:MM:SS`, `HHMM`, `HHMMSS`, each with an optional `.fraction` or `,fraction` on the seconds.
fn parse_clock(text: &str) -> Option<(i8, i8, i8, i32)> {
    let (main, fraction) = match text.find(['.', ',']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let parts: Vec<&str> = if main.contains(':') {
        main.split(':').collect()
    } else {
        main.as_bytes()
            .chunks(2)
            .map(|chunk| std::str::from_utf8(chunk).unwrap_or(""))
            .collect()
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|part| part.len() != 2) {
        return None;
    }
    let number = |part: &str| two_digits(part.as_bytes()).map(|value| value as i8);
    let hour = number(parts[0])?;
    let minute = parts.get(1).map_or(Some(0), |part| number(part))?;
    let second = parts.get(2).map_or(Some(0), |part| number(part))?;
    let nanos = match fraction {
        None => 0,
        // A fraction only follows seconds.
        Some(_) if parts.len() != 3 => return None,
        Some(digits) => {
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            // Python keeps microseconds; anything finer is dropped.
            let micros: String = digits.chars().chain(std::iter::repeat('0')).take(6).collect();
            micros.parse::<i32>().ok()? * 1000
        }
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some((hour, minute, second, nanos))
}

/// Pydantic's `AwareDatetime` for text: `YYYY-MM-DD`, a `T`, `t`, `_` or space, `HH:MM[:SS[.fraction]]` and a
/// required `Z` or `±HH[:MM]` offset.
pub fn parse_aware(text: &str) -> Result<Moment, &'static str> {
    let bytes = text.as_bytes();
    if bytes.len() < 16 {
        return Err("Input should be a valid datetime, input is too short");
    }
    let date = parse_date(
        text.get(..10)
            .ok_or("Input should be a valid datetime, invalid date separator")?,
    )
    .ok_or("Input should be a valid datetime, invalid date")?;
    if !matches!(bytes[10], b'T' | b't' | b'_' | b' ') {
        return Err("Input should be a valid datetime, invalid date separator, expected `T`, `t`, `_` or space");
    }
    let time = &text[11..];
    let (clock, offset) = split_offset(time).ok_or("Input should be a valid datetime, invalid timezone sign")?;
    if clock.len() < 5 || clock.as_bytes()[2] != b':' {
        return Err("Input should be a valid datetime, invalid time separator");
    }
    let (hour, minute, second, nanos) = parse_clock(clock).ok_or("Input should be a valid datetime, invalid time")?;
    let offset = offset.ok_or("Input should have timezone info")?;
    let civil = DateTime::new(date.year(), date.month(), date.day(), hour, minute, second, nanos)
        .map_err(|_| "Input should be a valid datetime, invalid time")?;
    let instant = offset
        .to_timestamp(civil)
        .map_err(|_| "Input should be a valid datetime, out of range")?;
    Ok(Moment::new(instant, offset))
}

/// A stored instant (`2026-10-21T10:30:00.000+00:00`, or any ISO form with an offset).
pub fn parse_stored(text: &str) -> Option<Timestamp> {
    let parsed = parse_fromisoformat(text)?;
    parsed.offset?.to_timestamp(parsed.civil).ok()
}

/// A stored instant shown in a stored `±HH:MM` offset, as the read models present record times.
pub fn local(stored: &str, utc_offset: &str) -> Option<Moment> {
    let instant = parse_stored(stored)?;
    let offset = parse_offset_text(utc_offset).unwrap_or(Offset::UTC);
    Some(Moment::new(instant, offset))
}

/// `Valid until 2026-10-21 12:40 CEST`, as the command line prints expiry times.
pub fn human(instant: Timestamp, zone: &TimeZone) -> String {
    let zoned = instant.to_zoned(zone.clone());
    zoned.strftime("%Y-%m-%d %H:%M %Z").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(text: &str) -> Timestamp {
        parse_stored(text).unwrap_or(Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn stored_instants_use_fixed_width_utc() {
        let instant = ts("2026-10-21T12:30:00.123456+02:00");
        assert_eq!(iso_utc(instant), "2026-10-21T10:30:00.123+00:00");
        assert_eq!(iso_utc(ts("2026-10-21T10:30:00Z")), "2026-10-21T10:30:00.000+00:00");
    }

    #[test]
    fn moments_print_like_python() {
        let brussels = zone("Europe/Brussels").unwrap_or(TimeZone::UTC);
        let moment = Moment::in_zone(ts("2026-10-21T10:30:00Z"), &brussels);
        assert_eq!(moment.iso_seconds(), "2026-10-21T12:30:00+02:00");
        assert_eq!(moment.iso_minutes(), "2026-10-21T12:30+02:00");
        assert_eq!(moment.offset_text(), "+02:00");
        let winter = Moment::in_zone(ts("2026-12-21T10:30:00Z"), &brussels);
        assert_eq!(winter.offset_text(), "+01:00");
        assert_eq!(offset_text(-4 * 3600), "-04:00");
        assert_eq!(offset_text(-(3 * 3600 + 1800)), "-03:30");
    }

    #[test]
    fn offsets_parse_exactly() {
        assert_eq!(parse_offset_text("-04:00").map(Offset::seconds), Some(-14400));
        assert_eq!(parse_offset_text("+05:45").map(Offset::seconds), Some(20700));
        for wrong in ["4 hours", "+4:00", "+04:0", "04:00", "+24:00", "+04:00 "] {
            assert!(parse_offset_text(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn fromisoformat_accepts_python_forms() {
        for text in [
            "2026-10-21T12:30:00+02:00",
            "2026-10-21 12:30:00+02:00",
            "2026-10-21T12:30+02:00",
            "2026-10-21T12:30:00.5+02:00",
            "2026-10-21T10:30:00Z",
            "20261021T103000Z",
            "2026-10-21T12:30:00+0200",
        ] {
            let parsed = parse_fromisoformat(text);
            assert!(parsed.and_then(|value| value.offset).is_some(), "{text}");
        }
        let naive = parse_fromisoformat("2026-10-21T08:00:00");
        assert_eq!(naive.and_then(|value| value.offset), None);
        assert!(naive.is_some());
        assert!(parse_fromisoformat("2026-10-21").is_some());
        for wrong in ["yesterday", "2026-13-01T00:00:00", "2026-10-21T25:00", ""] {
            assert!(parse_fromisoformat(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn aware_datetimes_need_an_offset() {
        assert!(parse_aware("2026-10-21T10:00:00Z").is_ok());
        assert!(parse_aware("2026-10-21T10:00:00.123Z").is_ok());
        assert!(parse_aware("2026-10-21 10:00:00+02:00").is_ok());
        assert_eq!(
            parse_aware("2026-10-21T10:00:00"),
            Err("Input should have timezone info")
        );
        assert!(parse_aware("not a date").is_err());
    }

    #[test]
    fn the_bundled_database_lists_zones() {
        let names = zone_names();
        assert!(names.iter().any(|name| name == "Europe/Brussels"));
        assert!(names.iter().any(|name| name == "UTC"));
        assert!(names.len() > 300);
    }

    #[test]
    fn day_numbers_round_trip() {
        for text in [
            "1970-01-01",
            "2000-02-29",
            "2026-10-21",
            "2026-12-31",
            "0001-01-01",
            "9999-12-31",
        ] {
            let date = parse_date(text).unwrap_or(Date::ZERO);
            assert_eq!(
                from_day_number(day_number(date)).map(format_date).as_deref(),
                Some(text)
            );
        }
        let start = parse_date("2026-10-20").unwrap_or(Date::ZERO);
        let end = parse_date("2026-10-22").unwrap_or(Date::ZERO);
        assert_eq!(days(start, end).len(), 3);
        assert_eq!(add_days(start, -6).map(format_date).as_deref(), Some("2026-10-14"));
    }
}
