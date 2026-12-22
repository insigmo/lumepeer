//! A virtual display on macOS (ADR 0197).
//!
//! macOS has no public way to make one. What there is is `CGVirtualDisplay`,
//! four private classes of `CoreGraphics` that Chromium, `BetterDisplay` and
//! `DeskPad` have used since macOS 11. So nothing here is linked against: the
//! classes and every method are looked up at run time, and a macOS that no
//! longer has one of them is a macOS that cannot make a virtual display, not
//! an application that will not start.
//!
//! The display is there for as long as the object is.

use dispatch2::DispatchQueue;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSString};

use super::virtual_display::VirtualDisplaySpec;
use crate::error::{MediaError, Result};

/// The largest side a display made here can later be resized to without being
/// made anew. Larger ones are made at their own size.
const MAX_PIXELS: (u32, u32) = (5_120, 2_880);

/// Points per inch the display claims, which is what a Mac's own screens are
/// close to: its millimetres follow from it.
const POINTS_PER_INCH: f64 = 110.0;
const MM_PER_INCH: f64 = 25.4;

/// What macOS files the display's arrangement under. The same three numbers
/// every time, so that it finds its place again; the vendor is `"LP"`.
const VENDOR_ID: u32 = 0x4c50;
const PRODUCT_ID: u32 = 1;
const SERIAL_NUMBER: u32 = 1;

/// The four classes, once every method used here was found on them.
#[derive(Debug, Clone, Copy)]
struct Classes {
    display: &'static AnyClass,
    descriptor: &'static AnyClass,
    settings: &'static AnyClass,
    mode: &'static AnyClass,
}

fn classes() -> Option<Classes> {
    let with = |name: &std::ffi::CStr, methods: &[Sel]| {
        AnyClass::get(name).filter(|class| {
            methods
                .iter()
                .all(|&method| class.instance_method(method).is_some())
        })
    };
    Some(Classes {
        display: with(
            c"CGVirtualDisplay",
            &[
                sel!(initWithDescriptor:),
                sel!(applySettings:),
                sel!(displayID),
            ],
        )?,
        descriptor: with(
            c"CGVirtualDisplayDescriptor",
            &[
                sel!(setQueue:),
                sel!(setName:),
                sel!(setWhitePoint:),
                sel!(setRedPrimary:),
                sel!(setGreenPrimary:),
                sel!(setBluePrimary:),
                sel!(setSizeInMillimeters:),
                sel!(setMaxPixelsWide:),
                sel!(setMaxPixelsHigh:),
                sel!(setVendorID:),
                sel!(setProductID:),
                sel!(setSerialNum:),
            ],
        )?,
        settings: with(
            c"CGVirtualDisplaySettings",
            &[sel!(setHiDPI:), sel!(setModes:)],
        )?,
        mode: with(
            c"CGVirtualDisplayMode",
            &[sel!(initWithWidth:height:refreshRate:)],
        )?,
    })
}

/// Whether this macOS has the classes a virtual display is made with.
pub(super) fn supported() -> bool {
    classes().is_some()
}

/// `spec`'s size in points: the unit macOS counts a mode in.
fn points(spec: VirtualDisplaySpec) -> (u32, u32) {
    if spec.hidpi() {
        (spec.width / 2, spec.height / 2)
    } else {
        (spec.width, spec.height)
    }
}

/// A display that is there until this is dropped.
#[derive(Debug)]
pub(super) struct MacosVirtualDisplay {
    display: Retained<AnyObject>,
    classes: Classes,
    id: u32,
    max_pixels: (u32, u32),
}

impl MacosVirtualDisplay {
    /// # Errors
    /// [`MediaError::CaptureUnavailable`] when this macOS has no such classes,
    /// or refuses the display or its size.
    pub(super) fn create(spec: VirtualDisplaySpec) -> Result<Self> {
        let classes = classes().ok_or_else(|| {
            MediaError::CaptureUnavailable("this macOS cannot make a virtual display".to_owned())
        })?;
        let max_pixels = (spec.width.max(MAX_PIXELS.0), spec.height.max(MAX_PIXELS.1));
        let (display, id) = autoreleasepool(|_| {
            let queue = DispatchQueue::new("dev.lumepeer.virtual-display", None);
            let name = NSString::from_str("Lumepeer");
            let (width, height) = points(spec);
            let millimetres = |points: u32| f64::from(points) / POINTS_PER_INCH * MM_PER_INCH;
            let size = CGSize {
                width: millimetres(width),
                height: millimetres(height),
            };
            let at = |x: f64, y: f64| CGPoint { x, y };
            // SAFETY: `classes` found every one of these methods. Their
            // argument types are the ones the classes' own headers have as
            // Chromium's `virtual_display_mac_util.mm` restates them: `unsigned
            // int` for the numbers, `CGPoint` for the four sRGB primaries,
            // `CGSize` for the millimetres, and objects that are retained or
            // copied by the setter. `new` and `alloc`/`init` follow the
            // ownership rules `Retained` and `Allocated` stand for.
            unsafe {
                let descriptor: Retained<AnyObject> = msg_send![classes.descriptor, new];
                let _: () = msg_send![&*descriptor, setQueue: &*queue];
                let _: () = msg_send![&*descriptor, setName: &*name];
                let _: () = msg_send![&*descriptor, setWhitePoint: at(0.3127, 0.3290)];
                let _: () = msg_send![&*descriptor, setRedPrimary: at(0.64, 0.33)];
                let _: () = msg_send![&*descriptor, setGreenPrimary: at(0.30, 0.60)];
                let _: () = msg_send![&*descriptor, setBluePrimary: at(0.15, 0.06)];
                let _: () = msg_send![&*descriptor, setSizeInMillimeters: size];
                let _: () = msg_send![&*descriptor, setMaxPixelsWide: max_pixels.0];
                let _: () = msg_send![&*descriptor, setMaxPixelsHigh: max_pixels.1];
                let _: () = msg_send![&*descriptor, setVendorID: VENDOR_ID];
                let _: () = msg_send![&*descriptor, setProductID: PRODUCT_ID];
                let _: () = msg_send![&*descriptor, setSerialNum: SERIAL_NUMBER];
                let allocated: Allocated<AnyObject> = msg_send![classes.display, alloc];
                let display: Option<Retained<AnyObject>> =
                    msg_send![allocated, initWithDescriptor: &*descriptor];
                display.map(|display| {
                    let id: u32 = msg_send![&*display, displayID];
                    (display, id)
                })
            }
        })
        .filter(|(_, id)| *id != 0)
        .ok_or_else(|| {
            MediaError::CaptureUnavailable("macOS refused the virtual display".to_owned())
        })?;
        let made = Self {
            display,
            classes,
            id,
            max_pixels,
        };
        made.apply(spec)?;
        Ok(made)
    }

