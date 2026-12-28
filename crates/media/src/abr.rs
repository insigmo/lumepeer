//! Adaptive quality controller (design doc §11; ADR 0015, ADR 0037).
//!
//! The guest reports what it received every `ABR_FEEDBACK_INTERVAL_MS`; the
//! host applies at most `ABR_ADJUST_MAX_RATE_PER_SEC` changes per second and
//! moves three knobs in a fixed order — bitrate first, then frame rate, then
//! picture scale — each inside its own floor from §14.
//!
//! The order is the decision, not an implementation detail: bits are the
//! cheapest thing to give up (the picture stays whole and current, it just
//! gets softer), frames are next (it stays whole and sharp, it just updates
//! less often), and pixels are last because a downscaled desktop is the one
//! degradation that can make text unreadable. Recovery walks the same ladder
//! back up in reverse, so a link that improves gets its resolution back before
//! it gets its bitrate back.

use std::time::{Duration, Instant};

use lumepeer_core::constants::{
    ABR_ADJUST_MAX_RATE_PER_SEC, ABR_FPS_STEP, ABR_GOODPUT_SHORTFALL_PERCENT, ABR_MAX_BITRATE_KBPS,
    ABR_MIN_BITRATE_KBPS, ABR_MIN_FPS, ABR_MIN_SCALE_PERCENT, ABR_SCALE_STEP_PERCENT,
    ENCODE_DEFAULT_BITRATE_KBPS, ENCODE_DEFAULT_FPS, SHARP_REFERENCE_FPS, SHARP_REFERENCE_PIXELS,
};

use crate::encode::VideoCodec;

/// Loss above which the controller halves the bitrate outright.
const HEAVY_LOSS: f32 = 0.05;
/// Loss above which the controller shaves the bitrate back gently.
const LIGHT_LOSS: f32 = 0.01;
/// Denominator of a percentage.
const PERCENT: u32 = 100;
/// Full scale: the captured picture at its own size.
pub const FULL_SCALE_PERCENT: u32 = 100;

/// Receiver feedback reported by the guest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReceiverFeedback {
    /// Fraction of frames lost since the previous report, 0.0..=1.0.
    pub loss: f32,
    /// Smoothed round trip time in milliseconds.
    pub rtt_ms: u32,
    /// Throughput the receiver actually observed, or 0 when it did not measure
    /// one — a report with nothing in it must not read as a link carrying
    /// nothing.
    pub goodput_kbps: u32,
    /// What the host actually put on the wire over the same window, or 0 when
    /// it did not measure that either.
    ///
    /// Filled in by the host from its own encoder output, never by the peer:
    /// it is the only thing that makes [`Self::goodput_kbps`] mean anything.
    /// Throughput below the target says nothing on its own — a still desktop
    /// legitimately encodes to a fraction of it — and only throughput below
    /// what was *offered* is the link saying it cannot carry the load.
    pub sent_kbps: u32,
}

/// The three knobs, as one target the encode loop applies together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityTarget {
    /// Encoder bitrate.
    pub bitrate_kbps: u32,
    /// Frames per second the capture loop paces itself at.
    pub fps: u8,
    /// Percentage of the captured picture's own size to encode;
    /// [`FULL_SCALE_PERCENT`] leaves it untouched.
    pub scale_percent: u32,
}

impl Default for QualityTarget {
    fn default() -> Self {
        Self {
            bitrate_kbps: ENCODE_DEFAULT_BITRATE_KBPS,
            fps: ENCODE_DEFAULT_FPS,
            scale_percent: FULL_SCALE_PERCENT,
        }
    }
}

/// The fixed target a guest's chosen quality preset means, or `None` when it
/// chose nothing (§11; ADR 0064, amending ADR 0037; D7,
/// docs/bugs/13-stream-resolution.md task 2).
///
/// A preset used to be a *ceiling* the adaptive ladder was free to sit below,
/// which sounded like the careful reading and was the wrong one: the two ends
/// then had a hand each on the same three knobs, and the picture drifted
/// between sharp and soft for the whole session no matter what the selector
/// said. Recovery climbs 5% of the bitrate per adjustment and degradation
/// takes 10% back, so on any link that is neither perfect nor plainly bad
/// the controller oscillates — and an oscillation is exactly what a person
/// sees as "the quality keeps changing by itself".
///
/// So a preset is a target, not a ceiling, and it pins all three knobs rather
/// than the one it names: a bitrate that walks while the scale is held still
/// is just as visible as a scale that walks. The cost is real and deliberate
/// — a link that genuinely cannot carry the chosen picture now stutters
/// instead of quietly softening, which is the trade a person makes when they
/// pick a preset by name. Nothing adapts on its own again until the guest
/// stops naming one.
///
/// `fps` is the frame rate the same preset names, already held under the
/// session's [`ceiling_fps`] by the caller (ADR 0136): the preset picks the
/// tradeoff between fewer, sharper frames and more, softer ones, because at a
/// pinned bitrate those are the only two ways to spend it.
///
/// `bitrate_kbps` is [`ENCODE_DEFAULT_BITRATE_KBPS`] for `balance` and
/// `performance`, and [`sharp_bitrate_kbps`] for `quality`, which spends more
/// bits instead of fewer frames (ADR 0187).
#[must_use]
pub fn pinned_target(manual_cap: Option<u32>, fps: u8, bitrate_kbps: u32) -> Option<QualityTarget> {
    manual_cap.map(|scale_percent| QualityTarget {
        bitrate_kbps,
        fps,
        scale_percent,
    })
}

/// The bitrate the `quality` preset pins for a `width`x`height` picture at
/// `fps` frames a second (§11; ADR 0187).
///
/// `reference_kbps` for a 1080p picture at 30, and as many bits for every
/// other frame as one of those got: the figure grows with the pixels and the
/// frames, so a 1080p picture at 60 gets twice it and one at 120 four times.
/// Never below `reference_kbps`, so no picture is given less than the preset
/// gave it before, and with no ceiling above (ADR 0188): the picture is
/// bounded by `MAX_STREAM_PIXELS` and the frames by the display, so every
/// frame keeps the reference budget however large and fast the stream. What
/// the link cannot carry, `LinkPressure` takes back (ADR 0144).
#[must_use]
pub fn sharp_bitrate_kbps(reference_kbps: u32, width: u32, height: u32, fps: u8) -> u32 {
    let scaled = u64::from(reference_kbps) * u64::from(width) * u64::from(height) * u64::from(fps)
        / (SHARP_REFERENCE_PIXELS * u64::from(SHARP_REFERENCE_FPS));
    u32::try_from(scaled)
        .unwrap_or(u32::MAX)
        .max(reference_kbps)
}

/// Bits an H.265 picture is given for every hundred the preset names
/// (ADR 0218): as many as the H.264 encoder it is compared with really spends.
/// At 150 its picture was still short of H.264's.
const H265_BITRATE_PERCENT: u32 = 200;
/// The most H.265's extra bits lift a preset to: what level 5.1 allows, the
/// level the guest's decoder is configured for.
const H265_BITRATE_LIFT_MAX_KBPS: u32 = 40_000;

/// `kbps` as a preset names it, for a picture encoded in `codec` (ADR 0190,
/// ADR 0218).
///
/// A preset's figure was chosen by looking at H.264, and the H.264 encoder it
/// was chosen on spends about twice what it is asked for. H.265 keeps to the
/// figure, so at the same one its picture came out worse. The guest's own
/// ceiling (ADR 0196) is applied after this, never lifted by it.
#[must_use]
pub fn codec_bitrate_kbps(codec: VideoCodec, kbps: u32) -> u32 {
    match codec {
        VideoCodec::H265 => (kbps.saturating_mul(H265_BITRATE_PERCENT) / 100)
            .min(H265_BITRATE_LIFT_MAX_KBPS)
            .max(kbps),
        VideoCodec::H264 | VideoCodec::Av1 => kbps,
    }
}

/// The frame rate a session runs at when nothing holds it back: the host
/// display's own refresh rate, whatever it is (§11; ADR 0136, ADR 0188).
/// Only the width of the figure bounds it: a panel past 255 Hz runs at 255.
///
/// The encoder is told this figure, and that is why it cannot simply be the
/// ceiling for everyone: a hardware encoder divides its bitrate by the frame
/// rate it was *told*, not by the one frames arrive at. Measured on the
/// reference machine's Media Foundation encoder, 60 frames a second declared
/// as 144 spent 3.5 of 8 Mbit/s — every frame 2.3 times softer than declared
/// as 60, on the 60 Hz panel most hosts have.
///
/// `None`, or a figure below [`ABR_MIN_FPS`] that no real panel reports, is a
/// display that could not say: [`ENCODE_DEFAULT_FPS`] then.
#[must_use]
pub fn ceiling_fps(refresh_hz: Option<u32>) -> u8 {
    refresh_hz
        .filter(|&hz| hz >= u32::from(ABR_MIN_FPS))
        .map_or(ENCODE_DEFAULT_FPS, |hz| u8::try_from(hz).unwrap_or(u8::MAX))
}

/// Which way the last feedback pushed the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pressure {
    /// The link cannot carry what is being sent.
    Down,
    /// The link is carrying it comfortably.
    Up,
}

/// Quality controller holding the current target.
#[derive(Debug)]
pub struct AbrController {
    target: QualityTarget,
    last_adjust: Option<Instant>,
    /// Where frame-rate recovery stops: this session's [`ceiling_fps`].
    max_fps: u8,
}

impl Default for AbrController {
    fn default() -> Self {
        Self::new()
    }
}

