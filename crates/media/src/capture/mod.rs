//! Screen capture: one trait, one backend per platform (design doc §11, §11.1).
//!
//! Capture never starts without an active viewer and stops as soon as the last
//! viewer leaves (§8.1, §11).

use std::collections::BTreeSet;

use lumepeer_core::NodeId;
use lumepeer_core::constants::{MAX_CURSOR_SHAPE_PIXELS, MAX_DISPLAY_MODES_PER_HOST};
use lumepeer_core::protocol::{CursorShapeData, InputEventPayload};

use crate::error::{MediaError, Result};

#[cfg(target_os = "windows")]
pub mod windows;

/// A captured frame's pixels while they are still on the GPU (ADR 0073).
#[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
pub use windows::GpuTexture;

/// A captured frame's pixels as the compositor's own DMA-BUF (ADR 0088).
#[cfg(all(
    target_os = "linux",
    not(target_os = "android"),
    feature = "encode-vaapi-zero-copy"
))]
pub use pipewire_stream::DmaBuf;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod macos;

#[cfg(target_os = "android")]
#[allow(
    unsafe_code,
    reason = "saying that the NDK's handles may change threads. See ADR 0212."
)]
pub mod android;

#[cfg(all(target_os = "macos", feature = "capture-screencapturekit"))]
pub mod macos_permissions;

#[cfg(all(target_os = "macos", feature = "capture-screencapturekit"))]
#[allow(
    unsafe_code,
    reason = "messages to CoreGraphics' virtual display classes, which no safe binding covers. See ADR 0197."
)]
mod macos_virtual;

// Compiled on every platform, not only the two above: it is a table of plain
// integers, and the host this workspace is usually built on is not a Mac
// (ADR 0108).
pub mod macos_keys;

#[cfg(all(
    target_os = "linux",
    not(target_os = "android"),
    feature = "capture-x11"
))]
pub mod linux_x11;
#[cfg(all(
    target_os = "linux",
    not(target_os = "android"),
    feature = "capture-x11"
))]
mod linux_x11_virtual;

#[cfg(all(target_os = "linux", not(target_os = "android")))]
pub mod linux_wayland;
#[cfg(all(
    target_os = "linux",
    not(target_os = "android"),
    feature = "capture-portal"
))]
pub(crate) mod pipewire_stream;

#[cfg(all(target_os = "windows", feature = "capture-windows"))]
#[allow(
    unsafe_code,
    reason = "the driver store, the device and the display configuration are raw Win32. See ADR 0198."
)]
mod windows_virtual;

#[cfg(all(target_os = "windows", feature = "capture-windows"))]
#[allow(unsafe_code, reason = "UI Automation is COM. See ADR 0211.")]
mod windows_text_field;

/// Whether the keyboard focus of this desktop is in a field that takes text,
/// or `None` where that cannot be told (ADR 0211).
///
/// Blocks for as long as the application in front takes to answer, bounded by
/// `TEXT_FIELD_ANSWER_MS`.
#[must_use]
pub fn text_field_focused() -> Option<bool> {
    #[cfg(all(target_os = "windows", feature = "capture-windows"))]
    return windows_text_field::focused();
    #[cfg(not(all(target_os = "windows", feature = "capture-windows")))]
    None
}

#[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
#[allow(
    unsafe_code,
    reason = "Direct3D, DXGI and the display configuration are COM and raw Win32. See ADR 0205."
)]
mod windows_hdr;

pub mod virtual_display;
pub use virtual_display::{VirtualDisplaySpec, VirtualDisplayState};

/// What the platform allows besides pixels (§11.1, §18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCapability {
    /// Full keyboard and pointer injection.
    Full,
    /// Injection only through the desktop portal's `RemoteDesktop` interface.
    PortalRemoteDesktop,
    /// No injection at all: the session degrades to view-only and the UI says
    /// so explicitly (§18).
    None,
}

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// The primary display.
    PrimaryDisplay,
    /// A specific display, as indexed by the platform backend.
    Display(u32),
}

/// One monitor of this host, for the §11 `MonitorsList` announcement
/// (ADR 0028).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostMonitor {
    /// Stable id a guest passes back in [`CaptureTarget::Display`] — the
    /// platform's own enumeration index, the same order `Display` uses.
    pub id: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Whether this is the primary display.
    pub primary: bool,
}

/// Every monitor this host can capture, in the order
/// [`CaptureTarget::Display`] indexes (§11 `MonitorsList`; ADR 0028).
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when the platform cannot enumerate its
/// displays at all; the caller degrades to a single primary entry only where
/// the platform itself guarantees one.
pub fn host_monitors() -> Result<Vec<HostMonitor>> {
    #[cfg(target_os = "windows")]
    {
        windows::WindowsCapturer::attached_monitors_info()
    }
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    {
        linux_host_monitors()
    }
    #[cfg(target_os = "macos")]
    {
        macos::MacosCapturer::attached_monitors_info()
    }
    #[cfg(not(any(
        target_os = "windows",
        all(target_os = "linux", not(target_os = "android")),
        target_os = "macos"
    )))]
    {
        // iOS is the only platform left here (§1.2: viewer-only, no capture
        // backend exists there), plus any future target with none at all:
        // report the primary as the only monitor rather than an empty list,
        // which would read as "this host has no screens" (§18: degrade
        // honestly, never lie).
        Ok(vec![HostMonitor {
            id: 0,
            width: 0,
            height: 0,
            primary: true,
        }])
    }
}

/// The primary head's size as X reports it, or `None` when this build has no
/// X11 backend to ask.
///
/// Only ever the Wayland path's pre-negotiation estimate: on a Wayland
/// session Xwayland reports the compositor's own outputs, so this is the same
/// geometry the portal would hand back — available without raising a dialog
/// for it (ADR 0028).
#[cfg(all(
    target_os = "linux",
    not(target_os = "android"),
    feature = "capture-portal"
))]
fn x11_primary_size() -> Option<(u32, u32)> {
    #[cfg(feature = "capture-x11")]
    {
        linux_x11::host_monitors().ok().and_then(|monitors| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .or_else(|| monitors.first())
                .map(|monitor| (monitor.width, monitor.height))
        })
    }
    #[cfg(not(feature = "capture-x11"))]
    {
        None
    }
}

/// Linux monitor enumeration, which is two different answers because Linux is
/// two different capture paths (ADR 0028).
///
/// On a Wayland session the list is always exactly **one** entry, and that is
/// not a limitation to be fixed later: a portal session grants one stream,
/// chosen by the user in the portal's own dialog, and the guest's
/// `MonitorSelect` cannot move it. Announcing three monitors there would
/// promise a choice `CaptureTarget::Display` has no way to honour — the
/// contract this list carries is "these are the ids `Display` indexes", so a
/// path where `Display` is inert must announce one.
///
/// On an X11 session it is the `RandR` head list, in the order
/// `CaptureTarget::Display` indexes.
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when the X11 path is the one in use and
/// there is no display to connect to.
#[cfg(all(target_os = "linux", not(target_os = "android")))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the X11 arm below genuinely errors; a portal-only build is the one               configuration where every arm succeeds, and the signature has to               match `host_monitors` across all of them"
)]
fn linux_host_monitors() -> Result<Vec<HostMonitor>> {
    #[cfg(feature = "capture-portal")]
    if matches!(
        detect_session_type(),
        SessionType::Wayland | SessionType::Unknown
    ) {
        // Preference order, all three honest: the size the portal actually
        // negotiated; failing that the primary head as Xwayland's `RandR`
        // reports it, which is the same compositor's own geometry and needs
        // no dialog; failing that zeros, which is what "nothing has told us
        // yet" looks like.
        let size = linux_wayland::portal::last_stream_size().or_else(x11_primary_size);
        let (width, height) = size.unwrap_or((0, 0));
        if width == 0 || height == 0 {
            tracing::debug!(
                "no portal stream negotiated yet and no X fallback: reporting an unsized monitor"
            );
        }
        return Ok(vec![HostMonitor {
            id: 0,
            width,
            height,
            primary: true,
        }]);
    }

    #[cfg(feature = "capture-x11")]
    {
        linux_x11::host_monitors()
    }
    #[cfg(not(feature = "capture-x11"))]
    {
        Ok(vec![HostMonitor {
            id: 0,
            width: 0,
            height: 0,
            primary: true,
        }])
    }
}

