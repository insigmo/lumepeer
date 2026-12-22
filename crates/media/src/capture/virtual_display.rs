//! A monitor that exists only in software (ADR 0197).
//!
//! What is here is the same on every platform: the size a guest asked for and
//! where the display stands. How one is made is the backend's business —
//! `linux_x11_virtual.rs`, `linux_wayland.rs`, `macos_virtual.rs` and
//! `windows_virtual.rs`.

use super::HostMonitor;

/// Pixels a display's width is rounded down to: a CVT mode counts its lines in
/// cells this wide, and an X server refuses a mode that ends inside one.
const WIDTH_CELL_PX: u32 = 8;

/// From this scale up a display is made at two pixels per point, on the one
/// platform that has points (macOS).
const HIDPI_FROM_PERCENT: u32 = 150;

/// The display somebody asked for. Already bounded: a guest's by
/// `MessageEnvelope::check_limits`, a command's by the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualDisplaySpec {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Scale of the screen it will be looked at on, in percent.
    pub scale_percent: u32,
    /// Refresh rate in Hz.
    pub refresh_hz: u32,
}

impl VirtualDisplaySpec {
    /// The same display with a size every backend and every encoder takes:
    /// whole CVT cells across, and an even number of lines for 4:2:0 colour.
    #[must_use]
    pub const fn aligned(self) -> Self {
        Self {
            width: self.width - self.width % WIDTH_CELL_PX,
            height: self.height - self.height % 2,
            ..self
        }
    }

    /// Whether the desktop on it should be drawn at two pixels per point.
    #[must_use]
    pub const fn hidpi(self) -> bool {
        self.scale_percent >= HIDPI_FROM_PERCENT
    }
}

/// Where a backend's virtual display stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayState {
    /// There is none.
    None,
    /// Asked for; the system, or the person at its screen, has not answered.
    Starting,
    /// It is there, and this is its entry in [`super::host_monitors`].
    Ready(HostMonitor),
    /// The system refused it. Reported once, and there is none after that.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_rounded_down_to_what_a_mode_can_have() {
        let spec = VirtualDisplaySpec {
            width: 1_727,
            height: 1_001,
            scale_percent: 149,
            refresh_hz: 60,
        };
        let aligned = spec.aligned();
        assert_eq!((aligned.width, aligned.height), (1_720, 1_000));
        assert_eq!(aligned.aligned(), aligned);
        assert!(!spec.hidpi());
        assert!(
            VirtualDisplaySpec {
                scale_percent: 150,
                ..spec
            }
            .hidpi()
        );
    }
}
