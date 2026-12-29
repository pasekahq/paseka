//! How many refusals of uids off the policy are audited one by one (ADR-0073 section 5): any local
//! user may connect, so without a bound a loop of connects would grow the audit file for ever.

use std::time::{Duration, Instant, SystemTime};

/// Refusals of one uid that get their own audit line in one window; the rest are counted.
pub const LINES: u64 = 10;
/// The window of the daemon.
pub const WINDOW: Duration = Duration::from_secs(60);
/// Uids counted apart at once; those past them share one count, which bounds the memory and the
/// lines a minute also for a user who holds many uids.
const UIDS: usize = 64;

/// The refusals of one uid since its first in this window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Burst {
    /// The uid; none for the shared count and for a peer without credentials.
    pub uid: Option<u32>,
    /// When the window began, for the audit line.
    pub since: SystemTime,
    /// Refusals without a line of their own.
    pub unlisted: u64,
    listed: u64,
    ends: Instant,
}

/// The windows open now; used by the accept thread alone.
#[derive(Debug)]
pub struct Refusals {
    window: Duration,
    open: Vec<Burst>,
}

impl Refusals {
    /// No refusal yet, counted over `window`.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            open: Vec::new(),
        }
    }

    /// Counts a refusal of `uid` at `now`; whether it gets its own audit line.
    pub fn admit(&mut self, uid: Option<u32>, now: Instant) -> bool {
        let apart = self.open.iter().filter(|b| b.uid.is_some()).count();
        let known = self.open.iter().any(|b| b.uid == uid);
        let uid = uid.filter(|_| known || apart < UIDS);
        let at = self.open.iter().position(|b| b.uid == uid);
        let at = at.unwrap_or_else(|| {
            self.open.push(Burst {
                uid,
                since: SystemTime::now(),
                unlisted: 0,
                listed: 0,
                ends: now + self.window,
            });
            self.open.len() - 1
        });
        let burst = &mut self.open[at];
        if burst.listed < LINES {
            burst.listed += 1;
            true
        } else {
            burst.unlisted += 1;
            false
        }
    }

    /// Closes the windows that ended by `now`; those that hold unlisted refusals, each due one
    /// audit line.
    pub fn ended(&mut self, now: Instant) -> Vec<Burst> {
        let mut due = Vec::new();
        self.open.retain(|b| {
            let over = b.ends <= now;
            if over && b.unlisted > 0 {
                due.push(b.clone());
            }
            !over
        });
        due
    }

    /// When the next window with unlisted refusals ends; none when no line is due, so that an
    /// idle daemon does not wake up.
    pub fn next_due(&self) -> Option<Instant> {
        let unlisted = self.open.iter().filter(|b| b.unlisted > 0);
        unlisted.map(|b| b.ends).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 10;

    fn counts(due: &[Burst]) -> Vec<(Option<u32>, u64)> {
        due.iter().map(|b| (b.uid, b.unlisted)).collect()
    }

    #[test]
    fn a_uid_gets_its_lines_and_then_one_count_a_window() {
        let mut r = Refusals::new(WINDOW);
        let start = Instant::now();
        let listed = (0..50).filter(|_| r.admit(Some(7), start)).count();
        assert_eq!(listed, LIMIT);
        assert!(r.admit(Some(8), start), "another uid has its own lines");
        assert_eq!(r.next_due(), Some(start + WINDOW));
        let before = start + WINDOW.checked_sub(Duration::from_millis(1)).unwrap();
        assert_eq!(r.ended(before), []);
        assert_eq!(counts(&r.ended(start + WINDOW)), [(Some(7), 40)]);
        assert_eq!(r.next_due(), None);
        assert!(r.admit(Some(7), start + WINDOW), "a new window");
    }

    #[test]
    fn a_refusal_that_has_its_line_wakes_nobody() {
        let mut r = Refusals::new(WINDOW);
        let start = Instant::now();
        assert!(r.admit(Some(7), start));
        assert_eq!(r.next_due(), None);
        assert_eq!(r.ended(start + WINDOW), []);
        assert_eq!(r.open, []);
    }

    #[test]
    fn uids_past_the_most_counted_apart_share_one_count() {
        let mut r = Refusals::new(WINDOW);
        let start = Instant::now();
        let most = u32::try_from(UIDS).unwrap();
        let listed = (0..most + 100)
            .filter(|uid| r.admit(Some(*uid), start))
            .count();
        assert_eq!(listed, UIDS + LIMIT);
        assert_eq!(r.open.len(), UIDS + 1);
        assert!(
            r.admit(Some(0), start),
            "a uid already counted keeps its own"
        );
        assert_eq!(counts(&r.ended(start + WINDOW)), [(None, 90)]);
    }
}
