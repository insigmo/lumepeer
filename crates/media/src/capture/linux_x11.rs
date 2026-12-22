//! X11 capture (design doc §11).
//!
//! Lower-trust path: X11 gives any client access to the whole screen, so this
//! backend requires a visible on-screen indicator for the duration of the
//! session (§11, ADR 0003). Wayland via xdg-desktop-portal is the trusted path
//! and lands later.
//!
//! Frames are read with the core `GetImage` request through `x11rb`, which is
//! pure safe Rust. The MIT-SHM path of §6 is a later optimization: it needs a
//! shared segment and therefore `unsafe`, which is not worth it before the
//! resource gates of §15 actually measure the difference.
//!
//! `GetImage` never contains the pointer — X11 has no such thing as a screen
//! capture with the cursor in it — so this backend has to draw it itself, from
//! XFIXES. That is also why it needs none of the "clean background" cache the
//! Windows backend keeps (`capture/windows.rs`): DXGI hands the same surface
//! back between presents, so compositing twice onto it would leave a trail,
//! while every `GetImage` here is a fresh, cursor-free buffer.

use lumepeer_core::constants::{
    ENCODE_DEFAULT_FPS, MAX_CURSOR_SHAPE_PIXELS, MAX_MONITORS_PER_HOST,
};
use lumepeer_core::protocol::CursorShapeData;
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, Screen};
use x11rb::rust_connection::RustConnection;

use lumepeer_core::protocol::{InputDetail, InputEventPayload, POINTER_BUTTON_LOGICAL_BASE};

use super::linux_x11_virtual::{self, X11VirtualDisplay};
use crate::capture::{
    CaptureTarget, Frame, InputCapability, InputInjector, PixelFormat, ScreenCapturer,
    VirtualDisplaySpec, VirtualDisplayState, cursor_shape,
};
use crate::error::{MediaError, Result};

/// All planes of the image.
const ALL_PLANES: u32 = !0;

/// Bytes per pixel of the BGRA buffers on both sides of the compositing.
const BGRA_BYTES: usize = 4;

/// Opaque alpha.
const OPAQUE: u16 = 255;

/// `RandR` version this backend asks for. `GetMonitors` is a 1.5 request, and
/// 1.5 is what every X server shipped since 2015 answers; an older server
/// simply fails `QueryVersion` and monitor enumeration falls back to the X
/// screen (ADR 0028).
pub(super) const RANDR_MAJOR: u32 = 1;
/// See [`RANDR_MAJOR`].
pub(super) const RANDR_MINOR: u32 = 5;

/// XFIXES version this backend asks for. 1.0 is where `GetCursorImage`
/// appeared, and nothing here needs anything later.
const XFIXES_MAJOR: u32 = 1;
const XFIXES_MINOR: u32 = 0;

/// The host's pointer, as XFIXES reports it.
#[derive(Debug, Clone)]
struct Pointer {
    /// Top-left of the shape on the *captured frame*, not on the root
    /// window: XFIXES reports root coordinates, and [`Active::read_pointer`]
    /// subtracts the captured monitor's origin so that a cursor on another
    /// head lands outside the frame and `composite_pointer` clips it away
    /// (ADR 0028).
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    hotspot_x: u16,
    hotspot_y: u16,
    /// Premultiplied BGRA, `width * height * 4` bytes.
    pixels: Vec<u8>,
    /// The server's own identity for this shape. It changes exactly when the
    /// bitmap does, which is what lets [`ScreenCapturer::cursor_shape`] answer
    /// "unchanged" without comparing pixels.
    serial: u32,
}

/// One capturable rectangle of this X display, in `RandR`'s own reply order.
///
/// `RandR` monitors, not X screens: on every desktop shipped this decade a
/// multi-head setup is one X screen spanning every head, so `setup.roots`
/// has a single entry covering the whole virtual desktop and enumerating it
/// would report "one monitor" on a three-monitor machine. `RandR` 1.5's
/// `GetMonitors` is the request that reports the heads themselves, and the
/// order it replies in is the order [`CaptureTarget::Display`] indexes
/// (ADR 0028).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MonitorRect {
    /// Left edge on the root window, which is where `GetImage` reads from.
    pub x: i16,
    /// Top edge on the root window.
    pub y: i16,
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// Whether `RandR` marks this the primary head.
    pub primary: bool,
}

/// Every active `RandR` monitor of `screen`, or the X screen itself when `RandR`
/// cannot answer.
///
/// Never an error and never empty: an X server that refuses `GetMonitors`
/// (too old, or the extension not built in) still has a root window with a
/// size, and reporting that one rectangle is the honest degraded answer —
/// the same thing this backend captured before `RandR` was consulted at all.
/// Capped at [`MAX_MONITORS_PER_HOST`], which is the bound
/// `MessageEnvelope::check_limits` rejects a `MonitorsList` for exceeding:
/// truncating here costs the ninth monitor, while not truncating costs the
/// guest the whole list.
pub(crate) fn monitor_rects(connection: &RustConnection, screen: &Screen) -> Vec<MonitorRect> {
    let fallback = || {
        // The size in the connection setup is the screen as it was when that
        // connection opened, and X never updates it. The capturer and the
        // injector keep theirs open through resizes, so the root is asked.
        let (width, height) = connection
            .get_geometry(screen.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or((screen.width_in_pixels, screen.height_in_pixels), |root| {
                (root.width, root.height)
            });
        vec![MonitorRect {
            x: 0,
            y: 0,
            width,
            height,
            primary: true,
        }]
    };

    if connection
        .randr_query_version(RANDR_MAJOR, RANDR_MINOR)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_none()
    {
        tracing::debug!("RandR did not answer QueryVersion: reporting the X screen as one monitor");
        return fallback();
    }

    // `get_active = true` asks for the heads that currently show something;
    // a disconnected output is not a monitor a guest can be pointed at.
    let Some(reply) = connection
        .randr_get_monitors(screen.root, true)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        tracing::debug!("RandR refused GetMonitors: reporting the X screen as one monitor");
        return fallback();
    };

    let mut rects: Vec<MonitorRect> = reply
        .monitors
        .iter()
        .filter(|info| info.width > 0 && info.height > 0)
        .take(MAX_MONITORS_PER_HOST)
        .map(|info| MonitorRect {
            x: info.x,
            y: info.y,
            width: info.width,
            height: info.height,
            primary: info.primary,
        })
        .collect();

    if rects.is_empty() {
        // `RandR` answered with nothing usable, which a headless or
        // mid-reconfiguration server does. The root window is still there.
        return fallback();
    }

    // `RandR` does not promise a primary head, and servers that nobody ran
    // `xrandr --primary` against do not mark one — Xvfb and Xwayland both
    // report `primary: false` for their only monitor. A `MonitorsList` with
    // no primary in it leaves the guest with no monitor to open on, so the
    // first head takes the flag. Exactly one entry carries it either way.
    if !rects.iter().any(|rect| rect.primary)
        && let Some(first) = rects.first_mut()
    {
        first.primary = true;
    }
    rects
}

/// Every monitor of the current X display, for the §11 `MonitorsList`
/// (ADR 0028).
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] when there is no X display to connect
/// to at all — the same condition [`ScreenCapturer::start`] refuses on.
pub fn host_monitors() -> Result<Vec<crate::capture::HostMonitor>> {
    let (connection, screen_num) = x11rb::connect(None).map_err(|e| {
        MediaError::CaptureUnavailable(format!("cannot connect to the X server: {e}"))
    })?;
    let screen = connection.setup().roots[screen_num].clone();
    Ok(monitor_rects(&connection, &screen)
        .iter()
        .enumerate()
        .map(|(index, rect)| crate::capture::HostMonitor {
            // The enumeration index, which is what `CaptureTarget::Display`
            // takes: `MAX_MONITORS_PER_HOST` is 8, so it always fits.
            id: u32::try_from(index).unwrap_or(0),
            width: u32::from(rect.width),
            height: u32::from(rect.height),
            primary: rect.primary,
        })
        .collect())
}

/// The entry of [`host_monitors`] that `output` drives (ADR 0197).
fn monitor_on(output: u32) -> Result<crate::capture::HostMonitor> {
    let refused =
        |e: &dyn std::fmt::Display| MediaError::CaptureUnavailable(format!("GetMonitors: {e}"));
    let (connection, screen_num) = x11rb::connect(None).map_err(|e| refused(&e))?;
    let root = connection.setup().roots[screen_num].root;
    let monitors = connection
        .randr_get_monitors(root, true)
        .map_err(|e| refused(&e))?
        .reply()
        .map_err(|e| refused(&e))?
        .monitors;
    // The filter and the bound `monitor_rects` applies, so the index is one
    // `CaptureTarget::Display` takes.
    monitors
        .iter()
        .filter(|info| info.width > 0 && info.height > 0)
        .take(MAX_MONITORS_PER_HOST)
        .enumerate()
        .find(|(_, info)| info.outputs.contains(&output))
        .map(|(index, info)| crate::capture::HostMonitor {
            id: u32::try_from(index).unwrap_or(0),
            width: u32::from(info.width),
            height: u32::from(info.height),
            primary: info.primary,
        })
        .ok_or_else(|| refused(&"the virtual display is not among them"))
}

/// Every mode the output driving `target`'s monitor supports (§11.1;
/// docs/bugs/16-host-display-mode.md #1; D7 point 2).
///
/// A fresh `RandR` query rather than a reuse of [`monitor_rects`]: that
/// helper discards the `outputs` field a mode lookup needs, and copying its
/// filter/fallback rules here would either duplicate them or force
/// `MonitorRect` to give up `Copy` for a field only this path wants.
///
/// Never fails outward: any step this cannot complete (no `RandR`, no such
/// monitor, an output with no modes) collapses to an empty list, the same
/// honest-empty contract [`ScreenCapturer::display_modes`]'s default
/// documents.
#[must_use]
pub fn display_modes_for(target: CaptureTarget) -> Vec<crate::capture::DisplayMode> {
    display_modes_for_inner(target).unwrap_or_default()
}

