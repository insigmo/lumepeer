//! The free plan's daily session time on this machine, kept on disk
//! (ADR 0172).
//!
//! The actor says, on every turn that may have changed it, whether a session
//! the free plan counts is running; this keeps the count. It is written to
//! the process's own file every [`FREE_USAGE_COMMIT_SECS`] while one runs and
//! when the last one ends, so a restart loses at most that much and a crash
//! no more. Other processes on the same machine that run sessions — the
//! `LocalSystem` hosts of Windows beside the person's own client — keep files
//! of their own, which this one reads and adds in, counting nothing they
//! already counted ([`FreeDay`]).
//!
//! Nothing here is a secret or a decision anybody else trusts: a person who
//! deletes the file gets the day back, and the owner accepted that the device
//! counts for itself (ADR 0172).

use std::path::PathBuf;
use std::sync::Arc;

use lumepeer_core::constants::{FREE_DAILY_LIMIT_SECS, FREE_USAGE_COMMIT_SECS};
use lumepeer_core::free_day::{FreeDay, free_seconds_left};

/// File name of a process's own count, in whichever directory it keeps it.
pub const FREE_USAGE_FILE: &str = "free-usage";

/// A moment, as the free plan reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeMoment {
    /// Unix seconds.
    pub unix: u64,
    /// The local calendar day `unix` falls in, as `yyyymmdd`.
    pub day: u32,
}

/// Where the free plan reads the time from. The real clock in the
/// application, one a test moves by hand.
pub trait FreeClock: Send + Sync + std::fmt::Debug {
    /// Now.
    fn now(&self) -> FreeMoment;
}

/// The machine's own wall clock and time zone.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl FreeClock for SystemClock {
    fn now(&self) -> FreeMoment {
        let now = jiff::Zoned::now();
        let date = now.date();
        let day = u32::try_from(date.year()).unwrap_or(0) * 10_000
            + u32::try_from(date.month()).unwrap_or(0) * 100
            + u32::try_from(date.day()).unwrap_or(0);
        FreeMoment {
            unix: u64::try_from(now.timestamp().as_second()).unwrap_or(0),
            day,
        }
    }
}

/// Where a process keeps its count, which other counts on this machine it
/// adds in, and the clock it reads days by.
#[derive(Debug, Clone)]
pub struct FreeUsageFiles {
    /// This process's own count. `None` keeps it in memory for this run.
    pub own: Option<PathBuf>,
    /// Counts other processes on this machine write; read, never written.
    pub others: Vec<PathBuf>,
    /// The clock.
    pub clock: Arc<dyn FreeClock>,
}

impl FreeUsageFiles {
    /// Counts kept at `own`, adding in `others`, on the machine's clock.
    #[must_use]
    pub fn new(own: Option<PathBuf>, others: Vec<PathBuf>) -> Self {
        Self {
            own,
            others,
            clock: Arc::new(SystemClock),
        }
    }

    /// A count that lives only as long as this process, on the machine's
    /// clock.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::new(None, Vec::new())
    }
}

/// The free plan's daily allowance, as one process counts it.
#[derive(Debug)]
pub struct FreeAllowance {
    files: FreeUsageFiles,
    limit_secs: u64,
    /// This process's record.
    own: FreeDay,
    /// The other processes' records, as last read.
    others: Vec<FreeDay>,
    /// Wall clock of the last write, or of the last read of the others.
    last_commit: u64,
    /// Where the stretch not yet counted into `own` starts, while a counted
    /// session runs.
    running_since: Option<u64>,
}

impl FreeAllowance {
    /// Reads what this machine has counted today.
    #[must_use]
    pub fn open(files: FreeUsageFiles) -> Self {
        let now = files.clock.now();
        let own = files
            .own
            .as_ref()
            .and_then(|path| read(path))
            .unwrap_or_else(|| FreeDay::new(now.day));
        let mut allowance = Self {
            files,
            limit_secs: limit_secs(),
            own,
            others: Vec::new(),
            last_commit: now.unix,
            running_since: None,
        };
        allowance.read_others();
        allowance
    }

    /// What the clock says.
    #[must_use]
    pub fn now(&self) -> FreeMoment {
        self.files.clock.now()
    }

    /// Takes note of whether a counted session is running at `now`, writing
    /// the count down when it is due.
    pub fn observe(&mut self, counting: bool, now: FreeMoment) {
        match (self.running_since, counting) {
            (None, true) => {
                self.read_others();
                self.last_commit = now.unix;
                self.running_since = Some(now.unix);
            }
            (Some(_), true) => {
                if now.unix >= self.last_commit.saturating_add(FREE_USAGE_COMMIT_SECS)
                    || now.unix < self.last_commit
                    || now.day != self.own.day
                {
                    self.commit(now);
                }
            }
            (Some(_), false) => {
                self.commit(now);
                self.running_since = None;
            }
            (None, false) => {
                // Nothing runs here, but a host beside this process may be
                // counting: what is left today is read again now and then.
                if now.unix >= self.last_commit.saturating_add(FREE_USAGE_COMMIT_SECS)
                    || now.unix < self.last_commit
                {
                    self.read_others();
                    self.last_commit = now.unix;
                }
            }
        }
    }