    /// Changes the display's size in place, so that what is on it stays.
    /// `false` when it cannot become that large, or macOS says no.
    pub(super) fn resize(&self, spec: VirtualDisplaySpec) -> bool {
        spec.width <= self.max_pixels.0
            && spec.height <= self.max_pixels.1
            && self.apply(spec).is_ok()
    }

    fn apply(&self, spec: VirtualDisplaySpec) -> Result<()> {
        let (width, height) = points(spec);
        let applied = autoreleasepool(|_| {
            // SAFETY: as in `create`: the methods are there, `initWithWidth:
            // height:refreshRate:` takes two `unsigned int`s and a double,
            // `hiDPI` is an `unsigned int`, and `modes` an array that is
            // retained.
            unsafe {
                let allocated: Allocated<AnyObject> = msg_send![self.classes.mode, alloc];
                let mode: Option<Retained<AnyObject>> = msg_send![
                    allocated,
                    initWithWidth: width,
                    height: height,
                    refreshRate: f64::from(spec.refresh_hz),
                ];
                let Some(mode) = mode else {
                    return false;
                };
                let modes = NSArray::from_retained_slice(&[mode]);
                let settings: Retained<AnyObject> = msg_send![self.classes.settings, new];
                let _: () = msg_send![&*settings, setHiDPI: u32::from(spec.hidpi())];
                let _: () = msg_send![&*settings, setModes: &*modes];
                let applied: Bool = msg_send![&*self.display, applySettings: &*settings];
                applied.as_bool()
            }
        });
        if applied {
            Ok(())
        } else {
            Err(MediaError::CaptureUnavailable(format!(
                "macOS refused a virtual display of {}x{}",
                spec.width, spec.height
            )))
        }
    }

    /// The `CGDirectDisplayID` it goes by.
    pub(super) const fn id(&self) -> u32 {
        self.id
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::{Duration, Instant};

    use objc2_core_graphics::CGDisplayBounds;

    use super::*;

    /// ADR 0197, on a Mac whose window server composites with Metal: the
    /// display appears in the size asked for, in points, takes another size
    /// without becoming another display, and goes with its object.
    ///
    /// Opt-in, `LUMEPEER_TEST_VIRTUAL_DISPLAY=1`: it puts a monitor on the
    /// desktop it runs on, and a Mac without Metal is not one to try it on
    /// (ADR 0185).
    #[test]
    fn a_virtual_display_comes_is_resized_and_goes() {
        if std::env::var("LUMEPEER_TEST_VIRTUAL_DISPLAY").as_deref() != Ok("1") {
            return;
        }
        let spec = |width, height, scale_percent| VirtualDisplaySpec {
            width,
            height,
            scale_percent,
            refresh_hz: 60,
        };
        let becomes = |id: u32, wanted: (f64, f64)| {
            let began = Instant::now();
            loop {
                let size = CGDisplayBounds(id).size;
                if (size.width - wanted.0).abs() < 0.5 && (size.height - wanted.1).abs() < 0.5 {
                    return;
                }
                assert!(
                    began.elapsed() < Duration::from_secs(10),
                    "display {id} is {}x{}, not {wanted:?}",
                    size.width,
                    size.height
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        assert!(supported());
        let display = MacosVirtualDisplay::create(spec(1_600, 900, 100)).unwrap();
        let id = display.id();
        becomes(id, (1_600.0, 900.0));
        assert!(display.resize(spec(2_560, 1_440, 200)));
        assert_eq!(display.id(), id);
        becomes(id, (1_280.0, 720.0));
        drop(display);
        becomes(id, (0.0, 0.0));
    }
}