fn display_modes_for_inner(target: CaptureTarget) -> Option<Vec<crate::capture::DisplayMode>> {
    let (connection, screen_num) = x11rb::connect(None).ok()?;
    let screen = connection.setup().roots[screen_num].clone();
    connection
        .randr_query_version(RANDR_MAJOR, RANDR_MINOR)
        .ok()?
        .reply()
        .ok()?;

    let monitors_reply = connection
        .randr_get_monitors(screen.root, true)
        .ok()?
        .reply()
        .ok()?;
    let mut monitors: Vec<_> = monitors_reply
        .monitors
        .into_iter()
        .filter(|info| info.width > 0 && info.height > 0)
        .take(MAX_MONITORS_PER_HOST)
        .collect();
    if monitors.is_empty() {
        return None;
    }
    // Same primary fix-up `monitor_rects` applies, so `PrimaryDisplay` and
    // `Display(0)` name the same head this enumeration and that one agree on.
    if !monitors.iter().any(|info| info.primary)
        && let Some(first) = monitors.first_mut()
    {
        first.primary = true;
    }

    let index = match target {
        CaptureTarget::PrimaryDisplay => monitors.iter().position(|info| info.primary)?,
        CaptureTarget::Display(n) => usize::try_from(n).ok()?,
    };
    let output = *monitors.get(index)?.outputs.first()?;

    let resources = connection
        .randr_get_screen_resources(screen.root)
        .ok()?
        .reply()
        .ok()?;
    let output_info = connection
        .randr_get_output_info(output, resources.config_timestamp)
        .ok()?
        .reply()
        .ok()?;

    let modes: Vec<_> = output_info
        .modes
        .iter()
        .filter_map(|mode_id| resources.modes.iter().find(|info| info.id == *mode_id))
        .filter_map(mode_info_to_display_mode)
        .collect();
    // The rate this output is running at right now, so folding one mode per
    // resolution keeps it wherever the target resolution offers it. Read
    // from the CRTC already reachable here rather than through
    // `current_display_mode_for`, which would open a second X connection to
    // answer the same question.
    let current_hz = (output_info.crtc != 0)
        .then(|| {
            connection
                .randr_get_crtc_info(output_info.crtc, resources.config_timestamp)
                .ok()?
                .reply()
                .ok()
        })
        .flatten()
        .and_then(|crtc_info| {
            resources
                .modes
                .iter()
                .find(|info| info.id == crtc_info.mode)
        })
        .and_then(mode_info_to_display_mode)
        .map(|mode| mode.refresh_hz);
    Some(crate::capture::fold_display_modes_by_resolution(
        modes, current_hz,
    ))
}

/// Converts one `RandR` `ModeInfo` into a [`crate::capture::DisplayMode`],
/// applying the same interlace/doublescan correction `xrandr(1)` itself uses
/// to turn raw pixel-clock timings into the refresh rate a human recognizes.
///
/// `None` for a degenerate mode (zero geometry or zero total lines) rather
/// than a division that would panic or a rate of zero.
fn mode_info_to_display_mode(
    info: &x11rb::protocol::randr::ModeInfo,
) -> Option<crate::capture::DisplayMode> {
    use x11rb::protocol::randr::ModeFlag;

    if info.width == 0 || info.height == 0 || info.htotal == 0 || info.vtotal == 0 {
        return None;
    }
    let flags = u32::from(info.mode_flags);
    let mut vtotal = u64::from(info.vtotal);
    if flags & u32::from(ModeFlag::DOUBLE_SCAN) != 0 {
        vtotal *= 2;
    }
    if flags & u32::from(ModeFlag::INTERLACE) != 0 {
        vtotal /= 2;
    }
    let denom = u64::from(info.htotal) * vtotal.max(1);
    if denom == 0 {
        return None;
    }
    let refresh_hz = u32::try_from((u64::from(info.dot_clock) + denom / 2) / denom).ok()?;
    if refresh_hz == 0 {
        return None;
    }
    Some(crate::capture::DisplayMode {
        width: u32::from(info.width),
        height: u32::from(info.height),
        refresh_hz,
    })
}

/// The mode the CRTC driving `target`'s monitor is set up with right now
/// (§11.1; docs/bugs/16-host-display-mode.md #3; ADR 0048).
///
/// `None` on anything `RandR` refuses, exactly the honest-empty contract
/// [`display_modes_for`] follows — there is no "current mode" worth
/// reporting from a monitor this cannot even ask about.
#[must_use]
pub fn current_display_mode_for(target: CaptureTarget) -> Option<crate::capture::DisplayMode> {
    let (connection, screen_num) = x11rb::connect(None).ok()?;
    let screen = connection.setup().roots[screen_num].clone();
    connection
        .randr_query_version(RANDR_MAJOR, RANDR_MINOR)
        .ok()?
        .reply()
        .ok()?;

    let monitors_reply = connection
        .randr_get_monitors(screen.root, true)
        .ok()?
        .reply()
        .ok()?;
    let mut monitors: Vec<_> = monitors_reply
        .monitors
        .into_iter()
        .filter(|info| info.width > 0 && info.height > 0)
        .take(MAX_MONITORS_PER_HOST)
        .collect();
    if !monitors.iter().any(|info| info.primary)
        && let Some(first) = monitors.first_mut()
    {
        first.primary = true;
    }
    let index = match target {
        CaptureTarget::PrimaryDisplay => monitors.iter().position(|info| info.primary)?,
        CaptureTarget::Display(n) => usize::try_from(n).ok()?,
    };
    let output = *monitors.get(index)?.outputs.first()?;

    let resources = connection
        .randr_get_screen_resources(screen.root)
        .ok()?
        .reply()
        .ok()?;
    let output_info = connection
        .randr_get_output_info(output, resources.config_timestamp)
        .ok()?
        .reply()
        .ok()?;
    if output_info.crtc == 0 {
        return None;
    }
    let crtc_info = connection
        .randr_get_crtc_info(output_info.crtc, resources.config_timestamp)
        .ok()?
        .reply()
        .ok()?;
    let info = resources
        .modes
        .iter()
        .find(|info| info.id == crtc_info.mode)?;
    mode_info_to_display_mode(info)
}

/// Switches the CRTC driving `target`'s monitor to `mode` (§11.1;
/// docs/bugs/16-host-display-mode.md #2; ADR 0048).
///
/// Refuses with [`MediaError::CaptureUnavailable`] on anything short of a
/// successful `RandR` `SetCrtcConfig` — there is no dry-run flag on X11
/// (unlike Windows' `CDS_TEST`), so this is the real, final apply.
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] for any step `RandR` refuses: no
/// server to connect to, no such monitor or mode, or the server itself
/// rejecting the configuration.
pub fn set_display_mode_for(
    target: CaptureTarget,
    mode: crate::capture::DisplayMode,
) -> Result<()> {
    use x11rb::protocol::randr::SetConfig;

    let (connection, screen_num) = x11rb::connect(None).map_err(|e| {
        MediaError::CaptureUnavailable(format!("cannot connect to the X server: {e}"))
    })?;
    let screen = connection.setup().roots[screen_num].clone();
    connection
        .randr_query_version(RANDR_MAJOR, RANDR_MINOR)
        .map_err(|e| MediaError::CaptureUnavailable(format!("RandR unavailable: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("RandR unavailable: {e}")))?;

    let monitors_reply = connection
        .randr_get_monitors(screen.root, true)
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetMonitors failed: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetMonitors failed: {e}")))?;
    let mut monitors: Vec<_> = monitors_reply
        .monitors
        .into_iter()
        .filter(|info| info.width > 0 && info.height > 0)
        .take(MAX_MONITORS_PER_HOST)
        .collect();
    if !monitors.iter().any(|info| info.primary)
        && let Some(first) = monitors.first_mut()
    {
        first.primary = true;
    }
    let index = match target {
        CaptureTarget::PrimaryDisplay => monitors
            .iter()
            .position(|info| info.primary)
            .ok_or_else(|| MediaError::CaptureUnavailable("no monitor to target".to_owned()))?,
        CaptureTarget::Display(n) => usize::try_from(n)
            .map_err(|_| MediaError::CaptureUnavailable(format!("display index {n} overflows")))?,
    };
    let monitor = monitors
        .get(index)
        .ok_or_else(|| MediaError::CaptureUnavailable(format!("no display {index}")))?;
    let output = *monitor
        .outputs
        .first()
        .ok_or_else(|| MediaError::CaptureUnavailable("monitor has no output".to_owned()))?;

    let resources = connection
        .randr_get_screen_resources(screen.root)
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetScreenResources failed: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetScreenResources failed: {e}")))?;
    let output_info = connection
        .randr_get_output_info(output, resources.config_timestamp)
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetOutputInfo failed: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetOutputInfo failed: {e}")))?;
    let crtc = output_info.crtc;
    if crtc == 0 {
        return Err(MediaError::CaptureUnavailable(
            "this output has no CRTC to reconfigure".to_owned(),
        ));
    }

    // The mode id matching the request: found by re-deriving the same
    // human-facing (width, height, refresh_hz) this output already
    // advertised through `display_modes_for`, since the caller only ever
    // knows a mode by that triple, not by X11's own opaque id.
    let mode_id = output_info
        .modes
        .iter()
        .find_map(|candidate| {
            let info = resources.modes.iter().find(|info| info.id == *candidate)?;
            let converted = mode_info_to_display_mode(info)?;
            (converted == mode).then_some(info.id)
        })
        .ok_or_else(|| {
            MediaError::CaptureUnavailable(format!(
                "{}x{}@{}Hz is not a mode this output supports",
                mode.width, mode.height, mode.refresh_hz
            ))
        })?;

    let crtc_info = connection
        .randr_get_crtc_info(crtc, resources.config_timestamp)
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetCrtcInfo failed: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("GetCrtcInfo failed: {e}")))?;

    let reply = connection
        .randr_set_crtc_config(
            crtc,
            // `CurrentTime` (0): this call is not racing an interactive
            // config-time-stamped client, and the config timestamp above
            // already ties it to the resources just read.
            x11rb::CURRENT_TIME,
            resources.config_timestamp,
            crtc_info.x,
            crtc_info.y,
            mode_id,
            crtc_info.rotation,
            &crtc_info.outputs,
        )
        .map_err(|e| MediaError::CaptureUnavailable(format!("SetCrtcConfig failed: {e}")))?
        .reply()
        .map_err(|e| MediaError::CaptureUnavailable(format!("SetCrtcConfig failed: {e}")))?;
    if reply.status == SetConfig::SUCCESS {
        Ok(())
    } else {
        Err(MediaError::CaptureUnavailable(format!(
            "SetCrtcConfig refused {}x{}@{}Hz: {:?}",
            mode.width, mode.height, mode.refresh_hz, reply.status
        )))
    }
}

/// Live X11 connection and the geometry it captures.
#[derive(Debug)]
struct Active {
    connection: RustConnection,
    /// The connection setup's copy of the screen; its root is what
    /// `GetImage` reads.
    screen: Screen,
    /// The monitor the guest asked for, re-resolved on every grab.
    target: CaptureTarget,
    /// Left edge of the captured monitor on the root window. Non-zero on
    /// every head but the leftmost: `GetImage` reads the root, so the
    /// monitor a guest picked is a crop out of it (ADR 0028).
    origin_x: i16,
    /// Top edge of the captured monitor on the root window.
    origin_y: i16,
    width: u16,
    height: u16,
    /// Hash of the last frame handed out, so an unchanged screen yields `None`
    /// instead of a duplicate frame (§11.1).
    last_hash: Option<[u8; 32]>,
    started_at: std::time::Instant,
    /// Whether XFIXES answered `QueryVersion`. Without it there is no cursor
    /// on this display at all — a `tracing::debug` and a frame without one,
    /// never a refused capture (§18).
    xfixes: bool,
    /// The pointer as of the last frame, or `None` while it is off this
    /// screen or unreadable.
    pointer: Option<Pointer>,
    /// `cursor_serial` of the shape [`ScreenCapturer::cursor_shape`] last
    /// handed out, so the same bitmap is never sent twice.
    reported_serial: Option<u32>,
    /// Whether the cursor is drawn into the frames this backend produces.
    /// Turned off when the guest has said it will draw the cursor itself
    /// (§11; `FEATURE_CURSOR_SHAPE`).
    embed_cursor: bool,
}

/// X11 screen capturer.
#[derive(Debug, Default)]
pub struct X11Capturer {
    active: Option<Active>,
    /// Not part of `active`: it outlives a capture that stopped (ADR 0197).
    virtual_display: Option<X11VirtualDisplay>,
}

/// What this process last started capturing (ADR 0162). The injector maps a
/// guest's pointer onto it: the guest normalizes against the picture, and the
/// picture is whichever monitor it picked, which `MonitorSelect` tells the
/// capturer and nothing else.
static CAPTURED_TARGET: std::sync::Mutex<CaptureTarget> =
    std::sync::Mutex::new(CaptureTarget::PrimaryDisplay);

/// [`CAPTURED_TARGET`] as it is now.
fn captured_target() -> CaptureTarget {
    CAPTURED_TARGET
        .lock()
        .map_or(CaptureTarget::PrimaryDisplay, |target| *target)
}

impl X11Capturer {
    /// Creates a capturer that connects on [`ScreenCapturer::start`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active: None,
            virtual_display: None,
        }
    }

    /// Frames per second this backend is polled at; the caller paces itself,
    /// X11 has no frame clock of its own.
    #[must_use]
    pub const fn suggested_fps() -> u8 {
        ENCODE_DEFAULT_FPS
    }

    /// The rectangle `target` names, resolved against the same `RandR`
    /// enumeration [`host_monitors`] reports (ADR 0028).
    ///
    /// An out-of-range index falls back to the primary rather than failing:
    /// a guest can hold a stale `MonitorsList` across a monitor being
    /// unplugged, and showing the primary screen beats dropping the session
    /// (§18).
    fn monitor(connection: &RustConnection, screen: &Screen, target: CaptureTarget) -> MonitorRect {
        resolve_target(&monitor_rects(connection, screen), target).unwrap_or(MonitorRect {
            x: 0,
            y: 0,
            width: screen.width_in_pixels,
            height: screen.height_in_pixels,
            primary: true,
        })
    }
}