impl AbrController {
    /// Starts at the encoder defaults of §14 and the captured picture's own
    /// size.
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_fps(ENCODE_DEFAULT_FPS)
    }

    /// As [`Self::new`], for a session whose frame rate tops out at
    /// `max_fps` — its [`ceiling_fps`] — rather than at the default. The
    /// controller starts there and recovers back to there (ADR 0136).
    #[must_use]
    pub fn with_max_fps(max_fps: u8) -> Self {
        Self {
            target: QualityTarget {
                fps: max_fps,
                ..QualityTarget::default()
            },
            last_adjust: None,
            max_fps,
        }
    }

    /// The display under the session now refreshes at `max_fps` — its
    /// [`ceiling_fps`] — rather than at the rate the controller was built
    /// for (ADR 0188). Recovery stops there from now on, and a target above
    /// it comes down to it at once; a target below it climbs back as any
    /// recovery does. The moved target, or `None` when it stays.
    pub fn set_max_fps(&mut self, max_fps: u8) -> Option<QualityTarget> {
        let was = self.max_fps;
        let before = self.target.fps;
        self.max_fps = max_fps;
        if before > max_fps || before == was {
            self.target.fps = max_fps;
        }
        (self.target.fps != before).then_some(self.target)
    }

    /// Current bitrate target.
    #[must_use]
    pub const fn current_kbps(&self) -> u32 {
        self.target.bitrate_kbps
    }

    /// Current target across all three knobs.
    #[must_use]
    pub const fn target(&self) -> QualityTarget {
        self.target
    }

    /// Consumes feedback and returns the new target, or `None` when the change
    /// is rate-limited or nothing moved.
    ///
    /// A feedback frame whose loss is outside `0.0..=1.0` is not a
    /// measurement — it comes from an untrusted peer (§9.1) — and is dropped
    /// without touching the target or the rate-limit clock.
    pub fn on_feedback(&mut self, feedback: ReceiverFeedback) -> Option<QualityTarget> {
        if !(0.0..=1.0).contains(&feedback.loss) {
            return None;
        }
        let min_interval = Duration::from_secs(1) / ABR_ADJUST_MAX_RATE_PER_SEC;
        if self
            .last_adjust
            .is_some_and(|at| at.elapsed() < min_interval)
        {
            return None;
        }
        self.last_adjust = Some(Instant::now());

        let before = self.target;
        match self.pressure(feedback) {
            Pressure::Down => self.degrade(feedback),
            Pressure::Up => self.recover(),
        }
        (self.target != before).then_some(self.target)
    }

    /// Whether this feedback asks for less or allows more.
    ///
    /// Two independent signals, because `rd/media/1` is a reliable ordered
    /// stream and only one of them is ever available at a time. Loss is real
    /// content the guest's decoder could not reconstruct. Goodput below
    /// [`ABR_GOODPUT_SHORTFALL_PERCENT`] of what the host *offered* is the
    /// link saying it cannot carry the load.
    ///
    /// Offered, not targeted. The bitrate target is a ceiling, and a desktop
    /// that is not moving encodes to a small fraction of it: comparing arrival
    /// against the ceiling turned "there was nothing to send" into "the link
    /// is congested" on a link with no loss at all, and the ladder then walked
    /// all the way to its floor — 300 kbps, 10 fps and half of each axis — on
    /// an idle LAN session. Measured; the numbers are in
    /// docs/bugs/07-video-quality.md.
    fn pressure(&self, feedback: ReceiverFeedback) -> Pressure {
        if feedback.loss > LIGHT_LOSS {
            return Pressure::Down;
        }
        // The host cannot have offered more than the target, and a host that
        // did not measure its own output leaves the target as the only basis
        // there is.
        let offered = if feedback.sent_kbps > 0 {
            self.target.bitrate_kbps.min(feedback.sent_kbps)
        } else {
            self.target.bitrate_kbps
        };
        let floor = offered.saturating_mul(ABR_GOODPUT_SHORTFALL_PERCENT) / PERCENT;
        if feedback.goodput_kbps > 0 && feedback.goodput_kbps < floor {
            return Pressure::Down;
        }
        Pressure::Up
    }

    /// One rung down the ladder: bitrate, then frame rate, then scale.
    fn degrade(&mut self, feedback: ReceiverFeedback) {
        if self.target.bitrate_kbps > ABR_MIN_BITRATE_KBPS {
            let proposed = if feedback.loss > HEAVY_LOSS {
                self.target.bitrate_kbps / 2
            } else {
                self.target
                    .bitrate_kbps
                    .saturating_sub(self.target.bitrate_kbps / 10)
            };
            self.target.bitrate_kbps = proposed.clamp(ABR_MIN_BITRATE_KBPS, ABR_MAX_BITRATE_KBPS);
            return;
        }
        if self.target.fps > ABR_MIN_FPS {
            self.target.fps = self
                .target
                .fps
                .saturating_sub(ABR_FPS_STEP)
                .max(ABR_MIN_FPS);
            return;
        }
        if self.target.scale_percent > ABR_MIN_SCALE_PERCENT {
            self.target.scale_percent = self
                .target
                .scale_percent
                .saturating_sub(ABR_SCALE_STEP_PERCENT)
                .max(ABR_MIN_SCALE_PERCENT);
        }
        // Every knob is on its floor. §11 has no fourth one, and a picture
        // below these is indistinguishable from a session that is not working
        // at all — which is exactly what the floors exist to prevent.
    }

    /// One rung back up, in the reverse order: scale, then frame rate, then
    /// bitrate.
    fn recover(&mut self) {
        if self.target.scale_percent < FULL_SCALE_PERCENT {
            self.target.scale_percent = self
                .target
                .scale_percent
                .saturating_add(ABR_SCALE_STEP_PERCENT)
                .min(FULL_SCALE_PERCENT);
            return;
        }
        if self.target.fps < self.max_fps {
            self.target.fps = self
                .target
                .fps
                .saturating_add(ABR_FPS_STEP)
                .min(self.max_fps);
            return;
        }
        if self.target.bitrate_kbps < ABR_MAX_BITRATE_KBPS {
            self.target.bitrate_kbps = self
                .target
                .bitrate_kbps
                .saturating_add(self.target.bitrate_kbps / 20)
                .clamp(ABR_MIN_BITRATE_KBPS, ABR_MAX_BITRATE_KBPS);
        }
    }
}

/// How long [`EncodeSpeed`] and [`LinkPressure`] each measure before they
/// decide anything (ADR 0144).
const KEEP_UP_WINDOW: Duration = Duration::from_secs(1);

/// What one step of [`EncodeSpeed`] keeps of each side of the picture, in
/// percent: 85% of each axis is 72% of the pixels, and an encoder's time
/// follows the pixels.
const SPEED_STEP_PERCENT: u32 = 85;
/// Windows in a row the encoder misses the interval before the picture is
/// reduced: one slow second is a keyframe or a scene change, two are the
/// picture.
const SPEED_SLOW_WINDOWS: u32 = 2;
/// Windows in a row with room to spare before the picture is enlarged again.
/// Five times [`SPEED_SLOW_WINDOWS`], because each change of size is a
/// keyframe, and a film that alternates calm and busy scenes must not be
/// resized at every cut.
const SPEED_ROOM_WINDOWS: u32 = 10;
/// "Room to spare": the time the next step up is predicted to take, as a
/// percentage of the interval it has to fit.
const SPEED_ROOM_PERCENT: u32 = 80;
/// Share of a window, in percent, the encoder has to have been busy before
/// its frames count as too slow (ADR 0157). Below it the screen asked for
/// fewer frames than the encoder could make, and one slow frame among them —
/// a keyframe, the first frame after a still minute — was the whole mean.
const SPEED_BUSY_PERCENT: u32 = 60;
/// The preset frame rate at and below which [`defended_fps`] gives up a third
/// of the frames before any sharpness...
const SPEED_SHARP_FPS: u8 = 30;
/// ...and at and above which it gives up sharpness before any frame.
const SPEED_SMOOTH_FPS: u8 = 120;

/// The frame rate the encoder has to make before [`EncodeSpeed`] reduces the
/// picture, for a preset that asked for `asked` frames a second on a session
/// running at `rate` (ADR 0144).
///
/// The more frames a preset asks for, the more of them it keeps: 30 gives up
/// a third of them before it gives up any sharpness, `performance`'s 144
/// gives up sharpness before any frame, and `balance`'s 60 sits between.
/// `quality` is not measured here at all: it never reduces its picture
/// (ADR 0187). Never above `rate` — a host whose display makes 60 is not
/// held to 144 — and never under [`ABR_MIN_FPS`].
#[must_use]
pub fn defended_fps(asked: u8, rate: u8) -> u8 {
    let over = u32::from(asked.clamp(SPEED_SHARP_FPS, SPEED_SMOOTH_FPS) - SPEED_SHARP_FPS);
    let span = u32::from(SPEED_SMOOTH_FPS - SPEED_SHARP_FPS);
    // Two thirds at the sharp end, all of it at the smooth one, in thousandths.
    let share = 667 + 333 * over / span;
    let kept = u32::from(rate) * share / 1_000;
    u8::try_from(kept)
        .unwrap_or(rate)
        .clamp(ABR_MIN_FPS.min(rate), rate)
}

/// Reduces the picture while the encoder cannot make the frame rate, and
/// gives the size back once it can (ADR 0144).
///
/// [`AbrController`] answers the link, and a preset switches even that off;
/// nothing answered the host's own processor. A software encoder took
/// 40–60 ms for each 1080p frame of a film on a host with no hardware
/// encoder, and the `quality` preset kept asking it for 30 of them a second.
/// This measures what reducing and encoding actually take, a second at a
/// time, and lowers the share of the captured picture the encoder is handed
/// once two seconds in a row miss the interval.
#[derive(Debug)]
pub struct EncodeSpeed {
    /// When the current window started; `None` until its first frame.
    started: Option<Instant>,
    /// Reducing and encoding, summed over the window's frames.
    busy: Duration,
    /// Frames in the window.
    frames: u32,
    /// Windows in a row that missed the interval.
    slow: u32,
    /// Windows in a row that had room for the next step up.
    room: u32,
    /// The most of the captured picture's side the encoder is handed, in
    /// percent.
    cap_percent: u32,
}

