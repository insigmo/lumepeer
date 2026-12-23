//! What a guest saw of the link, reported back to the host (ADR 0037).

use lumepeer_core::clock::{Duration, Instant};
use lumepeer_core::constants::{ABR_FEEDBACK_INTERVAL_MS, RTT_EWMA_ALPHA, RTT_MAX_PLAUSIBLE_MS};

/// Frames in a thousand, the unit loss is reported in.
const PERMILLE: u64 = 1_000;
/// Bits in a byte, for turning a byte count into a bitrate.
const BITS_PER_BYTE: u64 = 8;

/// Guest side: what the media receiver has to tell the actor, because it can
/// only be said on the *control* channel the actor alone owns (§11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaReport {
    /// What this receiver saw over the last `ABR_FEEDBACK_INTERVAL_MS`.
    /// `rtt_ms` is not in here: the media task has no round trip of its own
    /// to measure, and the actor already has the control channel's.
    Feedback {
        /// Share of frames the decoder could not turn into a picture, in
        /// permille.
        loss_permille: u16,
        /// Media bytes that arrived in the window, as kilobits per second.
        goodput_kbps: u32,
    },
    /// The decoder has nothing to decode against: it just started, or it
    /// failed on a frame that referenced one it never saw.
    KeyframeNeeded,
}

/// Guest side: what arrived over one [`ABR_FEEDBACK_INTERVAL_MS`] window.
///
/// Two numbers, and neither is guessed. `rd/media/1` is reliable and ordered,
/// so bytes are never dropped in transit — what a receiver *can* lose is a
/// frame it could not turn into a picture, and what it can *measure* is how
/// much arrived per second. Everything the host wants to know about this link,
/// it can only learn from these two (ADR 0037).
#[derive(Debug)]
pub struct ReceptionWindow {
    started: Instant,
    frames: u64,
    lost: u64,
    bytes: u64,
}

impl Default for ReceptionWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReceptionWindow {
    /// A window that starts now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            frames: 0,
            lost: 0,
            bytes: 0,
        }
    }

    /// One media payload arrived.
    pub fn received(&mut self, bytes: usize) {
        self.frames = self.frames.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes as u64);
    }

    /// One payload could not be turned into a picture.
    pub fn lost(&mut self) {
        self.lost = self.lost.saturating_add(1);
    }

    /// `count` frames sent as datagrams will not be shown: each was sent and
    /// lost, as far as the picture goes (ADR 0189).
    pub fn unshown(&mut self, count: u64) {
        self.frames = self.frames.saturating_add(count);
        self.lost = self.lost.saturating_add(count);
    }

    /// The report for this window, if it has run its course; starts the next
    /// window in the same call.
    pub fn due(&mut self) -> Option<MediaReport> {
        let elapsed = self.started.elapsed();
        if elapsed < Duration::from_millis(u64::from(ABR_FEEDBACK_INTERVAL_MS)) {
            return None;
        }
        let report = self.snapshot(elapsed);
        *self = Self::new();
        Some(report)
    }

    fn snapshot(&self, elapsed: Duration) -> MediaReport {
        // A window with no frames in it has no loss to report, which is
        // what `checked_div` returning `None` already says.
        let loss_permille = self
            .lost
            .saturating_mul(PERMILLE)
            .checked_div(self.frames)
            .map_or(0, |permille| u16::try_from(permille).unwrap_or(u16::MAX));
        let millis = u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let goodput_kbps =
            u32::try_from(self.bytes.saturating_mul(BITS_PER_BYTE) / millis).unwrap_or(u32::MAX);
        MediaReport::Feedback {
            loss_permille,
            goodput_kbps,
        }
    }
}

/// Blends one round-trip sample into the running average of [`RTT_EWMA_ALPHA`].
///
/// Pure, and separate from [`RttTracker`] so the smoothing can be checked
/// without a clock: this is the whole of what the constant means.
fn ewma_rtt(previous: Option<f32>, sample_ms: f32) -> f32 {
    previous.map_or(sample_ms, |previous| {
        previous + RTT_EWMA_ALPHA * (sample_ms - previous)
    })
}