/// Picks the rectangle `target` names out of `rects`, which is the very list
/// [`host_monitors`] is derived from.
///
/// Split out from [`X11Capturer::monitor`] with no connection in it so the
/// contract it carries — `Display(n)` is the n-th entry of the announced
/// list, same order, same index — is testable without an X server (ADR 0028).
///
/// `None` only for an empty list.
fn resolve_target(rects: &[MonitorRect], target: CaptureTarget) -> Option<MonitorRect> {
    let primary = || {
        rects
            .iter()
            .find(|rect| rect.primary)
            .or_else(|| rects.first())
            .copied()
    };
    match target {
        CaptureTarget::PrimaryDisplay => primary(),
        CaptureTarget::Display(n) => usize::try_from(n)
            .ok()
            .and_then(|index| rects.get(index).copied())
            .or_else(primary),
    }
}

impl ScreenCapturer for X11Capturer {
    fn start(&mut self, target: CaptureTarget) -> Result<()> {
        let (connection, screen_num) = x11rb::connect(None).map_err(|e| {
            // A missing or refused display is the X11 equivalent of the user
            // declining the system prompt (§18).
            MediaError::CaptureUnavailable(format!("cannot connect to the X server: {e}"))
        })?;
        let screen = connection.setup().roots[screen_num].clone();
        let monitor = Self::monitor(&connection, &screen, target);
        if let Ok(mut captured) = CAPTURED_TARGET.lock() {
            *captured = target;
        }

        // XFIXES is what makes the pointer visible at all here. A display
        // without it is a display whose frames simply have no cursor in them:
        // worth a log line, never worth refusing the capture (§18).
        let xfixes = match connection.xfixes_query_version(XFIXES_MAJOR, XFIXES_MINOR) {
            Ok(cookie) => cookie.reply().is_ok(),
            Err(error) => {
                tracing::debug!(%error, "XFIXES is unavailable: frames will carry no cursor");
                false
            }
        };
        if !xfixes {
            tracing::debug!("XFIXES did not answer: frames will carry no cursor");
        }

        self.active = Some(Active {
            screen,
            target,
            origin_x: monitor.x,
            origin_y: monitor.y,
            width: monitor.width,
            height: monitor.height,
            connection,
            last_hash: None,
            started_at: std::time::Instant::now(),
            xfixes,
            pointer: None,
            reported_serial: None,
            embed_cursor: true,
        });
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        let active = self
            .active
            .as_mut()
            .ok_or_else(|| MediaError::CaptureUnavailable("capturer not started".to_owned()))?;
        let (data, hash) = active.grab()?;
        if active.last_hash == Some(hash) {
            return Ok(None);
        }
        active.last_hash = Some(hash);
        Ok(Some(active.frame(data)))
    }

    fn stop(&mut self) {
        self.active = None;
    }

    fn input_capability(&self) -> InputCapability {
        // XTEST can inject into any X11 client; this is exactly why X11 is the
        // lower-trust path and needs the visible indicator (§11).
        InputCapability::Full
    }

    fn cursor_shape(&mut self) -> Option<CursorShapeData> {
        let active = self.active.as_mut()?;
        let pointer = active.pointer.as_ref()?;
        if active.reported_serial == Some(pointer.serial) {
            return None;
        }
        let shape = cursor_shape(
            pointer.width,
            pointer.height,
            pointer.hotspot_x,
            pointer.hotspot_y,
            pointer.pixels.clone(),
        )?;
        // Recorded only once the shape passed the bound of §14: a cursor that
        // was refused must be reconsidered if the server reports it again.
        active.reported_serial = Some(pointer.serial);
        Some(shape)
    }

    fn set_cursor_embedded(&mut self, embedded: bool) {
        if let Some(active) = self.active.as_mut()
            && active.embed_cursor != embedded
        {
            active.embed_cursor = embedded;
            // The picture genuinely changed: the next frame either gains or
            // loses a cursor, and the §11.1 hash must not call it a duplicate.
            active.last_hash = None;
        }
    }

    fn snapshot(&mut self) -> Option<Frame> {
        // Every poll grabs the whole screen anyway; this one skips the
        // change check, and still records what it handed out (ADR 0141).
        let active = self.active.as_mut()?;
        match active.grab() {
            Ok((data, hash)) => {
                active.last_hash = Some(hash);
                Some(active.frame(data))
            }
            Err(error) => {
                tracing::debug!(%error, "no snapshot of the screen");
                None
            }
        }
    }

    fn display_modes(&self, target: CaptureTarget) -> Vec<crate::capture::DisplayMode> {
        display_modes_for(target)
    }

    /// X11 enumerates and switches modes through `RandR` (ADR 0048).
    fn display_modes_supported(&self) -> bool {
        true
    }

    fn set_display_mode(
        &mut self,
        target: CaptureTarget,
        mode: crate::capture::DisplayMode,
    ) -> Result<()> {
        set_display_mode_for(target, mode)
    }

    fn current_display_mode(&self, target: CaptureTarget) -> Option<crate::capture::DisplayMode> {
        current_display_mode_for(target)
    }

    fn virtual_display_supported(&self) -> bool {
        self.virtual_display.is_some() || linux_x11_virtual::supported()
    }

    fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> Result<()> {
        // The old one first: it holds the output the new one is made on.
        self.virtual_display = None;
        self.virtual_display = Some(X11VirtualDisplay::create(spec)?);
        Ok(())
    }

    fn virtual_display(&mut self) -> VirtualDisplayState {
        let Some(display) = &self.virtual_display else {
            return VirtualDisplayState::None;
        };
        match monitor_on(display.output()) {
            Ok(monitor) => VirtualDisplayState::Ready(monitor),
            Err(error) => {
                self.virtual_display = None;
                VirtualDisplayState::Failed(error.to_string())
            }
        }
    }

    fn remove_virtual_display(&mut self) {
        self.virtual_display = None;
    }
}

impl Active {
    /// Re-resolves the captured monitor against the display as it is now.
    ///
    /// The rectangle is not a constant of the run: this host's own
    /// display-mode switch (ADR 0048), an `xrandr` mode change or a VM window
    /// resized under open-vm-tools' autofit all change it under a running
    /// capture. Kept from `start`, a root that shrank turned every `GetImage`
    /// into a `BadMatch` that ended the stream, and a monitor that changed
    /// size went on being sent as its old crop of the root — a picture the
    /// injector, which follows the live monitor, no longer agrees with. Two
    /// small `RandR` round trips per frame, beside a `GetImage` of the whole
    /// monitor.
    fn follow_monitor(&mut self) {
        let monitor = X11Capturer::monitor(&self.connection, &self.screen, self.target);
        if (monitor.x, monitor.y, monitor.width, monitor.height)
            == (self.origin_x, self.origin_y, self.width, self.height)
        {
            return;
        }
        tracing::info!(
            x = monitor.x,
            y = monitor.y,
            width = monitor.width,
            height = monitor.height,
            "the captured monitor moved or changed size: capturing it as it is now"
        );
        self.origin_x = monitor.x;
        self.origin_y = monitor.y;
        self.width = monitor.width;
        self.height = monitor.height;
        // A picture of another size is a new picture, whatever it hashes to.
        self.last_hash = None;
    }

    /// One `GetImage` of the captured monitor, with the pointer read as it
    /// is now, and the hash §11.1's change check compares.
    ///
    /// The pointer is read here, before any check, because it is part of
    /// what "changed" means: a cursor moving over an otherwise still screen
    /// is a picture the viewer sees change.
    fn grab(&mut self) -> Result<(Vec<u8>, [u8; 32])> {
        self.follow_monitor();
        let reply = self
            .connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.screen.root,
                self.origin_x,
                self.origin_y,
                self.width,
                self.height,
                ALL_PLANES,
            )
            .map_err(|e| MediaError::CaptureInterrupted(e.to_string()))?
            .reply()
            .map_err(|e| MediaError::CaptureInterrupted(e.to_string()))?;
        self.pointer = self.read_pointer();

