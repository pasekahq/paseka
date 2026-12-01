//! The logical day of an entry (ADR-0133 section 5, as nutrition): local wall time from the host's
//! offset, the day boundary `day_start`, dates as `YYYY-MM-DD`, and the ISO 8601 week, Monday to
//! Sunday (ADR-0147 section 6).

/// When an entry happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    /// Unix seconds.
    pub at: i64,
    /// Local `YYYY-MM-DD HH:MM`.
    pub local: String,
    /// The logical day.
    pub day: String,
}

/// How far in the future an `at` may lie (a clock that runs a little ahead).
const FUTURE_SLACK: i64 = 600;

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

/// When an entry named `at` (`HH:MM`, `YYYY-MM-DD HH:MM` or `YYYY-MM-DDTHH:MM` local) happened,
/// given the host's `now`, `utc_offset` and `day_start`; `now` when `at` is none. A bare time
/// later than now is yesterday's.
///
/// # Errors
/// `at` is malformed or in the future.
pub fn when(at: Option<&str>, now: i64, utc_offset: i64, day_start: i64) -> Result<When, String> {
    let local_now = now + utc_offset;
    let local = match at.map(str::trim) {
        None | Some("") => local_now,
        Some(text) => {
            let (date_part, time_part) = match text.split_once([' ', 'T']) {
                Some((d, t)) => (Some(d), t),
                None => (None, text),
            };
            let secs = parse_hhmm(time_part)
                .ok_or_else(|| format!("at {text:?} is not HH:MM or YYYY-MM-DD HH:MM"))?;
            if let Some(d) = date_part {
                parse_date(d).ok_or_else(|| format!("at {text:?} has no valid date"))? * 86_400
                    + secs
            } else {
                let today = local_now.div_euclid(86_400) * 86_400 + secs;
                if today > local_now + FUTURE_SLACK {
                    today - 86_400
                } else {
                    today
                }
            }
        }
    };
    if local > local_now + FUTURE_SLACK {
        return Err(format!("at {} is in the future", local_text(local)));
    }
    Ok(When {
        at: local - utc_offset,
        local: local_text(local),
        day: day_of_local(local, day_start),
    })
}

/// The weekday of a day count since 1970-01-01, Monday 0 to Sunday 6 (1970-01-01 was a Thursday).
pub fn weekday(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// The Monday of the ISO 8601 week of a day count.
pub fn monday_of(days: i64) -> i64 {
    days - weekday(days)
}

/// The days `from..=to` as `YYYY-MM-DD`, oldest first; none when `to` is before `from`.
pub fn days_between(from: i64, to: i64) -> Vec<String> {
    (from..=to).map(date).collect()
}

/// A day as the owner reads it in a label: `30.11` or `11/30`.
pub fn short_day(days: i64, ru: bool) -> String {
    let text = date(days);
    let (m, d) = (&text[5..7], &text[8..10]);
    if ru {
        format!("{d}.{m}")
    } else {
        format!("{m}/{d}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(parse_date("2026-01-14"), Some(20_467));
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("26-01-14"), None);
    }

    #[test]
    fn a_record_before_the_day_start_belongs_to_the_previous_day() {
        // 2026-01-15 09:00 UTC, day start 02:00.
        let now = days_from_civil(2026, 1, 15) * 86_400 + 9 * 3600;
        let w = when(Some("2026-01-15 01:30"), now, 0, 7200).unwrap();
        assert_eq!(w.day, "2026-01-14");
        assert_eq!(w.local, "2026-01-15 01:30");
        let w = when(Some("08:15"), now, 0, 7200).unwrap();
        assert_eq!(w.day, "2026-01-15");
        let w = when(Some("23:00"), now, 0, 7200).unwrap();
        assert_eq!(w.local, "2026-01-14 23:00");
        assert!(when(Some("2026-01-16 08:00"), now, 0, 0).is_err());
        assert!(when(Some("8:15"), now, 0, 0).is_err());
        let w = when(None, now, 3 * 3600, 0).unwrap();
        assert_eq!((w.at, w.local.as_str()), (now, "2026-01-15 12:00"));
    }

    #[test]
    fn a_week_runs_from_monday_to_sunday() {
        // 2026-11-30 is a Monday, 2026-12-06 a Sunday.
        let monday = parse_date("2026-11-30").unwrap();
        assert_eq!(weekday(monday), 0);
        assert_eq!(monday_of(parse_date("2026-12-06").unwrap()), monday);
        assert_eq!(monday_of(parse_date("2026-12-07").unwrap()), monday + 7);
        assert_eq!(weekday(parse_date("1970-01-01").unwrap()), 3);
        assert_eq!(days_between(monday, monday + 2).len(), 3);
        assert_eq!(days_between(monday, monday - 1), Vec::<String>::new());
        assert_eq!(short_day(monday, true), "30.11");
        assert_eq!(short_day(monday, false), "11/30");
    }
}