impl Default for EncodeSpeed {
    fn default() -> Self {
        Self {
            started: None,
            busy: Duration::ZERO,
            frames: 0,
            slow: 0,
            room: 0,
            cap_percent: FULL_SCALE_PERCENT,
        }
    }
}

impl EncodeSpeed {
    /// The most of the captured picture's side, in percent, the encoder is
    /// handed now: [`FULL_SCALE_PERCENT`] while it keeps up.
    #[must_use]
    pub const fn cap_percent(&self) -> u32 {
        self.cap_percent
    }

    /// Forgets everything, the reduction included: a new preset is a new
    /// tradeoff, and is measured afresh.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// One frame took `took` to reduce and encode, at `picture_percent` of
    /// the captured picture's side, on a session that has to make a frame
    /// every `interval`. The new cap when this frame closed a window that
    /// moved it.
    pub fn frame(
        &mut self,
        now: Instant,
        took: Duration,
        picture_percent: u32,
        interval: Duration,
    ) -> Option<u32> {
        let started = *self.started.get_or_insert(now);
        self.busy = self.busy.saturating_add(took);
        self.frames = self.frames.saturating_add(1);
        let elapsed = now.saturating_duration_since(started);
        if elapsed < KEEP_UP_WINDOW {
            return None;
        }
        let busy = self.busy;
        let mean = busy / self.frames.max(1);
        self.started = None;
        self.busy = Duration::ZERO;
        self.frames = 0;
        // What was actually encoded, which a guest's smaller window can
        // already have made smaller than the cap: reducing from the cap would
        // spend steps that change nothing.
        let picture = picture_percent.clamp(1, self.cap_percent);

        // Slow only while the encoder is what holds the frames back: frames
        // that each take longer than the interval, and enough of them to
        // fill most of the window (ADR 0157). A mostly still desktop sends a
        // frame or three a second, and the mean of those is whichever one
        // was a keyframe: on a Mac VM a single 250 ms frame among them took
        // the picture down to half its size, where the encoder had been idle
        // for most of the second.
        if mean > interval && busy * PERCENT >= elapsed * SPEED_BUSY_PERCENT {
            self.room = 0;
            self.slow = self.slow.saturating_add(1);
            if self.slow < SPEED_SLOW_WINDOWS {
                return None;
            }
            self.slow = 0;
            let reduced = (picture * SPEED_STEP_PERCENT / PERCENT).max(ABR_MIN_SCALE_PERCENT);
            if reduced >= picture {
                // On the floor already; nothing smaller is readable.
                return None;
            }
            self.cap_percent = reduced;
            return Some(reduced);
        }
        self.slow = 0;
        if self.cap_percent >= FULL_SCALE_PERCENT {
            self.room = 0;
            return None;
        }
        let next = (self.cap_percent * PERCENT / SPEED_STEP_PERCENT).min(FULL_SCALE_PERCENT);
        // The encoder's time follows the pixels: the next step up costs
        // (next / now)² of this one.
        let predicted = mean.mul_f64((f64::from(next) / f64::from(picture)).powi(2));
        if predicted * PERCENT > interval * SPEED_ROOM_PERCENT {
            self.room = 0;
            return None;
        }
        self.room = self.room.saturating_add(1);
        if self.room < SPEED_ROOM_WINDOWS {
            return None;
        }
        self.room = 0;
        self.cap_percent = next;
        Some(next)
    }
}

/// Share of a window spent waiting on a queue in the link, in percent, at and
/// above which [`LinkPressure`] calls the window pressed; below it the window
/// is clear. Nothing in between: a share that was neither held a lowered
/// bitrate where it was for good (ADR 0191). Low, because a picture a tenth
/// wider than the link stands in a queue all the time it lasts.
const PRESSED_HELD_PERCENT: u32 = 10;
/// The same under frames too light to be what the link is stuck on
/// (ADR 0153): there the bitrate has nothing to do with the waiting, and only
/// a network that all but stopped is worth acting on.
const STALLED_HELD_PERCENT: u32 = 50;
/// Pressed windows in a row before the bitrate comes down: one is a Wi-Fi
/// hiccup that is over before anything could act on it, and lowering the
/// picture for it would cost seconds of softness to save nothing.
const PRESSED_WINDOWS: u32 = 2;
/// Clear windows in a row before the bitrate starts going back up, a step
/// each clear window after that.
const CLEAR_WINDOWS: u32 = 2;
/// Each step back up, in percent of the cap: from the floor to a preset's
/// 8 Mbit/s in nine steps, so about ten seconds of a clear link.
const RECOVERY_STEP_PERCENT: u32 = 150;
/// Share of what the cap allows one frame, in percent, at and above which a
/// window's frames were heavy enough to be what the link could not carry
/// (ADR 0153). A still desktop's frames are a few percent of it; a software
/// encoder that undershoots its target by two thirds still makes a third.
const HEAVY_FRAME_PERCENT: u64 = 25;
/// How long a stretch of delivery the link's width is read from (ADR 0191).
const DELIVERY_STRETCH: Duration = Duration::from_millis(250);
/// How much faster than the encoder makes the picture the link has to deliver
/// it in its best [`DELIVERY_STRETCH`], in percent, for the waiting not to be
/// about its width (ADR 0191). A link that is too narrow never gets there; one
/// that stopped for a moment delivers what it owed at once.
const WIDE_ENOUGH_PERCENT: u64 = 110;
/// What a link behind is given, in percent of what it was seen to carry: a
/// little less, so the queue in front of it drains (ADR 0191).
const CARRIED_PERCENT: u32 = 90;
/// Share of the bitrate the link last failed at, in percent, past which the
/// way back up goes by [`PROBE_STEP_PERCENT`] (ADR 0191).
const NEAR_FAILED_PERCENT: u32 = 85;
/// Each step back up near the bitrate the link last failed at, in percent of
/// the cap: a full step there is a queue every few seconds.
const PROBE_STEP_PERCENT: u32 = 110;
/// How far past the bitrate it last failed at, in percent of it, the link has
/// to carry the picture before that failure says nothing any more.
const OUTGROWN_PERCENT: u32 = 150;
/// Clear windows a step near the bitrate the link last failed at waits for at
/// first (ADR 0191).
const PROBE_WAIT_WINDOWS: u32 = CLEAR_WINDOWS;
/// The most clear windows such a step waits for. Each step that ends in the
/// link falling behind again doubles the wait up to here: on the real pair a
/// step every clear second found the same width every few seconds, 27-31 moves
/// of the cap a minute, and each one was a queue. Longer than this, and a
/// link that widened is not followed up for most of a minute (ADR 0191).
const PROBE_WAIT_MAX_WINDOWS: u32 = 16;
/// Windows back the link's best delivery is remembered, to tell an outage from
/// a width (ADR 0191).
const PROVEN_WINDOWS: usize = 10;
/// Share of the link's best delivery of the last [`PROVEN_WINDOWS`], in
/// percent, below which a window that fell behind was an outage and not a
/// width. On the real pair a short outage cut the cap to 1-3 Mbit/s on a link
/// that had carried 25-30 Mbit/s seconds before, and the way back then crept
/// up in small steps towards that "failure" for half a minute.
const OUTAGE_PERCENT: u32 = 50;
/// Windows that show a cut gained nothing, after which what the cuts took is
/// given back (ADR 0216): a queue is gone in the first one or two.
const FUTILE_WINDOWS: u32 = 4;
/// How many of those a clear window takes back. A link that is too narrow has
/// more clear windows than pressed ones once it is cut to its width.
const FUTILE_PER_CLEAR: u32 = 2;
/// Share of the bitrate the cuts started from, in percent, at and below which
/// a queue the bitrate made would be gone.
const FUTILE_BITRATE_PERCENT: u32 = 50;
/// Share of the waiting the cuts started from, in percent, at and above which
/// it is still the same waiting.
const FUTILE_HELD_PERCENT: u32 = 75;
/// Share of what was sent, in percent, the guest has to have received for the
/// link to be carrying the picture.
const CARRYING_PERCENT: u32 = 80;
/// The same from above: more than this is a queue on its way out.
const DRAINING_PERCENT: u32 = 130;
/// How fast the best quarter of a second may arrive, in percent of what was
/// sent, without a queue behind it. On the stand a link that drained one was at
/// 310 to 340, and a guest slow by itself at 116 to 170 (ADR 0218).
const DRAINING_BURST_PERCENT: u32 = 230;
/// How much of a window the waiting has to take, in percent of the waiting
/// that no bitrate changes, to be about the bitrate again.
const OVER_BACKGROUND_PERCENT: u32 = 150;
/// The most that asks for: a link that all but stopped is always pressed.
const OVER_BACKGROUND_MAX_PERCENT: u32 = 90;

/// Whether what was sent in a window arrived as it was sent: nothing stuck, and
/// no queue on its way out (ADR 0218).
fn steady(sent: u32, delivered: u32, fastest: u32) -> bool {
    let of_sent = |percent: u32| u64::from(sent) * u64::from(percent);
    let hundredfold = |kbps: u32| u64::from(kbps) * u64::from(PERCENT);
    sent > 0
        && (of_sent(CARRYING_PERCENT)..=of_sent(DRAINING_PERCENT)).contains(&hundredfold(delivered))
        && hundredfold(fastest) <= of_sent(DRAINING_BURST_PERCENT)
}

