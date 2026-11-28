//! One device's count of the free plan's session time for one local day
//! (ADR 0172).
//!
//! The plan gives [`FREE_DAILY_LIMIT_SECS`] of sessions a day, counted by the
//! wall clock while at least one session runs, two at once counting once. This
//! is the record that count is kept in: the local calendar day it is for, the
//! seconds already counted that day, and the wall clock it is counted up to.
//!
//! The last of the three is what lets more than one process count into one
//! day without counting the same minute twice. Every process that runs
//! sessions keeps its own record and reads the others'; it counts a stretch
//! only from the later of where it last stopped and where any of the others
//! got to. Whichever writes first counts a shared minute; the next one finds
//! it already counted.
//!
//! Wall-clock time is the user's to change, and the owner accepted that
//! (ADR 0172): a clock wound back counts nothing, one wound forward counts
//! the jump.

use crate::constants::FREE_DAILY_LIMIT_SECS;

/// Version tag the record is written with.
const VERSION: &str = "v1";

/// The free plan's count for one local calendar day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeDay {
    /// The local calendar day, as `yyyymmdd`.
    pub day: u32,
    /// Seconds of session time counted that day.
    pub used_secs: u64,
    /// Unix seconds the count reaches: nothing at or before it is counted
    /// again, by this record's process or by another one that reads it.
    pub counted_until: u64,
}

impl FreeDay {
    /// A day nothing has been counted on yet.
    #[must_use]
    pub const fn new(day: u32) -> Self {
        Self {
            day,
            used_secs: 0,
            counted_until: 0,
        }
    }

    /// Reads a record written by [`Self::render`]; `None` for anything else,
    /// which the caller treats as a day with nothing counted.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split_ascii_whitespace();
        if fields.next()? != VERSION {
            return None;
        }
        let day = fields.next()?.parse().ok()?;
        let used_secs = fields.next()?.parse().ok()?;
        let counted_until = fields.next()?.parse().ok()?;
        if fields.next().is_some() {
            return None;
        }
        Some(Self {
            day,
            used_secs,
            counted_until,
        })
    }

    /// The record as one line of text.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{VERSION} {} {} {}\n",
            self.day, self.used_secs, self.counted_until
        )
    }

    /// This record as it stands on `day`: itself, or an empty one once the
    /// day it was for is over. A new day starts from nothing.
    #[must_use]
    pub const fn on(self, day: u32) -> Self {
        if self.day == day {
            self
        } else {
            Self::new(day)
        }
    }

    /// The seconds between `from` and `now` that nobody has counted yet, given
    /// that other records reach `watermark`.
    #[must_use]
    pub fn uncounted(&self, from: u64, now: u64, watermark: u64) -> u64 {
        now.saturating_sub(from.max(watermark).max(self.counted_until))
    }

    /// Counts the stretch from `from` to `now` into this record, less what a
    /// record reaching `watermark` already counted.
    pub fn count(&mut self, from: u64, now: u64, watermark: u64) {
        self.used_secs = self
            .used_secs
            .saturating_add(self.uncounted(from, now, watermark));
        self.counted_until = self.counted_until.max(now);
    }
}

/// Seconds of the day's free allowance left after `used`.
#[must_use]
pub const fn free_seconds_left(used: u64, limit: u64) -> u64 {
    limit.saturating_sub(used)
}

/// [`free_seconds_left`] against the plan's own limit.
#[must_use]
pub const fn free_seconds_left_today(used: u64) -> u64 {
    free_seconds_left(used, FREE_DAILY_LIMIT_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_back_what_was_written_and_nothing_else() {
        let day = FreeDay {
            day: 20_261_128,
            used_secs: 3_600,
            counted_until: 1_764_330_000,
        };
        assert_eq!(FreeDay::parse(&day.render()), Some(day));
        for junk in [
            "",
            "v1",
            "v2 20261128 1 2",
            "v1 20261128 1",
            "v1 a b c",
            "v1 1 2 3 4",
        ] {
            assert_eq!(FreeDay::parse(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn a_new_day_starts_from_nothing() {
        let mut day = FreeDay::new(20_261_128);
        day.count(100, 200, 0);
        assert_eq!(day.on(20_261_128).used_secs, 100);
        assert_eq!(day.on(20_261_129), FreeDay::new(20_261_129));
    }

    #[test]
    fn a_stretch_another_process_counted_is_not_counted_again() {
        // Two processes, each with a session from 100 to 200. The first writes
        // at 150 and 200, the second at 180 and 200, each reading the other's
        // record first.
        let mut first = FreeDay::new(1);
        let mut second = FreeDay::new(1);
        first.count(100, 150, second.counted_until);
        second.count(100, 180, first.counted_until);
        first.count(150, 200, second.counted_until);
        second.count(180, 200, first.counted_until);
        assert_eq!(first.used_secs + second.used_secs, 100, "the union, once");
    }

    #[test]
    fn a_clock_wound_back_counts_nothing() {
        let mut day = FreeDay::new(1);
        day.count(100, 200, 0);
        day.count(200, 50, 0);
        assert_eq!(day.used_secs, 100);
        assert_eq!(day.counted_until, 200);
    }

    #[test]
    fn the_allowance_runs_out_at_the_limit() {
        assert_eq!(free_seconds_left_today(0), FREE_DAILY_LIMIT_SECS);
        assert_eq!(free_seconds_left_today(FREE_DAILY_LIMIT_SECS), 0);
        assert_eq!(free_seconds_left_today(FREE_DAILY_LIMIT_SECS + 5), 0);
    }
}