        let mut hash = blake3::Hasher::new();
        hash.update(&reply.data);
        if self.embed_cursor
            && let Some(pointer) = &self.pointer
        {
            hash.update(&pointer.x.to_le_bytes());
            hash.update(&pointer.y.to_le_bytes());
            hash.update(&pointer.serial.to_le_bytes());
        }
        Ok((reply.data, *hash.finalize().as_bytes()))
    }

    /// Turns grabbed pixels into a [`Frame`], with the cursor drawn in when
    /// the guest is not drawing it itself.
    fn frame(&self, mut data: Vec<u8>) -> Frame {
        if self.embed_cursor
            && let Some(pointer) = &self.pointer
        {
            composite_pointer(
                &mut data,
                u32::from(self.width),
                u32::from(self.height),
                pointer,
            );
        }

        let timestamp_us = u64::try_from(self.started_at.elapsed().as_micros()).unwrap_or(u64::MAX);
        Frame::cpu(
            u32::from(self.width),
            u32::from(self.height),
            // X11 TrueColor visuals hand back little-endian BGRX in Z_PIXMAP.
            PixelFormat::Bgra8,
            timestamp_us,
            data,
        )
    }

    /// The pointer as XFIXES has it, or `None` when the extension is missing,
    /// the cursor is hidden, or the reply does not describe a usable bitmap.
    ///
    /// Every failure is `None` and a debug line. A screen capture that refused
    /// to produce a frame because the cursor could not be read would be a
    /// worse outcome than a frame without one (§18).
    fn read_pointer(&self) -> Option<Pointer> {
        if !self.xfixes {
            return None;
        }
        let image = match self.connection.xfixes_get_cursor_image() {
            Ok(cookie) => match cookie.reply() {
                Ok(image) => image,
                Err(error) => {
                    tracing::debug!(%error, "XFIXES refused the cursor image");
                    return None;
                }
            },
            Err(error) => {
                tracing::debug!(%error, "XFIXES cursor request failed");
                return None;
            }
        };
        // Bounded before the BGRA buffer is sized, not after: §14's limit is
        // checked on both sides of the wire, and this is the side that would
        // otherwise allocate first and refuse second.
        let area = usize::from(image.width).checked_mul(usize::from(image.height))?;
        if area == 0 || area > MAX_CURSOR_SHAPE_PIXELS || image.cursor_image.len() != area {
            return None;
        }
        if image.xhot >= image.width || image.yhot >= image.height {
            return None;
        }
        // XFIXES packs premultiplied ARGB into a CARD32; little-endian bytes
        // of that word are exactly B, G, R, A — the same order every other
        // backend produces, so no channel swap is needed here.
        let mut pixels = Vec::with_capacity(area * BGRA_BYTES);
        for word in &image.cursor_image {
            pixels.extend_from_slice(&word.to_le_bytes());
        }
        Some(Pointer {
            // Root coordinates minus the hotspot give the shape's top-left on
            // the root; minus the crop origin puts it on the frame.
            x: image
                .x
                .saturating_sub(i16::try_from(image.xhot).unwrap_or(i16::MAX))
                .saturating_sub(self.origin_x),
            y: image
                .y
                .saturating_sub(i16::try_from(image.yhot).unwrap_or(i16::MAX))
                .saturating_sub(self.origin_y),
            width: image.width,
            height: image.height,
            hotspot_x: image.xhot,
            hotspot_y: image.yhot,
            pixels,
            serial: image.cursor_serial,
        })
    }
}

/// Alpha-blends `pointer` onto a BGRA frame, clipped to it.
///
/// Premultiplied source, so the blend is `dst = src + dst * (1 - a)` rather
/// than the `src * a + dst * (1 - a)` a straight-alpha bitmap would need —
/// getting that wrong doubles the brightness of every antialiased edge.
fn composite_pointer(data: &mut [u8], frame_width: u32, frame_height: u32, pointer: &Pointer) {
    for row in 0..u32::from(pointer.height) {
        let Some(dst_y) = i32::from(pointer.y)
            .checked_add_unsigned(row)
            .filter(|y| u32::try_from(*y).is_ok_and(|y| y < frame_height))
        else {
            continue;
        };
        for column in 0..u32::from(pointer.width) {
            let Some(dst_x) = i32::from(pointer.x)
                .checked_add_unsigned(column)
                .filter(|x| u32::try_from(*x).is_ok_and(|x| x < frame_width))
            else {
                continue;
            };
            let src_offset = ((row * u32::from(pointer.width) + column) as usize) * BGRA_BYTES;
            let Some(src) = pointer.pixels.get(src_offset..src_offset + BGRA_BYTES) else {
                continue;
            };
            let alpha = u16::from(src[3]);
            if alpha == 0 {
                continue;
            }
            #[allow(
                clippy::cast_sign_loss,
                reason = "dst_x/dst_y were just checked non-negative and in range above"
            )]
            let dst_offset = ((dst_y as u32 * frame_width + dst_x as u32) as usize) * BGRA_BYTES;
            let Some(dst) = data.get_mut(dst_offset..dst_offset + BGRA_BYTES) else {
                continue;
            };
            for channel in 0..3 {
                let source = u16::from(src[channel]);
                let under = u16::from(dst[channel]);
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "premultiplied source plus the scaled destination is bounded by 255"
                )]
                let blended = (source + under * (OPAQUE - alpha) / OPAQUE).min(OPAQUE) as u8;
                dst[channel] = blended;
            }
            dst[3] = 0xFF;
        }
    }
}

/// X11 event type codes used by the XTEST extension.
const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION_NOTIFY: u8 = 6;

/// X11 button numbers for the scroll wheel.
const BUTTON_WHEEL_UP: u8 = 4;
const BUTTON_WHEEL_DOWN: u8 = 5;
const BUTTON_WHEEL_LEFT: u8 = 6;
const BUTTON_WHEEL_RIGHT: u8 = 7;

/// Offset between an evdev scancode and an X11 keycode.
const EVDEV_KEYCODE_OFFSET: u32 = 8;

/// Full range of a normalized pointer coordinate (§9.1).
const POINTER_RANGE: u32 = 65_535;

/// `NoSymbol`: what an unbound entry of the keyboard mapping reads as.
const NO_SYMBOL: u32 = 0;

/// Start of the Unicode keysym range: a code point outside Latin-1 is carried
/// as `0x0100_0000 | code point` (X11 keysym convention, `keysymdef.h`).
const UNICODE_KEYSYM_BASE: u32 = 0x0100_0000;

/// Highest Latin-1 code point, which doubles as its own keysym.
const LATIN1_MAX: u32 = 0xff;

/// Keysym of `F1`; `F2..F24` follow it consecutively (`keysymdef.h`).
const KEYSYM_F1: u32 = 0xffbe;

/// How many F-keys the guest's `0xe100 + N` logical encoding covers.
const F_KEY_COUNT: u32 = 24;

/// Logical identifier of `F1` in that encoding.
const F_KEY_LOGICAL_FIRST: u32 = 0xe101;

/// Logical identifier of the last F-key it can name.
const F_KEY_LOGICAL_LAST: u32 = F_KEY_LOGICAL_FIRST + F_KEY_COUNT - 1;

/// Input injection through the XTEST extension.
///
/// Lower trust, like the capture path: XTEST reaches every client on the
/// display. `lumepeer-core` has already authorized each event by the time it
/// arrives here; this type never looks at grants (§2.3, §11).
#[derive(Debug)]
pub struct X11Injector {
    connection: RustConnection,
    /// The connection setup's copy of the screen, for its root.
    screen: Screen,
    /// Where moves land: the captured monitor, re-resolved on every
    /// `PointerMove`. The monitor rather than the root window, because a
    /// guest normalizes against the picture, and the picture is that
    /// monitor's crop of the root ([`Active::grab`]); across a multi-head
    /// root a move to the middle of the picture landed on the seam between
    /// two heads. The captured monitor rather than the primary one, because a
    /// guest that picked another screen had its moves land on the primary
    /// one (ADR 0162). Read once at `connect`, it went stale at the first mode
    /// switch, and every move then landed scaled by the old size — right at
    /// the top-left, ever further off towards the bottom-right.
    /// [`monitor_rects`] never yields a zero-sized rectangle, so a re-read
    /// cannot leave nothing to scale against.
    monitor: MonitorRect,
    /// Wheel units short of a whole notch, across and up (ADR 0196).
    wheel_owed: (i32, i32),
    /// The host's own keyboard layout, as `keysym -> (keycode, shift level)`.
    /// Read once at connect: this is what lets a guest's character be typed on
    /// whatever layout the host happens to have loaded.
    layout: std::collections::HashMap<u32, (u8, u8)>,
    /// A keycode bound to nothing in the host's layout, borrowed to type
    /// characters the layout cannot reach. `None` when the layout is full.
    scratch: Option<u8>,
    /// Keysym currently bound to `scratch`, so a repeated character does not
    /// rebind the keyboard on every keystroke.
    scratch_keysym: Option<u32>,
}

impl X11Injector {
    /// Connects to the X server and checks that XTEST is present.
    ///
    /// # Errors
    /// [`MediaError::InputUnavailable`] if there is no display or the server
    /// has no XTEST extension; the session then continues view-only (§18).
    pub fn connect() -> Result<Self> {
        let (connection, screen_num) = x11rb::connect(None).map_err(|e| {
            MediaError::InputUnavailable(format!("cannot connect to the X server: {e}"))
        })?;

        // Refusing here is what keeps a session from believing it has control
        // it cannot exercise (§18).
        let present = x11rb::connection::RequestConnection::extension_information(
            &connection,
            x11rb::protocol::xtest::X11_EXTENSION_NAME,
        )
        .map_err(|e| MediaError::InputUnavailable(e.to_string()))?;
        if present.is_none() {
            return Err(MediaError::InputUnavailable(
                "the X server has no XTEST extension".to_owned(),
            ));
        }

        let screen = {
            let setup = connection.setup();
            setup
                .roots
                .get(screen_num)
                .ok_or_else(|| MediaError::InputUnavailable("no such screen".to_owned()))?
                .clone()
        };

        let (layout, scratch) = read_layout(&connection);
        let monitor = X11Capturer::monitor(&connection, &screen, captured_target());
        Ok(Self {
            screen,
            monitor,
            wheel_owed: (0, 0),
            connection,
            layout,
            scratch,
            scratch_keysym: None,
        })
    }

    fn fake(&self, type_: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        use x11rb::protocol::xtest::ConnectionExt as _;

        self.connection
            .xtest_fake_input(type_, detail, 0, self.screen.root, x, y, 0)
            .map_err(|e| MediaError::InputUnavailable(e.to_string()))?
            .check()
            .map_err(|e| MediaError::InputUnavailable(e.to_string()))?;
        Ok(())
    }

    /// Maps a normalized 0..=65535 coordinate onto the screen.
    fn to_screen(value: u16, extent: u16) -> i16 {
        let scaled = u32::from(value) * u32::from(extent) / POINTER_RANGE;
        i16::try_from(scaled).unwrap_or(i16::MAX)
    }

