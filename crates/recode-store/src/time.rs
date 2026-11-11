//! Calendar arithmetic, without a date crate.
//!
//! The store keeps every time as milliseconds since the Unix epoch. Two things need a calendar:
//! printing a time in an export, and reading `after:` / `before:` in a reel query. Both are small
//! enough to do with the standard proleptic-Gregorian day-count formulas.
//!
//! # Limits
//!
//! - UTC and fixed offsets only. No zone names and no daylight-saving rules: the caller says
//!   what offset "local" means.
//! - Times before 1970 are refused.

/// Milliseconds in one day.
pub(crate) const DAY_MS: u64 = 86_400_000;

/// Days from 1970-01-01 to the given civil date. Months are 1 to 12.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_from_march = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date of a day count from 1970-01-01: `(year, month, day)`.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    // Both values are small and positive by construction: a day of month and a month number.
    let day = u32::try_from(day_of_year - (153 * month_from_march + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    })
    .unwrap_or(1);
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

/// Format milliseconds since the epoch as RFC 3339 in UTC, to the second: `2026-11-10T20:30:00Z`.
pub fn rfc3339_utc(ms: u64) -> String {
    let seconds = ms / 1000;
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX / 2);
    let (year, month, day) = civil_from_days(days);
    let rest = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest / 60) % 60,
        rest % 60
    )
}

/// Read a point in time written by a person.
///
/// | Form | Meaning |
/// | --- | --- |
/// | `2026-11-10` | Midnight at the start of that day, in the caller's zone |
/// | `2026-11-10T14:30`, `2026-11-10T14:30:05` | That local time; a space may replace the `T` |
/// | `...Z`, `...+02:00`, `...-0700` | The same, in the zone written |
/// | `today`, `yesterday` | Midnight at the start of that day, in the caller's zone |
/// | `now` | This instant |
/// | `36h`, `7d`, `2w` | That long before now |
///
/// `utc_offset_seconds` is the caller's zone, east of UTC. Returns `None` for anything else,
/// including dates that do not exist and times before 1970.
pub(crate) fn parse_when(text: &str, now_ms: u64, utc_offset_seconds: i32) -> Option<u64> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let offset_ms = i64::from(utc_offset_seconds) * 1000;
    let now = i64::try_from(now_ms).ok()?;
    // Checked throughout: the clock and the offset come from the caller, and a time at the far
    // end of the range is an answer of "no such day", not a crash.
    let start_of_local_day = |instant: i64| -> Option<i64> {
        let local = instant.checked_add(offset_ms)?;
        local
            .checked_sub(local.rem_euclid(DAY_MS as i64))?
            .checked_sub(offset_ms)
    };
    match lower.as_str() {
        "now" => return Some(now_ms),
        "today" => return u64::try_from(start_of_local_day(now)?).ok(),
        "yesterday" => {
            return u64::try_from(start_of_local_day(now)?.checked_sub(DAY_MS as i64)?).ok();
        }
        _ => {}
    }
    if let Some(ago) = parse_ago(&lower) {
        return Some(now_ms.saturating_sub(ago));
    }
    parse_absolute(text, utc_offset_seconds)
}

/// `36h`, `7d`, `2w` as milliseconds.
fn parse_ago(text: &str) -> Option<u64> {
    let unit = text.chars().last()?;
    let unit_ms: u64 = match unit {
        'h' => 3_600_000,
        'd' => DAY_MS,
        'w' => 7 * DAY_MS,
        _ => return None,
    };
    let digits = &text[..text.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()?.checked_mul(unit_ms)
}

/// Fixed-width decimal field: exactly `width` ASCII digits at the start of `text`.
fn take_number(text: &str, width: usize) -> Option<(u32, &str)> {
    let digits = text.get(..width)?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((digits.parse().ok()?, &text[width..]))
}

fn parse_absolute(text: &str, default_offset_seconds: i32) -> Option<u64> {
    let (year, rest) = take_number(text, 4)?;
    let rest = rest.strip_prefix('-')?;
    let (month, rest) = take_number(rest, 2)?;
    let rest = rest.strip_prefix('-')?;
    let (day, rest) = take_number(rest, 2)?;
    let year = i64::from(year);
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }

    let mut seconds_of_day: i64 = 0;
    let mut offset = i64::from(default_offset_seconds);
    let mut rest = rest;
    if !rest.is_empty() {
        rest = rest
            .strip_prefix(['T', 't', ' '])
            .filter(|tail| !tail.is_empty())?;
        let (hour, tail) = take_number(rest, 2)?;
        let tail = tail.strip_prefix(':')?;
        let (minute, mut tail) = take_number(tail, 2)?;
        let mut second = 0;
        if let Some(after_colon) = tail.strip_prefix(':') {
            let (value, after_seconds) = take_number(after_colon, 2)?;
            second = value;
            tail = after_seconds;
            // Fractions of a second are accepted and dropped.
            if let Some(fraction) = tail.strip_prefix('.') {
                let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
                if digits == 0 {
                    return None;
                }
                tail = &fraction[digits..];
            }
        }
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        seconds_of_day = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
        rest = tail;
        if !rest.is_empty() {
            offset = parse_zone(rest)?;
            rest = "";
        }
    }
    if !rest.is_empty() {
        return None;
    }

    let local_seconds = days_from_civil(year, month, day) * 86_400 + seconds_of_day;
    let utc_ms = (local_seconds - offset).checked_mul(1000)?;
    u64::try_from(utc_ms).ok()
}