    /// Seconds of session time counted today on this machine, up to `now`.
    #[must_use]
    pub fn used(&self, now: FreeMoment) -> u64 {
        let own = self.own.on(now.day);
        let others: Vec<FreeDay> = self.others.iter().map(|other| other.on(now.day)).collect();
        let watermark = others
            .iter()
            .map(|other| other.counted_until)
            .max()
            .unwrap_or(0);
        let pending = self
            .running_since
            .map_or(0, |since| own.uncounted(since, now.unix, watermark));
        others
            .iter()
            .fold(own.used_secs.saturating_add(pending), |sum, other| {
                sum.saturating_add(other.used_secs)
            })
    }

    /// Seconds of today's allowance left at `now`.
    #[must_use]
    pub fn seconds_left(&self, now: FreeMoment) -> u64 {
        free_seconds_left(self.used(now), self.limit_secs)
    }

    /// Counts the running stretch up to `now` and writes the record.
    fn commit(&mut self, now: FreeMoment) {
        self.read_others();
        let watermark = self
            .others
            .iter()
            .filter(|other| other.day == now.day)
            .map(|other| other.counted_until)
            .max()
            .unwrap_or(0);
        self.own = self.own.on(now.day);
        if let Some(since) = self.running_since {
            self.own.count(since, now.unix, watermark);
            self.running_since = Some(now.unix);
        }
        self.last_commit = now.unix;
        if let Some(path) = &self.files.own {
            write(path, &self.own);
        }
    }

    fn read_others(&mut self) {
        self.others = self
            .files
            .others
            .iter()
            .filter_map(|path| read(path))
            .collect();
    }
}

/// The day's allowance: [`FREE_DAILY_LIMIT_SECS`], or in a debug build only
/// whatever `LUMEPEER_E2E_FREE_LIMIT_SECS` says, so a live check on two
/// machines does not take two hours. A release build never reads it.
fn limit_secs() -> u64 {
    if cfg!(debug_assertions)
        && let Some(secs) = std::env::var("LUMEPEER_E2E_FREE_LIMIT_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
    {
        tracing::warn!(
            secs,
            "the free plan's daily allowance is shortened for testing"
        );
        return secs;
    }
    FREE_DAILY_LIMIT_SECS
}

/// Bytes of a record worth reading: one is a few dozen. A `LocalSystem` host
/// reads the person's own file, which they could point anywhere.
const RECORD_MAX_BYTES: u64 = 256;

fn read(path: &std::path::Path) -> Option<FreeDay> {
    use std::io::Read as _;

    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(RECORD_MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    FreeDay::parse(&text)
}

/// Writes `day` to `path` through a file beside it, so a reader never finds
/// half a record.
fn write(path: &std::path::Path, day: &FreeDay) {
    let staged = path.with_extension("new");
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&staged, day.render()))
        .and_then(|()| std::fs::rename(&staged, path));
    if let Err(error) = result {
        tracing::warn!(%error, path = %path.display(), "cannot write the free plan's count");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use std::sync::Mutex;

    use super::*;

    #[derive(Debug)]
    struct Hand(Mutex<FreeMoment>);

    impl FreeClock for Hand {
        fn now(&self) -> FreeMoment {
            *self.0.lock().unwrap()
        }
    }

    fn at(unix: u64, day: u32) -> FreeMoment {
        FreeMoment { unix, day }
    }

    fn files(own: Option<PathBuf>, others: Vec<PathBuf>) -> FreeUsageFiles {
        FreeUsageFiles {
            own,
            others,
            clock: Arc::new(Hand(Mutex::new(at(0, 1)))),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-free-usage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_restart_keeps_the_count_and_a_new_day_drops_it() {
        let dir = scratch("restart");
        let path = dir.join(FREE_USAGE_FILE);
        let mut first = FreeAllowance::open(files(Some(path.clone()), Vec::new()));
        first.observe(true, at(1_000, 1));
        first.observe(true, at(1_600, 1));
        first.observe(false, at(1_700, 1));
        assert_eq!(first.used(at(1_700, 1)), 700);

        let again = FreeAllowance::open(files(Some(path), Vec::new()));
        assert_eq!(again.used(at(2_000, 1)), 700, "a restart keeps the day");
        assert_eq!(again.used(at(90_000, 2)), 0, "the next day starts empty");
    }

    #[test]
    fn two_processes_count_a_shared_stretch_once() {
        let dir = scratch("shared");
        let client = dir.join("client");
        let host = dir.join("host");
        let mut a = FreeAllowance::open(files(Some(client.clone()), vec![host.clone()]));
        let mut b = FreeAllowance::open(files(Some(host), vec![client]));
        // Both run a session from 100 to 400.
        a.observe(true, at(100, 1));
        b.observe(true, at(100, 1));
        for t in (110..=400).step_by(10) {
            a.observe(true, at(t, 1));
            b.observe(true, at(t + 5, 1));
        }
        a.observe(false, at(400, 1));
        b.observe(false, at(405, 1));
        let used = a.used(at(500, 1));
        assert!(
            (300..=310).contains(&used),
            "counted {used}, wanted about 300"
        );
    }
}
