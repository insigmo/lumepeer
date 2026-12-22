//! A virtual display on X11 (ADR 0197).
//!
//! `RandR` cannot make an output, only light one the driver already has. The
//! drivers that have one for nobody's cable name it `VIRTUAL1` (intel),
//! `Virtual-2` (the KMS drivers of virtual machines) or `DUMMY1`
//! (xf86-video-dummy), and those are the only ones touched here: lighting an
//! unplugged HDMI port instead would put a mode on hardware somebody may plug
//! a screen into. A server with no such output is reported as unable, not
//! worked around — a `RandR` monitor with no CRTC behind it (`xrandr
//! --setmonitor`) is a rectangle the pointer cannot enter.
//!
//! The display is a CRTC to the right of everything lit, on a screen grown to
//! hold it. All of it is undone when the value is dropped, and what a crashed
//! process left behind is recognised by the mode's name and cleared away
//! before the next display is made.

use x11rb::connection::Connection as _;
use x11rb::protocol::randr::{self, ConnectionExt as _, ModeInfo, SetConfig};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::linux_x11::{RANDR_MAJOR, RANDR_MINOR};
use super::virtual_display::VirtualDisplaySpec;
use crate::error::{MediaError, Result};

/// What every mode made here is called, before its size.
const MODE_NAME_PREFIX: &str = "lumepeer-";

/// Names, in upper case, of outputs no cable goes into.
const VIRTUAL_OUTPUT_PREFIXES: [&str; 2] = ["VIRTUAL", "DUMMY"];

/// CVT reduced blanking, version 1: blank pixels per line, pixels before the
/// sync, pixels of sync.
const BLANK_PX: u32 = 160;
const SYNC_START_PX: u32 = 48;
const SYNC_PX: u32 = 32;
/// The same for lines: at least this many before the sync, of it, after it.
const SYNC_START_LINES: u32 = 3;
const SYNC_LINES: u32 = 10;
const BACK_PORCH_LINES: u32 = 6;
/// Shortest vertical blank the standard allows, in nanoseconds.
const MIN_BLANK_NS: u64 = 460_000;

/// Dots per inch the X screen is said to have, so growing it does not change
/// what a program derives from its millimetres.
const SCREEN_DPI: u32 = 96;

fn refused(what: &str, error: impl std::fmt::Display) -> MediaError {
    MediaError::CaptureUnavailable(format!("{what}: {error}"))
}

/// A lit virtual output.
#[derive(Debug)]
pub(crate) struct X11VirtualDisplay {
    connection: RustConnection,
    root: u32,
    output: u32,
    crtc: u32,
    mode: u32,
    /// The screen as it was before it was grown, and as it was grown to.
    screen_before: (u16, u16),
    screen_after: (u16, u16),
}

/// Whether this X server has an output a virtual display can be made on.
pub(crate) fn supported() -> bool {
    let answer = || -> Result<bool> {
        let (connection, root) = connect()?;
        let resources = resources(&connection, root)?;
        Ok(free_output(&connection, &resources)?.is_some())
    };
    answer().unwrap_or_else(|error| {
        tracing::debug!(%error, "cannot tell whether this X server takes a virtual display");
        false
    })
}

fn connect() -> Result<(RustConnection, u32)> {
    let (connection, screen_num) =
        x11rb::connect(None).map_err(|e| refused("cannot connect to the X server", e))?;
    let root = connection.setup().roots[screen_num].root;
    connection
        .randr_query_version(RANDR_MAJOR, RANDR_MINOR)
        .map_err(|e| refused("RandR unavailable", e))?
        .reply()
        .map_err(|e| refused("RandR unavailable", e))?;
    Ok((connection, root))
}

fn resources(
    connection: &RustConnection,
    root: u32,
) -> Result<randr::GetScreenResourcesCurrentReply> {
    connection
        .randr_get_screen_resources_current(root)
        .map_err(|e| refused("GetScreenResources failed", e))?
        .reply()
        .map_err(|e| refused("GetScreenResources failed", e))
}