/// How many displays this host can capture — the exclusive upper bound of
/// [`CaptureTarget::Display`].
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when the platform cannot enumerate its
/// displays.
pub fn host_display_count() -> Result<usize> {
    #[cfg(target_os = "windows")]
    {
        windows::WindowsCapturer::display_count()
    }
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    {
        // Derived from the same list rather than counted separately: the two
        // must agree, because this is the bound `MonitorSelect` is range
        // checked against and that list is what the guest picked from.
        linux_host_monitors().map(|monitors| monitors.len())
    }
    #[cfg(target_os = "macos")]
    {
        // Same reasoning as the Linux arm above: derived from `host_monitors`'
        // own enumeration rather than counted separately, so the two cannot
        // disagree about how many displays `CaptureTarget::Display` may name.
        macos::MacosCapturer::attached_monitors_info().map(|monitors| monitors.len())
    }
    #[cfg(not(any(
        target_os = "windows",
        all(target_os = "linux", not(target_os = "android")),
        target_os = "macos"
    )))]
    {
        Ok(1)
    }
}

/// One display mode a monitor can be physically switched to: resolution plus
/// refresh rate (docs/bugs/16-host-display-mode.md #1; D7 point 2,
/// docs/bugs/DECISIONS.md).
///
/// Distinct from [`HostMonitor`] and from the guest's `StreamScaleRequest`
/// (D7 point 1, docs/bugs/13-stream-resolution.md): this describes what the
/// host's own physical monitor can be set to, never what the guest receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayMode {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Refresh rate in Hz, rounded to the nearest whole number.
    pub refresh_hz: u32,
}

/// Folds `modes` down to one entry per resolution, largest first, capped at
/// [`MAX_DISPLAY_MODES_PER_HOST`] (docs/bugs/16-host-display-mode.md #1).
///
/// Shared by every real backend below so "what counts as a duplicate" and
/// "what order a human sees" are decided once, not per platform.
///
/// Refresh rate is not a choice this list offers: the guest picks a
/// resolution and nothing else, so a driver that lists the same size at six
/// rates would otherwise spend six slots — and, before the fold, six slots
/// of a much smaller cap — on one row of the picker. Each surviving mode
/// carries `prefer_hz` when its resolution offers that rate, which is how
/// the host's own current refresh rate is kept across a resolution change
/// rather than silently pushed to whatever the driver lists highest; where
/// that rate does not exist, the highest one at that resolution wins.
#[must_use]
pub fn fold_display_modes_by_resolution(
    mut modes: Vec<DisplayMode>,
    prefer_hz: Option<u32>,
) -> Vec<DisplayMode> {
    // Sorted so that, within one resolution, the mode to keep sorts first:
    // the preferred rate if this resolution has it, then the highest rate.
    // Descending overall, so the fold below keeps the native resolution
    // ahead of legacy VESA entries rather than truncating it away (docs/
    // bugs/16-host-display-mode.md #1, #3).
    modes.sort_unstable_by_key(|mode| {
        (
            std::cmp::Reverse(mode.width),
            std::cmp::Reverse(mode.height),
            prefer_hz != Some(mode.refresh_hz),
            std::cmp::Reverse(mode.refresh_hz),
        )
    });
    modes.dedup_by_key(|mode| (mode.width, mode.height));
    modes.truncate(MAX_DISPLAY_MODES_PER_HOST);
    modes
}

/// Pixel format of a captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 8 bits per channel, BGRA order.
    Bgra8,
    /// Planar 4:2:0, 8 bits per sample.
    Nv12,
}

/// One captured frame.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pixel format of `data`.
    pub format: PixelFormat,
    /// Monotonic capture timestamp in microseconds.
    pub timestamp_us: u64,
    /// Raw pixels, or empty while they are still only on the GPU.
    ///
    /// Read it through [`Frame::as_cpu`] rather than directly: a frame one of
    /// the zero-copy paths produced (ADR 0073, ADR 0088) carries its pixels on
    /// the GPU and fills this the first time somebody asks for them.
    pub data: Vec<u8>,
    /// The same pixels as a GPU texture, when this frame never went through
    /// main memory (ADR 0073).
    ///
    /// The field exists only on the one build where a producer for it exists,
    /// so no other backend and no other platform has to know about it. Shared
    /// rather than owned because the capture backend reuses the texture for
    /// the next frame once nothing downstream still holds this one.
    #[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
    pub gpu: Option<std::sync::Arc<GpuTexture>>,
    /// The same pixels as a DMA-BUF the compositor rendered, when this frame
    /// never went through main memory (ADR 0088).
    ///
    /// Linux's counterpart of `gpu`, and like it present only on the one build
    /// that has a producer for it. Shared, because the buffer is the
    /// compositor's: it goes back to the stream it came from when the last
    /// holder of this frame lets go.
    #[cfg(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "encode-vaapi-zero-copy"
    ))]
    pub dmabuf: Option<std::sync::Arc<DmaBuf>>,
}

impl Frame {
    /// A frame whose pixels are already in main memory — what every capture
    /// backend but the zero-copy paths of ADR 0073 and ADR 0088 produces.
    #[must_use]
    pub fn cpu(
        width: u32,
        height: u32,
        format: PixelFormat,
        timestamp_us: u64,
        data: Vec<u8>,
    ) -> Self {
        Self {
            width,
            height,
            format,
            timestamp_us,
            data,
            #[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
            gpu: None,
            #[cfg(all(
                target_os = "linux",
                not(target_os = "android"),
                feature = "encode-vaapi-zero-copy"
            ))]
            dmabuf: None,
        }
    }

    /// This frame's pixels in main memory, reading them back from the GPU on
    /// the first call and remembering the result (ADR 0073, ADR 0088).
    ///
    /// Every consumer that works on pixels — scaling, the software encoder,
    /// the recorder, the tests — goes through this rather than through
    /// [`Frame::data`], so that a GPU-resident frame is exactly as usable as
    /// any other one, at the cost of the readback this path exists to avoid.
    /// On every other build it is a borrow of `data` and nothing else.
    ///
    /// # Errors
    /// [`MediaError::CaptureInterrupted`] when a GPU-resident frame cannot be
    /// copied back into main memory.
    pub fn as_cpu(&self) -> Result<&[u8]> {
        #[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
        if let Some(gpu) = self.gpu.as_ref() {
            return gpu.pixels();
        }
        #[cfg(all(
            target_os = "linux",
            not(target_os = "android"),
            feature = "encode-vaapi-zero-copy"
        ))]
        if let Some(dmabuf) = self.dmabuf.as_ref() {
            return dmabuf.pixels();
        }
        Ok(&self.data)
    }

    /// This frame reduced to `width`x`height` on the GPU it is already on, or
    /// `None` when it is not on one or that GPU will not do it (ADR 0139).
    ///
    /// What comes back is again a GPU frame, so the encoder's zero-copy path
    /// takes it as it is, and a software encoder reads back the small picture
    /// rather than the large one.
    #[cfg(all(target_os = "windows", feature = "encode-mf-zero-copy"))]
    #[must_use]
    pub(crate) fn scaled_on_gpu(&self, width: u32, height: u32) -> Option<Self> {
        let scaled = self.gpu.as_ref()?.scaled(width, height).ok()?;
        Some(Self {
            width,
            height,
            format: self.format,
            timestamp_us: self.timestamp_us,
            data: Vec::new(),
            gpu: Some(scaled),
        })
    }
}

/// The newest picture a platform capture thread has produced and nobody has
/// taken yet, for the backends whose frames arrive on a thread of the
/// platform's own — `ScreenCaptureKit`, `PipeWire` (§11.1; ADR 0139).
///
/// The newest wins: a picture put while another is still waiting replaces
/// it. Dropping the newer one instead, as a full one-slot channel does, can
/// lose the last change of a burst, and the guest is then shown the screen as
/// it was before it until something else changes.
///
/// [`Self::take_within`] waits for a picture rather than answering at once,
/// so a backend built on it waits for a change the way Desktop Duplication
/// does ([`ScreenCapturer::waits_for_change`]).
#[cfg(any(
    test,
    all(
        any(target_os = "macos", target_os = "ios"),
        feature = "capture-screencapturekit"
    ),
    all(target_os = "linux", feature = "capture-portal")
))]
#[derive(Debug, Default)]
pub(crate) struct LatestFrame {
    frame: std::sync::Mutex<Option<Frame>>,
    ready: std::sync::Condvar,
}

#[cfg(any(
    test,
    all(
        any(target_os = "macos", target_os = "ios"),
        feature = "capture-screencapturekit"
    ),
    all(target_os = "linux", feature = "capture-portal")
))]
impl LatestFrame {
    /// Offers `frame`, replacing any picture still waiting.
    pub(crate) fn put(&self, frame: Frame) {
        *self
            .frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frame);
        self.ready.notify_all();
    }

    /// The waiting picture, or the next one put within `wait`, or `None`.
    pub(crate) fn take_within(&self, wait: std::time::Duration) -> Option<Frame> {
        let slot = self
            .frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut slot, _timed_out) = self
            .ready
            .wait_timeout_while(slot, wait, |frame| frame.is_none())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.take()
    }
}

