//! Scheduling helpers: daily wall-clock time, idle detection thresholds and
//! missed-run bookkeeping. All persisted instants are UTC; display is local.

use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Utc};

use crate::error::{CoreError, Result};

/// Parse `HH:MM` into a wall-clock time.
pub fn parse_hhmm(value: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M")
        .map_err(|_| CoreError::invalid(format!("expected HH:MM, got {value:?}")))
}

/// Next local instant at or after `now` matching `hhmm` (today or tomorrow).
pub fn next_daily_run(now: DateTime<Local>, hhmm: &str) -> Result<DateTime<Local>> {
    let time = parse_hhmm(hhmm)?;
    let today = now.date_naive().and_time(time);
    let candidate = match Local.from_local_datetime(&today).single() {
        Some(value) => value,
        // A nonexistent local time (DST gap) moves forward one hour.
        None => Local
            .from_local_datetime(&(today + Duration::hours(1)))
            .single()
            .ok_or_else(|| CoreError::invalid("local time does not exist and cannot be shifted"))?,
    };
    if candidate > now {
        Ok(candidate)
    } else {
        let tomorrow = (now + Duration::days(1)).date_naive().and_time(time);
        Local
            .from_local_datetime(&tomorrow)
            .single()
            .ok_or_else(|| CoreError::invalid("tomorrow's local time is ambiguous"))
    }
}

/// The most recent scheduled instant that is not in the future.
pub fn previous_daily_run(now: DateTime<Local>, hhmm: &str) -> Result<DateTime<Local>> {
    let time = parse_hhmm(hhmm)?;
    let today = now.date_naive().and_time(time);
    let candidate = Local
        .from_local_datetime(&today)
        .single()
        .unwrap_or_else(|| now - Duration::days(1));
    if candidate <= now {
        Ok(candidate)
    } else {
        let yesterday = (now - Duration::days(1)).date_naive().and_time(time);
        Ok(Local
            .from_local_datetime(&yesterday)
            .single()
            .unwrap_or_else(|| now - Duration::days(2)))
    }
}

/// True when a scheduled run was missed since the last successful scan.
///
/// A missed period is coalesced into exactly one catch-up run, matching the
/// plan requirement that shutdown/sleep/logout produces one backfill.
pub fn should_catch_up(
    last_success: Option<DateTime<Utc>>,
    now: DateTime<Local>,
    hhmm: &str,
) -> Result<bool> {
    let Some(last) = last_success else {
        return Ok(true);
    };
    let scheduled = previous_daily_run(now, hhmm)?;
    Ok(last < scheduled.with_timezone(&Utc))
}

/// Local midnight marker used to guarantee one scheduled run per calendar day.
pub fn scheduled_day_key(instant: DateTime<Local>) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        instant.year(),
        instant.month(),
        instant.day()
    )
}

/// Seconds left until the next run, clamped for UI countdowns.
pub fn seconds_until(target: DateTime<Local>, now: DateTime<Local>) -> i64 {
    (target - now).num_seconds().max(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    fn local(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .expect("valid local time")
    }

    #[test]
    fn rejects_bad_clock_strings() {
        assert!(parse_hhmm("25:00").is_err());
        assert!(parse_hhmm("23:00").is_ok());
        assert_eq!(parse_hhmm("23:00").expect("time").hour(), 23);
    }

    #[test]
    fn next_run_is_today_when_still_ahead() {
        let now = local(2026, 12, 1, 8, 0);
        let next = next_daily_run(now, "23:00").expect("next");
        assert_eq!(scheduled_day_key(next), "2026-12-01");
        assert_eq!(next.hour(), 23);
    }

    #[test]
    fn next_run_rolls_to_tomorrow_when_passed() {
        let now = local(2026, 12, 1, 23, 30);
        let next = next_daily_run(now, "23:00").expect("next");
        assert_eq!(scheduled_day_key(next), "2026-12-02");
    }

    #[test]
    fn missed_run_triggers_one_catch_up() {
        let now = local(2026, 12, 2, 9, 0);
        let last_success = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
        assert!(should_catch_up(Some(last_success), now, "23:00").expect("catch up"));

        let fresh = Utc.with_ymd_and_hms(2026, 12, 1, 23, 30, 0).unwrap();
        assert!(!should_catch_up(Some(fresh), now, "23:00").expect("no catch up"));
    }

    #[test]
    fn first_ever_run_counts_as_catch_up() {
        let now = local(2026, 12, 1, 9, 0);
        assert!(should_catch_up(None, now, "23:00").expect("catch up"));
    }
}