fn is_virtual_output(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_uppercase();
    VIRTUAL_OUTPUT_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// An unlit virtual output and an idle CRTC that can drive it. One lit by a
/// mode of ours counts as unlit: whoever left it is gone.
///
/// The last CRTC that fits, because `GetMonitors` lists monitors in the order
/// of theirs, and a guest's picker must not have its other entries renumbered.
fn free_output(
    connection: &RustConnection,
    resources: &randr::GetScreenResourcesCurrentReply,
) -> Result<Option<(u32, u32)>> {
    let ours = our_modes(resources);
    let idle = |crtc: u32| {
        connection
            .randr_get_crtc_info(crtc, resources.config_timestamp)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|info| info.mode == 0 || ours.contains(&info.mode))
    };
    for &output in &resources.outputs {
        let info = connection
            .randr_get_output_info(output, resources.config_timestamp)
            .map_err(|e| refused("GetOutputInfo failed", e))?
            .reply()
            .map_err(|e| refused("GetOutputInfo failed", e))?;
        if !is_virtual_output(&info.name) || (info.crtc != 0 && !idle(info.crtc)) {
            continue;
        }
        if let Some(&crtc) = info.crtcs.iter().rev().find(|crtc| idle(**crtc)) {
            return Ok(Some((output, crtc)));
        }
    }
    Ok(None)
}

/// Ids of the modes this module made, by their names.
fn our_modes(resources: &randr::GetScreenResourcesCurrentReply) -> Vec<u32> {
    // The names come as one run of bytes, cut by each mode's own length.
    let mut names = resources.names.as_slice();
    let mut ours = Vec::new();
    for info in &resources.modes {
        let (name, rest) = names.split_at(usize::from(info.name_len).min(names.len()));
        names = rest;
        if name.starts_with(MODE_NAME_PREFIX.as_bytes()) {
            ours.push(info.id);
        }
    }
    ours
}

/// The timings of `spec` by CVT with reduced blanking. Nothing displays them;
/// a driver still checks that they are a mode.
fn mode_info(spec: VirtualDisplaySpec) -> Option<ModeInfo> {
    let period_ns = 1_000_000_000 / u64::from(spec.refresh_hz.max(1));
    let blank_lines = (MIN_BLANK_NS * u64::from(spec.height))
        .div_ceil(period_ns.checked_sub(MIN_BLANK_NS)?.max(1));
    let blank_lines = u32::try_from(blank_lines)
        .ok()?
        .max(SYNC_START_LINES + SYNC_LINES + BACK_PORCH_LINES);
    let htotal = spec.width + BLANK_PX;
    let vtotal = spec.height + blank_lines;
    let dot_clock = u64::from(htotal) * u64::from(vtotal) * u64::from(spec.refresh_hz);
    let small = |value: u32| u16::try_from(value).ok();
    Some(ModeInfo {
        id: 0,
        width: small(spec.width)?,
        height: small(spec.height)?,
        dot_clock: u32::try_from(dot_clock).ok()?,
        hsync_start: small(spec.width + SYNC_START_PX)?,
        hsync_end: small(spec.width + SYNC_START_PX + SYNC_PX)?,
        htotal: small(htotal)?,
        hskew: 0,
        vsync_start: small(spec.height + SYNC_START_LINES)?,
        vsync_end: small(spec.height + SYNC_START_LINES + SYNC_LINES)?,
        vtotal: small(vtotal)?,
        name_len: 0,
        mode_flags: randr::ModeFlag::HSYNC_POSITIVE | randr::ModeFlag::VSYNC_NEGATIVE,
    })
}

