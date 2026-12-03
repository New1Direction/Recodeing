//! Schedules: wake a bot with a prompt at set times, in a named time zone.
//!
//! Specs are deliberately small: `every 30m`, `every 6h`, `daily 09:00`, `weekdays 09:00`,
//! `weekly mon 09:00`. A schedule that was due while Recodeing was closed follows its catch-up
//! setting: `skip` moves on to the next time, `run_once` fires once and then moves on (never a
//! burst of every missed occurrence).

use crate::db::{immediate, now_ms};
use crate::error::{BotsError, Result};
use crate::model::Bot;
use crate::store::events;
use crate::store::triggers::{self as store, Schedule};
use jiff::civil::Weekday;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use rusqlite::Connection;

/// An occurrence later than this after its time counts as missed (Recodeing was closed).
pub const MISSED_AFTER_MS: i64 = 5 * 60 * 1000;
const MIN_EVERY_MINUTES: i64 = 5;

/// A parsed schedule spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spec {
    Every { minutes: i64 },
    Daily { hour: i8, minute: i8 },
    Weekdays { hour: i8, minute: i8 },
    Weekly { day: Weekday, hour: i8, minute: i8 },
}

fn parse_time(text: &str) -> Result<(i8, i8)> {
    let (h, m) = text
        .split_once(':')
        .ok_or_else(|| BotsError::invalid(format!("time `{text}` must be HH:MM")))?;
    let hour: i8 = h
        .parse()
        .map_err(|_| BotsError::invalid(format!("hour `{h}`")))?;
    let minute: i8 = m
        .parse()
        .map_err(|_| BotsError::invalid(format!("minute `{m}`")))?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) {
        return Err(BotsError::invalid(format!("time `{text}` is out of range")));
    }
    Ok((hour, minute))
}

fn parse_day(text: &str) -> Result<Weekday> {
    Ok(
        match text.to_ascii_lowercase().get(..3).unwrap_or_default() {
            "mon" => Weekday::Monday,
            "tue" => Weekday::Tuesday,
            "wed" => Weekday::Wednesday,
            "thu" => Weekday::Thursday,
            "fri" => Weekday::Friday,
            "sat" => Weekday::Saturday,
            "sun" => Weekday::Sunday,
            _ => return Err(BotsError::invalid(format!("day `{text}`"))),
        },
    )
}

pub fn parse(spec: &str) -> Result<Spec> {
    let words: Vec<&str> = spec.split_whitespace().collect();
    match words.as_slice() {
        ["every", amount] => {
            let (number, unit) = amount.split_at(amount.len().saturating_sub(1));
            let n: i64 = number
                .parse()
                .map_err(|_| BotsError::invalid(format!("interval `{amount}`")))?;
            let minutes = match unit {
                "m" => n,
                "h" => n * 60,
                _ => return Err(BotsError::invalid("an interval ends in m or h")),
            };
            if minutes < MIN_EVERY_MINUTES {
                return Err(BotsError::invalid(format!(
                    "the shortest interval is {MIN_EVERY_MINUTES} minutes"
                )));
            }
            Ok(Spec::Every { minutes })
        }
        ["daily", time] => parse_time(time).map(|(hour, minute)| Spec::Daily { hour, minute }),
        ["weekdays", time] => {
            parse_time(time).map(|(hour, minute)| Spec::Weekdays { hour, minute })
        }
        ["weekly", day, time] => {
            let day = parse_day(day)?;
            parse_time(time).map(|(hour, minute)| Spec::Weekly { day, hour, minute })
        }
        _ => Err(BotsError::invalid(format!(
            "schedule `{spec}`: use `every 30m`, `daily 09:00`, `weekdays 09:00` or `weekly mon 09:00`"
        ))),
    }
}

pub fn time_zone(name: &str) -> Result<TimeZone> {
    TimeZone::get(name).map_err(|e| BotsError::invalid(format!("time zone `{name}`: {e}")))
}

fn matches_day(spec: Spec, zoned: &Zoned) -> bool {
    match spec {
        Spec::Daily { .. } | Spec::Every { .. } => true,
        Spec::Weekdays { .. } => !matches!(zoned.weekday(), Weekday::Saturday | Weekday::Sunday),
        Spec::Weekly { day, .. } => zoned.weekday() == day,
    }
}

/// The first occurrence strictly after `after_ms`.
pub fn next_after(spec: Spec, tz: &TimeZone, after_ms: i64) -> Result<i64> {
    let after =
        Timestamp::from_millisecond(after_ms).map_err(|e| BotsError::invalid(e.to_string()))?;
    let (hour, minute) = match spec {
        Spec::Every { minutes } => return Ok(after_ms + minutes * 60_000),
        Spec::Daily { hour, minute }
        | Spec::Weekdays { hour, minute }
        | Spec::Weekly { hour, minute, .. } => (hour, minute),
    };
    let mut date = after.to_zoned(tz.clone()).date();
    for _ in 0..9 {
        let candidate = date
            .at(hour, minute, 0, 0)
            .to_zoned(tz.clone())
            .map_err(|e| BotsError::invalid(e.to_string()))?;
        if candidate.timestamp() > after && matches_day(spec, &candidate) {
            return Ok(candidate.timestamp().as_millisecond());
        }
        date = date
            .tomorrow()
            .map_err(|e| BotsError::invalid(e.to_string()))?;
    }
    Err(BotsError::invalid("no next occurrence within a week"))
}

