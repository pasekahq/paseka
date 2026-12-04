//! Dates and the logical day (ADR-0133 section 5, as nutrition and activity): `YYYY-MM-DD`, local
//! wall time from the host's offset and the day boundary `day_start`.

/// Days since 1970-01-01 of a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day count since 1970-01-01 as `YYYY-MM-DD`.
pub fn date(days: i64) -> String {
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

/// The day count of `YYYY-MM-DD`.
pub fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    (date(days) == text).then_some(days)
}

/// Seconds after midnight of `HH:MM`.
pub fn parse_hhmm(text: &str) -> Option<i64> {
    let (h, m) = text.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 3600 + m * 60)
}

fn local_text(local: i64) -> String {
    let secs = local.rem_euclid(86_400);
    format!(
        "{} {:02}:{:02}",
        date(local.div_euclid(86_400)),
        secs / 3600,
        secs % 3600 / 60
    )
}

/// Local `YYYY-MM-DD HH:MM` of Unix time `at` at the UTC offset `offset`.
pub fn local_at(at: i64, offset: i64) -> String {
    local_text(at + offset)
}

/// The logical day of local wall time `local` (seconds since the epoch in local time).
pub fn day_of_local(local: i64, day_start: i64) -> String {
    date((local - day_start).div_euclid(86_400))
}

/// Seconds since the epoch of a wall time `YYYY-MM-DD?HH:MM:SS` read as if it were UTC.
pub fn seconds_of(wall: &str) -> Option<i64> {
    let days = parse_date(wall.get(..10)?)?;
    let hms = wall.get(11..19)?;
    let secs = parse_hhmm(hms.get(..5)?)? + hms.get(6..8)?.parse::<i64>().ok()?;
    Some(days * 86_400 + secs)
}

/// The logical day of a device's local start `YYYY-MM-DDTHH:MM:SS` under `day_start` (seconds
/// after midnight): a workout at 01:30 with the day starting at 02:00 belongs to the day before.
pub fn day_of_start(start_local: &str, day_start: i64) -> Option<String> {
    Some(day_of_local(seconds_of(start_local)?, day_start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workout_before_the_day_start_is_the_day_befores() {
        assert_eq!(
            day_of_start("2026-11-29T01:30:00", 7_200).as_deref(),
            Some("2026-11-28")
        );
        assert_eq!(
            day_of_start("2026-11-29T02:00:00", 7_200).as_deref(),
            Some("2026-11-29")
        );
        assert_eq!(day_of_start("2026-11-29", 0), None);
        assert_eq!(date(parse_date("2024-02-29").unwrap() + 1), "2024-03-01");
        assert_eq!(local_at(0, 7_200), "1970-01-01 02:00");
    }
}