/// How far to the right and down the lit monitors reach.
fn lit_extent(
    connection: &RustConnection,
    resources: &randr::GetScreenResourcesCurrentReply,
) -> Result<(u32, u32)> {
    let mut used = (0, 0);
    for &crtc in &resources.crtcs {
        let info = connection
            .randr_get_crtc_info(crtc, resources.config_timestamp)
            .map_err(|e| refused("GetCrtcInfo failed", e))?
            .reply()
            .map_err(|e| refused("GetCrtcInfo failed", e))?;
        if info.mode != 0 {
            let edge = |at: i16, size: u16| u32::from(at.max(0).unsigned_abs()) + u32::from(size);
            used = (
                used.0.max(edge(info.x, info.width)),
                used.1.max(edge(info.y, info.height)),
            );
        }
    }
    Ok(used)
}

/// Where a display of `size` goes beside monitors that reach to `used`, on a
/// screen that can grow to `max`: to the right of them, or under them.
fn place(used: (u32, u32), size: (u32, u32), max: (u32, u32)) -> Option<(u32, u32)> {
    if used.0 + size.0 <= max.0 && size.1 <= max.1 {
        Some((used.0, 0))
    } else if used.1 + size.1 <= max.1 && size.0 <= max.0 {
        Some((0, used.1))
    } else {
        None
    }
}

fn millimetres(pixels: u16) -> u32 {
    (u32::from(pixels) * 254 / (SCREEN_DPI * 10)).max(1)
}

impl X11VirtualDisplay {
    /// Lights a virtual output at `spec`'s size, scale aside: X11 has none.
    ///
    /// # Errors
    /// [`MediaError::CaptureUnavailable`] when the server has no such output
    /// or refuses any step; what the earlier steps did is undone.
    pub(crate) fn create(spec: VirtualDisplaySpec) -> Result<Self> {
        let (connection, root) = connect()?;
        // The steps below pass through states no other client should act on.
        connection
            .grab_server()
            .map_err(|e| refused("GrabServer failed", e))?;
        // Dropping the connection on an error path releases the grab too.
        let display = Self::create_grabbed(connection, root, spec)?;
        display
            .connection
            .ungrab_server()
            .map_err(|e| refused("UngrabServer failed", e))?;
        display
            .connection
            .sync()
            .map_err(|e| refused("the X server went away", e))?;
        Ok(display)
    }

