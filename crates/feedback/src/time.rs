//! UTC days and hours of millisecond times (ADR-0131 section 6): the crate links no time zone
//! database, so every day it names is a UTC day.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds in a day.
pub const DAY_MS: i64 = 86_400_000;

/// The system clock in milliseconds since 1970, 0 before it.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The UTC day of `ms` as days since 1970-01-01.
pub fn day_of(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

/// The UTC hour of `ms`, 0 to 23.
pub fn hour_of(ms: i64) -> u64 {
    (ms.rem_euclid(DAY_MS) / 3_600_000) as u64
}

/// The UTC date `YYYY-MM-DD` of `ms`.
pub fn date_of(ms: i64) -> String {
    date_of_day(day_of(ms))
}

/// The date `YYYY-MM-DD` of the day `days` since 1970-01-01 (H. Hinnant's algorithm).
pub fn date_of_day(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The day since 1970-01-01 of a date `YYYY-MM-DD`; none for another shape.
pub fn day_of_date(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let (year, month, day): (i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// `ms` as `YYYY-MM-DD HH:MM UTC`.
pub fn stamp(ms: i64) -> String {
    let minutes = ms.rem_euclid(DAY_MS) / 60_000;
    format!(
        "{} {:02}:{:02} UTC",
        date_of(ms),
        minutes / 60,
        minutes % 60
    )
}

/// Seconds of a duration: an integer, or a string of digits with `s`, `min`, `m` or `h`.
pub fn duration_s(text: &str) -> Option<u64> {
    let text = text.trim();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &text[digits.len()..];
    let n: u64 = digits.trim().parse().ok()?;
    match unit {
        "" | "s" => Some(n),
        "m" | "min" => n.checked_mul(60),
        "h" => n.checked_mul(3600),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        for (days, date) in [
            (0, "1970-01-01"),
            (20_422, "2025-11-30"),
            (20_787, "2026-11-30"),
            (20_513, "2026-03-01"),
        ] {
            assert_eq!(date_of_day(days), date);
            assert_eq!(day_of_date(date), Some(days));
        }
        assert_eq!(day_of_date("2026-13-01"), None);
        assert_eq!(hour_of(DAY_MS + 3_600_000 * 5 + 1), 5);
        assert_eq!(stamp(DAY_MS + 61_000), "1970-01-02 00:01 UTC");
    }

    #[test]
    fn durations() {
        assert_eq!(duration_s("120"), Some(120));
        assert_eq!(duration_s("120s"), Some(120));
        assert_eq!(duration_s("15min"), Some(900));
        assert_eq!(duration_s("2h"), Some(7200));
        assert_eq!(duration_s("soon"), None);
    }
}
