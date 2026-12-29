//! The logical day in the owner's zone: which day a moment belongs to, when the next one begins and
//! when the clock reads a time of it. A day begins at `engine.day_start` of a local date and has 23
//! or 25 hours, in some zones another number, when the clocks change, so every bound is a local date and time read in the zone,
//! never a step of 86,400 s.

use paseka_civil::Zone;

use super::{Host, date_of_days};

/// The first and the last Unix time whose wall time in `zone` is `local` seconds since the epoch:
/// two when the clock goes back over it, else one; the change of the clock itself when it skips
/// that wall time.
fn readings(zone: &Zone, local: i64) -> (i64, i64) {
    let one = local - zone.offset_at(local - 86_400);
    let other = local - zone.offset_at(local + 86_400);
    let (mut before, mut from) = (one.min(other), one.max(other));
    let reads = |t: i64| t + zone.offset_at(t) == local;
    match (reads(before), reads(from)) {
        (true, true) => (before, from),
        (true, false) => (before, before),
        (false, true) => (from, from),
        (false, false) => {
            // The clock is short of `local` at `before` and past it at `from`.
            while from - before > 1 {
                let middle = before + (from - before) / 2;
                if middle + zone.offset_at(middle) < local {
                    before = middle;
                } else {
                    from = middle;
                }
            }
            (from, from)
        }
    }
}

impl Host {
    /// The logical day of Unix time `t` as days since the epoch: the local date of
    /// `t - engine.day_start`.
    fn day_number(&self, t: i64) -> i64 {
        let start = i64::from(self.settings.day_start) * 60;
        (t + self.zone.offset_at(t) - start).div_euclid(86_400)
    }

    /// The logical day of Unix time `t`.
    pub fn day_of(&self, t: i64) -> String {
        date_of_days(self.day_number(t))
    }

    /// The logical day before that of Unix time `t`.
    pub(super) fn day_before_that_of(&self, t: i64) -> String {
        date_of_days(self.day_number(t) - 1)
    }

    /// The first Unix time after `t` at which a new logical day begins.
    pub fn next_boundary(&self, t: i64) -> i64 {
        let start = i64::from(self.settings.day_start) * 60;
        let (first, last) = readings(&self.zone, (self.day_number(t) + 1) * 86_400 + start);
        // Where the clock goes back over `day_start`, the day begins twice and `t` may lie between.
        if first > t { first } else { last.max(t + 1) }
    }

    /// The Unix time at which the logical day of `t` began.
    pub(super) fn day_begin(&self, t: i64) -> i64 {
        self.time_of(self.settings.day_start.into(), t)
    }

    /// The first time after `now` that `at` gives for a later logical day than that of `now`; none
    /// when it gives none.
    pub fn next_day_at(&self, now: i64, at: impl Fn(i64) -> Option<i64>) -> Option<i64> {
        let mut day = self.next_boundary(now);
        loop {
            // In an hour the clock reads twice the next day's time may have passed already.
            match at(day)? {
                time if time > now => return Some(time),
                _ => day = self.next_boundary(day),
            }
        }
    }

    /// The first Unix time at which the clock reads `minutes` after midnight in the logical day of
    /// `t`: before `engine.day_start` it is a time of the next date. A time the clock skips is the
    /// moment it skips it.
    pub fn time_of(&self, minutes: i64, t: i64) -> i64 {
        let next_date = i64::from(minutes < i64::from(self.settings.day_start));
        let date = self.day_number(t) + next_date;
        readings(&self.zone, date * 86_400 + minutes * 60).0
    }
}