    /// Maps a normalized position onto `monitor`, in root coordinates.
    fn onto(monitor: MonitorRect, x: u16, y: u16) -> (i16, i16) {
        (
            monitor.x.saturating_add(Self::to_screen(x, monitor.width)),
            monitor.y.saturating_add(Self::to_screen(y, monitor.height)),
        )
    }

    /// X11 keycode for a guest scancode. Guests send physical scancodes, never
    /// raw OS handles (§11), and X11 keycodes are evdev codes plus 8.
    fn keycode(scancode: u32) -> Result<u8> {
        u8::try_from(scancode.saturating_add(EVDEV_KEYCODE_OFFSET))
            .map_err(|_| MediaError::InputUnavailable("scancode outside the X11 range".to_owned()))
    }

    /// X11 button number for a pointer button carried as a logical id.
    fn button(logical: u32) -> Result<u8> {
        let index = logical.saturating_sub(POINTER_BUTTON_LOGICAL_BASE);
        u8::try_from(index.saturating_add(1))
            .map_err(|_| MediaError::InputUnavailable("button outside the X11 range".to_owned()))
    }

    /// Presses or releases the key the guest asked for (§11).
    ///
    /// Two ways in, and which one is right depends on what the keystroke *is*
    /// (docs/bugs/17-remote-hotkeys.md):
    ///
    /// - Under Ctrl, Alt or Meta it is a command, and a command is a position
    ///   on the keyboard. The guest's evdev code goes straight through, so
    ///   Ctrl+C presses the key an application is listening for rather than
    ///   handing it the letter its own layout happens to put there — which on
    ///   a Cyrillic layout is not a letter this host's layout can reach at
    ///   all. A key that names itself rather than a character goes the same
    ///   way, and has to: a browser reports `ctrlKey` on Ctrl's keydown and
    ///   not on its keyup, so a rule reading the modifiers alone would press
    ///   and release one modifier by two different routes.
    /// - Otherwise it is typing, and typing goes by character, so what the
    ///   operator meant appears whatever layout this host is set to. Shift is
    ///   not a chord modifier for exactly that reason: it selects a character
    ///   rather than commanding with it.
    ///
    /// A guest that sends no scancode at all leaves only the second path,
    /// which is where every webview guest sat until it learned to report
    /// `KeyboardEvent.code`. Keying off the scancode *unconditionally* was
    /// the older mistake in the other direction: it aimed a keystroke with no
    /// scancode at X11 keycode 8, which is bound to nothing, so injection
    /// succeeded and not one character was ever typed.
    fn key(&mut self, logical: u32, scancode: u32, modifiers: u32, pressed: bool) -> Result<()> {
        if scancode != 0
            && (lumepeer_core::protocol::is_chord(modifiers)
                || lumepeer_core::protocol::names_a_key(logical))
        {
            let keycode = Self::keycode(scancode)?;
            return self.fake_key(keycode, pressed);
        }
        let keysym = keysym_of(logical).ok_or_else(|| {
            MediaError::InputUnavailable(format!("logical key {logical} has no X11 keysym"))
        })?;
        let keycode = self.keycode_for(keysym, modifiers)?;
        self.fake_key(keycode, pressed)
    }

    fn fake_key(&self, keycode: u8, pressed: bool) -> Result<()> {
        self.fake(if pressed { KEY_PRESS } else { KEY_RELEASE }, keycode, 0, 0)
    }

    /// Finds a keycode that produces `keysym` under the modifier state the
    /// guest reports, borrowing the scratch keycode when the host's layout
    /// cannot reach it at all.
    ///
    /// The shift level matters because the guest sends the modifier keys
    /// themselves as ordinary events: by the time the character arrives, the
    /// host really does have Shift down, so `A` has to be looked up at level 1
    /// of whatever key carries it — not typed as a bare `a`.
    fn keycode_for(&mut self, keysym: u32, modifiers: u32) -> Result<u8> {
        let level = u8::from(modifiers & lumepeer_core::protocol::MODIFIER_SHIFT != 0);
        if let Some(&(keycode, at)) = self.layout.get(&keysym)
            && at == level
        {
            return Ok(keycode);
        }
        self.bind_scratch(keysym)
    }

    /// Binds `keysym` to the spare keycode and returns it.
    ///
    /// Both shift levels get the same keysym on purpose: the borrowed key then
    /// produces the character the guest asked for whether or not Shift happens
    /// to be down, which is the whole point of using it for symbols the host's
    /// layout has no key for.
    fn bind_scratch(&mut self, keysym: u32) -> Result<u8> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let keycode = self.scratch.ok_or_else(|| {
            MediaError::InputUnavailable(
                "this keyboard layout has no spare keycode to type through".to_owned(),
            )
        })?;
        if self.scratch_keysym == Some(keysym) {
            return Ok(keycode);
        }
        self.connection
            .change_keyboard_mapping(1, keycode, 2, &[keysym, keysym])
            .map_err(|e| MediaError::InputUnavailable(e.to_string()))?
            .check()
            .map_err(|e| MediaError::InputUnavailable(e.to_string()))?;
        self.scratch_keysym = Some(keysym);
        Ok(keycode)
    }
}

/// Hands the borrowed keycode back to the layout it came from.
///
/// The binding is a side effect on the whole X session, not just on this
/// process, so a session that ends must not leave a stray character bound to
/// one of the host's own keys. Best effort by design: if the server is already
/// gone there is nothing left to restore, and failing here would only turn a
/// finished session into an error.
impl Drop for X11Injector {
    fn drop(&mut self) {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let (Some(keycode), Some(_)) = (self.scratch, self.scratch_keysym) else {
            return;
        };
        if let Ok(cookie) =
            self.connection
                .change_keyboard_mapping(1, keycode, 2, &[NO_SYMBOL, NO_SYMBOL])
        {
            let _ = cookie.check();
        }
    }
}