/// One peer's control-channel round trip, measured by `Ping`/`Pong` (§9.1).
///
/// Not a liveness watchdog. QUIC and `RECONNECT_WINDOW_SECS` already decide
/// when a session is gone; a missing `Pong` here costs a measurement and
/// nothing else, which is why an unanswered ping is simply overwritten by the
/// next one.
#[derive(Debug, Default)]
pub struct RttTracker {
    /// The nonce this side is waiting on, and when it went out.
    outstanding: Option<(u64, Instant)>,
    /// Smoothed round trip in milliseconds; `None` until the first sample.
    smoothed_ms: Option<f32>,
}

impl RttTracker {
    /// Records that `nonce` has just gone out.
    pub fn sent(&mut self, nonce: u64) {
        self.outstanding = Some((nonce, Instant::now()));
    }

    /// Folds a returned nonce into the average, and returns the new value.
    ///
    /// `None` — and no change at all — for a nonce this side is not waiting
    /// on, and for a sample beyond [`RTT_MAX_PLAUSIBLE_MS`]. Both are silent:
    /// a peer echoing something else is not an error worth a log line, and a
    /// round trip that spans a suspended machine is not a measurement.
    pub fn pong(&mut self, nonce: u64) -> Option<u32> {
        let (expected, sent_at) = self.outstanding?;
        if nonce != expected {
            return None;
        }
        self.outstanding = None;
        let sample = u32::try_from(sent_at.elapsed().as_millis()).unwrap_or(u32::MAX);
        if sample > RTT_MAX_PLAUSIBLE_MS {
            return None;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a millisecond count under RTT_MAX_PLAUSIBLE_MS is exact in f32"
        )]
        let smoothed = ewma_rtt(self.smoothed_ms, sample as f32);
        self.smoothed_ms = Some(smoothed);
        self.smoothed()
    }

    /// The smoothed round trip, rounded to whole milliseconds.
    #[must_use]
    pub fn smoothed(&self) -> Option<u32> {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the average of non-negative samples under RTT_MAX_PLAUSIBLE_MS \
                      is non-negative and far inside u32"
        )]
        self.smoothed_ms.map(|ms| ms.round() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole of what `RTT_EWMA_ALPHA` means, checked without a clock.
    #[test]
    fn the_first_sample_is_the_average_and_later_ones_are_blended_into_it() {
        assert!((ewma_rtt(None, 100.0) - 100.0).abs() < f32::EPSILON);
        // One quarter of the way from 100 to 200 at an alpha of 0.25.
        let blended = ewma_rtt(Some(100.0), 200.0);
        assert!(
            (blended - (100.0 + RTT_EWMA_ALPHA * 100.0)).abs() < 0.01,
            "smoothing did not follow RTT_EWMA_ALPHA: {blended}"
        );
        // A steady link converges on its own value rather than drifting.
        let mut average = 50.0;
        for _ in 0..64 {
            average = ewma_rtt(Some(average), 50.0);
        }
        assert!((average - 50.0).abs() < 0.01);
    }

    /// A round trip is only a round trip for the nonce this side is waiting
    /// on. Anything else — a stale echo, a value the peer made up — is not a
    /// measurement, and must neither be counted nor treated as an error.
    #[test]
    fn a_foreign_nonce_is_ignored_without_disturbing_the_average() {
        let mut tracker = RttTracker::default();
        tracker.sent(7);
        assert_eq!(tracker.pong(9), None, "a foreign nonce must not measure");
        assert_eq!(tracker.smoothed(), None, "and must not produce an average");
        // The outstanding ping is still outstanding: the right answer still
        // works after the wrong one.
        assert!(tracker.pong(7).is_some());
        let after_the_real_one = tracker.smoothed();
        assert!(after_the_real_one.is_some());
        // And a second echo of an already-answered nonce changes nothing.
        assert_eq!(tracker.pong(7), None);
        assert_eq!(tracker.smoothed(), after_the_real_one);
    }

    /// A `Pong` for a ping that was never sent is the same non-event.
    #[test]
    fn a_pong_nobody_asked_for_measures_nothing() {
        let mut tracker = RttTracker::default();
        assert_eq!(tracker.pong(1), None);
        assert_eq!(tracker.smoothed(), None);
    }
}
