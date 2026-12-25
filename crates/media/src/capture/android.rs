//! The screen of a phone (ADR 0212).
//!
//! Only the application may ask Android for the screen, and only after the
//! person said yes to the system's own question. It then has the system draw
//! into the surface [`open`] gives it, and [`AndroidCapturer`] reads the
//! pictures out at the pace of the encoder.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ndk::media::image_reader::{AcquireResult, Image, ImageFormat, ImageReader};
use ndk::native_window::NativeWindow;

use super::{CaptureTarget, Frame, InputCapability, PixelFormat, ScreenCapturer};
use crate::error::{MediaError, Result};

/// One being read, one being drawn and one waiting.
const IMAGES: i32 = 3;
/// How long one look waits for the screen to change: about a frame interval.
const WAIT: Duration = Duration::from_millis(33);

/// Whether the system has drawn a picture nobody has read yet.
#[derive(Default)]
struct Drawn {
    fresh: Mutex<bool>,
    changed: Condvar,
}

struct Screen {
    /// The picture read last, held so that a still screen can be shown again.
    /// Before the readers: an image goes back to the reader it came from.
    last: Option<Image>,
    reader: ImageReader,
    /// The one before a turn of the phone, which the system may still be
    /// drawing into.
    _before: Option<ImageReader>,
    drawn: Arc<Drawn>,
}

// SAFETY: images and readers may be used from any thread, one at a time, which
// the mutex around the one `Screen` there is gives. The bindings leave it out
// only because the types hold raw pointers.
unsafe impl Send for Screen {}

static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unavailable(error: impl std::fmt::Display) -> MediaError {
    MediaError::CaptureUnavailable(format!("the phone's image reader: {error}"))
}

/// Makes a surface of this size for the system to draw the screen into, in
/// place of the one before it.
///
/// # Errors
/// [`MediaError::CaptureUnavailable`] if the system does not make one.
pub fn open(width: u32, height: u32) -> Result<NativeWindow> {
    let size = |pixels: u32| i32::try_from(pixels).map_err(unavailable);
    let mut reader = ImageReader::new(size(width)?, size(height)?, ImageFormat::RGBA_8888, IMAGES)
        .map_err(unavailable)?;
    let drawn = Arc::new(Drawn::default());
    let told = Arc::clone(&drawn);
    reader
        .set_image_listener(Box::new(move |_| {
            *lock(&told.fresh) = true;
            told.changed.notify_all();
        }))
        .map_err(unavailable)?;
    let window = reader.window().map_err(unavailable)?;
    let mut screen = lock(&SCREEN);
    let before = screen.take().map(|screen| {
        let Screen { last, reader, .. } = screen;
        drop(last);
        reader
    });
    *screen = Some(Screen {
        last: None,
        reader,
        _before: before,
        drawn,
    });
    tracing::info!(width, height, "the phone's screen is drawn for a guest");
    Ok(window)
}

/// Forgets the screen: the person stopped showing it, or the system did.
pub fn close() {
    *lock(&SCREEN) = None;
}

/// The pictures of the surface [`open`] made last.
#[derive(Debug)]
pub struct AndroidCapturer {
    since: Instant,
}

impl Default for AndroidCapturer {
    fn default() -> Self {
        Self {
            since: Instant::now(),
        }
    }
}

impl AndroidCapturer {
    fn frame(&self, image: &Image) -> Result<Frame> {
        let size = |pixels: i32| u32::try_from(pixels).map_err(unavailable);
        let width = size(image.width().map_err(unavailable)?)?;
        let height = size(image.height().map_err(unavailable)?)?;
        let stride = size(image.plane_row_stride(0).map_err(unavailable)?)? as usize;
        let pixels = image.plane_data(0).map_err(unavailable)?;
        Ok(Frame::cpu(
            width,
            height,
            PixelFormat::Bgra8,
            u64::try_from(self.since.elapsed().as_micros()).unwrap_or(u64::MAX),
            bgra(pixels, stride, width as usize, height as usize)
                .ok_or_else(|| unavailable("a picture shorter than its size"))?,
        ))
    }
}

impl ScreenCapturer for AndroidCapturer {
    fn start(&mut self, _target: CaptureTarget) -> Result<()> {
        // Nothing to start: the system draws for as long as the person shows
        // the screen, and nobody is let in while they do not.
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        let Some(drawn) = lock(&SCREEN)
            .as_ref()
            .map(|screen| Arc::clone(&screen.drawn))
        else {
            std::thread::sleep(WAIT);
            return Ok(None);
        };
        // Not under the lock of the screen, which a turn of the phone needs.
        let fresh = lock(&drawn.fresh);
        let (mut fresh, _) = drawn
            .changed
            .wait_timeout_while(fresh, WAIT, |fresh| !*fresh)
            .unwrap_or_else(PoisonError::into_inner);
        if !std::mem::take(&mut *fresh) {
            return Ok(None);
        }
        drop(fresh);
        let mut screen = lock(&SCREEN);
        let Some(screen) = screen.as_mut() else {
            return Ok(None);
        };
        // The one held goes back first, or the reader runs out of them.
        screen.last = None;
        let AcquireResult::Image(image) =
            screen.reader.acquire_latest_image().map_err(unavailable)?
        else {
            return Ok(None);
        };
        let frame = self.frame(&image)?;
        screen.last = Some(image);
        Ok(Some(frame))
    }

    fn waits_for_change(&self) -> bool {
        true
    }

    fn stop(&mut self) {}

    fn input_capability(&self) -> InputCapability {
        InputCapability::Full
    }

    fn snapshot(&mut self) -> Option<Frame> {
        let screen = lock(&SCREEN);
        self.frame(screen.as_ref()?.last.as_ref()?).ok()
    }
}

/// Rows of RGBA, `stride` bytes apart, as BGRA with nothing between them.
fn bgra(pixels: &[u8], stride: usize, width: usize, height: usize) -> Option<Vec<u8>> {
    let mut out = vec![0; width * height * 4];
    for (row, into) in out.chunks_exact_mut((width * 4).max(1)).enumerate() {
        let from = pixels.get(row * stride..)?.get(..width * 4)?;
        // Four bytes at a time into a buffer that is there already: a loop the
        // compiler turns into vector code, on every picture.
        let into = into.as_chunks_mut::<4>().0;
        for (into, &[red, green, blue, alpha]) in into.iter_mut().zip(from.as_chunks::<4>().0) {
            *into = [blue, green, red, alpha];
        }
    }
    Some(out)
}