/// Why [`LinkPressure`] moved the bitrate, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkCause {
    /// The loop waited on the link, and the picture's frames were heavy
    /// enough to be what it could not carry.
    Behind,
    /// The loop waited on the link under frames too light to be the reason
    /// (ADR 0153).
    Stalled,
    /// The link kept up, and the bitrate is on its way back.
    Clear,
    /// The same, in small steps: the link failed near this bitrate before.
    Probing,
    /// No preset pins the bitrate any more: the cap is gone with it.
    Released,
    /// Cut after cut left the waiting as it was, so it was not the bitrate's:
    /// what they took is given back (ADR 0216).
    Futile,
}

/// One change of the bitrate by [`LinkPressure`], and what the window that
/// made it measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkMove {
    /// The bitrate to encode at from now on.
    pub kbps: u32,
    /// Why it moved.
    pub cause: LinkCause,
    /// Share of the window the loop waited on a queue in the link, in percent.
    pub held_percent: u32,
    /// What went to the link in the window.
    pub sent_kbps: u32,
    /// What the guest said it received in the window; what was sent, for a
    /// guest that says nothing.
    pub delivered_kbps: u32,
    /// The same over the best quarter of a second.
    pub fastest_kbps: u32,
}

/// Lowers the bitrate a preset pinned while the link cannot carry the
/// picture, and gives it back as the link recovers (ADR 0144).
///
/// A preset pins the whole quality target (ADR 0064), so nothing answered a
/// link that fell below it. ADR 0139 made the host wait for the guest instead
/// of queueing frames, which keeps every frame current — and on a link that
/// loses packets steadily a 25 KB frame took seconds to arrive, so the guest
/// saw the same picture for as long as the loss lasted. The waiting is the
/// signal, and what the guest received in the best quarter of a second is the
/// measure: the bitrate goes to a little less than the share of it that
/// arrived (ADR 0191). The best, because a link that keeps stopping for a
/// moment loses the same share of any bitrate, and lowering it by that share
/// again and again ended at the floor on a link with room for all of it.
///
/// On the way back the bitrate the link failed at is remembered, and passed in
/// small steps. A step of a half from just below it was a queue every few
/// seconds on every link narrower than the picture.
///
/// Only while the picture's frames are what the link is stuck on (ADR 0153).
/// A still desktop sends a few kilobits a second, and halving *that* threw a
/// preset's 8 Mbit/s to the floor on any two-second stall of the network: the
/// next thing the person did was a blur for the ten seconds the cap took to
/// come back, and smaller frames had relieved nothing. A stall under light
/// frames halves the cap itself, and no more.
#[derive(Debug, Default)]
pub struct LinkPressure {
    /// When the current window started; `None` until it is first asked.
    started: Option<Instant>,
    /// Time spent waiting on the link in the window.
    held: Duration,
    /// Bytes handed to the link in the window.
    bytes: u64,
    /// Frames handed to the link in the window.
    frames: u64,
    /// What the guest had received in all when the window started; `None`
    /// while it says nothing.
    delivered: Option<u64>,
    /// When the current [`DELIVERY_STRETCH`] started, and what the guest had
    /// received in all by then.
    stretch: Option<(Instant, u64)>,
    /// The fastest stretch that ended in the window.
    fastest_kbps: Option<u32>,
    /// The rate the encoder last produced at, had nothing held it back: what
    /// the delivered rate is compared with. An encoder misses its target by
    /// half in either direction, so the cap is not it.
    offered_kbps: Option<u64>,
    /// The bitrate the link last turned out to carry no more than.
    failed_kbps: Option<u32>,
    /// Clear windows the next step near [`Self::failed_kbps`] waits for; zero
    /// means [`PROBE_WAIT_WINDOWS`].
    probe_wait: u32,
    /// Whether the last move of the cap was such a step, and nothing since
    /// said whether the link carried it.
    probed: bool,
    /// The fastest delivery of each of the last [`PROVEN_WINDOWS`] windows.
    proven: [u32; PROVEN_WINDOWS],
    /// Where the next window's fastest delivery goes in [`Self::proven`].
    proven_next: usize,
    /// Whether a window of the current run of pressed ones carried heavy
    /// frames: then what was delivered is the measure of the link.
    heavy: bool,
    /// Pressed windows in a row.
    pressed: u32,
    /// Clear windows in a row.
    clear: u32,
    /// The bitrate the picture is held under, if any.
    cap_kbps: Option<u32>,
    /// What the cap took so far, while there is one.
    cuts: Option<Cuts>,
    /// Share of a window, in percent, spent waiting whatever the bitrate is:
    /// a guest that takes long over each frame, not a queue (ADR 0216).
    background_percent: u32,
    /// Windows in a row that waited less than half of that.
    without_background: usize,
}

/// The cuts since the picture was last under no cap. A clear window or a step
/// back up between them does not start over: with one now and then the
/// bitrate still ended at the floor (ADR 0216).
#[derive(Debug, Clone, Copy)]
struct Cuts {
    /// The bitrate before the first.
    from_kbps: u32,
    /// The least waiting that made one while the bitrate was still above half
    /// of that: what the lowered bitrate is compared with.
    held_percent: u32,
    /// Windows that showed the cuts gained nothing.
    futile: u32,
}

impl LinkPressure {
    /// The bitrate the picture is held under now, if any.
    #[must_use]
    pub const fn cap_kbps(&self) -> Option<u32> {
        self.cap_kbps
    }

    /// The loop waited `took` for a queue in the link.
    pub fn held(&mut self, took: Duration) {
        self.held = self.held.saturating_add(took);
    }