    fn create_grabbed(
        connection: RustConnection,
        root: u32,
        spec: VirtualDisplaySpec,
    ) -> Result<Self> {
        clear_leftovers(&connection, root)?;
        let current = resources(&connection, root)?;
        let (output, crtc) = free_output(&connection, &current)?.ok_or_else(|| {
            MediaError::CaptureUnavailable("this X server has no virtual output".to_owned())
        })?;

        let used = lit_extent(&connection, &current)?;
        let range = connection
            .randr_get_screen_size_range(root)
            .map_err(|e| refused("GetScreenSizeRange failed", e))?
            .reply()
            .map_err(|e| refused("GetScreenSizeRange failed", e))?;
        let (x, y) = place(
            used,
            (spec.width, spec.height),
            (u32::from(range.max_width), u32::from(range.max_height)),
        )
        .ok_or_else(|| {
            MediaError::CaptureUnavailable(format!(
                "the X screen cannot grow past {}x{}",
                range.max_width, range.max_height
            ))
        })?;
        let too_big = || MediaError::CaptureUnavailable("not a mode X can have".to_owned());
        let position = (
            i16::try_from(x).map_err(|_| too_big())?,
            i16::try_from(y).map_err(|_| too_big())?,
        );
        let geometry = connection
            .get_geometry(root)
            .map_err(|e| refused("GetGeometry failed", e))?
            .reply()
            .map_err(|e| refused("GetGeometry failed", e))?;
        let screen_before = (geometry.width, geometry.height);
        let screen_after = (
            screen_before
                .0
                .max(u16::try_from(x + spec.width).map_err(|_| too_big())?),
            screen_before
                .1
                .max(u16::try_from(y + spec.height).map_err(|_| too_big())?),
        );

        let name = format!(
            "{MODE_NAME_PREFIX}{}x{}@{}",
            spec.width, spec.height, spec.refresh_hz
        );
        let mode_info = ModeInfo {
            name_len: u16::try_from(name.len()).map_err(|_| too_big())?,
            ..mode_info(spec).ok_or_else(too_big)?
        };
        let mode = connection
            .randr_create_mode(root, mode_info, name.as_bytes())
            .map_err(|e| refused("CreateMode failed", e))?
            .reply()
            .map_err(|e| refused("CreateMode failed", e))?
            .mode;

        // From here on every early return undoes what was done: `Drop` does.
        let display = Self {
            connection,
            root,
            output,
            crtc,
            mode,
            screen_before,
            screen_after,
        };
        display
            .connection
            .randr_add_output_mode(output, mode)
            .map_err(|e| refused("AddOutputMode failed", e))?
            .check()
            .map_err(|e| refused("AddOutputMode failed", e))?;
        if screen_after != screen_before {
            set_screen_size(&display.connection, root, screen_after)?;
        }
        let reply = display
            .connection
            .randr_set_crtc_config(
                crtc,
                x11rb::CURRENT_TIME,
                resources(&display.connection, root)?.config_timestamp,
                position.0,
                position.1,
                mode,
                randr::Rotation::ROTATE0,
                &[output],
            )
            .map_err(|e| refused("SetCrtcConfig failed", e))?
            .reply()
            .map_err(|e| refused("SetCrtcConfig failed", e))?;
        if reply.status != SetConfig::SUCCESS {
            return Err(MediaError::CaptureUnavailable(format!(
                "SetCrtcConfig refused the virtual display: {:?}",
                reply.status
            )));
        }
        Ok(display)
    }

    /// The output this display is on, for finding its monitor.
    pub(crate) const fn output(&self) -> u32 {
        self.output
    }

    /// Each step on its own: one the server refuses must not keep the rest
    /// from being undone.
    fn undo(&self) {
        let failed = |step: &'static str, error: &MediaError| {
            tracing::warn!(step, %error, "a virtual display was not fully taken away");
        };
        if let Err(error) = switch_off(&self.connection, self.root, self.crtc) {
            failed("crtc", &error);
        }
        // Only if the screen is still the one made here: somebody who resized
        // it since meant that size.
        let still_ours = self
            .connection
            .get_geometry(self.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|now| (now.width, now.height) == self.screen_after);
        if still_ours
            && self.screen_after != self.screen_before
            && let Err(error) = set_screen_size(&self.connection, self.root, self.screen_before)
        {
            failed("screen size", &error);
        }
        if let Err(error) = drop_mode(&self.connection, self.output, self.mode) {
            failed("mode", &error);
        }
    }
}

impl Drop for X11VirtualDisplay {
    fn drop(&mut self) {
        self.undo();
    }
}

fn set_screen_size(
    connection: &RustConnection,
    root: u32,
    (width, height): (u16, u16),
) -> Result<()> {
    connection
        .randr_set_screen_size(root, width, height, millimetres(width), millimetres(height))
        .map_err(|e| refused("SetScreenSize failed", e))?
        .check()
        .map_err(|e| refused("SetScreenSize failed", e))
}

fn switch_off(connection: &RustConnection, root: u32, crtc: u32) -> Result<()> {
    connection
        .randr_set_crtc_config(
            crtc,
            x11rb::CURRENT_TIME,
            resources(connection, root)?.config_timestamp,
            0,
            0,
            0,
            randr::Rotation::ROTATE0,
            &[],
        )
        .map_err(|e| refused("SetCrtcConfig failed", e))?
        .reply()
        .map_err(|e| refused("SetCrtcConfig failed", e))?;
    Ok(())
}