/// `Z`, `+02:00` or `-0700`, as seconds east of UTC.
fn parse_zone(text: &str) -> Option<i64> {
    if text.eq_ignore_ascii_case("z") {
        return Some(0);
    }
    let sign = match text.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let (hours, rest) = take_number(&text[1..], 2)?;
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let (minutes, rest) = take_number(rest, 2)?;
    if !rest.is_empty() || hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (i64::from(hours) * 3600 + i64::from(minutes) * 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-10T12:00:00Z
    const NOON: u64 = 1_794_312_000_000;

    #[test]
    fn day_counts_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for days in [
            -1, 0, 58, 59, 60, 365, 11_016, 11_017, 20_402, 20_767, 60_000,
        ] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn formats_utc_to_the_second() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(NOON), "2026-11-10T12:00:00Z");
        assert_eq!(rfc3339_utc(NOON + 3_723_999), "2026-11-10T13:02:03Z");
        // A leap day.
        assert_eq!(rfc3339_utc(1_709_164_800_000), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn plain_dates_start_at_local_midnight() {
        let utc = parse_when("2026-11-10", NOON, 0).unwrap();
        assert_eq!(rfc3339_utc(utc), "2026-11-10T00:00:00Z");
        // Two hours east: local midnight is 22:00 UTC the day before.
        let east = parse_when("2026-11-10", NOON, 7200).unwrap();
        assert_eq!(rfc3339_utc(east), "2026-11-09T22:00:00Z");
        // Eight hours west.
        let west = parse_when("2026-11-10", NOON, -8 * 3600).unwrap();
        assert_eq!(rfc3339_utc(west), "2026-11-10T08:00:00Z");
    }

    #[test]
    fn times_and_zones() {
        let at = |text: &str| parse_when(text, NOON, 3600).map(rfc3339_utc);
        assert_eq!(at("2026-11-10T14:30").unwrap(), "2026-11-10T13:30:00Z");
        assert_eq!(at("2026-11-10 14:30:05").unwrap(), "2026-11-10T13:30:05Z");
        assert_eq!(at("2026-11-10T14:30:05Z").unwrap(), "2026-11-10T14:30:05Z");
        assert_eq!(
            at("2026-11-10T14:30:05.250+02:00").unwrap(),
            "2026-11-10T12:30:05Z"
        );
        assert_eq!(at("2026-11-10T14:30-0700").unwrap(), "2026-11-10T21:30:00Z");
    }

    #[test]
    fn relative_forms_count_back_from_now() {
        assert_eq!(parse_when("now", NOON, 0), Some(NOON));
        assert_eq!(parse_when("36h", NOON, 0), Some(NOON - 36 * 3_600_000));
        assert_eq!(parse_when("7d", NOON, 0), Some(NOON - 7 * DAY_MS));
        assert_eq!(parse_when("2W", NOON, 0), Some(NOON - 14 * DAY_MS));
        assert_eq!(
            parse_when("today", NOON, 0).map(rfc3339_utc).unwrap(),
            "2026-11-10T00:00:00Z"
        );
        assert_eq!(
            parse_when("yesterday", NOON, 0).map(rfc3339_utc).unwrap(),
            "2026-11-09T00:00:00Z"
        );
        // Thirteen hours east it is already the 11th.
        assert_eq!(
            parse_when("today", NOON, 13 * 3600)
                .map(rfc3339_utc)
                .unwrap(),
            "2026-11-10T11:00:00Z"
        );
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [
            "",
            "tomorrow",
            "2026",
            "2026-11",
            "2026-13-01",
            "2026-02-30",
            "2025-02-29",
            "2026-11-10T",
            "2026-11-10T25:00",
            "2026-11-10T10:61",
            "2026-11-10T10:00:00.",
            "2026-11-10T10:00+25:00",
            "2026-11-10x",
            "10/11/2026",
            "7",
            "d",
            "-7d",
            "7m",
            "1969-12-31",
        ] {
            assert_eq!(parse_when(bad, NOON, 0), None, "{bad:?}");
        }
    }
}