    /// One frame of `bytes` went to the link.
    pub fn sent(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes as u64);
        self.frames = self.frames.saturating_add(1);
    }

    /// Drops the cap and everything measured, for a session no preset pins
    /// any more: the adaptive controller has the bitrate then. Whether there
    /// was a cap to drop.
    pub fn release(&mut self) -> bool {
        let had = self.cap_kbps.is_some();
        *self = Self::default();
        had
    }

    /// Ends the current [`DELIVERY_STRETCH`] once it has run.
    fn note_delivery(&mut self, now: Instant, delivered: Option<u64>) {
        let Some(total) = delivered else {
            self.stretch = None;
            return;
        };
        let (from, before) = *self.stretch.get_or_insert((now, total));
        let took = now.saturating_duration_since(from);
        if took < DELIVERY_STRETCH {
            return;
        }
        let millis = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let kbps = total.saturating_sub(before).saturating_mul(8) / millis;
        self.fastest_kbps = self
            .fastest_kbps
            .max(Some(u32::try_from(kbps).unwrap_or(u32::MAX)));
        self.stretch = Some((now, total));
    }

    /// Closes the window once it has run, against the `ceiling_kbps` the
    /// preset pinned, on a picture paced at `fps`. The bitrate to encode at
    /// from now on, when the cap moved: the cap, or the ceiling once the cap
    /// is gone.
    ///
    /// `delivered` is every byte the guest has said it received so far, or
    /// `None` from a guest that says nothing.
    pub fn due(
        &mut self,
        now: Instant,
        ceiling_kbps: u32,
        fps: u8,
        delivered: Option<u64>,
    ) -> Option<LinkMove> {
        let started = *self.started.get_or_insert_with(|| {
            self.delivered = delivered;
            now
        });
        self.note_delivery(now, delivered);
        let elapsed = now.saturating_duration_since(started);
        if elapsed < KEEP_UP_WINDOW {
            return None;
        }
        let held = std::mem::take(&mut self.held);
        let bytes = std::mem::take(&mut self.bytes);
        let frames = std::mem::take(&mut self.frames);
        self.started = Some(now);
        let millis = u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let kbps = |bytes: u64| u32::try_from(bytes.saturating_mul(8) / millis).unwrap_or(u32::MAX);
        let sent_kbps = kbps(bytes);
        let before = std::mem::replace(&mut self.delivered, delivered);
        let delivered_kbps = match (before, delivered) {
            (Some(before), Some(total)) => kbps(total.saturating_sub(before)),
            _ => sent_kbps,
        };
        let fastest_kbps = self.fastest_kbps.take().unwrap_or(delivered_kbps);
        let proven_kbps = self.prove(fastest_kbps);
        let held_percent = u32::try_from(held.as_millis().saturating_mul(100) / u128::from(millis))
            .unwrap_or(u32::MAX);
        let moved = |kbps, cause| LinkMove {
            kbps,
            cause,
            held_percent,
            sent_kbps,
            delivered_kbps,
            fastest_kbps,
        };
        self.note_offer(bytes, frames, elapsed.saturating_sub(held), fps);

        let current = self
            .cap_kbps
            .map_or(ceiling_kbps, |cap| cap.min(ceiling_kbps));
        // What the cap allows one frame: kilobits a second are 125 bytes.
        let frame_budget = u64::from(current) * 125 / u64::from(fps.max(1));
        let heavy = frames > 0
            && bytes.saturating_mul(u64::from(PERCENT))
                >= frame_budget.saturating_mul(frames) * HEAVY_FRAME_PERCENT;
        let offered = self.offered_kbps.unwrap_or_else(|| u64::from(current));
        let wide_enough =
            heavy && u64::from(fastest_kbps) * u64::from(PERCENT) >= offered * WIDE_ENOUGH_PERCENT;

        let pressed_at = if heavy || self.heavy {
            PRESSED_HELD_PERCENT
        } else {
            STALLED_HELD_PERCENT
        };
        let pressed_at = pressed_at.max(self.over_background(held_percent));

        if held * PERCENT >= elapsed * pressed_at && !wide_enough {
            self.clear = 0;
            self.pressed = self.pressed.saturating_add(1);
            self.heavy |= heavy;
            if self.heavy
                && steady(sent_kbps, delivered_kbps, fastest_kbps)
                && let Some(from_kbps) = self.undo_futile(current, ceiling_kbps, held_percent)
            {
                return Some(moved(from_kbps, LinkCause::Futile));
            }
            if self.pressed < PRESSED_WINDOWS {
                return None;
            }
            let probed = std::mem::take(&mut self.probed);
            let (lowered, cause) = if self.heavy {
                let carried = u64::from(current) * u64::from(fastest_kbps) / offered;
                let carried = u32::try_from(carried).unwrap_or(u32::MAX).min(current);
                if fastest_kbps.saturating_mul(PERCENT) < proven_kbps.saturating_mul(OUTAGE_PERCENT)
                {
                    // An outage: the way back is a clear link's, as if nothing
                    // had failed. A link that really narrowed fails again
                    // once its old width is out of the window, and that
                    // failure is remembered.
                    self.failed_kbps = None;
                    self.probe_wait = 0;
                } else {
                    self.failed_at(carried, probed);
                }
                (
                    carried.saturating_mul(CARRIED_PERCENT) / PERCENT,
                    LinkCause::Behind,
                )
            } else {
                (current / 2, LinkCause::Stalled)
            };
            let lowered = lowered.max(ABR_MIN_BITRATE_KBPS);
            if lowered >= current {
                return None;
            }
            self.cut(current, lowered, held_percent);
            return Some(moved(lowered, cause));
        }
        self.pressed = 0;
        self.heavy = false;
        let Some(cap) = self.cap_kbps else {
            self.cuts = None;
            self.clear = 0;
            return None;
        };
        let (kbps, cause) = self.cleared(cap, ceiling_kbps)?;
        Some(moved(kbps, cause))
    }

    /// What the encoder made: `bytes` in `frames`, in the `free` part of the
    /// window that nothing held it back.
    fn note_offer(&mut self, bytes: u64, frames: u64, free: Duration, fps: u8) {
        if let Some(mean_frame) = bytes.checked_div(frames) {
            let free = u64::try_from(free.as_millis()).unwrap_or(u64::MAX).max(1);
            let full_rate = mean_frame.saturating_mul(u64::from(fps)) * 8 / 1_000;
            self.offered_kbps = Some((bytes.saturating_mul(8) / free).min(full_rate).max(1));
        }
    }

    /// One more cut, from `current` to `lowered`, for waiting `held_percent`
    /// of a window.
    fn cut(&mut self, current: u32, lowered: u32, held_percent: u32) {
        self.cap_kbps = Some(lowered);
        let cuts = self.cuts.get_or_insert(Cuts {
            from_kbps: current,
            held_percent,
            futile: 0,
        });
        if current > cuts.from_kbps / 2 {
            cuts.held_percent = cuts.held_percent.min(held_percent);
        }
    }

    /// The waiting, in percent of a window, past what no bitrate changes.
    /// Zero without any.
    fn over_background(&mut self, held_percent: u32) -> u32 {
        // Forgotten by halves once it is not seen any more, so a guest that got
        // faster is not waited for as if it had not.
        if held_percent.saturating_mul(2) >= self.background_percent {
            self.without_background = 0;
        } else {
            self.without_background += 1;
            if self.without_background >= PROVEN_WINDOWS {
                self.without_background = 0;
                self.background_percent /= 2;
            }
        }
        (self.background_percent * OVER_BACKGROUND_PERCENT / PERCENT)
            .min(OVER_BACKGROUND_MAX_PERCENT)
    }

    /// Gives back what the cuts took, if it took much of the
    /// bitrate and next to nothing of the waiting: a queue is the bitrate's and
    /// shrinks with it. The bitrate from now on, if so.
    fn undo_futile(&mut self, current: u32, ceiling: u32, held_percent: u32) -> Option<u32> {
        let cuts = self.cuts.as_mut()?;
        if current.saturating_mul(PERCENT) > cuts.from_kbps.saturating_mul(FUTILE_BITRATE_PERCENT)
            || held_percent.saturating_mul(PERCENT)
                < cuts.held_percent.saturating_mul(FUTILE_HELD_PERCENT)
        {
            return None;
        }
        cuts.futile += 1;
        if cuts.futile < FUTILE_WINDOWS {
            return None;
        }
        let cuts = *cuts;
        self.cuts = None;
        self.background_percent = held_percent.max(cuts.held_percent);
        self.failed_kbps = None;
        self.probe_wait = 0;
        self.probed = false;
        self.pressed = 0;
        self.cap_kbps = (cuts.from_kbps < ceiling).then_some(cuts.from_kbps);
        Some(cuts.from_kbps.min(ceiling))
    }

    /// One more clear window under `cap`: a step back up once enough of them
    /// ran.
    fn cleared(&mut self, cap: u32, ceiling_kbps: u32) -> Option<(u32, LinkCause)> {
        if let Some(cuts) = &mut self.cuts {
            cuts.futile = cuts.futile.saturating_sub(FUTILE_PER_CLEAR);
        }
        self.clear = self.clear.saturating_add(1);
        let needed = if self.near_failed(cap) {
            self.probe_wait()
        } else {
            CLEAR_WINDOWS
        };
        if self.clear < needed {
            return None;
        }
        let (kbps, cause) = self.raise(cap, ceiling_kbps);
        self.probed = cause == LinkCause::Probing;
        if self.probed {
            // Each step near the failure waits its whole wait again.
            self.clear = 0;
        }
        Some((kbps, cause))
    }

    /// Notes the window's `fastest` delivery; the best of the windows before.
    fn prove(&mut self, fastest: u32) -> u32 {
        let best = self.proven.iter().copied().max().unwrap_or(0);
        self.proven[self.proven_next] = fastest;
        self.proven_next = (self.proven_next + 1) % PROVEN_WINDOWS;
        best
    }

    /// The link turned out to carry no more than `carried`; `probed` says
    /// whether a step past its last failure is what found that out.
    fn failed_at(&mut self, carried: u32, probed: bool) {
        let previous = self.failed_kbps.replace(carried);
        let same_width = previous.is_some_and(|previous| {
            carried.saturating_mul(PERCENT) >= previous.saturating_mul(NEAR_FAILED_PERCENT)
        });
        // A step that found the same width again doubles the wait
        // before the next one. One that ended in a stall far below it
        // says nothing about the width and leaves the wait alone, and
        // a link that narrowed by itself starts over.
        self.probe_wait = match (probed, same_width) {
            (true, true) => self
                .probe_wait()
                .saturating_mul(2)
                .min(PROBE_WAIT_MAX_WINDOWS),
            (true, false) => self.probe_wait(),
            (false, _) => PROBE_WAIT_WINDOWS,
        };
    }

    /// Clear windows the next step near the failed bitrate waits for.
    fn probe_wait(&self) -> u32 {
        if self.probe_wait == 0 {
            PROBE_WAIT_WINDOWS
        } else {
            self.probe_wait
        }
    }

    /// Whether a full step from `cap` would come near the bitrate the link
    /// last failed at, once a failure it has outgrown is forgotten.
    fn near_failed(&mut self, cap: u32) -> bool {
        self.failed_kbps = self
            .failed_kbps
            .filter(|failed| cap <= failed.saturating_mul(OUTGROWN_PERCENT) / PERCENT);
        if self.failed_kbps.is_none() {
            self.probe_wait = 0;
        }
        self.failed_kbps.is_some_and(|failed| {
            cap.saturating_mul(RECOVERY_STEP_PERCENT) / PERCENT
                > failed.saturating_mul(NEAR_FAILED_PERCENT) / PERCENT
        })
    }

    /// One step of `cap` back towards `ceiling_kbps`: small near the bitrate
    /// the link last failed at (ADR 0191).
    fn raise(&mut self, cap: u32, ceiling_kbps: u32) -> (u32, LinkCause) {
        let step = |percent| cap.saturating_mul(percent) / PERCENT;
        let (raised, cause) = if self.near_failed(cap) {
            // A step that passed the old failure and held says the link has
            // room again: the next one waits half as long.
            if self.failed_kbps.is_some_and(|failed| cap > failed) {
                self.probe_wait = (self.probe_wait() / 2).max(PROBE_WAIT_WINDOWS);
            }
            (step(PROBE_STEP_PERCENT), LinkCause::Probing)
        } else {
            (step(RECOVERY_STEP_PERCENT), LinkCause::Clear)
        };
        self.cap_kbps = (raised < ceiling_kbps).then_some(raised);
        if self.cap_kbps.is_none() {
            self.failed_kbps = None;
            self.probe_wait = 0;
        }
        (raised.min(ceiling_kbps), cause)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, reason = "a failed assumption must fail the test")]

    use super::*;

    fn feedback(loss: f32) -> ReceiverFeedback {
        ReceiverFeedback {
            loss,
            rtt_ms: 30,
            goodput_kbps: 0,
            sent_kbps: 0,
        }
    }

    /// The rate limit is wall clock, so a test that wants a second decision
    /// without waiting takes the clock out of the way instead.
    fn allow_another_decision(abr: &mut AbrController) {
        abr.last_adjust = None;
    }

    #[test]
    fn heavy_loss_halves_and_stays_in_range() {
        let mut abr = AbrController::new();
        let target = abr.on_feedback(feedback(0.2)).expect("loss must adjust");
        assert_eq!(target.bitrate_kbps, ENCODE_DEFAULT_BITRATE_KBPS / 2);
        assert!(abr.current_kbps() >= ABR_MIN_BITRATE_KBPS);
        assert!(abr.current_kbps() <= ABR_MAX_BITRATE_KBPS);
    }

    /// The measured regression of docs/bugs/07-video-quality.md, task 2: a
    /// desktop nobody is touching, on a link with no loss and room to spare.
    ///
    /// The guest reports what actually arrived, which for a still screen is a
    /// fraction of the bitrate ceiling. Read against the ceiling that was
    /// congestion, and the ladder walked to its floor in about half a minute:
    /// 300 kbps, 10 fps, and half of each axis — a quarter of the pixels, on a
    /// LAN. Read against what the host actually sent, it is what it is: a
    /// quiet screen.
    #[test]
    fn a_still_screen_on_a_fast_link_is_not_congestion() {
        let mut abr = AbrController::new();
        for _ in 0..60 {
            allow_another_decision(&mut abr);
            abr.on_feedback(ReceiverFeedback {
                loss: 0.0,
                rtt_ms: 2,
                // Everything the host encoded arrived, and it was not much:
                // this is a desktop with a clock on it.
                goodput_kbps: 200,
                sent_kbps: 200,
            });
        }
        let target = abr.target();
        assert_eq!(
            target.scale_percent, FULL_SCALE_PERCENT,
            "the picture was downscaled on an idle LAN"
        );
        assert_eq!(
            target.fps, ENCODE_DEFAULT_FPS,
            "the frame rate was cut on an idle LAN"
        );
        assert!(
            target.bitrate_kbps >= ENCODE_DEFAULT_BITRATE_KBPS,
            "the ceiling fell below the default on an idle LAN: {}",
            target.bitrate_kbps
        );
    }

    /// And the signal still works: a link that really is dropping what the
    /// host offered gets the ladder it is there for.
    #[test]
    fn arrival_far_under_what_was_sent_is_still_congestion() {
        let mut abr = AbrController::new();
        for _ in 0..10 {
            allow_another_decision(&mut abr);
            abr.on_feedback(ReceiverFeedback {
                loss: 0.0,
                rtt_ms: 40,
                // A quarter of what went out came back reported.
                goodput_kbps: 1_000,
                sent_kbps: 4_000,
            });
        }
        assert!(
            abr.current_kbps() < ENCODE_DEFAULT_BITRATE_KBPS,
            "a link losing three quarters of the load was read as healthy"
        );
    }

    #[test]
    fn adjustments_are_rate_limited() {
        let mut abr = AbrController::new();
        assert!(abr.on_feedback(feedback(0.2)).is_some());
        assert!(abr.on_feedback(feedback(0.2)).is_none());
    }

    /// The order of the degradation is the decision ADR 0037 records: bitrate
    /// all the way to its floor, only then frame rate, only then scale — and
    /// never a knob out of turn.
    #[test]
    fn degradation_walks_bitrate_then_fps_then_scale() {
        let mut abr = AbrController::new();
        let mut seen_fps_move = false;
        let mut seen_scale_move = false;

        for _ in 0..64 {
            let before = abr.target();
            allow_another_decision(&mut abr);
            let Some(after) = abr.on_feedback(feedback(0.5)) else {
                break;
            };
            if after.fps != before.fps {
                assert_eq!(
                    before.bitrate_kbps, ABR_MIN_BITRATE_KBPS,
                    "frame rate moved while the bitrate still had room"
                );
                seen_fps_move = true;
            }
            if after.scale_percent != before.scale_percent {
                assert_eq!(
                    before.fps, ABR_MIN_FPS,
                    "scale moved while the frame rate still had room"
                );
                seen_scale_move = true;
            }
        }

        assert!(seen_fps_move, "the frame rate rung was never reached");
        assert!(seen_scale_move, "the scale rung was never reached");
        assert_eq!(abr.target().bitrate_kbps, ABR_MIN_BITRATE_KBPS);
        assert_eq!(abr.target().fps, ABR_MIN_FPS);
        assert_eq!(abr.target().scale_percent, ABR_MIN_SCALE_PERCENT);
    }

    /// The floors of §14 are where the controller stops: a picture below them
    /// is indistinguishable from no picture at all.
    #[test]
    fn the_floors_hold_however_bad_the_feedback_gets() {
        let mut abr = AbrController::new();
        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(1.0));
        }
        let target = abr.target();
        assert_eq!(target.bitrate_kbps, ABR_MIN_BITRATE_KBPS);
        assert_eq!(target.fps, ABR_MIN_FPS);
        assert_eq!(target.scale_percent, ABR_MIN_SCALE_PERCENT);
        allow_another_decision(&mut abr);
        assert!(
            abr.on_feedback(feedback(1.0)).is_none(),
            "there is nothing left to give"
        );
    }

    /// Recovery is the ladder in reverse: pixels come back first, bits last.
    #[test]
    fn recovery_walks_scale_then_fps_then_bitrate() {
        let mut abr = AbrController::new();
        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(1.0));
        }
        allow_another_decision(&mut abr);
        let first = abr
            .on_feedback(feedback(0.0))
            .expect("a clean link recovers");
        assert!(first.scale_percent > ABR_MIN_SCALE_PERCENT);
        assert_eq!(first.fps, ABR_MIN_FPS, "frames must wait for the pixels");
        assert_eq!(first.bitrate_kbps, ABR_MIN_BITRATE_KBPS);

        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(0.0));
        }
        let target = abr.target();
        assert_eq!(target.scale_percent, FULL_SCALE_PERCENT);
        assert_eq!(target.fps, ENCODE_DEFAULT_FPS);
        assert_eq!(target.bitrate_kbps, ABR_MAX_BITRATE_KBPS);
    }

    /// Goodput well under what was sent is the only congestion signal a
    /// reliable ordered stream can give, so it has to count on its own.
    #[test]
    fn goodput_far_under_what_was_sent_degrades_without_any_reported_loss() {
        let mut abr = AbrController::new();
        let starved = ReceiverFeedback {
            loss: 0.0,
            rtt_ms: 30,
            goodput_kbps: ENCODE_DEFAULT_BITRATE_KBPS / 10,
            sent_kbps: ENCODE_DEFAULT_BITRATE_KBPS,
        };
        let target = abr
            .on_feedback(starved)
            .expect("a starved link must adjust");
        assert!(target.bitrate_kbps < ENCODE_DEFAULT_BITRATE_KBPS);
    }

    /// A report with no goodput in it is a report that did not measure one,
    /// not a link carrying nothing: an idle screen must not read as
    /// congestion.
    #[test]
    fn an_unmeasured_goodput_never_reads_as_congestion() {
        let mut abr = AbrController::new();
        let target = abr
            .on_feedback(feedback(0.0))
            .expect("a clean link with no measurement still recovers");
        assert!(target.bitrate_kbps > ENCODE_DEFAULT_BITRATE_KBPS);
    }

    /// The numbers come from a peer that has proven nothing about them (§9.1):
    /// out of range means "drop this frame of feedback", never "believe it"
    /// and never a panic.
    #[test]
    fn feedback_outside_the_loss_contract_is_dropped_whole() {
        for nonsense in [-0.5f32, 1.5, f32::NAN, f32::INFINITY] {
            let mut abr = AbrController::new();
            assert!(abr.on_feedback(feedback(nonsense)).is_none());
            assert_eq!(abr.target(), QualityTarget::default());
            // The dropped frame must not have spent the rate-limit budget
            // either, or a peer could mute adaptation by sending garbage.
            assert!(abr.on_feedback(feedback(0.5)).is_some());
        }
    }

    /// D7, docs/bugs/13-stream-resolution.md task 2: the guest's chosen
    /// preset is the picture, exactly, on a link with room to spare and on
    /// one without.
    #[test]
    fn a_named_preset_is_the_whole_target() {
        for scale in [ABR_MIN_SCALE_PERCENT, 67, FULL_SCALE_PERCENT] {
            let pinned =
                pinned_target(Some(scale), ENCODE_DEFAULT_FPS, ENCODE_DEFAULT_BITRATE_KBPS)
                    .expect("a named preset pins");
            assert_eq!(pinned.scale_percent, scale);
        }
    }

    /// And it pins the other two knobs as well: a bitrate walking under a
    /// held scale is the same flicker by another name
    /// (docs/bugs/07-video-quality.md). The frame rate it pins is the one
    /// the preset names, not a constant (ADR 0136), and so is the bitrate
    /// (ADR 0187).
    #[test]
    fn a_named_preset_pins_the_bitrate_and_frame_rate_too() {
        for fps in [30, ENCODE_DEFAULT_FPS, 144, u8::MAX] {
            for kbps in [ENCODE_DEFAULT_BITRATE_KBPS, 64_000, 480_000] {
                let pinned = pinned_target(Some(50), fps, kbps).expect("a named preset pins");
                assert_eq!(pinned.bitrate_kbps, kbps);
                assert_eq!(pinned.fps, fps);
            }
        }
    }

    /// ADR 0187: the `quality` preset gives every frame the bits a 1080p
    /// frame at 30 got, so its bitrate follows the frames and the pixels.
    #[test]
    fn the_sharp_bitrate_follows_the_frames_and_the_pixels() {
        let reference = ENCODE_DEFAULT_BITRATE_KBPS;
        for (width, height, fps, kbps) in [
            (1920, 1080, 30, 8_000),
            (1920, 1080, 60, 16_000),
            (1920, 1080, 120, 32_000),
            (1920, 1080, 144, 38_400),
            (2560, 1440, 60, 28_444),
            (3840, 2160, 30, 32_000),
            (1920, 1080, 240, 64_000),
            (3840, 2160, 60, 64_000),
            // No ceiling any more (ADR 0188): the 4K and 5K frames keep the
            // reference budget at every rate.
            (3840, 2160, 144, 153_600),
            (5120, 2880, u8::MAX, 483_555),
        ] {
            assert_eq!(
                sharp_bitrate_kbps(reference, width, height, fps),
                kbps,
                "{width}x{height} at {fps}"
            );
        }
    }

    /// ADR 0187: a picture smaller than 1080p, or a session slower than 30,
    /// is never given less than the preset gave every picture before.
    #[test]
    fn the_sharp_bitrate_never_falls_below_the_reference() {
        let reference = ENCODE_DEFAULT_BITRATE_KBPS;
        assert_eq!(sharp_bitrate_kbps(reference, 1366, 768, 30), reference);
        assert_eq!(
            sharp_bitrate_kbps(reference, 1920, 1080, ABR_MIN_FPS),
            reference
        );
        assert_eq!(sharp_bitrate_kbps(reference, 1280, 720, 30), reference);
        // The same screen at 144 is past the reference again.
        assert_eq!(sharp_bitrate_kbps(reference, 1366, 768, 144), 19_427);
    }

    /// ADR 0190: H.265 is asked for more than the preset's figure, up to what
    /// its level allows and never less than the figure itself.
    #[test]
    fn h265_gets_more_bits_than_the_preset_names() {
        for (named, given) in [
            (8_000, 16_000),
            (16_000, 32_000),
            (32_000, 40_000),
            (64_000, 64_000),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(codec_bitrate_kbps(VideoCodec::H265, named), given);
            assert_eq!(codec_bitrate_kbps(VideoCodec::H264, named), named);
            assert_eq!(codec_bitrate_kbps(VideoCodec::Av1, named), named);
        }
    }

    /// No preset at all: nothing is pinned and the adaptive controller is
    /// the whole answer, as it always was.
    #[test]
    fn no_preset_pins_nothing() {
        assert_eq!(
            pinned_target(None, ENCODE_DEFAULT_FPS, ENCODE_DEFAULT_BITRATE_KBPS),
            None
        );
    }

    /// ADR 0188: the display's refresh rate is the ceiling and nothing sits
    /// above it but the width of the figure; a display that cannot say gets
    /// the default rather than a guess.
    #[test]
    fn the_ceiling_is_the_display_refresh_and_nothing_else() {
        for (refresh_hz, expected) in [
            (Some(30), 30),
            (Some(60), 60),
            (Some(75), 75),
            (Some(144), 144),
            (Some(165), 165),
            (Some(240), 240),
            (Some(360), u8::MAX),
            (None, ENCODE_DEFAULT_FPS),
            // Windows' "hardware default" answers; no panel refreshes this slowly.
            (Some(0), ENCODE_DEFAULT_FPS),
            (Some(1), ENCODE_DEFAULT_FPS),
        ] {
            assert_eq!(ceiling_fps(refresh_hz), expected, "refresh {refresh_hz:?}");
        }
    }

    /// A 144 Hz host starts at 144 and, once a bad link has passed, climbs
    /// back to 144 — not to the default the ladder used to stop at.
    #[test]
    fn a_session_starts_at_and_recovers_to_its_own_ceiling() {
        let mut abr = AbrController::with_max_fps(144);
        assert_eq!(abr.target().fps, 144);
        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(1.0));
        }
        assert_eq!(abr.target().fps, ABR_MIN_FPS);
        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(0.0));
        }
        assert_eq!(abr.target().fps, 144);
    }

    /// ADR 0188: the display changing its rate under a running session moves
    /// the ceiling. A target at the old ceiling follows it up or down, one
    /// above the new ceiling comes down to it, and one the link already holds
    /// below both stays where it is and recovers to the new ceiling.
    #[test]
    fn a_new_display_rate_moves_the_ceiling_under_a_running_session() {
        let mut abr = AbrController::with_max_fps(60);
        assert_eq!(abr.set_max_fps(120).map(|t| t.fps), Some(120));
        assert_eq!(abr.set_max_fps(120), None);
        assert_eq!(abr.set_max_fps(59).map(|t| t.fps), Some(59));

        let mut abr = AbrController::with_max_fps(120);
        for _ in 0..256 {
            if abr.target().fps < 60 {
                break;
            }
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(1.0));
        }
        let held = abr.target().fps;
        assert!(held < 60, "the link held the rate at {held}");
        assert_eq!(abr.set_max_fps(60), None);
        for _ in 0..256 {
            allow_another_decision(&mut abr);
            abr.on_feedback(feedback(0.0));
        }
        assert_eq!(abr.target().fps, 60);
    }

    #[test]
    fn the_rate_limit_is_wall_clock_not_a_counter() {
        let mut abr = AbrController::new();
        assert!(abr.on_feedback(feedback(0.5)).is_some());
        assert!(abr.on_feedback(feedback(0.5)).is_none());
        std::thread::sleep(Duration::from_secs(1) / ABR_ADJUST_MAX_RATE_PER_SEC);
        assert!(abr.on_feedback(feedback(0.5)).is_some());
    }

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// ADR 0144: `quality` gives up a third of its frames before any
    /// sharpness, `performance` none, `balance` some; never more than the
    /// session runs at, never under the floor.
    #[test]
    fn a_preset_defends_more_of_its_frames_the_more_it_asks_for() {
        assert_eq!(defended_fps(30, 30), 20);
        assert_eq!(defended_fps(60, 60), 46);
        assert_eq!(defended_fps(144, 144), 144);
        assert_eq!(defended_fps(144, 60), 60, "a 60 Hz host is not held to 144");
        assert_eq!(defended_fps(30, 12), ABR_MIN_FPS);
        assert_eq!(
            defended_fps(30, 5),
            5,
            "never above what the session runs at"
        );
    }

    /// One second of frames that each took `took` at `picture` percent, and
    /// what the frame that closed the window said.
    fn speed_window(
        speed: &mut EncodeSpeed,
        at: &mut Instant,
        took: Duration,
        picture: u32,
        interval: Duration,
    ) -> Option<u32> {
        let mut said = None;
        for _ in 0..=10 {
            said = speed.frame(*at, took, picture, interval);
            *at += ms(100);
        }
        said
    }

    /// ADR 0144: two slow seconds in a row reduce the picture a step, from
    /// what was actually encoded, down to the floor and no further.
    #[test]
    fn an_encoder_that_misses_the_interval_twice_gets_a_smaller_picture() {
        let interval = ms(50);
        let mut speed = EncodeSpeed::default();
        let mut at = Instant::now();
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(60), 100, interval),
            None,
            "one slow second is a scene change, not the picture"
        );
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(60), 100, interval),
            Some(85)
        );
        assert_eq!(speed.cap_percent(), 85);

        // The guest's window already made the picture 80%: the next step
        // comes from that.
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(60), 80, interval),
            None
        );
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(60), 80, interval),
            Some(68)
        );

        let mut floor = speed.cap_percent();
        for _ in 0..10 {
            speed_window(&mut speed, &mut at, ms(60), floor, interval);
            floor = speed.cap_percent();
        }
        assert_eq!(floor, ABR_MIN_SCALE_PERCENT);
    }

    /// ADR 0157: a mostly still screen whose few frames include a slow one —
    /// the Mac VM's 250 ms frame among two of 25 ms — keeps its size: the
    /// encoder was idle for most of every second.
    #[test]
    fn a_slow_frame_among_few_does_not_shrink_the_picture() {
        let interval = ms(50);
        let mut speed = EncodeSpeed::default();
        let mut at = Instant::now();
        for _ in 0..10 {
            for took in [250, 25, 25] {
                speed.frame(at, ms(took), 100, interval);
                at += ms(400);
            }
        }
        assert_eq!(speed.cap_percent(), FULL_SCALE_PERCENT);
    }

    /// ADR 0144: the size comes back after ten seconds with room for the next
    /// step, and a second without room starts the count again.
    #[test]
    fn the_picture_grows_back_after_ten_seconds_with_room_for_it() {
        let interval = ms(50);
        let mut speed = EncodeSpeed::default();
        let mut at = Instant::now();
        speed_window(&mut speed, &mut at, ms(60), 100, interval);
        speed_window(&mut speed, &mut at, ms(60), 100, interval);
        assert_eq!(speed.cap_percent(), 85);

        // 25 ms at 85% is 35 ms at full size: inside 80% of 50 ms.
        for _ in 0..5 {
            assert_eq!(
                speed_window(&mut speed, &mut at, ms(25), 85, interval),
                None
            );
        }
        // 33 ms is still inside the interval, but the full size would take
        // 46: no room, and the count starts over.
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(33), 85, interval),
            None
        );
        for _ in 0..9 {
            assert_eq!(
                speed_window(&mut speed, &mut at, ms(25), 85, interval),
                None
            );
        }
        assert_eq!(
            speed_window(&mut speed, &mut at, ms(25), 85, interval),
            Some(FULL_SCALE_PERCENT)
        );
    }

    /// The frame rate the link tests pace their picture at.
    const LINK_FPS: u8 = 30;

    /// One second of the link, waited on for `held_ms` and carrying `kbps`
    /// in one frame — none when `kbps` is 0 — and what closing it said.
    fn link_window(
        link: &mut LinkPressure,
        at: &mut Instant,
        held_ms: u64,
        kbps: u32,
        ceiling: u32,
    ) -> Option<u32> {
        // Opens the window the first time; mid-window it says nothing.
        assert_eq!(link.due(*at, ceiling, LINK_FPS, None), None);
        link.held(ms(held_ms));
        if kbps > 0 {
            link.sent(usize::try_from(u64::from(kbps) * 1_000 / 8).expect("fits"));
        }
        *at += ms(1_000);
        link.due(*at, ceiling, LINK_FPS, None)
            .map(|moved| moved.kbps)
    }

    /// Brings `link` to the floor the way a link frozen under a picture does.
    fn freeze_under_a_picture(link: &mut LinkPressure, at: &mut Instant) {
        link_window(link, at, 1_000, 2_400, 8_000);
        link_window(link, at, 1_000, 0, 8_000);
        assert_eq!(link.cap_kbps(), Some(ABR_MIN_BITRATE_KBPS));
    }

    /// One second in which a queue stood for `held_ms`, 30 frames of `kbps`
    /// in all were made and `delivered_kbps` of them arrived.
    fn measured_window(
        link: &mut LinkPressure,
        at: &mut Instant,
        delivered: &mut u64,
        (held_ms, kbps, delivered_kbps): (u64, u32, u32),
    ) -> Option<LinkMove> {
        assert_eq!(link.due(*at, 8_000, LINK_FPS, Some(*delivered)), None);
        link.held(ms(held_ms));
        for _ in 0..LINK_FPS {
            link.sent(usize::try_from(kbps * 125 / u32::from(LINK_FPS)).expect("fits"));
        }
        *at += ms(1_000);
        *delivered += u64::from(delivered_kbps) * 125;
        link.due(*at, 8_000, LINK_FPS, Some(*delivered))
    }

    /// ADR 0191: one stalled second is a hiccup; from the second one on the
    /// bitrate goes to a little less than what arrived, and near that rate it
    /// comes back in small steps.
    #[test]
    fn a_link_behind_is_given_a_little_less_than_it_carried() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        let mut total = 0;
        let mut window = |measured| measured_window(&mut link, &mut at, &mut total, measured);
        assert_eq!(window((300, 8_000, 5_000)), None);
        let cut = window((300, 8_000, 5_000)).expect("two seconds behind");
        assert_eq!(cut.cause, LinkCause::Behind);
        assert_eq!(cut.delivered_kbps, 5_000);
        assert!((4_450..=4_550).contains(&cut.kbps), "{cut:?}");

        assert_eq!(window((0, 4_500, 4_500)), None);
        let up = window((0, 4_500, 4_500)).expect("two clear seconds");
        assert_eq!(up.cause, LinkCause::Probing);
        assert!((4_900..=5_000).contains(&up.kbps), "{up:?}");
    }

    /// ADR 0191: a link that stops for a moment and then delivers everything
    /// it owed at once is wide enough, however long the loop waited.
    #[test]
    fn a_link_that_catches_up_at_once_is_not_behind() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        let mut total = 0u64;
        assert_eq!(link.due(at, 8_000, LINK_FPS, Some(total)), None);
        for second in 0..5 {
            for quarter in 0..4 {
                // 8000 kbit/s made, nothing for half a second, then all of it.
                for _ in 0..8 {
                    link.sent(31_250);
                }
                link.held(ms(100));
                at += ms(250);
                total += if quarter < 2 { 0 } else { 500_000 };
                assert_eq!(
                    link.due(at, 8_000, LINK_FPS, Some(total)),
                    None,
                    "second {second}"
                );
            }
        }
        assert_eq!(link.cap_kbps(), None);
    }

    /// ADR 0216: a guest that takes long over every frame is waited for at any
    /// bitrate. Everything arrives, so lowering it only spoils the picture: it
    /// used to end at the floor and stay there.
    #[test]
    fn waiting_that_no_bitrate_changes_does_not_cost_the_picture() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        let mut total = 0;
        let mut kbps = 8_000;
        let mut lowest = kbps;
        let mut moves = Vec::new();
        for second in 0..120u64 {
            // Around 40 %, as measured: 29 to 55.
            let held = 290 + second * 7 % 26 * 10;
            let window = (held, kbps, kbps);
            if let Some(moved) = measured_window(&mut link, &mut at, &mut total, window) {
                kbps = moved.kbps;
                lowest = lowest.min(kbps);
                moves.push((second, moved.cause, kbps));
            }
        }
        assert!(lowest >= 2_500, "{moves:?}");
        assert_eq!(link.cap_kbps(), None, "{moves:?}");
        assert!(
            moves.iter().all(|&(second, _, _)| second < 15),
            "it is learnt once: {moves:?}"
        );

        // And the link that then really fails is still answered.
        for _ in 0..3 {
            measured_window(&mut link, &mut at, &mut total, (950, 8_000, 1_000));
        }
        assert!(link.cap_kbps().is_some_and(|cap| cap < 2_000), "{link:?}");
    }

    /// ADR 0218: the seconds of the stand's log in which a link had just
    /// narrowed to 4 Mbit/s. The cuts are right there, and giving them back
    /// left 600 ms of queue in front of every picture.
    #[test]
    fn a_queue_on_its_way_out_is_not_a_cut_that_gained_nothing() {
        for (sent, delivered, fastest) in [
            (1_908, 1_660, 5_918),
            (2_793, 3_358, 8_295),
            (1_459, 2_466, 4_898),
            (0, 0, 0),
        ] {
            assert!(!steady(sent, delivered, fastest), "{sent} {delivered}");
        }
        for (sent, delivered, fastest) in [
            (1_080, 1_158, 1_769),
            (539, 578, 664),
            (330, 377, 523),
            (199, 200, 252),
        ] {
            assert!(steady(sent, delivered, fastest), "{sent} {delivered}");
        }
    }

    /// The same with a clear second now and then, which used to start the count
    /// over just above the floor.
    #[test]
    fn a_clear_second_now_and_then_does_not_leave_the_picture_at_the_floor() {
        for every in 5..12u64 {
            let mut link = LinkPressure::default();
            let mut at = Instant::now();
            let mut total = 0;
            let mut kbps = 8_000;
            let mut at_floor = 0;
            for second in 0..120u64 {
                // The seconds of the stand's log, cut by cut down to 300.
                let held = if second % every == every - 1 { 50 } else { 360 };
                let window = (held, kbps, kbps * 2 / 3);
                let window = if second < 14 {
                    window
                } else {
                    (held, kbps, kbps)
                };
                if let Some(moved) = measured_window(&mut link, &mut at, &mut total, window) {
                    kbps = moved.kbps;
                }
                at_floor += u32::from(second > 60 && kbps < 4_000);
            }
            assert_eq!(at_floor, 0, "clear every {every}: {kbps} kbit/s, {link:?}");
        }
    }

    /// ADR 0191: an encoder that makes twice its target is not a link that
    /// carries half of it, and one that makes half is not a link to spare.
    #[test]
    fn what_a_link_carried_is_measured_against_what_the_encoder_made() {
        for made in [4_000, 8_000, 16_000] {
            let mut link = LinkPressure::default();
            let mut at = Instant::now();
            let mut total = 0;
            let half = (300, made, made / 2);
            assert_eq!(measured_window(&mut link, &mut at, &mut total, half), None);
            let cut = measured_window(&mut link, &mut at, &mut total, half)
                .expect("two seconds behind")
                .kbps;
            assert!(
                (3_500..=3_700).contains(&cut),
                "half of {made} kbit/s arrived, and 8000 became {cut}"
            );
        }
    }

    /// ADR 0144: a link that carries nothing at all after a picture goes
    /// straight to the floor.
    #[test]
    fn a_link_frozen_under_a_picture_goes_straight_to_the_floor() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        link_window(&mut link, &mut at, 1_000, 2_400, 8_000);
        assert_eq!(
            link_window(&mut link, &mut at, 1_000, 0, 8_000),
            Some(ABR_MIN_BITRATE_KBPS)
        );
    }

    /// ADR 0153: a network that stalls under a still desktop halves the cap
    /// and no more — its frames were not what the link could not carry, and
    /// the next thing the person does must not start from the floor.
    #[test]
    fn a_stall_under_a_still_screen_halves_the_cap_and_no_more() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        // Eight kilobits in a second: a cursor blinking.
        assert_eq!(link_window(&mut link, &mut at, 900, 8, 8_000), None);
        assert_eq!(link_window(&mut link, &mut at, 900, 8, 8_000), Some(4_000));
        assert_eq!(
            link_window(&mut link, &mut at, 1_000, 0, 8_000),
            Some(2_000),
            "a stall that goes on goes on halving"
        );
        // Back in five clear seconds, where the floor took ten.
        let mut clear = 0;
        while link.cap_kbps().is_some() {
            link_window(&mut link, &mut at, 0, 8, 8_000);
            clear += 1;
        }
        assert_eq!(clear, 5);
    }

    /// ADR 0144: two clear seconds, then a step up every clear second, until
    /// the preset's own bitrate is back and the cap is gone. ADR 0191: a
    /// second with some waiting in it is clear like any other, and one behind
    /// starts the count again.
    #[test]
    fn a_clear_link_gets_its_bitrate_back_a_step_a_second() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        freeze_under_a_picture(&mut link, &mut at);

        assert_eq!(link_window(&mut link, &mut at, 0, 300, 8_000), None);
        assert_eq!(link_window(&mut link, &mut at, 0, 300, 8_000), Some(450));
        assert_eq!(
            link_window(&mut link, &mut at, 50, 450, 8_000),
            Some(675),
            "an occasional wait"
        );
        assert_eq!(link_window(&mut link, &mut at, 300, 675, 8_000), None);
        assert_eq!(link_window(&mut link, &mut at, 0, 675, 8_000), None);
        assert_eq!(link_window(&mut link, &mut at, 0, 675, 8_000), Some(1_012));
        let mut steps = 0;
        while link.cap_kbps().is_some() {
            link_window(&mut link, &mut at, 0, 1_000, 8_000);
            steps += 1;
            assert!(steps < 20, "the cap never went away");
        }
        assert!(!link.release(), "nothing left to release");
    }

    /// ADR 0144: releasing says whether there was a cap, and forgets it.
    #[test]
    fn releasing_the_link_cap_forgets_it() {
        let mut link = LinkPressure::default();
        let mut at = Instant::now();
        freeze_under_a_picture(&mut link, &mut at);
        assert!(link.release());
        assert_eq!(link.cap_kbps(), None);
        assert!(!link.release());
    }
}