/// X11 keysym for one of the guest's logical key identifiers, or `None` when
/// there is nothing sensible to type.
///
/// The named half mirrors `NAMED_KEYS` in `apps/desktop/src/view-window.ts`
/// one for one, including its `0xe100 + N` F-key encoding; everything else is
/// a Unicode code point, which X11 carries as itself up to Latin-1 and as
/// `0x0100_0000 | code point` above that (`keysymdef.h`).
fn keysym_of(logical: u32) -> Option<u32> {
    let named = match logical {
        0x08 => 0xff08,   // BackSpace
        0x09 => 0xff09,   // Tab
        0x0d => 0xff0d,   // Return
        0x1b => 0xff1b,   // Escape
        0x7f => 0xffff,   // Delete
        0xe000 => 0xff51, // Left
        0xe001 => 0xff52, // Up
        0xe002 => 0xff53, // Right
        0xe003 => 0xff54, // Down
        0xe004 => 0xff50, // Home
        0xe005 => 0xff57, // End
        0xe006 => 0xff55, // Prior (Page Up)
        0xe007 => 0xff56, // Next (Page Down)
        0xe008 => 0xff63, // Insert
        0xe010 => 0xffe1, // Shift_L
        0xe011 => 0xffe3, // Control_L
        0xe012 => 0xffe9, // Alt_L
        0xe013 => 0xffeb, // Super_L
        0xe014 => 0xffe5, // Caps_Lock
        0xe015 => 0xff67, // Menu
        0xe016 => 0xff61, // Print
        0xe017 => 0xff14, // Scroll_Lock
        0xe018 => 0xff13, // Pause
        0xe019 => 0xff7f, // Num_Lock
        F_KEY_LOGICAL_FIRST..=F_KEY_LOGICAL_LAST => KEYSYM_F1 + (logical - F_KEY_LOGICAL_FIRST),
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    // 0 is the guest saying this key has no character meaning at all - a
    // `PrintScreen`, a dead key, a `code` its layout leaves unlabelled. It is
    // reached by position or not at all, and typing a NUL for it would be
    // neither.
    if logical == 0 {
        return None;
    }
    // A lone surrogate or anything else that is not a scalar value is not a
    // character the host could type.
    let ch = char::from_u32(logical)?;
    let code = u32::from(ch);
    Some(if code <= LATIN1_MAX {
        code
    } else {
        UNICODE_KEYSYM_BASE | code
    })
}

/// Reads the host's keyboard layout as `keysym -> (keycode, shift level)`, plus
/// a keycode bound to nothing that can be borrowed for characters the layout
/// has no key for.
///
/// Only the first two levels are indexed: those are the ones a `Shift` state
/// reaches, and the group/AltGr levels above them need a modifier the guest
/// protocol does not carry — the scratch keycode covers those characters
/// instead. A layout that cannot be read at all yields an empty map, which
/// simply means every character goes through the scratch key.
fn read_layout(
    connection: &RustConnection,
) -> (std::collections::HashMap<u32, (u8, u8)>, Option<u8>) {
    use x11rb::protocol::xproto::ConnectionExt as _;

    let setup = connection.setup();
    let first = setup.min_keycode;
    let count = setup.max_keycode.saturating_sub(first).saturating_add(1);
    let reply = match connection
        .get_keyboard_mapping(first, count)
        .map_err(|e| e.to_string())
        .and_then(|cookie| cookie.reply().map_err(|e| e.to_string()))
    {
        Ok(reply) => reply,
        Err(error) => {
            tracing::warn!(
                %error,
                "cannot read the X11 keyboard mapping; typing will use a spare keycode"
            );
            return (std::collections::HashMap::new(), None);
        }
    };

    let per_keycode = usize::from(reply.keysyms_per_keycode);
    let mut layout = std::collections::HashMap::new();
    let mut scratch = None;
    for (index, syms) in reply.keysyms.chunks(per_keycode.max(1)).enumerate() {
        let Ok(offset) = u8::try_from(index) else {
            break;
        };
        let Some(keycode) = first.checked_add(offset) else {
            break;
        };
        if syms.iter().all(|&sym| sym == NO_SYMBOL) {
            // Keep the last free one rather than the first: the low end of the
            // range is likelier to be reserved by something that simply has no
            // symbol bound today.
            scratch = Some(keycode);
            continue;
        }
        for (level, &sym) in syms.iter().take(2).enumerate() {
            if sym == NO_SYMBOL {
                continue;
            }
            let Ok(level) = u8::try_from(level) else {
                continue;
            };
            // First key wins: a layout that repeats a keysym is ambiguous, and
            // the earlier keycode is the one a user would press.
            layout.entry(sym).or_insert((keycode, level));
        }
    }
    if scratch.is_none() {
        tracing::warn!(
            "no unbound X11 keycode is available; characters outside the host's \
             layout cannot be typed"
        );
    }
    (layout, scratch)
}

impl InputInjector for X11Injector {
    fn inject(&mut self, event: &InputEventPayload) -> Result<()> {
        match event.detail {
            InputDetail::PointerMove { x, y } => {
                self.monitor =
                    X11Capturer::monitor(&self.connection, &self.screen, captured_target());
                let (x, y) = Self::onto(self.monitor, x, y);
                self.fake(MOTION_NOTIFY, 0, x, y)
            }
            InputDetail::Wheel { dx, dy } => {
                // X11 has no wheel axis: a scroll is a button click per notch.
                let across = super::wheel_notches(&mut self.wheel_owed.0, dx);
                let up = super::wheel_notches(&mut self.wheel_owed.1, dy);
                for (notches, negative, positive) in [
                    (up, BUTTON_WHEEL_DOWN, BUTTON_WHEEL_UP),
                    (across, BUTTON_WHEEL_LEFT, BUTTON_WHEEL_RIGHT),
                ] {
                    let button = if notches < 0 { negative } else { positive };
                    for _ in 0..notches.unsigned_abs() {
                        self.fake(BUTTON_PRESS, button, 0, 0)?;
                        self.fake(BUTTON_RELEASE, button, 0, 0)?;
                    }
                }
                Ok(())
            }
            InputDetail::Press | InputDetail::Release => {
                let pressed = matches!(event.detail, InputDetail::Press);
                if event.logical >= POINTER_BUTTON_LOGICAL_BASE {
                    let button = Self::button(event.logical)?;
                    self.fake(
                        if pressed {
                            BUTTON_PRESS
                        } else {
                            BUTTON_RELEASE
                        },
                        button,
                        0,
                        0,
                    )
                } else {
                    self.key(event.logical, event.scancode, event.modifiers, pressed)
                }
            }
        }
    }

    fn capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "a failed assumption must fail the test"
    )]

    use super::*;

    fn rect(x: i16, width: u16, primary: bool) -> MonitorRect {
        MonitorRect {
            x,
            y: 0,
            width,
            height: 1080,
            primary,
        }
    }

    /// ADR 0028's contract, and the reason `resolve_target` exists as its own
    /// function: the id a guest sends in `MonitorSelect` is an index into the
    /// very list `host_monitors` announced. If these two ever drift, a guest
    /// picking "monitor 2" gets monitor 1's pixels and nothing errors.
    #[test]
    fn display_indexes_the_same_order_host_monitors_announces() {
        // Three heads left to right, the middle one primary — the layout that
        // catches an implementation that confused "primary" with "first".
        let rects = [
            rect(0, 1280, false),
            rect(1280, 1920, true),
            rect(3200, 2560, false),
        ];

        // What `host_monitors` would announce for this list.
        let announced: Vec<(u32, u32)> = rects
            .iter()
            .map(|rect| (u32::from(rect.width), u32::from(rect.height)))
            .collect();

        for (index, expected) in announced.iter().enumerate() {
            let id = u32::try_from(index).unwrap();
            let chosen = resolve_target(&rects, CaptureTarget::Display(id)).unwrap();
            assert_eq!(
                (u32::from(chosen.width), u32::from(chosen.height)),
                *expected,
                "Display({id}) must select the monitor announced at index {index}"
            );
        }
    }

    #[test]
    fn primary_display_selects_the_head_randr_marks_primary() {
        let rects = [rect(0, 1280, false), rect(1280, 1920, true)];
        let chosen = resolve_target(&rects, CaptureTarget::PrimaryDisplay).unwrap();
        assert_eq!(chosen.width, 1920);
        assert_eq!(chosen.x, 1280, "the crop origin travels with the choice");
    }

    /// A guest can hold a `MonitorsList` from before a monitor was unplugged.
    /// Showing the primary beats dropping the session (§18).
    #[test]
    fn an_out_of_range_display_falls_back_to_primary_rather_than_failing() {
        let rects = [rect(0, 1280, false), rect(1280, 1920, true)];
        let chosen = resolve_target(&rects, CaptureTarget::Display(7)).unwrap();
        assert_eq!(chosen.width, 1920);
    }

    #[test]
    fn an_empty_list_resolves_to_nothing_so_the_caller_uses_the_x_screen() {
        assert!(resolve_target(&[], CaptureTarget::PrimaryDisplay).is_none());
        assert!(resolve_target(&[], CaptureTarget::Display(0)).is_none());
    }

    /// Needs a real display, so it shares the opt-in of the injection tests.
    /// Under Xvfb this is one monitor; on a real multi-head machine it is
    /// however many `RandR` reports — either way the two entry points must
    /// agree, because `on_monitor_select` range-checks against the count and
    /// the guest picked from the list.
    #[test]
    fn the_announced_list_and_the_display_count_agree() {
        if std::env::var("LUMEPEER_TEST_XTEST").as_deref() != Ok("1") {
            eprintln!("skipping: set LUMEPEER_TEST_XTEST=1 with a display to run this");
            return;
        }
        let monitors = host_monitors().expect("a display was promised");
        assert!(!monitors.is_empty(), "a display must report a monitor");
        assert!(
            monitors.len() <= MAX_MONITORS_PER_HOST,
            "MonitorsList would be rejected by check_limits"
        );
        for (index, monitor) in monitors.iter().enumerate() {
            assert_eq!(
                monitor.id,
                u32::try_from(index).unwrap(),
                "ids must be the enumeration index Display takes"
            );
            assert!(
                monitor.width > 0 && monitor.height > 0,
                "a real monitor has a real size, never zeros"
            );
        }
        assert_eq!(monitors.iter().filter(|m| m.primary).count(), 1);
    }

    fn pointer(width: u16, height: u16, pixels: Vec<u8>) -> Pointer {
        Pointer {
            x: 0,
            y: 0,
            width,
            height,
            hotspot_x: 0,
            hotspot_y: 0,
            pixels,
            serial: 1,
        }
    }

    /// X11's `GetImage` never carries the pointer, so a frame that shows one
    /// shows it because this drew it.
    #[test]
    fn an_opaque_cursor_pixel_replaces_what_was_under_it() {
        let mut frame = vec![0u8; 2 * 2 * BGRA_BYTES];
        // One opaque red pixel, premultiplied: B=0, G=0, R=255, A=255.
        let cursor = pointer(1, 1, vec![0, 0, 255, 255]);
        composite_pointer(&mut frame, 2, 2, &cursor);
        assert_eq!(&frame[0..BGRA_BYTES], &[0, 0, 255, 255]);
        // Nothing else moved.
        assert!(frame[BGRA_BYTES..].iter().all(|byte| *byte == 0));
    }

    /// Premultiplied alpha: half-transparent white over black is mid grey. The
    /// straight-alpha formula would give the same answer here only by
    /// accident, so the case that separates them is the one worth pinning —
    /// half-transparent white over *white* must stay white, not overflow.
    #[test]
    fn a_translucent_cursor_pixel_blends_rather_than_doubling() {
        let mut frame = vec![255u8; BGRA_BYTES];
        let cursor = pointer(1, 1, vec![128, 128, 128, 128]);
        composite_pointer(&mut frame, 1, 1, &cursor);
        for channel in frame.iter().take(3) {
            assert!(
                *channel >= 250,
                "premultiplied white over white came out at {channel}"
            );
        }
    }

    #[test]
    fn a_fully_transparent_cursor_pixel_leaves_the_screen_alone() {
        let mut frame = vec![7u8; BGRA_BYTES];
        composite_pointer(&mut frame, 1, 1, &pointer(1, 1, vec![0, 0, 0, 0]));
        assert_eq!(frame, vec![7u8; BGRA_BYTES]);
    }

    /// A cursor at the screen edge hangs off it; the part that is off must be
    /// dropped rather than wrapping onto the next row.
    #[test]
    fn a_cursor_past_the_edge_is_clipped_rather_than_wrapped() {
        let mut frame = vec![0u8; 2 * 2 * BGRA_BYTES];
        let mut cursor = pointer(2, 2, [0, 0, 255, 255].repeat(4));
        cursor.x = 1;
        cursor.y = 1;
        composite_pointer(&mut frame, 2, 2, &cursor);
        // Only the bottom-right pixel of the frame is covered.
        assert!(frame[..3 * BGRA_BYTES].iter().all(|byte| *byte == 0));
        assert_eq!(&frame[3 * BGRA_BYTES..], &[0, 0, 255, 255]);

        // And one placed entirely outside touches nothing at all.
        let mut untouched = vec![0u8; 2 * 2 * BGRA_BYTES];
        cursor.x = 9;
        cursor.y = 9;
        composite_pointer(&mut untouched, 2, 2, &cursor);
        assert!(untouched.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn normalized_coordinates_map_onto_the_screen() {
        assert_eq!(X11Injector::to_screen(0, 1920), 0);
        assert_eq!(X11Injector::to_screen(u16::MAX, 1920), 1920);
        assert_eq!(X11Injector::to_screen(32_767, 1920), 959);
    }

    /// A move lands on the monitor the picture shows, offset to where that
    /// monitor sits on the root — not scaled across the whole root.
    #[test]
    fn normalized_coordinates_map_onto_the_monitor_at_its_origin() {
        // A 1280x1080 head to the right of a 1920-wide one.
        let head = rect(1920, 1280, true);
        assert_eq!(X11Injector::onto(head, 0, 0), (1920, 0));
        assert_eq!(X11Injector::onto(head, 32_767, 32_767), (2559, 539));
        assert_eq!(X11Injector::onto(head, u16::MAX, u16::MAX), (3200, 1080));
    }

    #[test]
    fn scancodes_and_buttons_map_into_the_x11_ranges() {
        // evdev KEY_A is 30, X11 keycode 38.
        assert_eq!(X11Injector::keycode(30).unwrap(), 38);
        assert!(X11Injector::keycode(1_000).is_err());
        // The first pointer button is X11 button 1.
        assert_eq!(X11Injector::button(POINTER_BUTTON_LOGICAL_BASE).unwrap(), 1);
        assert_eq!(
            X11Injector::button(POINTER_BUTTON_LOGICAL_BASE + 2).unwrap(),
            3
        );
    }

    /// The regression this backend actually had: a webview guest sends
    /// `scancode: 0` and puts the meaning in `logical`, so every keystroke has
    /// to be resolved through a keysym. The named half must line up with
    /// `view-window.ts`'s `NAMED_KEYS` table one for one.
    #[test]
    fn named_keys_map_to_the_matching_x11_keysym() {
        assert_eq!(keysym_of(0x08), Some(0xff08)); // BackSpace
        assert_eq!(keysym_of(0x0d), Some(0xff0d)); // Return
        assert_eq!(keysym_of(0x1b), Some(0xff1b)); // Escape
        assert_eq!(keysym_of(0x7f), Some(0xffff)); // Delete
        assert_eq!(keysym_of(0xe000), Some(0xff51)); // Left
        assert_eq!(keysym_of(0xe003), Some(0xff54)); // Down
        assert_eq!(keysym_of(0xe010), Some(0xffe1)); // Shift_L
        assert_eq!(keysym_of(0xe014), Some(0xffe5)); // Caps_Lock
        // F1 and F24, the ends of the `0xe100 + N` encoding.
        assert_eq!(keysym_of(0xe101), Some(KEYSYM_F1));
        assert_eq!(keysym_of(0xe118), Some(KEYSYM_F1 + F_KEY_COUNT - 1));
    }

    /// Latin-1 code points are their own keysym; everything above them is
    /// carried in the Unicode range (`keysymdef.h`).
    #[test]
    fn characters_map_to_their_code_point_or_the_unicode_keysym_range() {
        assert_eq!(keysym_of(u32::from(b'a')), Some(0x61));
        assert_eq!(keysym_of(u32::from(b'A')), Some(0x41));
        assert_eq!(keysym_of(u32::from(b' ')), Some(0x20));
        // ä: still Latin-1, so still itself.
        assert_eq!(keysym_of(0xe4), Some(0xe4));
        // € and 😀: outside Latin-1.
        assert_eq!(keysym_of(0x20ac), Some(UNICODE_KEYSYM_BASE | 0x20ac));
        assert_eq!(keysym_of(0x1_f600), Some(UNICODE_KEYSYM_BASE | 0x1_f600));
        // A lone surrogate is not a character anyone can type.
        assert_eq!(keysym_of(0xd800), None);
        // 0 is the guest saying this key has no character meaning at all —
        // a `PrintScreen`, a dead key, a `code` its own layout leaves
        // unlabelled. It is reached by position or not at all; typing the NUL
        // that `char::from_u32` happily hands back would be neither
        // (ADR 0065).
        assert_eq!(keysym_of(0), None);
    }

    /// The keys a webview guest could not name before this existed
    /// (docs/bugs/17-remote-hotkeys.md), mirroring `NAMED_KEYS` in
    /// `apps/desktop/src/view-window.ts` one for one as the rest of the table
    /// does.
    #[test]
    fn the_newly_named_keys_map_to_their_keysym() {
        assert_eq!(keysym_of(0xe015), Some(0xff67), "Menu");
        assert_eq!(keysym_of(0xe016), Some(0xff61), "Print");
        assert_eq!(keysym_of(0xe017), Some(0xff14), "Scroll_Lock");
        assert_eq!(keysym_of(0xe018), Some(0xff13), "Pause");
        assert_eq!(keysym_of(0xe019), Some(0xff7f), "Num_Lock");
    }

    /// ADR 0065: a keystroke under Ctrl, Alt or Meta is a command and goes by
    /// position; anything else is typing and goes by character, so what the
    /// operator meant appears whatever layout *this* host is set to.
    ///
    /// The injector needs a live X server, so what is asserted here is the
    /// predicate it branches on, against the two cases that made the
    /// difference visible: Ctrl+C on a Cyrillic layout, where the character
    /// is one this host cannot reach at all, and the same key typed plainly,
    /// where it is the only thing that matters.
    #[test]
    fn a_chord_is_a_position_and_typing_is_a_character() {
        use lumepeer_core::protocol::{MODIFIER_CTRL, MODIFIER_SHIFT, is_chord};

        assert!(is_chord(MODIFIER_CTRL));
        assert!(!is_chord(MODIFIER_SHIFT));
        assert!(!is_chord(0));
        // The Cyrillic es a Russian-layout guest reports for Ctrl+C. It has a
        // keysym, so the typing path would happily aim at it - and land on
        // the scratch keycode, having borrowed a key to type a character
        // nobody asked to type.
        assert_eq!(
            keysym_of(0x0441),
            Some(UNICODE_KEYSYM_BASE | 0x0441),
            "the character path is reachable, which is exactly why the chord must not take it"
        );
        // evdev 46 is the key marked C, whatever either layout prints on it.
        assert_eq!(
            u32::from(X11Injector::keycode(46).unwrap()),
            46 + EVDEV_KEYCODE_OFFSET
        );
    }

    /// Injection is opt-in through `LUMEPEER_TEST_XTEST=1`: it drives whatever
    /// display the suite runs against, and a developer running the tests on
    /// their own desktop should not have their session touched. Even when
    /// enabled the test only injects a move to the position the pointer already
    /// has, so nothing visible happens.
    #[test]
    fn xtest_injection_works_when_explicitly_enabled() {
        use x11rb::protocol::xproto::ConnectionExt as _;

        if std::env::var("LUMEPEER_TEST_XTEST").as_deref() != Ok("1") {
            return;
        }
        let Ok(mut injector) = X11Injector::connect() else {
            return;
        };
        assert_eq!(injector.capability(), InputCapability::Full);

        let before = injector
            .connection
            .query_pointer(injector.screen.root)
            .unwrap()
            .reply()
            .unwrap();
        let monitor = injector.monitor;
        // Moves land on the primary monitor, so only a pointer already on it
        // can be put back exactly where it is.
        let offset = |value: i16, origin: i16, extent: u16| {
            u16::try_from(value - origin)
                .ok()
                .filter(|offset| *offset < extent)
        };
        let (Some(x), Some(y)) = (
            offset(before.root_x, monitor.x, monitor.width),
            offset(before.root_y, monitor.y, monitor.height),
        ) else {
            eprintln!("skipping: the pointer is not on the primary monitor");
            return;
        };
        let normalize = |value: u16, extent: u16| -> u16 {
            u16::try_from(u32::from(value) * POINTER_RANGE / u32::from(extent)).unwrap_or(u16::MAX)
        };
        injector
            .inject(&InputEventPayload {
                logical: 0,
                scancode: 0,
                modifiers: 0,
                detail: InputDetail::PointerMove {
                    x: normalize(x, monitor.width),
                    y: normalize(y, monitor.height),
                },
            })
            .unwrap();

        let after = injector
            .connection
            .query_pointer(injector.screen.root)
            .unwrap()
            .reply()
            .unwrap();
        // Rounding through the normalized range costs at most one pixel.
        assert!((after.root_x - before.root_x).abs() <= 1);
        assert!((after.root_y - before.root_y).abs() <= 1);
    }

    /// The keyboard fix end to end against a real server: a guest keystroke
    /// with `scancode: 0` has to come out the other side as a key the X server
    /// reports as physically down.
    ///
    /// `Shift` is the one key this can safely use on a live desktop: it is in
    /// every layout, and pressing and releasing it on its own types nothing
    /// and activates nothing in whatever window happens to have focus. Shares
    /// `LUMEPEER_TEST_XTEST`'s opt-in for the same reason the pointer test
    /// does.
    #[test]
    fn a_webview_keystroke_reaches_the_server_as_a_real_key() {
        use x11rb::protocol::xproto::ConnectionExt as _;

        if std::env::var("LUMEPEER_TEST_XTEST").as_deref() != Ok("1") {
            return;
        }
        let Ok(mut injector) = X11Injector::connect() else {
            return;
        };
        // 0xe010 is `Shift` in view-window.ts's NAMED_KEYS, and a webview
        // guest has no scancode to send with it.
        let shift = keysym_of(0xe010).expect("Shift is a named key");
        let keycode = injector.keycode_for(shift, 0).expect("Shift is mappable");
        let down = |injector: &mut X11Injector| {
            let keys = injector.connection.query_keymap().unwrap().reply().unwrap();
            keys.keys[usize::from(keycode) / 8] & (1 << (keycode % 8)) != 0
        };

        let press = |pressed| InputEventPayload {
            logical: 0xe010,
            scancode: 0,
            modifiers: 0,
            detail: if pressed {
                InputDetail::Press
            } else {
                InputDetail::Release
            },
        };

        assert!(
            !down(&mut injector),
            "Shift was already held before the test"
        );
        injector.inject(&press(true)).unwrap();
        assert!(
            down(&mut injector),
            "a keystroke carrying only a logical id never reached the server"
        );
        injector.inject(&press(false)).unwrap();
        assert!(!down(&mut injector), "the release never reached the server");
    }

    /// The other half of the keyboard fix, against a real server: resolving a
    /// character has to land on a keycode the X server agrees carries that
    /// keysym. Nothing is injected — this only reads the mapping back — but it
    /// still needs a display, so it shares `LUMEPEER_TEST_XTEST`'s opt-in.
    #[test]
    fn a_character_resolves_to_a_keycode_the_server_agrees_with() {
        use x11rb::protocol::xproto::ConnectionExt as _;

        if std::env::var("LUMEPEER_TEST_XTEST").as_deref() != Ok("1") {
            return;
        }
        let Ok(mut injector) = X11Injector::connect() else {
            return;
        };

        for (logical, modifiers) in [
            (u32::from(b'a'), 0),
            (u32::from(b'A'), lumepeer_core::protocol::MODIFIER_SHIFT),
            (0x0d, 0),   // Return
            (0x20ac, 0), // €, which most layouts cannot reach directly
        ] {
            let keysym = keysym_of(logical).expect("every case here is typeable");
            let keycode = injector
                .keycode_for(keysym, modifiers)
                .unwrap_or_else(|e| panic!("no keycode for logical {logical:#x}: {e}"));
            let mapping = injector
                .connection
                .get_keyboard_mapping(keycode, 1)
                .unwrap()
                .reply()
                .unwrap();
            assert!(
                mapping.keysyms.contains(&keysym),
                "keycode {keycode} does not carry keysym {keysym:#x} for logical {logical:#x}"
            );
        }
    }

    /// Without a display the backend refuses; with one it must produce a frame
    /// of the screen's own size. Skipped rather than failed on a headless CI
    /// runner, where there is no X server to talk to.
    #[test]
    fn capture_produces_a_frame_when_a_display_is_available() {
        let mut capturer = X11Capturer::new();
        if capturer.start(CaptureTarget::PrimaryDisplay).is_err() {
            return;
        }

        let frame = match capturer.next_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) => panic!("the first frame after start cannot be a duplicate"),
            Err(e) => panic!("capture failed on a live display: {e}"),
        };
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.format, PixelFormat::Bgra8);
        // 4 bytes per pixel for a 24/32 bit TrueColor visual.
        assert_eq!(
            frame.data.len(),
            (frame.width as usize) * (frame.height as usize) * 4
        );

        capturer.stop();
        assert!(capturer.next_frame().is_err());
    }

    /// ADR 0141: on an unchanged screen, where a poll answers "no change", a
    /// snapshot still hands over the whole picture — what a loop that
    /// replaces another needs on a still desktop — and the poll after it
    /// does not repeat it. Skipped without a display, like the test above.
    #[test]
    fn a_snapshot_is_the_unchanged_screen_and_is_not_repeated() {
        let mut capturer = X11Capturer::new();
        if capturer.start(CaptureTarget::PrimaryDisplay).is_err() {
            return;
        }
        let first = capturer.next_frame().unwrap();
        assert!(
            first.is_some(),
            "the first frame after start cannot be a duplicate"
        );
        // A screen nothing draws on: Xvfb, or a desktop nobody touches for
        // the length of two polls. Anything else is not this test's case.
        if capturer.next_frame().unwrap().is_some() {
            eprintln!("skipping: the screen changed between two polls");
            return;
        }
        let snapshot = capturer.snapshot();
        assert!(snapshot.is_some(), "no snapshot of a still screen");
        assert_eq!(snapshot.unwrap().data, first.unwrap().data);
        assert!(
            capturer.next_frame().unwrap().is_none(),
            "the poll after a snapshot repeated the screen"
        );
        capturer.stop();
        assert!(capturer.snapshot().is_none(), "a snapshot with no capture");
    }

    /// Read-only: enumerates the primary monitor's real modes over `RandR`
    /// and checks the shape of the answer, without ever calling
    /// `set_display_mode_for` — actually switching this machine's own
    /// display is not something an automated test suite should do
    /// (docs/bugs/16-host-display-mode.md #1). Skipped, not failed, when
    /// there is no `RandR`-capable X server to ask (a headless CI runner, or
    /// one whose only output reports no modes at all).
    #[test]
    fn the_primary_displays_modes_include_something_sane() {
        let modes = display_modes_for(CaptureTarget::PrimaryDisplay);
        if modes.is_empty() {
            eprintln!("skipping: no RandR modes reported on this machine");
            return;
        }
        for mode in &modes {
            assert!(mode.width > 0 && mode.height > 0 && mode.refresh_hz > 0);
        }
        // One entry per resolution, largest first (docs/bugs/
        // 16-host-display-mode.md #1, #3): the native/current resolution
        // stays ahead of legacy VESA modes rather than being truncated away
        // by the cap.
        let sizes: Vec<_> = modes.iter().map(|mode| (mode.width, mode.height)).collect();
        let mut unique = sizes.clone();
        unique.sort_unstable();
        unique.dedup();
        unique.reverse();
        assert_eq!(
            sizes, unique,
            "the list was not folded to one mode per resolution, largest first"
        );
        assert!(
            modes.len() <= lumepeer_core::constants::MAX_DISPLAY_MODES_PER_HOST,
            "the list was not capped"
        );
    }

    /// Read-only: whatever `current_display_mode_for` reports must be one of
    /// the modes `display_modes_for` itself announced — the "remember the
    /// original mode" bookkeeping of docs/bugs/16-host-display-mode.md #3
    /// depends on the two agreeing.
    #[test]
    fn the_current_mode_is_one_of_the_announced_modes() {
        let modes = display_modes_for(CaptureTarget::PrimaryDisplay);
        if modes.is_empty() {
            eprintln!("skipping: no RandR modes reported on this machine");
            return;
        }
        let Some(current) = current_display_mode_for(CaptureTarget::PrimaryDisplay) else {
            eprintln!("skipping: the current mode could not be read back");
            return;
        };
        assert!(
            modes.contains(&current),
            "current mode {current:?} is not among the announced modes {modes:?}"
        );
    }

    /// The screen changing under a running session: this host's own
    /// display-mode switch (ADR 0048), which moves only the CRTC; an `xrandr`
    /// mode change or a VM window resized under open-vm-tools' autofit, which
    /// resize the root window with it; and the way back up. The injector and
    /// the capturer both live for the whole run, and both used to keep the
    /// monitor's rectangle from when they started: moves landed scaled by
    /// the old size — exact at the top-left, ever further off towards the
    /// bottom-right — and the picture stayed the old crop, or ended on a
    /// `BadMatch` once the root shrank under it.
    ///
    /// It switches the primary monitor's mode for real, so it has an opt-in
    /// of its own, separate from `LUMEPEER_TEST_XTEST`: run it against a
    /// disposable single-head server (`Xvnc` offers a dozen modes; `Xvfb`
    /// cannot change any), never a desktop someone is using. The original
    /// mode is put back before anything is asserted.
    #[test]
    fn moves_and_frames_follow_the_screen_through_a_mode_switch() {
        use x11rb::protocol::randr::ConnectionExt as _;
        use x11rb::protocol::xproto::ConnectionExt as _;

        if std::env::var("LUMEPEER_TEST_X11_RESIZE").as_deref() != Ok("1") {
            eprintln!("skipping: set LUMEPEER_TEST_X11_RESIZE=1 against a disposable X server");
            return;
        }
        let target = CaptureTarget::PrimaryDisplay;
        let original = current_display_mode_for(target).expect("the current mode");
        let smaller = display_modes_for(target)
            .into_iter()
            .find(|mode| mode.width < original.width && mode.height < original.height)
            .expect("a mode smaller than the current one");

        let (connection, screen_num) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[screen_num].root;
        let resize_root = |mode: crate::capture::DisplayMode| {
            let pixels = |value: u32| u16::try_from(value).unwrap();
            // 96 dpi; the physical size is only ever shown, never used here.
            let millimetres = |value: u32| value * 254 / 960;
            connection
                .randr_set_screen_size(
                    root,
                    pixels(mode.width),
                    pixels(mode.height),
                    millimetres(mode.width),
                    millimetres(mode.height),
                )
                .unwrap()
                .check()
                .unwrap();
        };

        let mut injector = X11Injector::connect().unwrap();
        let mut capturer = X11Capturer::new();
        capturer.start(target).unwrap();
        assert!(capturer.next_frame().unwrap().is_some());

        // Where a move to the middle of the picture lands, and the size of
        // the picture, as the screen is right now.
        let mut observe = |label: &'static str, mode: crate::capture::DisplayMode| {
            let moved = injector.inject(&InputEventPayload {
                logical: 0,
                scancode: 0,
                modifiers: 0,
                detail: InputDetail::PointerMove {
                    x: u16::MAX / 2,
                    y: u16::MAX / 2,
                },
            });
            let pointer = connection.query_pointer(root).unwrap().reply().unwrap();
            let frame = capturer.snapshot().map(|frame| (frame.width, frame.height));
            (
                label,
                mode,
                moved.is_ok(),
                (pointer.root_x, pointer.root_y),
                frame,
            )
        };

        let mut seen = Vec::new();
        set_display_mode_for(target, smaller).unwrap();
        seen.push(observe("the CRTC shrank, the root did not", smaller));
        resize_root(smaller);
        seen.push(observe("the root shrank with it", smaller));
        resize_root(original);
        set_display_mode_for(target, original).unwrap();
        seen.push(observe("both grew back", original));

        for (label, mode, moved, (x, y), frame) in seen {
            assert!(moved, "{label}: the move was refused");
            let (cx, cy) = (
                i32::try_from(mode.width / 2).unwrap(),
                i32::try_from(mode.height / 2).unwrap(),
            );
            // Rounding through the normalized range costs at most one pixel.
            assert!(
                (i32::from(x) - cx).abs() <= 1 && (i32::from(y) - cy).abs() <= 1,
                "{label}: a move to the middle landed at ({x}, {y}), not ({cx}, {cy})"
            );
            assert_eq!(
                frame,
                Some((mode.width, mode.height)),
                "{label}: the picture is not the screen as it is now"
            );
        }
    }

    /// ADR 0197, against a server that has a virtual output: the display is
    /// the last entry of the monitor list, the picture and the pointer are on
    /// it, another size replaces it, and nothing of it is left afterwards —
    /// nor of one whose process died before it could take it away.
    ///
    /// Opt-in, because it changes the screen it runs on:
    /// `LUMEPEER_TEST_VIRTUAL_DISPLAY=1` under a disposable `Xorg` with the
    /// dummy driver.
    #[test]
    fn a_virtual_display_comes_is_resized_and_goes() {
        if std::env::var("LUMEPEER_TEST_VIRTUAL_DISPLAY").as_deref() != Ok("1") {
            return;
        }
        let spec = |width, height| VirtualDisplaySpec {
            width,
            height,
            scale_percent: 100,
            refresh_hz: 60,
        };
        let (connection, screen_num) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[screen_num].root;
        let screen_size = || {
            let root = connection.get_geometry(root).unwrap().reply().unwrap();
            (root.width, root.height)
        };
        let before = (host_monitors().unwrap(), screen_size());

        let mut injector = X11Injector::connect().unwrap();
        let mut capturer = X11Capturer::new();
        assert!(capturer.virtual_display_supported());
        capturer.start(CaptureTarget::PrimaryDisplay).unwrap();
        for (width, height) in [(1_600, 900), (2_560, 1_440), (800, 600)] {
            capturer.add_virtual_display(spec(width, height)).unwrap();
            let VirtualDisplayState::Ready(monitor) = capturer.virtual_display() else {
                panic!("{width}x{height} is not there");
            };
            assert_eq!((monitor.width, monitor.height), (width, height));
            let monitors = host_monitors().unwrap();
            assert_eq!(monitors.len(), before.0.len() + 1);
            assert_eq!(monitors.last(), Some(&monitor));

            capturer.start(CaptureTarget::Display(monitor.id)).unwrap();
            let frame = capturer.snapshot().unwrap();
            assert_eq!((frame.width, frame.height), (width, height));
            injector
                .inject(&InputEventPayload {
                    logical: 0,
                    scancode: 0,
                    modifiers: 0,
                    detail: InputDetail::PointerMove {
                        x: u16::MAX / 2,
                        y: u16::MAX / 2,
                    },
                })
                .unwrap();
            let rect = monitor_rects(&connection, &connection.setup().roots[screen_num])
                [usize::try_from(monitor.id).unwrap()];
            let pointer = connection.query_pointer(root).unwrap().reply().unwrap();
            let off = |at: i16, origin: i16, size: u16| {
                (i32::from(at) - i32::from(origin) - i32::from(size / 2)).abs()
            };
            assert!(
                off(pointer.root_x, rect.x, rect.width) <= 1
                    && off(pointer.root_y, rect.y, rect.height) <= 1,
                "the middle of {rect:?} is not ({}, {})",
                pointer.root_x,
                pointer.root_y
            );
        }
        capturer.remove_virtual_display();
        assert_eq!(capturer.virtual_display(), VirtualDisplayState::None);
        assert_eq!((host_monitors().unwrap(), screen_size()), before);

        // One left behind is cleared away by the next one.
        std::mem::forget(X11VirtualDisplay::create(spec(1_024, 768)).unwrap());
        assert_eq!(host_monitors().unwrap().len(), before.0.len() + 1);
        assert!(capturer.virtual_display_supported());
        capturer.add_virtual_display(spec(1_280, 720)).unwrap();
        assert_eq!(host_monitors().unwrap().len(), before.0.len() + 1);
        drop(capturer);
        assert_eq!((host_monitors().unwrap(), screen_size()), before);
    }
}
