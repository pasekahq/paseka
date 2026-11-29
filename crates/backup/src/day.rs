//! The UTC day of a run, which decides the prune day and the sampled data check (ADR-0118
//! section 9).

use std::time::{SystemTime, UNIX_EPOCH};

/// The weekdays as `prune_weekday` names them, from Monday.
pub const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// A day in UTC as the count of days since 1970-01-01.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Day(i64);

impl Day {
    /// The UTC day of the system clock.
    ///
    /// # Errors
    /// The one line of a clock set before 1970.
    pub fn today() -> Result<Self, String> {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "paseka-backup: clock: the system time is before 1970".to_owned())?
            .as_secs();
        i64::try_from(secs / 86_400)
            .map(Self)
            .map_err(|_| "paseka-backup: clock: the system time is out of range".to_owned())
    }

    /// The day `year-month-day` of the proleptic Gregorian calendar; none when it does not exist.
    pub fn civil(year: i64, month: i64, day: i64) -> Option<Self> {
        let first = days_from_civil(year, month, 1);
        let next = if month == 12 {
            days_from_civil(year + 1, 1, 1)
        } else {
            days_from_civil(year, month + 1, 1)
        };
        ((1..=12).contains(&month) && day >= 1 && day <= next - first)
            .then(|| Self(first + day - 1))
    }

    /// The count of days since 1970-01-01.
    pub fn since_epoch(self) -> i64 {
        self.0
    }

    /// Its weekday as one of [`WEEKDAYS`].
    pub fn weekday(self) -> &'static str {
        WEEKDAYS[usize::try_from(self.monday_based()).unwrap_or_default()]
    }

    /// Its ISO 8601 week number, 1 to 53: the week of the year that holds its Thursday.
    pub fn iso_week(self) -> i64 {
        let thursday = self.0 - self.monday_based() + 3;
        (thursday - days_from_civil(year_of(thursday), 1, 1)) / 7 + 1
    }

    fn monday_based(self) -> i64 {
        (self.0 + 3).rem_euclid(7)
    }
}

/// The days since 1970-01-01 of `year-month-day` (H. Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year of the day `days` since 1970-01-01.
fn year_of(days: i64) -> i64 {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    yoe + era * 400 + i64::from(mp >= 10)
}