/// Create a schedule; its first run is the next occurrence after now.
pub fn create(
    conn: &Connection,
    bot_id: &str,
    label: &str,
    spec: &str,
    timezone: &str,
    catch_up: &str,
    prompt: &str,
) -> Result<Schedule> {
    let parsed = parse(spec)?;
    let tz = time_zone(timezone)?;
    let next = next_after(parsed, &tz, now_ms())?;
    store::create_schedule(
        conn,
        bot_id,
        label,
        spec.trim(),
        timezone,
        catch_up,
        prompt,
        next,
    )
}

/// Pause or resume. Resuming starts from the next occurrence after now, so a long pause does not
/// count as missed runs.
pub fn set_paused(conn: &Connection, id: &str, paused: bool) -> Result<Schedule> {
    let schedule = store::get_schedule(conn, id)?;
    let next = if paused {
        None
    } else {
        let tz = time_zone(&schedule.timezone)?;
        Some(next_after(parse(&schedule.spec)?, &tz, now_ms())?)
    };
    store::set_schedule_paused(conn, id, paused, next)?;
    store::get_schedule(conn, id)
}

/// Fire every due schedule of an active bot.
pub fn fire_due(conn: &mut Connection, bot: &Bot, now: i64) -> Result<()> {
    for schedule in store::list_schedules(conn, Some(&bot.id))? {
        if schedule.paused || schedule.next_at_ms > now {
            continue;
        }
        let tz = time_zone(&schedule.timezone)?;
        let next = next_after(parse(&schedule.spec)?, &tz, now)?;
        let missed = now - schedule.next_at_ms > MISSED_AFTER_MS;
        if missed && schedule.catch_up == "skip" {
            if store::advance_schedule(
                conn,
                &schedule.id,
                schedule.next_at_ms,
                next,
                None,
                "skipped: missed while Recodeing was closed",
            )? {
                let text = format!(
                    "Skipped the scheduled run \"{}\" that was due while Recodeing was closed.",
                    schedule.label
                );
                events::append(
                    conn,
                    &events::NewEvent {
                        bot_id: &bot.id,
                        kind: "schedule_skipped",
                        actor: "schedule",
                        text: &text,
                        ..events::NewEvent::default()
                    },
                )?;
            }
            continue;
        }
        let status = if missed {
            "fired late (catch-up)"
        } else {
            "fired"
        };
        immediate(conn, |tx| {
            if !store::advance_schedule(
                tx,
                &schedule.id,
                schedule.next_at_ms,
                next,
                Some(now),
                status,
            )? {
                return Ok(());
            }
            let text = format!("Scheduled run \"{}\": {}", schedule.label, schedule.prompt);
            events::append(
                tx,
                &events::NewEvent {
                    bot_id: &bot.id,
                    kind: "schedule_fired",
                    actor: "schedule",
                    text: &text,
                    data: Some(
                        serde_json::json!({"schedule": schedule.id, "due_at_ms": schedule.next_at_ms}),
                    ),
                    ..events::NewEvent::default()
                },
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(text: &str) -> i64 {
        text.parse::<Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn parses_specs_and_refuses_bad_ones() {
        assert_eq!(parse("every 30m").unwrap(), Spec::Every { minutes: 30 });
        assert_eq!(parse("every 2h").unwrap(), Spec::Every { minutes: 120 });
        assert!(parse("every 1m").is_err());
        assert!(parse("daily 25:00").is_err());
        assert!(parse("hourly").is_err());
        assert!(matches!(
            parse("weekly fri 17:30").unwrap(),
            Spec::Weekly {
                day: Weekday::Friday,
                ..
            }
        ));
    }

    #[test]
    fn next_occurrence_respects_the_time_zone() {
        let tz = time_zone("America/Denver").unwrap();
        // 2026-12-03 15:00 UTC is 08:00 in Denver (UTC-7): the next 09:00 is the same day.
        let next = next_after(
            parse("daily 09:00").unwrap(),
            &tz,
            ms("2026-12-03T15:00:00Z"),
        )
        .unwrap();
        assert_eq!(next, ms("2026-12-03T16:00:00Z"));
        // 2026-12-05 is a Saturday: weekdays skip to Monday the 7th.
        let next = next_after(
            parse("weekdays 09:00").unwrap(),
            &tz,
            ms("2026-12-05T17:00:00Z"),
        )
        .unwrap();
        assert_eq!(next, ms("2026-12-07T16:00:00Z"));
        assert!(time_zone("Mars/Base").is_err());
    }
}