/// How long a backend waits in `next_frame` for a picture before saying
/// nothing changed: one frame interval at
/// [`lumepeer_core::constants::ENCODE_DEFAULT_FPS`], as long as Desktop
/// Duplication's own wait (ADR 0139).
#[cfg(any(
    all(
        any(target_os = "macos", target_os = "ios"),
        feature = "capture-screencapturekit"
    ),
    all(target_os = "linux", feature = "capture-portal")
))]
pub(crate) fn frame_wait() -> std::time::Duration {
    std::time::Duration::from_micros(
        1_000_000 / u64::from(lumepeer_core::constants::ENCODE_DEFAULT_FPS.max(1)),
    )
}

/// How many notches a wheel has now turned, for a backend that can only click
/// it (ADR 0196): positive the way `delta` is positive.
///
/// `owed` carries what is short of a whole notch to the next call, so a slow
/// scroll adds up instead of being lost or rounded up to a click for each
/// event. It is dropped when the direction turns: nobody scrolling back is
/// still owed part of a notch forward.
#[cfg(any(all(target_os = "linux", feature = "capture-x11"), test))]
fn wheel_notches(owed: &mut i32, delta: i16) -> i32 {
    use lumepeer_core::constants::WHEEL_UNITS_PER_NOTCH;

    let delta = i32::from(delta);
    if owed.signum() * delta.signum() < 0 {
        *owed = 0;
    }
    let total = owed.saturating_add(delta);
    *owed = total % WHEEL_UNITS_PER_NOTCH;
    total / WHEEL_UNITS_PER_NOTCH
}

/// Platform screen capture backend (§11.1).
pub trait ScreenCapturer: Send + std::fmt::Debug {
    /// Starts capturing `target`.
    ///
    /// # Errors
    /// [`MediaError::PermissionDenied`] if the user declines the system
    /// prompt, [`MediaError::CaptureUnavailable`] if the backend cannot run.
    fn start(&mut self, target: CaptureTarget) -> Result<()>;

    /// Returns the next frame, or `None` when it is identical to the previous
    /// one (§11.1).
    ///
    /// # Errors
    /// [`MediaError::CaptureInterrupted`] on screen lock, user switch or
    /// desktop change (§18).
    fn next_frame(&mut self) -> Result<Option<Frame>>;

    /// Whether [`Self::next_frame`] itself waits, up to about a frame
    /// interval, for the screen to change before it answers `None`
    /// (ADR 0139).
    ///
    /// A backend that does may be asked again the moment it answers `None`:
    /// the wait is already inside the call, and a change that lands just
    /// after it is caught at once. One that answers at once has to be paced
    /// by its caller instead, or the loop asking it spins. `false` by
    /// default, which is the safe answer for a backend that does not say.
    fn waits_for_change(&self) -> bool {
        false
    }

    /// Stops capturing. Idempotent.
    fn stop(&mut self);

    /// What this backend allows on the input side.
    fn input_capability(&self) -> InputCapability;

    /// The host's cursor, if this backend can report it *and* it changed since
    /// the last call (§11's `CursorShape`).
    ///
    /// Only when it changed: a cursor bitmap is up to
    /// `MAX_CURSOR_SHAPE_PIXELS` pixels, and sending it with every frame would
    /// be a second video channel for a picture that changes when someone
    /// hovers a text field.
    ///
    /// The default is `None`, and that is the honest answer for a platform
    /// whose compositor burns the cursor into the frame and never hands the
    /// bitmap over — Wayland's `CursorMode::Embedded` does. A made-up shape
    /// would be worse than none: the guest would draw a second cursor next
    /// to the real one.
    ///
    /// No position travels with it. Where the cursor is is something the guest
    /// already knows — it is the one moving the pointer — and a message per
    /// mouse move would cost more than the latency it saves (§11).
    fn cursor_shape(&mut self) -> Option<CursorShapeData> {
        None
    }

    /// Asks the backend to stop drawing the cursor into the frames it
    /// produces, because the guest is about to draw it itself.
    ///
    /// Ignored by default, which is again the honest answer where the
    /// compositor owns the decision. A backend that ignores it keeps
    /// compositing, and a guest that sees no [`Self::cursor_shape`] therefore
    /// draws nothing — two cursors is worse than one that lags.
    fn set_cursor_embedded(&mut self, _embedded: bool) {}

    /// The screen as it is now, changed or not, handed to the one caller
    /// that asks.
    ///
    /// For an encode loop that starts on a capture already running — the
    /// redial that replaces a stream, which software AV1 makes routine
    /// (ADR 0141) — whose guest has nothing to decode until a picture
    /// arrives, and on a still screen a backend that only reports changes
    /// would otherwise send it nothing until something moves.
    ///
    /// The picture is returned, not queued for [`Self::next_frame`]: a
    /// capture is shared by every viewer's loop, and a queued one went to
    /// whichever loop polled first — a duplicate for a guest that already
    /// had the screen, and still nothing for the one that asked. It counts
    /// as delivered, as a polled frame does, so the asking loop's next poll
    /// does not repeat it.
    ///
    /// Best effort: `None` when taking it failed, and the caller's next poll
    /// meets whatever is wrong the ordinary way. A snapshot never ends a
    /// loop by itself. `None` too by default: a backend that cannot repeat
    /// its last picture without the compositor sending a new one says
    /// nothing rather than pretending.
    fn snapshot(&mut self) -> Option<Frame> {
        None
    }

    /// Every mode the monitor `target` names actually supports, for the
    /// host's own physical screen (docs/bugs/16-host-display-mode.md #1; D7
    /// point 2).
    ///
    /// The default is an honest empty list, never a fabricated one: a
    /// platform that cannot enumerate its own display modes must say so by
    /// reporting nothing, not by inventing values (§18). Wayland has no such
    /// right without compositor privilege it does not have (ADR 0010), and
    /// macOS is out of scope this iteration — both keep this default.
    /// Windows and X11 override it with a real enumeration, one entry per
    /// resolution, folded by [`fold_display_modes_by_resolution`].
    fn display_modes(&self, _target: CaptureTarget) -> Vec<DisplayMode> {
        Vec::new()
    }

    /// Whether this backend can enumerate and change display modes at all
    /// (ADR 0048).
    ///
    /// The same question [`display_modes_supported`] answers from the
    /// platform, asked of the backend actually running instead. It is the
    /// backend that knows: the free function has to re-derive which one a
    /// session *would* resolve to, and a caller holding a capturer already
    /// has the answer in its hand.
    ///
    /// What it distinguishes is an empty [`Self::display_modes`] that means
    /// "this platform cannot" from one that means "this monitor reported
    /// nothing" — `DisplayModeUnavailableReason::PlatformUnsupported` against
    /// `NoModesReported` (§18). The default is `false`, matching the default
    /// above: a backend that reports no modes and cannot switch has nothing
    /// to claim here either.
    fn display_modes_supported(&self) -> bool {
        false
    }

    /// Switches the monitor `target` names to `mode` (docs/bugs/
    /// 16-host-display-mode.md #2; ADR 0048).
    ///
    /// The default refuses: a platform that cannot enumerate modes at all
    /// (Wayland, macOS) has nothing here to switch to either. Windows and
    /// X11 override it. Reversibility — remembering the original mode,
    /// restoring it when the session ends, and the auto-revert timeout — is
    /// the caller's responsibility (`crates/runtime/src/network.rs`),
    /// not this trait's: a capture backend only knows how to apply one mode,
    /// never which one came before it.
    ///
    /// # Errors
    /// [`MediaError::CaptureUnavailable`] when the platform cannot change
    /// modes, or when the OS refuses the requested one.
    fn set_display_mode(&mut self, _target: CaptureTarget, _mode: DisplayMode) -> Result<()> {
        Err(MediaError::CaptureUnavailable(
            "this platform cannot change display modes".to_owned(),
        ))
    }

    /// The mode `target`'s monitor is set up with right now (docs/bugs/
    /// 16-host-display-mode.md #3; ADR 0048).
    ///
    /// Read before the first switch a caller makes, so there is something to
    /// restore later. The default is `None`, the same honest-empty contract
    /// [`Self::display_modes`]'s default keeps: a platform that cannot
    /// change modes has nothing meaningful to report as "current" either.
    fn current_display_mode(&self, _target: CaptureTarget) -> Option<DisplayMode> {
        None
    }