fn drop_mode(connection: &RustConnection, output: u32, mode: u32) -> Result<()> {
    // The output may never have been given it, which is no reason to keep it.
    if let Ok(cookie) = connection.randr_delete_output_mode(output, mode) {
        let _ = cookie.check();
    }
    connection
        .randr_destroy_mode(mode)
        .map_err(|e| refused("DestroyMode failed", e))?
        .check()
        .map_err(|e| refused("DestroyMode failed", e))
}

/// Takes away what a process that never got to its `Drop` left lit.
fn clear_leftovers(connection: &RustConnection, root: u32) -> Result<()> {
    let current = resources(connection, root)?;
    let ours = our_modes(&current);
    if ours.is_empty() {
        return Ok(());
    }
    tracing::info!(modes = ours.len(), "clearing a virtual display left behind");
    let mut was_lit = false;
    for &crtc in &current.crtcs {
        let lit = connection
            .randr_get_crtc_info(crtc, current.config_timestamp)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|info| ours.contains(&info.mode));
        if lit {
            switch_off(connection, root, crtc)?;
            was_lit = true;
        }
    }
    // How large the screen was before is gone with that process; what the
    // monitors still lit take up is the usual answer.
    if was_lit
        && let (Ok(width), Ok(height)) = {
            let (width, height) = lit_extent(connection, &current)?;
            (u16::try_from(width), u16::try_from(height))
        }
        && width > 0
        && height > 0
    {
        set_screen_size(connection, root, (width, height))?;
    }
    for &output in &current.outputs {
        let modes = connection
            .randr_get_output_info(output, current.config_timestamp)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|info| info.modes)
            .unwrap_or_default();
        for mode in modes.into_iter().filter(|mode| ours.contains(mode)) {
            if let Ok(cookie) = connection.randr_delete_output_mode(output, mode) {
                let _ = cookie.check();
            }
        }
    }
    for mode in ours {
        if let Ok(cookie) = connection.randr_destroy_mode(mode) {
            let _ = cookie.check();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn spec(width: u32, height: u32, refresh_hz: u32) -> VirtualDisplaySpec {
        VirtualDisplaySpec {
            width,
            height,
            scale_percent: 100,
            refresh_hz,
        }
    }

    #[test]
    fn only_an_output_without_a_cable_is_taken() {
        for name in ["VIRTUAL1", "Virtual-2", "DUMMY0"] {
            assert!(is_virtual_output(name.as_bytes()), "{name}");
        }
        for name in ["HDMI-1", "eDP-1", "DP-2", "screen", ""] {
            assert!(!is_virtual_output(name.as_bytes()), "{name}");
        }
    }

    /// `cvt -r 1920 1080 60` says 1920 1968 2000 2080 and a total of 1111
    /// lines; the rate read back from the timings is the one asked for.
    #[test]
    fn the_timings_are_a_mode_of_the_rate_asked_for() {
        let info = mode_info(spec(1_920, 1_080, 60)).unwrap();
        assert_eq!(
            (info.hsync_start, info.hsync_end, info.htotal, info.vtotal),
            (1_968, 2_000, 2_080, 1_111)
        );
        assert_eq!(info.dot_clock, 2_080 * 1_111 * 60);
        // The extremes `check_limits` lets through are still a mode.
        for (width, height, hz) in [(5_120, 2_880, 240), (30_720, 480, 240), (480, 480, 1)] {
            let info = mode_info(spec(width, height, hz)).unwrap();
            assert!(info.vsync_end < info.vtotal, "{width}x{height}@{hz}");
        }
    }

    #[test]
    fn a_display_goes_to_the_right_or_else_below() {
        let (used, size) = ((1_920, 1_080), (2_560, 1_440));
        assert_eq!(place(used, size, (32_767, 32_767)), Some((1_920, 0)));
        assert_eq!(place(used, size, (4_096, 4_096)), Some((0, 1_080)));
        assert_eq!(place(used, size, (4_096, 2_160)), None);
    }
}