    /// Whether this backend can make a display that exists only in software
    /// on this machine as it is now (ADR 0197).
    ///
    /// Asked before one is offered to a guest, so it must not make one, nor
    /// raise a dialog, to find out.
    fn virtual_display_supported(&self) -> bool {
        false
    }

    /// Asks for a virtual display, or for the one already there to become
    /// `spec` (ADR 0197). A backend has at most one.
    ///
    /// It may take until somebody at the screen has answered a dialog, so
    /// what came of it is read from [`Self::virtual_display`]. The display
    /// outlives [`Self::stop`]: it is there until
    /// [`Self::remove_virtual_display`] or until this value is dropped.
    ///
    /// # Errors
    /// [`MediaError::CaptureUnavailable`] when the platform cannot make one,
    /// or refuses this one at once.
    fn add_virtual_display(&mut self, _spec: VirtualDisplaySpec) -> Result<()> {
        Err(MediaError::CaptureUnavailable(
            "this platform cannot make a virtual display".to_owned(),
        ))
    }

    /// Where the display [`Self::add_virtual_display`] asked for stands.
    fn virtual_display(&mut self) -> VirtualDisplayState {
        VirtualDisplayState::None
    }

    /// Takes the virtual display away. Idempotent.
    fn remove_virtual_display(&mut self) {}
}

/// Builds a [`CursorShapeData`] after checking it against the bound of §14.
///
/// The check happens here, before the `Vec` is handed on, because this is the
/// point where a platform's own numbers become a wire payload: `width *
/// height` over `MAX_CURSOR_SHAPE_PIXELS`, a pixel buffer that contradicts the
/// geometry, a zero axis or a hotspot outside the shape are all a cursor to
/// drop rather than a frame to send. `MessageEnvelope::check_limits` rejects
/// the same shapes on the way in; this is the matching refusal on the way out.
///
/// `pixels` is premultiplied BGRA, which is what every backend that can report
/// a cursor at all produces (see [`CursorShapeData::rgba`]).
#[must_use]
pub fn cursor_shape(
    width: u16,
    height: u16,
    hotspot_x: u16,
    hotspot_y: u16,
    pixels: Vec<u8>,
) -> Option<CursorShapeData> {
    let area = usize::from(width).checked_mul(usize::from(height))?;
    if area == 0 || area > MAX_CURSOR_SHAPE_PIXELS {
        return None;
    }
    if pixels.len() != area.checked_mul(4)? {
        return None;
    }
    if hotspot_x >= width || hotspot_y >= height {
        return None;
    }
    Some(CursorShapeData {
        width,
        height,
        hotspot_x,
        hotspot_y,
        rgba: pixels,
    })
}

/// Platform input adapter (§11).
///
/// The adapter is the last step, never the first: `lumepeer-core` authorizes
/// every event before it reaches an implementation of this trait, and the
/// adapter itself never consults grants. Guests send logical keys and physical
/// scancodes, never raw OS handles (§11).
pub trait InputInjector: Send + std::fmt::Debug {
    /// Injects one already authorized event.
    ///
    /// # Errors
    /// [`MediaError::InputUnavailable`] if the platform refuses the injection,
    /// which on macOS means the accessibility permission was withdrawn during
    /// the session and the caller must revoke (§18).
    fn inject(&mut self, event: &InputEventPayload) -> Result<()>;

    /// What this adapter can do, mirroring [`ScreenCapturer::input_capability`].
    fn capability(&self) -> InputCapability;

    /// Tells the desktop that somebody is still at it, so it does not go idle
    /// under a session — but never wakes one that already has (ADR 0123).
    ///
    /// Not an event of any guest's: the host calls it on its own clock while a
    /// guest who may inject is connected. A no-op where nothing needs it.
    ///
    /// # Errors
    /// [`MediaError::InputUnavailable`] if the platform refused it.
    fn keep_awake(&mut self) -> Result<()> {
        Ok(())
    }

    /// Turns the display of an idle desktop back on, for a guest who gets no
    /// picture while it is off (ADR 0217). Leaves a desktop alone that had
    /// input lately: its display is on.
    ///
    /// Returns whether anything was done. Never where nothing needs it.
    ///
    /// # Errors
    /// [`MediaError::InputUnavailable`] if the platform refused it.
    fn wake_display(&mut self) -> Result<bool> {
        Ok(false)
    }
}

/// Injector that refuses everything, for a session that degraded to view-only
/// because the platform gave no input capability (§18).
#[derive(Debug, Default)]
pub struct NoInputInjector;

impl InputInjector for NoInputInjector {
    fn inject(&mut self, _event: &InputEventPayload) -> Result<()> {
        Err(MediaError::InputUnavailable(
            "this session has no input capability".to_owned(),
        ))
    }

    fn capability(&self) -> InputCapability {
        InputCapability::None
    }
}

/// Opens the input adapter of the current platform.
///
/// # Errors
/// [`MediaError::InputUnavailable`] when no adapter is compiled in. The caller
/// continues view-only and says so in the UI rather than failing the session
/// (§18).
pub fn platform_injector() -> Result<Box<dyn InputInjector>> {
    #[cfg(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "capture-x11"
    ))]
    {
        linux_x11::X11Injector::connect().map(|i| Box::new(i) as Box<dyn InputInjector>)
    }
    #[cfg(all(target_os = "windows", feature = "capture-windows"))]
    {
        windows::WindowsInjector::connect().map(|i| Box::new(i) as Box<dyn InputInjector>)
    }
    #[cfg(all(
        any(target_os = "macos", target_os = "ios"),
        feature = "capture-screencapturekit"
    ))]
    {
        macos::MacosInjector::connect().map(|i| Box::new(i) as Box<dyn InputInjector>)
    }
    #[cfg(not(any(
        all(
            target_os = "linux",
            not(target_os = "android"),
            feature = "capture-x11"
        ),
        all(target_os = "windows", feature = "capture-windows"),
        all(
            any(target_os = "macos", target_os = "ios"),
            feature = "capture-screencapturekit"
        ),
    )))]
    {
        Err(MediaError::InputUnavailable(
            "no input adapter is compiled in for this target".to_owned(),
        ))
    }
}

/// `event` in the coordinates this platform's injectors take (ADR 0162).
///
/// A guest normalizes its pointer over the picture (§9.1), and the picture is
/// whichever monitor it picked. On Windows the injector that performs the move
/// may be another process (ADR 0114), with no capture of its own to say which
/// monitor that is, so the position is mapped here, in the process that
/// captures, onto the whole virtual desktop. Everywhere else the injector maps
/// onto the captured monitor itself, and the event passes through as it is.
#[must_use]
pub fn for_injection(event: &InputEventPayload) -> InputEventPayload {
    #[cfg(all(target_os = "windows", feature = "capture-windows"))]
    if let lumepeer_core::protocol::InputDetail::PointerMove { x, y } = event.detail {
        let (x, y) = windows::onto_virtual_desktop(x, y);
        return InputEventPayload {
            detail: lumepeer_core::protocol::InputDetail::PointerMove { x, y },
            ..event.clone()
        };
    }
    event.clone()
}

/// Capturer that produces nothing. Used in phase 0/1, where the consent and
/// transport paths are exercised without any platform SDK.
#[derive(Debug, Default)]
pub struct StubCapturer {
    running: bool,
}

impl ScreenCapturer for StubCapturer {
    fn start(&mut self, _target: CaptureTarget) -> Result<()> {
        self.running = true;
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        if self.running {
            Ok(None)
        } else {
            Err(MediaError::CaptureUnavailable(
                "capturer not started".to_owned(),
            ))
        }
    }

    fn stop(&mut self) {
        self.running = false;
    }

    fn input_capability(&self) -> InputCapability {
        InputCapability::None
    }
}

/// Which windowing session this process is running under (§11, ADR 0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    /// A native X11 session, or Xwayland with no compositor portal reachable.
    X11,
    /// A Wayland session: xdg-desktop-portal is the only capture path.
    Wayland,
    /// Neither `XDG_SESSION_TYPE` nor a display variable gave a signal.
    Unknown,
}

/// Pure classification, testable without touching real process environment.
fn session_type_from(
    xdg_session_type: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> SessionType {
    match xdg_session_type {
        Some("wayland") => return SessionType::Wayland,
        Some("x11") => return SessionType::X11,
        _ => {}
    }
    if wayland_display.is_some() {
        return SessionType::Wayland;
    }
    if display.is_some() {
        return SessionType::X11;
    }
    SessionType::Unknown
}

/// Detects the current session type from the real process environment
/// (§11). `Unknown` is treated as Wayland by callers, since Wayland is the
/// common default on current distributions (ADR 0003).
#[must_use]
pub fn detect_session_type() -> SessionType {
    session_type_from(
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    )
}

/// Where ChromeOS's container manager puts the ChromeOS milestone inside every
/// Linux container it runs (Crostini).
///
/// `tremplin`, the daemon that creates those containers, bind-mounts it from
/// its VM's `/run/cros_milestone` as a device of the container profile, so the
/// file is ChromeOS's own statement that this is one of its containers rather
/// than a guess from a desktop name or a hostname.
#[cfg(all(target_os = "linux", not(target_os = "android")))]
const CHROMEOS_CONTAINER_MARKER: &str = "/dev/.cros_milestone";

/// Whether this process runs inside ChromeOS's Linux container (Crostini),
/// where no capture path can reach the ChromeOS screen (gap-tasks/05;
/// `docs/platform-support.md`).
///
/// A container app's display is Sommelier, a proxy compositor that hands it
/// its own surfaces and, by ChromeOS's design, nothing of the desktop behind
/// them. So hosting from here is not a backend that is missing but one that
/// would lie: an X11 capture opens, and sends Xwayland's rootless root window.
/// Always `false` off Linux.
#[must_use]
pub fn inside_chromeos_container() -> bool {
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    {
        std::path::Path::new(CHROMEOS_CONTAINER_MARKER).exists()
    }
    #[cfg(not(all(target_os = "linux", not(target_os = "android"))))]
    {
        false
    }
}

/// The refusal [`platform_backend`] answers with inside ChromeOS's container.
///
/// Refused as [`MediaError::CaptureUnavailable`], the same answer a build with
/// no backend gives, so everything downstream already says the honest thing:
/// this host's own window warns that a guest will see nothing, and a guest is
/// told `NoCaptureBackend` instead of watching a frozen screen (§18, ADR 0024).
fn refuse_inside_chromeos_container(inside: bool) -> Result<()> {
    if inside {
        return Err(MediaError::CaptureUnavailable(
            "this Linux runs inside a ChromeOS container, which cannot see the ChromeOS screen"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The platform's capture backend and, where the two cannot be built apart,
/// the injector that shares its session (§11, ADR 0010).
///
/// The injector is optional rather than a [`NoInputInjector`]: "this platform
/// builds input separately" and "this platform has no input" are different
/// facts, and only the first one leaves [`platform_injector`] worth calling.
pub type PlatformBackend = (Box<dyn ScreenCapturer>, Option<Box<dyn InputInjector>>);

/// Opens the capture backend, together with an input injector when the
/// platform requires the two to come from one session (§11, ADR 0010).
///
/// Only the Wayland portal path returns `Some` injector, and it has to: the
/// `RemoteDesktop` `notify_*` calls need the very `Session` handle that
/// `SelectDevices`/`Start` ran on, so building an injector separately there
/// would raise a second consent dialog and then inject into a session capture
/// never claimed. Every other platform returns `None` and keeps building its
/// injector lazily through [`platform_injector`] — which is what lets a host
/// with no input adapter still run view-only instead of failing the session
/// (§18).
///
/// `portal_grant` is the file a Wayland host keeps the portal's grant in, so
/// that only its first guest needs somebody at its screen (ADR 0160); `None`
/// raises the portal's dialog for every guest. No other backend has a grant
/// to keep.
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when no capture backend is compiled in
/// for this target.
pub fn platform_backend(portal_grant: Option<std::path::PathBuf>) -> Result<PlatformBackend> {
    // Before any backend is tried: inside ChromeOS's container the X11 path
    // would open and send Xwayland's own empty root window, which is a
    // picture of nothing presented as the screen (gap-tasks/05).
    refuse_inside_chromeos_container(inside_chromeos_container())?;
    #[cfg(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "capture-portal"
    ))]
    {
        // `Unknown` goes to the portal too: with no signal either way the
        // portal is the path that asks the user, and a wrong guess towards
        // X11 would capture nothing on a Wayland desktop (§18).
        if matches!(
            detect_session_type(),
            SessionType::Wayland | SessionType::Unknown
        ) {
            let (capturer, injector) = linux_wayland::WaylandPortalCapturer::paired_with_injector(
                portal_grant
                    .map_or_else(Default::default, linux_wayland::portal::RememberedGrant::at),
            );
            return Ok((
                Box::new(capturer) as Box<dyn ScreenCapturer>,
                Some(Box::new(injector) as Box<dyn InputInjector>),
            ));
        }
    }
    #[cfg(not(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "capture-portal"
    )))]
    drop(portal_grant);
    Ok((platform_capturer()?, None))
}

/// Opens the capture backend of the current platform.
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when no backend is compiled in for this
/// target.
pub fn platform_capturer() -> Result<Box<dyn ScreenCapturer>> {
    #[cfg(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "capture-x11"
    ))]
    {
        // X11 first, Wayland later (ADR 0003). On a Wayland session `start`
        // fails unless Xwayland is reachable, and the error says so.
        Ok(Box::new(linux_x11::X11Capturer::new()))
    }
    // Portal-only Linux build: no X11 to prefer, so the portal is the
    // capture path. Callers that also need input must go through
    // [`platform_backend`] instead — an injector built separately here would
    // negotiate its own portal session (ADR 0010).
    #[cfg(all(
        target_os = "linux",
        not(target_os = "android"),
        feature = "capture-portal",
        not(feature = "capture-x11")
    ))]
    {
        Ok(Box::new(linux_wayland::WaylandPortalCapturer::new()))
    }
    #[cfg(all(target_os = "windows", feature = "capture-windows"))]
    {
        Ok(Box::new(windows::WindowsCapturer::new()))
    }
    #[cfg(all(target_os = "macos", feature = "capture-screencapturekit"))]
    {
        Ok(Box::new(macos::MacosCapturer::new()))
    }
    #[cfg(not(any(
        all(
            target_os = "linux",
            not(target_os = "android"),
            feature = "capture-x11"
        ),
        all(
            target_os = "linux",
            not(target_os = "android"),
            feature = "capture-portal"
        ),
        all(target_os = "windows", feature = "capture-windows"),
        all(target_os = "macos", feature = "capture-screencapturekit"),
    )))]
    {
        Err(MediaError::CaptureUnavailable(
            "no capture backend is compiled in for this target".to_owned(),
        ))
    }
}

/// Viewer-gated owner of a capturer (§8.1, §11).
///
/// Capture starts when the first viewer holding a `view` grant appears and
/// stops with the last one. There is no path that produces a frame with no
/// viewer attached: that is the "no capture without viewer" rule of §19 phase 2
/// and it is enforced here rather than by convention at the call sites.
#[derive(Debug)]
pub struct CaptureController {
    capturer: Box<dyn ScreenCapturer>,
    target: CaptureTarget,
    viewers: BTreeSet<NodeId>,
    capturing: bool,
    /// When [`Self::next_frame`] last returned `Ok` — whether or not that
    /// poll produced a new frame (docs/bugs/16-host-display-mode.md #3): the
    /// health signal the display-mode auto-revert timeout reads. A capture
    /// that has stopped answering at all, new frame or not, is the failure a
    /// bad mode switch can cause.
    last_poll_ok_at: Option<std::time::Instant>,
    /// The newest cursor the backend reported. A backend reports each shape
    /// once, and more than one encode loop may need it: one per viewer, and
    /// the loop that replaces another after a redial.
    cursor: Option<CursorShapeData>,
    /// Counts the shapes put in `cursor`; 0 before the first one.
    cursor_seq: u64,
    /// A virtual display was asked for and has not been pointed at yet.
    virtual_pending: bool,
    /// The virtual display being shown, and what was shown before it.
    virtual_target: Option<(CaptureTarget, CaptureTarget)>,
}

impl CaptureController {
    /// Wraps `capturer`; nothing is captured until a viewer is added.
    #[must_use]
    pub fn new(capturer: Box<dyn ScreenCapturer>, target: CaptureTarget) -> Self {
        Self {
            capturer,
            target,
            viewers: BTreeSet::new(),
            capturing: false,
            last_poll_ok_at: None,
            cursor: None,
            cursor_seq: 0,
            virtual_pending: false,
            virtual_target: None,
        }
    }

    /// Registers a viewer, starting capture if it is the first one.
    ///
    /// Idempotent per peer: the same viewer twice does not start a second
    /// capture and does not keep it alive after its single revoke.
    ///
    /// # Errors
    /// Propagates the backend error from [`ScreenCapturer::start`]; the viewer
    /// is not registered if capture could not start.
    pub fn add_viewer(&mut self, peer: NodeId) -> Result<()> {
        if self.viewers.contains(&peer) {
            return Ok(());
        }
        if self.viewers.is_empty() {
            self.capturer.start(self.target)?;
            self.capturing = true;
        }
        self.viewers.insert(peer);
        Ok(())
    }

    /// Removes a viewer, stopping capture with the last one.
    pub fn remove_viewer(&mut self, peer: &NodeId) {
        if !self.viewers.remove(peer) {
            return;
        }
        if self.viewers.is_empty() {
            self.stop();
        }
    }

    /// Drops every viewer and stops capture: revoke, screen lock or user
    /// switch (§8.1, §18).
    pub fn stop(&mut self) {
        self.viewers.clear();
        if self.capturing {
            self.capturer.stop();
            self.capturing = false;
            self.cursor = None;
        }
    }

    /// Points capture at a different monitor (§11 `MonitorSelect`; ADR 0028).
    ///
    /// A live capture is restarted on the new target immediately, so the
    /// encode loop's very next frame shows the new display; an idle
    /// controller only remembers the choice for its next `add_viewer`.
    ///
    /// # Errors
    /// Whatever [`ScreenCapturer::start`] reports for the new target — an id
    /// past the display count is the caller's malformed request, not a
    /// silent keep-capturing-the-old-screen.
    pub fn set_target(&mut self, target: CaptureTarget) -> Result<()> {
        self.target = target;
        if self.capturing {
            // `start` drops the previous duplication first on the platforms
            // that cap them, so this cannot compete with itself.
            self.capturer.start(target)?;
        }
        Ok(())
    }

    /// What this controller is pointed at right now.
    #[must_use]
    pub const fn target(&self) -> CaptureTarget {
        self.target
    }

    /// Number of viewers currently holding a `view` grant.
    #[must_use]
    pub fn viewer_count(&self) -> usize {
        self.viewers.len()
    }

    /// Whether the backend is currently capturing.
    #[must_use]
    pub const fn is_capturing(&self) -> bool {
        self.capturing
    }

    /// What this backend allows on the input side (§11.1).
    #[must_use]
    pub fn input_capability(&self) -> InputCapability {
        self.capturer.input_capability()
    }

    /// Next frame, or `None` when the screen has not changed (§11.1).
    ///
    /// # Errors
    /// [`MediaError::CaptureUnavailable`] when no viewer is attached, plus
    /// whatever the backend reports.
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        if !self.capturing {
            return Err(MediaError::CaptureUnavailable(
                "no viewer holds a view grant: capture must not run".to_owned(),
            ));
        }
        let result = self.capturer.next_frame();
        if result.is_ok() {
            self.last_poll_ok_at = Some(std::time::Instant::now());
        }
        result
    }

    /// Whether the backend's [`Self::next_frame`] waits for a change itself
    /// (ADR 0139); see [`ScreenCapturer::waits_for_change`].
    #[must_use]
    pub fn waits_for_change(&self) -> bool {
        self.capturer.waits_for_change()
    }

    /// The host's cursor, when the backend can report it and the caller does
    /// not have it yet (§11's `CursorShape`).
    ///
    /// `seen` is the caller's own mark, 0 to begin with, so every encode loop
    /// gets every shape: one that starts while the cursor stands still is
    /// told what it is now, instead of leaving its guest with the last shape
    /// the previous loop happened to deliver.
    ///
    /// Gated on `capturing` exactly like [`Self::next_frame`]: "no viewer, no
    /// capture" (§8.1) covers the pointer too, and a cursor read from an idle
    /// controller would be the one thing this gate does not stop.
    pub fn cursor_shape(&mut self, seen: &mut u64) -> Option<CursorShapeData> {
        if !self.capturing {
            return None;
        }
        if let Some(shape) = self.capturer.cursor_shape() {
            self.cursor = Some(shape);
            self.cursor_seq += 1;
        }
        if *seen == self.cursor_seq {
            return None;
        }
        *seen = self.cursor_seq;
        self.cursor.clone()
    }

    /// Stops or resumes drawing the cursor into captured frames (§11).
    ///
    /// Whether it takes effect is the backend's answer, not this one's: a
    /// compositor that owns the decision ignores it, and the guest then never
    /// receives a shape and never draws one.
    pub fn set_cursor_embedded(&mut self, embedded: bool) {
        self.capturer.set_cursor_embedded(embedded);
    }

    /// The whole current screen for the caller alone, changed or not
    /// ([`ScreenCapturer::snapshot`]; ADR 0141).
    ///
    /// Gated on `capturing` like everything that touches pixels: with no
    /// viewer there is no screen to hand out.
    pub fn snapshot(&mut self) -> Option<Frame> {
        if !self.capturing {
            return None;
        }
        self.capturer.snapshot()
    }

    /// Every mode the monitor this controller currently targets actually
    /// supports (docs/bugs/16-host-display-mode.md #1).
    ///
    /// Not gated on [`Self::is_capturing`]: unlike a frame or a cursor
    /// bitmap, a mode list touches nobody's screen contents, and a guest that
    /// has not yet been added as a viewer still needs to see it to decide
    /// whether to ask for a switch at all.
    #[must_use]
    pub fn display_modes(&self) -> Vec<DisplayMode> {
        self.capturer.display_modes(self.target)
    }

    /// Whether the backend behind this controller can change display modes at
    /// all — [`ScreenCapturer::display_modes_supported`] of the capturer in
    /// use.
    #[must_use]
    pub fn display_modes_supported(&self) -> bool {
        self.capturer.display_modes_supported()
    }

    /// Switches the monitor this controller currently targets to `mode`
    /// (docs/bugs/16-host-display-mode.md #2).
    ///
    /// # Errors
    /// Whatever [`ScreenCapturer::set_display_mode`] reports.
    pub fn set_display_mode(&mut self, mode: DisplayMode) -> Result<()> {
        self.capturer.set_display_mode(self.target, mode)
    }

    /// The monitor this controller currently targets, as it is set up right
    /// now (docs/bugs/16-host-display-mode.md #3): what a caller remembers
    /// before its first switch, so there is something to restore.
    ///
    /// `None` when the platform cannot report a current mode at all — the
    /// same honest-empty contract [`Self::display_modes`] follows.
    #[must_use]
    pub fn current_display_mode(&self) -> Option<DisplayMode> {
        self.capturer.current_display_mode(self.target)
    }

    /// Whether a virtual display can be made here
    /// ([`ScreenCapturer::virtual_display_supported`]; ADR 0197).
    #[must_use]
    pub fn virtual_display_supported(&self) -> bool {
        self.capturer.virtual_display_supported()
    }

    /// Asks for a virtual display of `spec`'s size, or resizes the one there
    /// is (ADR 0197).
    ///
    /// # Errors
    /// Whatever [`ScreenCapturer::add_virtual_display`] reports. A display
    /// there was before is gone then, and capture is back where it was.
    pub fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> Result<()> {
        if let Err(error) = self.capturer.add_virtual_display(spec.aligned()) {
            self.remove_virtual_display();
            return Err(error);
        }
        self.virtual_pending = true;
        Ok(())
    }

    /// Where the virtual display stands. The first call that finds it ready
    /// points capture at it.
    pub fn virtual_display(&mut self) -> VirtualDisplayState {
        let state = self.capturer.virtual_display();
        match &state {
            VirtualDisplayState::Ready(monitor) if self.virtual_pending => {
                self.virtual_pending = false;
                let target = CaptureTarget::Display(monitor.id);
                let before = self
                    .virtual_target
                    .map_or(self.target, |(_, before)| before);
                self.virtual_target = Some((target, before));
                if let Err(error) = self.set_target(target) {
                    self.remove_virtual_display();
                    return VirtualDisplayState::Failed(error.to_string());
                }
            }
            VirtualDisplayState::Failed(_) => self.remove_virtual_display(),
            _ => {}
        }
        state
    }

    /// Takes the virtual display away and shows what was shown before it,
    /// unless a guest has picked another monitor since.
    pub fn remove_virtual_display(&mut self) {
        self.capturer.remove_virtual_display();
        self.virtual_pending = false;
        let Some((shown, before)) = self.virtual_target.take() else {
            return;
        };
        if self.target != shown {
            return;
        }
        if let Err(error) = self.set_target(before) {
            tracing::warn!(%error, "could not go back to the monitor shown before");
            if let Err(error) = self.set_target(CaptureTarget::PrimaryDisplay) {
                tracing::warn!(%error, "could not capture the primary monitor either");
            }
        }
    }

    /// Whether [`Self::next_frame`] has answered successfully at least once
    /// since `since` (docs/bugs/16-host-display-mode.md #3).
    ///
    /// The confirmation signal for the display-mode auto-revert timeout: a
    /// physical mode switch that leaves capture unable to produce anything
    /// — new frame or not — is exactly the failure the timeout exists to
    /// catch.
    #[must_use]
    pub fn healthy_since(&self, since: std::time::Instant) -> bool {
        self.last_poll_ok_at.is_some_and(|at| at >= since)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// ADR 0196: one notch of a guest's mouse is one click of an X11 host's
    /// wheel, and the small steps of a finger add up to one.
    #[test]
    fn wheel_units_add_up_to_whole_notches() {
        let mut owed = 0;
        assert_eq!(wheel_notches(&mut owed, 100), 1);
        assert_eq!(wheel_notches(&mut owed, -100), -1);
        assert_eq!(owed, 0);
        let clicks: i32 = (0..25).map(|_| wheel_notches(&mut owed, 10)).sum();
        assert_eq!((clicks, owed), (2, 50));
        // Turning back starts over rather than paying off the other way first.
        assert_eq!(wheel_notches(&mut owed, -99), 0);
        assert_eq!(wheel_notches(&mut owed, -1), -1);
        assert_eq!(wheel_notches(&mut owed, i16::MIN), -327);
    }

    /// A capturer that counts the snapshots it is asked for and answers
    /// each with a one-pixel picture.
    #[derive(Debug)]
    struct CountingSnapshots(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl ScreenCapturer for CountingSnapshots {
        fn start(&mut self, _target: CaptureTarget) -> Result<()> {
            Ok(())
        }
        fn next_frame(&mut self) -> Result<Option<Frame>> {
            Ok(None)
        }
        fn stop(&mut self) {}
        fn input_capability(&self) -> InputCapability {
            InputCapability::None
        }
        fn snapshot(&mut self) -> Option<Frame> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(Frame::cpu(1, 1, PixelFormat::Bgra8, 0, vec![0; 4]))
        }
    }

    /// ADR 0141: a snapshot reaches the backend only while something is
    /// being captured — like every other call that touches pixels — and its
    /// picture comes back to the caller.
    #[test]
    fn a_snapshot_reaches_the_backend_only_while_capturing() {
        use std::sync::atomic::Ordering;
        let snapshots = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut controller = CaptureController::new(
            Box::new(CountingSnapshots(std::sync::Arc::clone(&snapshots))),
            CaptureTarget::PrimaryDisplay,
        );
        assert!(controller.snapshot().is_none(), "a picture with no viewer");
        assert_eq!(snapshots.load(Ordering::Relaxed), 0);
        controller.add_viewer(peer(7)).unwrap();
        assert!(controller.snapshot().is_some());
        assert_eq!(snapshots.load(Ordering::Relaxed), 1);
        controller.remove_viewer(&peer(7));
        assert!(
            controller.snapshot().is_none(),
            "a picture after the last viewer left"
        );
        assert_eq!(snapshots.load(Ordering::Relaxed), 1);
    }

    /// gap-tasks/05: inside ChromeOS's container the host role is refused the
    /// way a missing backend is, so the honest "no picture" path runs instead
    /// of a capture of Xwayland's empty root window.
    #[test]
    fn a_chromeos_container_is_refused_as_having_no_capture() {
        assert!(matches!(
            refuse_inside_chromeos_container(true),
            Err(MediaError::CaptureUnavailable(_))
        ));
        assert!(refuse_inside_chromeos_container(false).is_ok());
    }

    /// Capturer that counts starts and stops and always yields the same frame.
    #[derive(Debug, Default)]
    struct CountingCapturer {
        starts: usize,
        stops: usize,
        running: bool,
        /// One cursor, handed out once — the shape of a real backend, which
        /// answers `None` for a cursor that has not changed.
        cursor_taken: bool,
    }

    impl ScreenCapturer for CountingCapturer {
        fn start(&mut self, _target: CaptureTarget) -> Result<()> {
            self.starts += 1;
            self.running = true;
            Ok(())
        }

        fn cursor_shape(&mut self) -> Option<CursorShapeData> {
            if self.cursor_taken {
                return None;
            }
            self.cursor_taken = true;
            cursor_shape(1, 1, 0, 0, vec![0, 0, 0, 255])
        }

        fn next_frame(&mut self) -> Result<Option<Frame>> {
            assert!(self.running, "frames must never be produced while stopped");
            Ok(Some(Frame::cpu(2, 1, PixelFormat::Bgra8, 0, vec![0; 8])))
        }

        fn stop(&mut self) {
            self.stops += 1;
            self.running = false;
        }

        fn input_capability(&self) -> InputCapability {
            InputCapability::Full
        }
    }

    fn peer(n: u8) -> NodeId {
        iroh_base::SecretKey::from_bytes(&[n; 32]).public()
    }

    #[test]
    fn nothing_is_captured_without_a_viewer() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        assert!(!controller.is_capturing());
        assert!(matches!(
            controller.next_frame(),
            Err(MediaError::CaptureUnavailable(_))
        ));
    }

    #[test]
    fn capture_starts_with_the_first_viewer_and_stops_with_the_last() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );

        controller.add_viewer(peer(1)).unwrap();
        assert!(controller.is_capturing());
        assert!(controller.next_frame().unwrap().is_some());

        controller.add_viewer(peer(2)).unwrap();
        // A second viewer must not start a second capture.
        assert_eq!(controller.viewer_count(), 2);

        controller.remove_viewer(&peer(1));
        assert!(controller.is_capturing(), "one viewer is still watching");

        controller.remove_viewer(&peer(2));
        assert!(!controller.is_capturing());
        assert_eq!(controller.viewer_count(), 0);
        assert!(matches!(
            controller.next_frame(),
            Err(MediaError::CaptureUnavailable(_))
        ));
    }

    #[test]
    fn adding_the_same_viewer_twice_does_not_outlive_its_revoke() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        controller.add_viewer(peer(1)).unwrap();
        controller.add_viewer(peer(1)).unwrap();
        assert_eq!(controller.viewer_count(), 1);
        controller.remove_viewer(&peer(1));
        assert!(!controller.is_capturing());
    }

    #[test]
    fn stop_drops_every_viewer_at_once() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        controller.add_viewer(peer(1)).unwrap();
        controller.add_viewer(peer(2)).unwrap();
        controller.stop();
        assert_eq!(controller.viewer_count(), 0);
        assert!(!controller.is_capturing());
    }

    /// A backend whose virtual display is monitor 1, is there at the second
    /// look, and is refused when it is asked to be `refuse_width` wide.
    #[derive(Debug, Default)]
    struct VirtualCapturer {
        asked: Option<VirtualDisplaySpec>,
        looks: u32,
        targets: std::sync::Arc<std::sync::Mutex<Vec<CaptureTarget>>>,
        refuse_width: u32,
    }

    impl ScreenCapturer for VirtualCapturer {
        fn start(&mut self, target: CaptureTarget) -> Result<()> {
            self.targets.lock().unwrap().push(target);
            Ok(())
        }
        fn next_frame(&mut self) -> Result<Option<Frame>> {
            Ok(None)
        }
        fn stop(&mut self) {}
        fn input_capability(&self) -> InputCapability {
            InputCapability::None
        }
        fn virtual_display_supported(&self) -> bool {
            true
        }
        fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> Result<()> {
            self.asked = Some(spec);
            self.looks = 0;
            Ok(())
        }
        fn virtual_display(&mut self) -> VirtualDisplayState {
            let Some(spec) = self.asked else {
                return VirtualDisplayState::None;
            };
            self.looks += 1;
            if self.looks < 2 {
                VirtualDisplayState::Starting
            } else if spec.width == self.refuse_width {
                self.asked = None;
                VirtualDisplayState::Failed("no".to_owned())
            } else {
                VirtualDisplayState::Ready(HostMonitor {
                    id: 1,
                    width: spec.width,
                    height: spec.height,
                    primary: false,
                })
            }
        }
        fn remove_virtual_display(&mut self) {
            self.asked = None;
        }
    }

    const VIRTUAL: VirtualDisplaySpec = VirtualDisplaySpec {
        width: 1_601,
        height: 901,
        scale_percent: 100,
        refresh_hz: 60,
    };

    /// ADR 0197: a virtual display is shown once it is there, is not shown
    /// again over a guest's own later pick, and what was shown before comes
    /// back when it goes.
    #[test]
    fn a_virtual_display_is_shown_once_and_what_was_there_comes_back() {
        let targets = std::sync::Arc::default();
        let mut controller = CaptureController::new(
            Box::new(VirtualCapturer {
                targets: std::sync::Arc::clone(&targets),
                ..VirtualCapturer::default()
            }),
            CaptureTarget::Display(0),
        );
        controller.add_viewer(peer(1)).unwrap();
        controller.add_virtual_display(VIRTUAL).unwrap();
        assert_eq!(controller.virtual_display(), VirtualDisplayState::Starting);
        assert_eq!(controller.target(), CaptureTarget::Display(0));
        let VirtualDisplayState::Ready(monitor) = controller.virtual_display() else {
            panic!("it is there at the second look");
        };
        assert_eq!((monitor.width, monitor.height), (1_600, 900));
        assert_eq!(controller.target(), CaptureTarget::Display(1));

        controller.set_target(CaptureTarget::Display(0)).unwrap();
        let _ = controller.virtual_display();
        assert_eq!(controller.target(), CaptureTarget::Display(0));

        // Asked for in another size it is shown again.
        controller.add_virtual_display(VIRTUAL).unwrap();
        let _ = controller.virtual_display();
        let _ = controller.virtual_display();
        assert_eq!(controller.target(), CaptureTarget::Display(1));
        controller.remove_virtual_display();
        assert_eq!(controller.target(), CaptureTarget::Display(0));
        assert_eq!(controller.virtual_display(), VirtualDisplayState::None);
        assert_eq!(
            *targets.lock().unwrap(),
            [0, 1, 0, 1, 0].map(CaptureTarget::Display)
        );
    }

    /// A display refused while another size of it was being shown leaves the
    /// guest on the monitor it had before either.
    #[test]
    fn a_refused_virtual_display_leaves_the_monitor_there_was() {
        let mut controller = CaptureController::new(
            Box::new(VirtualCapturer {
                refuse_width: 800,
                ..VirtualCapturer::default()
            }),
            CaptureTarget::PrimaryDisplay,
        );
        controller.add_virtual_display(VIRTUAL).unwrap();
        let _ = controller.virtual_display();
        let _ = controller.virtual_display();
        assert_eq!(controller.target(), CaptureTarget::Display(1));
        controller
            .add_virtual_display(VirtualDisplaySpec {
                width: 800,
                ..VIRTUAL
            })
            .unwrap();
        let _ = controller.virtual_display();
        assert!(matches!(
            controller.virtual_display(),
            VirtualDisplayState::Failed(_)
        ));
        assert_eq!(controller.target(), CaptureTarget::PrimaryDisplay);
    }

    /// A backend that says nothing about virtual displays refuses one.
    #[test]
    fn a_backend_without_virtual_displays_refuses_one() {
        let mut controller = CaptureController::new(
            Box::new(StubCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        assert!(!controller.virtual_display_supported());
        assert!(controller.add_virtual_display(VIRTUAL).is_err());
        assert_eq!(controller.virtual_display(), VirtualDisplayState::None);
    }

    #[test]
    fn session_type_from_xdg_session_type_wins_over_everything_else() {
        assert_eq!(
            session_type_from(Some("x11"), Some("wayland-0"), Some(":0")),
            SessionType::X11
        );
        assert_eq!(
            session_type_from(Some("wayland"), None, Some(":0")),
            SessionType::Wayland
        );
    }

    #[test]
    fn session_type_falls_back_to_wayland_display_when_xdg_session_type_is_absent() {
        assert_eq!(
            session_type_from(None, Some("wayland-0"), None),
            SessionType::Wayland
        );
    }

    #[test]
    fn session_type_falls_back_to_x11_display_when_nothing_else_is_set() {
        assert_eq!(session_type_from(None, None, Some(":0")), SessionType::X11);
    }

    #[test]
    fn session_type_is_unknown_with_no_signal_at_all() {
        assert_eq!(session_type_from(None, None, None), SessionType::Unknown);
    }

    fn mode(width: u32, height: u32, refresh_hz: u32) -> DisplayMode {
        DisplayMode {
            width,
            height,
            refresh_hz,
        }
    }

    /// The picker offers resolutions, not rates: a driver listing one size
    /// at several rates must still cost one row (docs/bugs/
    /// 16-host-display-mode.md #1).
    #[test]
    fn folding_keeps_one_mode_per_resolution_largest_first() {
        let folded = fold_display_modes_by_resolution(
            vec![
                mode(1920, 1080, 60),
                mode(3840, 2160, 30),
                mode(1920, 1080, 144),
                mode(3840, 2160, 60),
                mode(1920, 1080, 60),
            ],
            None,
        );
        assert_eq!(folded, vec![mode(3840, 2160, 60), mode(1920, 1080, 144)]);
    }

    /// A resolution change must not also become a refresh-rate change: where
    /// the host's current rate exists at the target resolution, that is the
    /// mode announced, whatever higher rate the driver lists beside it.
    #[test]
    fn folding_prefers_the_rate_the_host_is_already_running() {
        let folded = fold_display_modes_by_resolution(
            vec![
                mode(1920, 1080, 144),
                mode(1920, 1080, 60),
                mode(1280, 720, 75),
                mode(1280, 720, 120),
            ],
            Some(60),
        );
        // 1280x720 has no 60 Hz mode at all, so its highest rate wins there.
        assert_eq!(folded, vec![mode(1920, 1080, 60), mode(1280, 720, 120)]);
    }

    /// The cap is a hostile-peer bound, not a shortlist: it must not be
    /// reachable by any real monitor, and what it does cut is the smallest
    /// resolutions rather than the native one.
    #[test]
    fn folding_caps_at_the_protocol_bound_keeping_the_largest() {
        let modes: Vec<_> = (1..=u32::try_from(MAX_DISPLAY_MODES_PER_HOST).unwrap() + 5)
            .map(|n| mode(n * 100, n * 50, 60))
            .collect();
        let widest = modes.last().copied().unwrap();
        let folded = fold_display_modes_by_resolution(modes, None);
        assert_eq!(folded.len(), MAX_DISPLAY_MODES_PER_HOST);
        assert_eq!(folded.first().copied(), Some(widest));
    }

    /// §8.1 covers the pointer too: an idle controller reports no cursor, for
    /// the same reason it refuses a frame.
    #[test]
    fn no_viewer_means_no_cursor_either() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        let mut seen = 0;
        assert!(controller.cursor_shape(&mut seen).is_none());

        let watcher = peer(7);
        controller.add_viewer(watcher).unwrap();
        assert!(
            controller.cursor_shape(&mut seen).is_some(),
            "a live capture reports its cursor"
        );
        assert!(
            controller.cursor_shape(&mut seen).is_none(),
            "an unchanged cursor is reported once and not again"
        );

        controller.remove_viewer(&watcher);
        assert!(controller.cursor_shape(&mut 0).is_none());
    }

    /// The loop that replaces another after a redial, or serves a second
    /// viewer, gets the cursor the first one already took: the backend
    /// reports a shape once, and a guest left without it kept drawing the
    /// previous one until the cursor next changed.
    #[test]
    fn a_second_loop_gets_the_cursor_the_first_one_took() {
        let mut controller = CaptureController::new(
            Box::new(CountingCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        );
        controller.add_viewer(peer(7)).unwrap();
        let first = controller.cursor_shape(&mut 0);
        assert!(first.is_some());

        let mut seen = 0;
        assert_eq!(controller.cursor_shape(&mut seen), first);
        assert!(controller.cursor_shape(&mut seen).is_none());
    }

    fn stamped(timestamp_us: u64) -> Frame {
        Frame::cpu(2, 2, PixelFormat::Bgra8, timestamp_us, vec![0; 16])
    }

    /// ADR 0139: the picture still waiting is replaced by a newer one, never
    /// the other way round, and is taken once.
    #[test]
    fn the_latest_frame_keeps_the_newest_picture() {
        let now = std::time::Duration::ZERO;
        let latest = LatestFrame::default();
        assert!(latest.take_within(now).is_none());
        latest.put(stamped(1));
        latest.put(stamped(2));
        assert_eq!(
            latest.take_within(now).map(|frame| frame.timestamp_us),
            Some(2)
        );
        assert!(latest.take_within(now).is_none(), "a picture is taken once");
    }

    /// ADR 0139: a wait ends the moment a picture is put, and runs out with
    /// nothing when none is.
    #[test]
    fn the_latest_frame_waits_for_a_picture_and_no_longer_than_asked() {
        let latest = std::sync::Arc::new(LatestFrame::default());
        let started = std::time::Instant::now();
        assert!(
            latest
                .take_within(std::time::Duration::from_millis(20))
                .is_none()
        );
        assert!(started.elapsed() >= std::time::Duration::from_millis(20));

        let producer = std::sync::Arc::clone(&latest);
        let putting = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            producer.put(stamped(3));
        });
        let started = std::time::Instant::now();
        let taken = latest.take_within(std::time::Duration::from_secs(5));
        assert_eq!(taken.map(|frame| frame.timestamp_us), Some(3));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "the wait ended on the put, not on its timeout"
        );
        putting.join().unwrap();
    }
}
