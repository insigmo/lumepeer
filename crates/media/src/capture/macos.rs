//! macOS capture via `ScreenCaptureKit` (design doc §11, §5.1; ADR 0013).
//!
//! `ScreenCaptureKit` is push-based: an `SCStream` delivers `CMSampleBuffer`s to
//! an `SCStreamOutput` delegate on a dispatch queue, while [`ScreenCapturer`] is
//! polled. The delegate therefore converts each buffer to a [`Frame`] and keeps
//! only the newest one; [`ScreenCapturer::next_frame`] takes it, and reports
//! `None` when the screen has not changed since the last frame handed out —
//! the same blake3 comparison `capture::linux_x11` uses, since a duplicate must
//! never reach the encoder (§11.1).
//!
//! A Mac without a Metal device (a VM) is the exception: there every `SCStream`
//! aborts `WindowServer`, which logs the user out, so the picture comes from a
//! `CGDisplayStream` instead and no `SCStream` is ever opened (ADR 0185).
//!
//! Screen Recording permission is mandatory and is never worked around. The
//! first `SCShareableContent` request in a process is what makes macOS show the
//! system prompt; until the user grants it, that request fails with
//! `SCStreamErrorUserDeclined` and [`ScreenCapturer::start`] returns
//! [`MediaError::PermissionDenied`] with an actionable message. There is no
//! retry loop and no capture path around it (the `CGDisplayStream` above is
//! opened only after the same request succeeded): an ungranted prompt ends the
//! attempt (§18, and the "no hidden capture, no bypassing OS permission
//! prompts" rule of §2).
//!
//! Losing a permission mid-session is a normal, handled event, not a crash: the
//! stream's `stream:didStopWithError:` fires and the next `next_frame` returns
//! [`MediaError::CaptureInterrupted`], which revokes the session and notifies
//! both sides (§18). The Accessibility permission on the input side is asked
//! for, not inferred: a `CGEvent` posted without it is dropped with no error,
//! so `MacosInjector` checks the permission itself and refuses the event with
//! [`MediaError::InputUnavailable`] while it is missing. iOS is viewer-only in v1,
//! so no capture backend exists there (§1.2).

#[cfg(all(target_os = "macos", feature = "capture-screencapturekit"))]
pub use self::screen_capture_kit::{MacosCapturer, MacosInjector};

#[cfg(not(all(target_os = "macos", feature = "capture-screencapturekit")))]
pub use self::unavailable::{MacosCapturer, MacosInjector};

/// Desktop-audio capturer (docs/gap-tasks/01-macos-monitors-and-audio-capture.md
/// task 2). Only ever real: without `audio-capture-screencapturekit` nothing
/// in the crate names `MacosAudioCapturer` at all, exactly like the Windows
/// and Linux audio backends, which have no stub either — the crate-level
/// entry point is `capture_audio::platform_audio_capturer`.
#[cfg(all(target_os = "macos", feature = "audio-capture-screencapturekit"))]
pub use self::screen_capture_kit::MacosAudioCapturer;

/// The real backend. Kept in an inline module so the `unsafe_code` carve-out
/// this file needs cannot leak onto the stub below (§21, ADR 0013).
#[cfg(all(target_os = "macos", feature = "capture-screencapturekit"))]
mod screen_capture_kit {
    #![allow(
        unsafe_code,
        reason = "every ScreenCaptureKit/CoreMedia/CoreVideo entry point in the objc2 bindings is an `unsafe fn` because it crosses into Objective-C, and the SCStreamOutput delegate must be a real Objective-C class. Every block below carries a SAFETY note, per §21. See ADR 0013."
    )]

    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
    use std::time::{Duration, Instant};

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_app_kit::NSCursor;
    use objc2_core_foundation::{
        CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
    };
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID, CGDisplayBounds,
        CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGEvent, CGEventTapLocation, CGEventType,
        CGImageAlphaInfo, CGImageByteOrderInfo, CGKeyCode, CGMainDisplayID, CGMouseButton,
        CGPreflightPostEventAccess, CGRequestPostEventAccess, CGScrollEventUnit,
        kCGDisplayStreamYCbCrMatrix_ITU_R_601_4,
    };
    #[allow(
        deprecated,
        reason = "CGDisplayStream is the one capture a window server without Metal survives (ADR 0185)"
    )]
    use objc2_core_graphics::{
        CGDisplayStream, CGDisplayStreamFrameStatus, CGDisplayStreamUpdate,
        kCGDisplayStreamMinimumFrameTime, kCGDisplayStreamQueueDepth, kCGDisplayStreamShowCursor,
    };
    use objc2_core_media::{CMSampleBuffer, CMTime};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBaseAddressOfPlane,
        CVPixelBufferGetBytesPerRow, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
        CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
        CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
    use objc2_io_surface::{IOSurfaceLockOptions, IOSurfaceRef};
    use objc2_screen_capture_kit::{
        SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
        SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
    };

    use lumepeer_core::constants::ENCODE_DEFAULT_FPS;
    use lumepeer_core::protocol::{
        CursorShapeData, InputDetail, InputEventPayload, POINTER_BUTTON_LOGICAL_BASE,
    };

    use crate::capture::{
        CaptureTarget, Frame, HostMonitor, InputCapability, InputInjector, LatestFrame,
        PixelFormat, ScreenCapturer, VirtualDisplaySpec, VirtualDisplayState, cursor_shape,
        frame_wait,
        macos_virtual::{self, MacosVirtualDisplay},
    };
    use crate::error::{MediaError, Result};

    // Desktop-audio capture (docs/gap-tasks/01-macos-monitors-and-audio-capture.md
    // task 2): reads the `AudioBufferList`/`AudioStreamBasicDescription` a
    // `SCStreamOutputTypeAudio` sample carries, and feeds the crate's shared
    // audio-capture plumbing exactly like `capture_audio::windows_wasapi` and
    // `capture_audio::linux_pipewire` do.
    #[cfg(feature = "audio-capture-screencapturekit")]
    use std::ptr::NonNull;

    #[cfg(feature = "audio-capture-screencapturekit")]
    use objc2_core_audio_types::{
        AudioBuffer, AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagIsFloat,
        kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
    };
    #[cfg(feature = "audio-capture-screencapturekit")]
    use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer};

    #[cfg(feature = "audio-capture-screencapturekit")]
    use lumepeer_core::constants::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE_HZ};

    #[cfg(feature = "audio-capture-screencapturekit")]
    use crate::capture_audio::{
        AudioCapturer, PcmChunk, READ_TIMEOUT, SAMPLES_PER_CHUNK, capture_timestamp_us, to_wire_pcm,
    };

    /// Full range of a normalized pointer coordinate (§9.1), matching
    /// `capture::linux_x11::POINTER_RANGE`.
    const POINTER_RANGE: u32 = 65_535;

    /// `kCVPixelFormatType_32BGRA`, packed little-endian BGRA: what a picture
    /// stream falls back to where the window server will not start one in
    /// [`PIXEL_FORMAT_NV12`] (ADR 0157), what a Mac without Metal is captured
    /// in (ADR 0181, ADR 0185), and what the audio stream names, which reads
    /// no picture but must name a format.
    const PIXEL_FORMAT_32BGRA: u32 = u32::from_be_bytes(*b"BGRA");

    /// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`: NV12 in BT.601's
    /// video range, the layout the picture stream is pinned to (ADR 0157).
    ///
    /// It used to be BGRA, which the encoder then converted to NV12 on the
    /// CPU, after the capture had copied and hashed 4 bytes a pixel. Where the
    /// window server makes NV12 itself the picture is the 1.5 bytes a pixel
    /// `VideoToolbox` takes as it is. A Mac with no Metal (the VM on `beta`)
    /// cannot make one, and is not captured with `ScreenCaptureKit` at all,
    /// see [`has_metal`].
    const PIXEL_FORMAT_NV12: u32 = u32::from_be_bytes(*b"420v");

    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        /// The system's default Metal device as a +1 reference, or nil where
        /// there is none.
        fn MTLCreateSystemDefaultDevice() -> *mut AnyObject;
    }

    /// Whether this Mac has a Metal device, asked once per process.
    ///
    /// Without one the window server composites in software, and aborts within
    /// a frame or two of any `SCStream`, whatever its format: it composites
    /// the stream's picture a second time, beside the screen's own, and the
    /// software compositor does not survive that. macOS then logs the user
    /// out. So without one this backend opens no `SCStream`: the picture is a
    /// `CGDisplayStream` ([`open_display_stream`]) and there is no desktop
    /// audio (ADR 0185).
    fn has_metal() -> bool {
        static HAS_METAL: OnceLock<bool> = OnceLock::new();
        *HAS_METAL.get_or_init(|| {
            // SAFETY: takes no arguments and returns a +1 reference or nil,
            // whose ownership `Retained` takes over and releases on drop.
            let device = unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()) };
            let present = device.is_some();
            if !present {
                tracing::info!(
                    "no Metal device: the window server would not survive a ScreenCaptureKit stream, capturing with CGDisplayStream and without desktop audio (ADR 0185)"
                );
            }
            present
        })
    }

    /// Whether `ScreenCaptureKit` refused to start an NV12 picture stream in
    /// this process, so every stream after it asks for BGRA at once instead
    /// of failing first (ADR 0157). A window server that cannot convert now
    /// will not learn to before the process ends.
    static NV12_REFUSED: AtomicBool = AtomicBool::new(false);

    /// The display this process last started capturing, 0 before the first
    /// (ADR 0162). The injector maps a guest's pointer onto it: the guest
    /// normalizes against the picture, and the picture is whichever display it
    /// picked, which `MonitorSelect` tells the capturer and nothing else.
    static CAPTURED_DISPLAY: AtomicU32 = AtomicU32::new(0);

    /// The virtual display this process made, 0 while there is none
    /// (ADR 0197). It is captured in its pixels, where a screen is captured
    /// in points: it was made for a guest's screen, pixel by pixel.
    static VIRTUAL_DISPLAY: AtomicU32 = AtomicU32::new(0);

    /// Pixels the picture of `display` has per point.
    fn picture_scale(display: CGDirectDisplayID) -> f64 {
        if display == 0 || display != VIRTUAL_DISPLAY.load(Ordering::Relaxed) {
            return 1.0;
        }
        match (display_pixels(display), display_size(display)) {
            (Some((pixels, _)), Some((points, _))) => {
                f64::from(u32::try_from(pixels).unwrap_or(u32::MAX)) / points
            }
            _ => 1.0,
        }
    }

    /// The size `display` is captured in, given its size in points as
    /// `ScreenCaptureKit` has it.
    fn picture_size(display: CGDirectDisplayID, points: (isize, isize)) -> (isize, isize) {
        if display != 0 && display == VIRTUAL_DISPLAY.load(Ordering::Relaxed) {
            let pixels = display_pixels(display).and_then(|(width, height)| {
                Some((isize::try_from(width).ok()?, isize::try_from(height).ok()?))
            });
            return pixels.unwrap_or(points);
        }
        points
    }

    /// `kCVPixelBufferLock_ReadOnly`. Named rather than inlined because the
    /// lock and the matching unlock must be passed the identical flags:
    /// `CoreVideo` documents non-symmetrical use as undefined behavior.
    const LOCK_READ_ONLY: CVPixelBufferLockFlags = CVPixelBufferLockFlags(1);

    /// `kCVReturnSuccess`.
    const CV_RETURN_SUCCESS: i32 = 0;

    /// Planes of a [`PIXEL_FORMAT_NV12`] pixel buffer: luma, then the
    /// interleaved chroma at half the height.
    const NV12_PLANES: usize = 2;

    /// Bytes per pixel of the premultiplied BGRA a cursor is drawn in.
    const BGRA_BYTES_PER_PIXEL: usize = 4;

    /// How many frames `ScreenCaptureKit` may buffer for us. Apple's documented
    /// range is 3..=8; the low end is deliberate here, because this backend
    /// only ever hands out the newest frame and a deep queue would just add
    /// latency to a live remote-desktop session.
    const STREAM_QUEUE_DEPTH: isize = 3;

    /// Bound on the wait for `ScreenCaptureKit`'s asynchronous completion
    /// handlers. Nothing here waits on a human: the content request fails
    /// immediately when Screen Recording is not granted rather than blocking
    /// until the prompt is answered, so this only has to cover a wedged
    /// `WindowServer`, and a stall must fail one call rather than hang the
    /// session (§18).
    const COMPLETION_TIMEOUT: Duration = Duration::from_secs(10);

    /// How often the system cursor is read while a stream runs (ADR 0150,
    /// ADR 0152).
    ///
    /// On a timer of its own rather than in [`ScreenCapturer::cursor_shape`]:
    /// asking the window server took 2-5 ms on a loaded Mac VM, once 77 ms,
    /// and the encode loop asks for the shape from inside its async task.
    /// A tenth of a second is how late an arrow can turn into an I-beam
    /// without anyone telling it from the network's own delay.
    const CURSOR_POLL_INTERVAL: Duration = Duration::from_millis(100);

    /// How often a running stream compares the size it was configured for
    /// with the captured display's size now (ADR 0154).
    ///
    /// A stream keeps the size it was made with and scales whatever the
    /// display becomes into it, so a display that changed mode mid-session
    /// (a VM's window resized or made full screen) was sent letterboxed and
    /// stretched while input went to the display as it is. Half a second is
    /// a resolution change nobody points at before it is followed; asking
    /// the window server on every tick would only load a busy one more.
    const DISPLAY_SIZE_RECHECK: Duration = Duration::from_millis(500);

    /// Video framerate configured on [`MacosAudioCapturer`]'s stream. That
    /// stream exists only for its audio output — nothing here ever reads a
    /// screen sample from it — but `SCStreamConfiguration` still requires a
    /// display filter and a frame interval, so this is the lowest rate
    /// `ScreenCaptureKit` will accept, to keep the unread video side of the
    /// pipeline as cheap as the API allows.
    #[cfg(feature = "audio-capture-screencapturekit")]
    const AUDIO_STREAM_VIDEO_FPS: i32 = 1;

    /// Chunks [`MacosAudioCapturer`] buffers between the dispatch queue
    /// callback and [`AudioCapturer::next_chunk`]: 16 * `AUDIO_FRAME_MS`
    /// (20ms) = 320ms, enough to ride out a scheduling hiccup in the encoder
    /// without the queue itself becoming the latency source. Matches
    /// `capture_audio::linux_pipewire::CHANNEL_DEPTH`.
    #[cfg(feature = "audio-capture-screencapturekit")]
    const AUDIO_CHUNK_CHANNEL_DEPTH: usize = 16;

    /// Upper bound on the channels of a ScreenCaptureKit audio sample this
    /// capture reads. `channelCount` is set explicitly on the audio stream
    /// (`AUDIO_CHANNELS`), so a real delivery never approaches this; it
    /// exists so a format this code did not expect is refused outright.
    #[cfg(feature = "audio-capture-screencapturekit")]
    const MAX_AUDIO_BUFFERS: usize = 8;

    // `SCStreamError` codes from Apple's `SCError.h`. Matched by value because
    // the objc2 bindings expose the domain as an opaque `NSString`, and because
    // the §18 error matrix distinguishes "the user said no" from "the capture
    // was interrupted" from "this backend cannot run at all".
    /// `SCStreamErrorUserDeclined`: Screen Recording was not granted.
    const SC_ERROR_USER_DECLINED: isize = -3801;
    /// `SCStreamErrorMissingEntitlements`.
    const SC_ERROR_MISSING_ENTITLEMENTS: isize = -3803;
    /// `SCStreamErrorFailedApplicationConnectionInvalid`.
    const SC_ERROR_CONNECTION_INVALID: isize = -3804;
    /// `SCStreamErrorFailedApplicationConnectionInterrupted`.
    const SC_ERROR_CONNECTION_INTERRUPTED: isize = -3805;
    /// `SCStreamErrorUserStopped`: the user ended the capture from the menu bar.
    const SC_ERROR_USER_STOPPED: isize = -3817;
    /// `SCStreamErrorSystemStoppedStream`: screen lock, user switch, or the
    /// system otherwise pulling the stream out from under us.
    const SC_ERROR_SYSTEM_STOPPED: isize = -3821;

    /// Takes a lock without ever panicking on a poisoned mutex: a panic in a
    /// dispatch-queue callback must not take the capture path with it (§21).
    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The parts of an `NSError` that are plain data, so a completion handler
    /// running on a dispatch queue can hand them to the waiting thread.
    #[derive(Debug, Clone)]
    struct ErrorInfo {
        code: isize,
        message: String,
    }

    impl ErrorInfo {
        fn from_ns(error: &NSError) -> Self {
            Self {
                code: error.code(),
                message: error.localizedDescription().to_string(),
            }
        }

        /// Maps an `SCStreamError` onto the §18 error matrix. Permission is the
        /// case that matters: it must surface as [`MediaError::PermissionDenied`]
        /// so the caller reports "grant Screen Recording", never as a generic
        /// failure the UI might retry behind the user's back.
        fn into_media_error(self, context: &str) -> MediaError {
            let Self { code, message } = self;
            match code {
                SC_ERROR_USER_DECLINED | SC_ERROR_MISSING_ENTITLEMENTS => {
                    MediaError::PermissionDenied
                }
                SC_ERROR_USER_STOPPED
                | SC_ERROR_SYSTEM_STOPPED
                | SC_ERROR_CONNECTION_INVALID
                | SC_ERROR_CONNECTION_INTERRUPTED => {
                    MediaError::CaptureInterrupted(format!("{context}: {message} ({code})"))
                }
                _ => MediaError::CaptureUnavailable(format!("{context}: {message} ({code})")),
            }
        }
    }

    /// Carries an `SCShareableContent` off the dispatch queue its completion
    /// handler runs on and onto the thread blocked in
    /// [`ScreenCapturer::start`].
    struct ContentHandoff(Retained<SCShareableContent>);

    // SAFETY: `Retained<T>` is only `Send` when `T` is, and the objc2 bindings
    // do not claim thread-safety for any ScreenCaptureKit class. This one
    // hand-off is sound anyway: `SCShareableContent` is an immutable snapshot
    // of the displays/windows visible at the moment it was produced, with no
    // interior mutability and no main-thread affinity (the framework only ever
    // delivers it on one of its own background queues in the first place), and
    // `Retained`'s reference count is manipulated with atomic ObjC retain and
    // release. Exactly one thread observes the value: the sender moves it into
    // the channel and never touches it again.
    unsafe impl Send for ContentHandoff {}

    /// State shared between the dispatch-queue delegate and the polling side.
    #[derive(Debug)]
    struct Shared {
        /// Newest frame the delegate produced and nobody has taken yet. Only
        /// the newest is kept: a remote viewer wants the current screen, not a
        /// backlog (§11.1).
        frame: LatestFrame,
        /// blake3 of the last frame published, so an unchanged screen yields
        /// `None` instead of a duplicate (§11.1).
        last_hash: Mutex<Option<[u8; 32]>>,
        /// Why the stream stopped, once it has. Sticky: the first reason is the
        /// real one, and it must keep being reported until `stop` (§18).
        stopped: Mutex<Option<String>>,
        started_at: Instant,
        /// Where [`Self::accept_audio`] sends finished [`PcmChunk`]s. `None`
        /// on a `Shared` built for video (`MacosCapturer` never registers a
        /// `SCStreamOutputTypeAudio` output, so this is simply never set
        /// there); [`MacosAudioCapturer::start`] fills it before the stream
        /// can deliver a first callback.
        #[cfg(feature = "audio-capture-screencapturekit")]
        audio_tx: Mutex<Option<mpsc::SyncSender<PcmChunk>>>,
        /// Samples read but not yet long enough to make a whole
        /// `AUDIO_FRAME_MS` chunk. ScreenCaptureKit's own callback buffering
        /// has nothing to do with `AUDIO_FRAME_MS`, so chunking happens here,
        /// the same way `capture_audio::linux_pipewire`'s `StreamUserData.
        /// pending` does for PipeWire's buffers.
        #[cfg(feature = "audio-capture-screencapturekit")]
        audio_pending: Mutex<Vec<f32>>,
        /// Whether a first audio buffer arrived: the host log says so once,
        /// and what it carried, because a capture that never hears anything
        /// otherwise looks exactly like a quiet machine (ADR 0156).
        #[cfg(feature = "audio-capture-screencapturekit")]
        audio_seen: AtomicBool,
    }

    impl Shared {
        fn new() -> Self {
            Self {
                frame: LatestFrame::default(),
                last_hash: Mutex::new(None),
                stopped: Mutex::new(None),
                started_at: Instant::now(),
                #[cfg(feature = "audio-capture-screencapturekit")]
                audio_tx: Mutex::new(None),
                #[cfg(feature = "audio-capture-screencapturekit")]
                audio_pending: Mutex::new(Vec::new()),
                #[cfg(feature = "audio-capture-screencapturekit")]
                audio_seen: AtomicBool::new(false),
            }
        }

        /// Wires up the channel [`Self::accept_audio`] publishes finished
        /// chunks onto. Called once, before the stream that will deliver
        /// audio callbacks starts.
        #[cfg(feature = "audio-capture-screencapturekit")]
        fn set_audio_sender(&self, tx: mpsc::SyncSender<PcmChunk>) {
            *lock(&self.audio_tx) = Some(tx);
        }

        /// Converts one `SCStreamOutputTypeAudio` sample buffer and, once
        /// enough of it has accumulated, publishes whole `AUDIO_FRAME_MS`
        /// chunks.
        #[cfg(feature = "audio-capture-screencapturekit")]
        fn accept_audio(&self, sample: &CMSampleBuffer) {
            let extracted = extract_audio(sample);
            if !self.audio_seen.swap(true, Ordering::Relaxed) {
                match &extracted {
                    Ok(Some(audio)) => tracing::info!(
                        rate = audio.rate,
                        channels = audio.channels,
                        "the first ScreenCaptureKit audio buffer arrived"
                    ),
                    Ok(None) => tracing::warn!(
                        "the first ScreenCaptureKit audio buffer is in a format this capture cannot read"
                    ),
                    Err(e) => {
                        tracing::warn!(
                            "the first ScreenCaptureKit audio buffer is unreadable: {e}"
                        );
                    }
                }
            }
            match extracted {
                Ok(Some(extracted)) => self.publish_audio(&extracted),
                Ok(None) => {}
                Err(e) => tracing::debug!("dropping a ScreenCaptureKit audio buffer: {e}"),
            }
        }

        #[cfg(feature = "audio-capture-screencapturekit")]
        fn publish_audio(&self, extracted: &ExtractedAudio) {
            let Some(tx) = lock(&self.audio_tx).clone() else {
                return;
            };
            let channels = extracted.channels.max(1);
            let mut pending = lock(&self.audio_pending);
            pending.extend_from_slice(&extracted.samples);

            // How many input frames, at the rate this buffer actually
            // carried, make one wire chunk — matches
            // `capture_audio::linux_pipewire::emit_chunks`'s reasoning: a
            // rate is bounded by what a device reports, so the quotient is a
            // few thousand at most.
            let frames_per_chunk = usize::try_from(
                (SAMPLES_PER_CHUNK as u64 * u64::from(extracted.rate)
                    / u64::from(AUDIO_SAMPLE_RATE_HZ))
                .max(1),
            )
            .unwrap_or(SAMPLES_PER_CHUNK);
            let samples_per_chunk = frames_per_chunk.saturating_mul(channels);
            if samples_per_chunk == 0 {
                return;
            }

            while pending.len() >= samples_per_chunk {
                let rest = pending.split_off(samples_per_chunk);
                let taken = std::mem::replace(&mut *pending, rest);
                let chunk = PcmChunk {
                    samples: to_wire_pcm(&taken, extracted.rate, channels),
                    timestamp_us: capture_timestamp_us(),
                };
                // A bounded `send`, not a `try_send`: matching
                // `capture_audio::linux_pipewire`, a dropped chunk of audio
                // is an audible click, so if the reader has fallen behind for
                // the whole channel depth this callback — and
                // ScreenCaptureKit's own audio delivery queue behind it —
                // applies the backpressure rather than silently losing the
                // chunk. A failed send means the capturer is gone; there is
                // nothing left to produce for.
                if tx.send(chunk).is_err() {
                    pending.clear();
                    return;
                }
            }
        }

        /// Converts one sample buffer and publishes it if the screen changed.
        fn accept(&self, sample: &CMSampleBuffer) {
            // A sample with no image buffer carries no pixels to send: that is
            // how an idle frame usually arrives. It is not the only way one
            // can, though, so `publish` still compares hashes rather than
            // trusting this to be the whole story.
            //
            // SAFETY: `sample` is the buffer ScreenCaptureKit just handed to
            // the delegate method below; it is valid for that call, and
            // `image_buffer` only reads it.
            let Some(pixels) = (unsafe { sample.image_buffer() }) else {
                return;
            };
            match copy_picture(&pixels, self.started_at) {
                Ok(frame) => self.publish(frame),
                Err(e) => tracing::debug!("dropping a ScreenCaptureKit frame: {e}"),
            }
        }

        /// Copies one picture of a `CGDisplayStream` out and publishes it if
        /// the screen changed.
        fn accept_surface(&self, surface: &IOSurfaceRef) {
            match copy_surface(surface, self.started_at) {
                Ok(frame) => self.publish(frame),
                Err(e) => tracing::debug!("dropping a CGDisplayStream frame: {e}"),
            }
        }

        fn publish(&self, frame: Frame) {
            let hash = *blake3::hash(&frame.data).as_bytes();
            {
                let mut last = lock(&self.last_hash);
                if *last == Some(hash) {
                    return;
                }
                *last = Some(hash);
            }
            self.frame.put(frame);
        }

        /// The newest picture, waiting up to a frame interval for one
        /// (ADR 0139).
        fn take_frame(&self) -> Option<Frame> {
            self.frame.take_within(frame_wait())
        }

        fn record_stop(&self, reason: String) {
            let mut slot = lock(&self.stopped);
            if slot.is_none() {
                *slot = Some(reason);
            }
        }

        fn stop_reason(&self) -> Option<String> {
            lock(&self.stopped).clone()
        }
    }

    define_class!(
        // SAFETY:
        // - `NSObject` imposes no subclassing requirements.
        // - This type does not implement `Drop` itself; `define_class!`
        //   generates the `dealloc` that drops the `Arc` ivar.
        #[unsafe(super(NSObject))]
        #[ivars = Arc<Shared>]
        struct FrameSink;

        unsafe impl NSObjectProtocol for FrameSink {}

        /// Receives frames on the dispatch queue passed to `addStreamOutput`.
        unsafe impl SCStreamOutput for FrameSink {
            #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
            fn did_output_sample_buffer(
                &self,
                _stream: &SCStream,
                sample: &CMSampleBuffer,
                kind: SCStreamOutputType,
            ) {
                if kind == SCStreamOutputType::Screen {
                    self.ivars().accept(sample);
                }
                #[cfg(feature = "audio-capture-screencapturekit")]
                if kind == SCStreamOutputType::Audio {
                    self.ivars().accept_audio(sample);
                }
            }
        }

        /// Receives the stream's lifecycle errors: screen lock, user switch,
        /// a permission withdrawn mid-session (§18).
        unsafe impl SCStreamDelegate for FrameSink {
            #[unsafe(method(stream:didStopWithError:))]
            fn did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
                let info = ErrorInfo::from_ns(error);
                self.ivars()
                    .record_stop(format!("{} ({})", info.message, info.code));
            }
        }
    );

    impl FrameSink {
        fn new(shared: Arc<Shared>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(shared);
            // SAFETY: `NSObject`'s designated initializer, called exactly once
            // on a freshly allocated instance whose ivars are already set.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Copies a locked-down `CVPixelBuffer` into a tightly packed frame: NV12,
    /// or BGRA from a stream the window server would not start in NV12
    /// (ADR 0157).
    ///
    /// The copy is not an optimization opportunity to skip: the pixel buffer is
    /// owned by `ScreenCaptureKit` and recycled as soon as the delegate returns,
    /// so nothing may outlive this call.
    fn copy_picture(pixels: &CVPixelBuffer, started_at: Instant) -> Result<Frame> {
        let format = CVPixelBufferGetPixelFormatType(pixels);
        let read: fn(&CVPixelBuffer, Instant) -> Result<Frame> = match format {
            PIXEL_FORMAT_NV12 => read_locked_nv12,
            PIXEL_FORMAT_32BGRA => read_locked_bgra,
            _ => {
                return Err(MediaError::CaptureUnavailable(format!(
                    "ScreenCaptureKit delivered pixel format {format:#010x}, neither 420v nor 32BGRA"
                )));
            }
        };

        // SAFETY: locking the base address is CoreVideo's documented
        // precondition for reading it, and `pixels` is the live buffer of the
        // sample currently being delivered. The matching unlock below runs on
        // every path out of this function, with the identical flags CoreVideo
        // requires.
        let status = unsafe { CVPixelBufferLockBaseAddress(pixels, LOCK_READ_ONLY) };
        if status != CV_RETURN_SUCCESS {
            return Err(MediaError::CaptureUnavailable(format!(
                "locking the captured pixel buffer failed: CVReturn {status}"
            )));
        }

        let frame = read(pixels, started_at);

        // SAFETY: balances the successful lock above, with the same flags.
        let _ = unsafe { CVPixelBufferUnlockBaseAddress(pixels, LOCK_READ_ONLY) };

        frame
    }

    /// Copies the BGRA surface a `CGDisplayStream` delivered into a tightly
    /// packed frame. Copied for the same reason as [`copy_picture`]'s: the
    /// surface goes back to the stream when its callback returns.
    fn copy_surface(surface: &IOSurfaceRef, started_at: Instant) -> Result<Frame> {
        // SAFETY: `surface` is the live surface of the callback being served,
        // and a null seed is allowed. The unlock below runs on every path out,
        // with the identical options.
        let status = unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
        if status != 0 {
            return Err(MediaError::CaptureUnavailable(format!(
                "locking the captured surface failed: {status:#x}"
            )));
        }
        // SAFETY: the surface is locked for reading, and it describes itself
        // as `height` rows of `bytes_per_row` bytes from its base address.
        let frame = unsafe {
            pack_bgra(
                surface.base_address().as_ptr().cast(),
                surface.width(),
                surface.height(),
                surface.bytes_per_row(),
                started_at,
            )
        };
        // SAFETY: balances the successful lock above, with the same options.
        let _ = unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
        frame
    }

    /// Reads a packed BGRA pixel buffer whose base address the caller has
    /// already locked.
    fn read_locked_bgra(pixels: &CVPixelBuffer, started_at: Instant) -> Result<Frame> {
        // SAFETY: the caller holds the lock, and CoreVideo reports the image
        // as this many rows of this many bytes from its base address.
        unsafe {
            pack_bgra(
                CVPixelBufferGetBaseAddress(pixels).cast::<u8>(),
                CVPixelBufferGetWidth(pixels),
                CVPixelBufferGetHeight(pixels),
                CVPixelBufferGetBytesPerRow(pixels),
                started_at,
            )
        }
    }

    /// A tightly packed BGRA frame out of `height` rows of `stride` bytes.
    ///
    /// # Safety
    /// `base` is null, or points at `height * stride` bytes that stay
    /// readable and unchanged for the call.
    unsafe fn pack_bgra(
        base: *const u8,
        width: usize,
        height: usize,
        stride: usize,
        started_at: Instant,
    ) -> Result<Frame> {
        if base.is_null() || width == 0 || height == 0 {
            return Err(MediaError::CaptureUnavailable(
                "the captured pixel buffer is empty".to_owned(),
            ));
        }
        let row_bytes = width
            .checked_mul(BGRA_BYTES_PER_PIXEL)
            .ok_or_else(|| MediaError::CaptureUnavailable("frame width overflows".to_owned()))?;
        // A stride shorter than one row of pixels would make the reads below
        // walk off the end of the buffer, so refuse rather than trust it.
        if stride < row_bytes {
            return Err(MediaError::CaptureUnavailable(format!(
                "pixel buffer stride {stride} is shorter than one {row_bytes}-byte row"
            )));
        }
        let total = row_bytes
            .checked_mul(height)
            .ok_or_else(|| MediaError::CaptureUnavailable("frame size overflows".to_owned()))?;

        let mut data = Vec::with_capacity(total);
        for row in 0..height {
            // SAFETY: the caller vouches for `height * stride` readable bytes
            // at `base`. `row < height` and `row_bytes <= stride` (checked
            // above), so `row * stride + row_bytes <= height * stride`: both
            // the offset and the slice stay inside them. The slice is only
            // read, and only during this call.
            let source = unsafe { std::slice::from_raw_parts(base.add(row * stride), row_bytes) };
            data.extend_from_slice(source);
        }

        Ok(Frame {
            width: u32::try_from(width).map_err(|_| {
                MediaError::CaptureUnavailable("frame width out of range".to_owned())
            })?,
            height: u32::try_from(height).map_err(|_| {
                MediaError::CaptureUnavailable("frame height out of range".to_owned())
            })?,
            format: PixelFormat::Bgra8,
            timestamp_us: u64::try_from(started_at.elapsed().as_micros()).unwrap_or(u64::MAX),
            data,
        })
    }

    /// Reads a bi-planar NV12 pixel buffer whose base address the caller has
    /// already locked, cropped to even dimensions: 4:2:0 has no odd row or
    /// column, and nothing downstream takes one.
    fn read_locked_nv12(pixels: &CVPixelBuffer, started_at: Instant) -> Result<Frame> {
        let width = CVPixelBufferGetWidth(pixels) & !1;
        let height = CVPixelBufferGetHeight(pixels) & !1;
        if width == 0 || height == 0 {
            return Err(MediaError::CaptureUnavailable(
                "the captured pixel buffer is empty".to_owned(),
            ));
        }
        if CVPixelBufferGetPlaneCount(pixels) < NV12_PLANES {
            return Err(MediaError::CaptureUnavailable(
                "the captured pixel buffer is not bi-planar".to_owned(),
            ));
        }
        let total = width
            .checked_mul(height)
            .and_then(|luma| luma.checked_add(width * (height / 2)))
            .ok_or_else(|| MediaError::CaptureUnavailable("frame size overflows".to_owned()))?;

        let mut data = Vec::with_capacity(total);
        // Luma at the picture's height, then the interleaved chroma at half
        // of it; an even width is as many bytes a row in either plane.
        for (plane, rows) in [(0, height), (1, height / 2)] {
            let stride = CVPixelBufferGetBytesPerRowOfPlane(pixels, plane);
            let plane_rows = CVPixelBufferGetHeightOfPlane(pixels, plane);
            let base = CVPixelBufferGetBaseAddressOfPlane(pixels, plane).cast::<u8>();
            // A stride shorter than a row, or fewer rows than the picture
            // needs, would make the reads below walk off the end of the
            // plane, so refuse rather than trust it.
            if base.is_null() || stride < width || plane_rows < rows {
                return Err(MediaError::CaptureUnavailable(format!(
                    "pixel buffer plane {plane} is {plane_rows} rows of {stride} bytes, short of {rows} of {width}"
                )));
            }
            for row in 0..rows {
                // SAFETY: `base` is the locked base address of a plane
                // CoreVideo reports as `plane_rows` rows of `stride` bytes.
                // `row < rows <= plane_rows` and `width <= stride` (checked
                // above), so `row * stride + width <= plane_rows * stride`:
                // the slice stays inside the plane. It is only read, and only
                // before the unlock in `copy_picture`.
                let source = unsafe { std::slice::from_raw_parts(base.add(row * stride), width) };
                data.extend_from_slice(source);
            }
        }

        Ok(Frame {
            width: u32::try_from(width).map_err(|_| {
                MediaError::CaptureUnavailable("frame width out of range".to_owned())
            })?,
            height: u32::try_from(height).map_err(|_| {
                MediaError::CaptureUnavailable("frame height out of range".to_owned())
            })?,
            format: PixelFormat::Nv12,
            timestamp_us: u64::try_from(started_at.elapsed().as_micros()).unwrap_or(u64::MAX),
            data,
        })
    }

    /// Runs one of `ScreenCaptureKit`'s `completionHandler:` methods and blocks
    /// until it fires, returning the error it reported, if any.
    fn wait_for_completion(
        what: &str,
        invoke: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
    ) -> Result<Option<ErrorInfo>> {
        let (tx, rx) = mpsc::sync_channel::<Option<ErrorInfo>>(1);
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either null or a valid NSError
            // that outlives this call; the null case is handled by `is_null`,
            // and `ErrorInfo::from_ns` only reads the error.
            let info = if error.is_null() {
                None
            } else {
                Some(ErrorInfo::from_ns(unsafe { &*error }))
            };
            // A second delivery, which the framework does not do, would find
            // the bounded channel full; dropping it is correct either way.
            let _ = tx.try_send(info);
        });
        invoke(&handler);
        rx.recv_timeout(COMPLETION_TIMEOUT).map_err(|_| {
            MediaError::CaptureUnavailable(format!(
                "ScreenCaptureKit did not answer {what} within {}s",
                COMPLETION_TIMEOUT.as_secs()
            ))
        })
    }

    /// Asks `ScreenCaptureKit` what is capturable.
    ///
    /// This is the call that makes macOS show the Screen Recording prompt, and
    /// the call that fails while it is unanswered or denied. Both outcomes are
    /// final here: there is no second attempt and no alternative capture path.
    fn shareable_content() -> Result<Retained<SCShareableContent>> {
        let (tx, rx) = mpsc::sync_channel::<std::result::Result<ContentHandoff, ErrorInfo>>(1);
        let handler = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                // SAFETY: ScreenCaptureKit passes exactly one of the two
                // pointers as non-null, each valid for this call. `retain`
                // takes our own reference to the content so it outlives the
                // handler; `ErrorInfo::from_ns` only reads the error.
                let retained = unsafe {
                    if content.is_null() {
                        None
                    } else {
                        Retained::retain(content)
                    }
                };
                let outcome = match retained {
                    Some(content) => Ok(ContentHandoff(content)),
                    // SAFETY: as above; reached only when `content` was null,
                    // so ScreenCaptureKit passed an error instead.
                    None if !error.is_null() => Err(ErrorInfo::from_ns(unsafe { &*error })),
                    None => Err(ErrorInfo {
                        code: 0,
                        message: "ScreenCaptureKit reported neither content nor an error"
                            .to_owned(),
                    }),
                };
                let _ = tx.try_send(outcome);
            },
        );

        // SAFETY: the block outlives the call because this thread blocks on
        // `recv_timeout` below until the handler has run; the two `false`s ask
        // for every display and window, which is what display enumeration
        // needs.
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false, false, &handler,
            );
        }

        match rx.recv_timeout(COMPLETION_TIMEOUT) {
            Ok(Ok(content)) => Ok(content.0),
            Ok(Err(info)) => Err(info.into_media_error(
                "ScreenCaptureKit refused to enumerate capturable content; grant Screen Recording \
                 to this application in System Settings > Privacy & Security > Screen & System \
                 Audio Recording, then start it again",
            )),
            Err(_) => Err(MediaError::CaptureUnavailable(format!(
                "ScreenCaptureKit did not answer the content request within {}s",
                COMPLETION_TIMEOUT.as_secs()
            ))),
        }
    }

    /// Resolves a [`CaptureTarget`] against the displays `ScreenCaptureKit`
    /// actually reports.
    ///
    /// [`CaptureTarget::Display`] carries the stable `CGDirectDisplayID` the
    /// host UI shows, so it is matched against `SCDisplay.displayID` first; only
    /// when no display carries that id is it treated as a position in the
    /// enumeration, which is what the X11 backend means by the same variant.
    fn select_display(
        content: &SCShareableContent,
        target: CaptureTarget,
    ) -> Result<Retained<SCDisplay>> {
        // SAFETY: `displays` only reads the snapshot's own array; both it and
        // `displayID` are `unsafe fn` solely because they cross into ObjC.
        let displays = unsafe { content.displays() };
        if displays.is_empty() {
            return Err(MediaError::CaptureUnavailable(
                "ScreenCaptureKit reports no capturable display".to_owned(),
            ));
        }

        let wanted = match target {
            CaptureTarget::PrimaryDisplay => CGMainDisplayID(),
            CaptureTarget::Display(id) => id,
        };
        for display in &displays {
            // SAFETY: as above.
            if unsafe { display.displayID() } == wanted {
                return Ok(display);
            }
        }

        match target {
            CaptureTarget::PrimaryDisplay => displays
                .firstObject()
                .ok_or_else(|| MediaError::CaptureUnavailable("no primary display".to_owned())),
            CaptureTarget::Display(n) => displays
                .iter()
                .nth(usize::try_from(n).unwrap_or(usize::MAX))
                .ok_or_else(|| {
                    MediaError::CaptureUnavailable(format!(
                        "no display with id or index {n} among the {} ScreenCaptureKit reports",
                        displays.len()
                    ))
                }),
        }
    }

    /// The stream's settings: the display's own size, `pixel_format` (NV12 in
    /// BT.601, the matrix the encoder's own conversion uses, so colours stay
    /// what they were; or BGRA; ADR 0157), a short queue, and never the
    /// cursor.
    ///
    /// The cursor is left out of every stream this file opens, the audio
    /// one included, and never switched on a running one (ADR 0152). On a
    /// Mac whose window server composites in software (a VM with no Metal),
    /// two streams of one display that disagree on `showsCursor` abort
    /// `WindowServer` within a second, and macOS logs the user out. When the
    /// picture has to carry the cursor, this backend draws it in itself
    /// ([`Active::picture`]).
    fn stream_configuration(
        width: isize,
        height: isize,
        pixel_format: u32,
    ) -> Retained<SCStreamConfiguration> {
        // SAFETY: a freshly created configuration; the setters only write its
        // own properties.
        unsafe {
            let config = SCStreamConfiguration::new();
            config.setWidth(usize::try_from(width).unwrap_or(0));
            config.setHeight(usize::try_from(height).unwrap_or(0));
            config.setPixelFormat(pixel_format);
            if pixel_format == PIXEL_FORMAT_NV12 {
                config.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_601_4);
            }
            config.setQueueDepth(STREAM_QUEUE_DEPTH);
            config.setShowsCursor(false);
            config.setCapturesAudio(false);
            // Zero: every frame the display presents, at whatever rate it
            // refreshes (ADR 0188). The encode loop paces itself.
            config.setMinimumFrameInterval(CMTime::new(0, 1));
            config
        }
    }

    /// A cursor dimension, in the picture's pixels, as a whole number of
    /// them, or `None` for one that is no size at all.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked finite and within 1..=u16::MAX just before the cast"
    )]
    fn whole_points(points: f64) -> Option<u16> {
        let rounded = points.ceil();
        (rounded.is_finite() && (1.0..=f64::from(u16::MAX)).contains(&rounded))
            .then_some(rounded as u16)
    }

    /// A hotspot coordinate in the picture's pixels, clamped onto the `len`
    /// of them it has to fall inside.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped into 0..len, and len is a u16, just before the cast"
    )]
    fn hotspot_pixel(points: f64, len: u16) -> u16 {
        let last = f64::from(len.saturating_sub(1));
        if points.is_finite() {
            points.round().clamp(0.0, last) as u16
        } else {
            0
        }
    }

    /// `cursor` drawn at `scale` pixels per point, the picture's own
    /// ([`picture_scale`]), as premultiplied BGRA, the layout
    /// [`CursorShapeData`] carries.
    ///
    /// Drawn rather than copied: the image holds a representation per scale
    /// (28x40, 56x80, ... for the arrow), and the one that matches the
    /// picture is whichever `CGImageForProposedRect` picks for that rect, so
    /// the bitmap is filled at exactly that size whatever it picked.
    fn rasterize_cursor(cursor: &NSCursor, scale: f64) -> Option<CursorShapeData> {
        let image = cursor.image();
        let points = image.size();
        let size = CGSize {
            width: points.width * scale,
            height: points.height * scale,
        };
        let hotspot = cursor.hotSpot();
        let width = whole_points(size.width)?;
        let height = whole_points(size.height)?;
        let (columns, rows) = (usize::from(width), usize::from(height));
        let row_bytes = columns.checked_mul(BGRA_BYTES_PER_PIXEL)?;
        let mut pixels = vec![0_u8; row_bytes.checked_mul(rows)?];

        let space = CGColorSpace::new_device_rgb()?;
        let mut proposed = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size,
        };
        // SAFETY: `proposed` is a live rect for the call; no reference
        // context and no hints, both of which the method accepts as nil.
        let picture =
            unsafe { image.CGImageForProposedRect_context_hints(&raw mut proposed, None, None) }?;
        {
            // SAFETY: `pixels` is `rows` rows of `row_bytes` bytes, exactly
            // what the context is told, and it outlives the context, which
            // is dropped at the end of this block before `pixels` is read or
            // moved.
            let context = unsafe {
                CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast(),
                    columns,
                    rows,
                    8,
                    row_bytes,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
                )
            }?;
            CGContext::draw_image(
                Some(&context),
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: f64::from(width),
                        height: f64::from(height),
                    },
                },
                Some(&picture),
            );
        }
        cursor_shape(
            width,
            height,
            hotspot_pixel(hotspot.x * scale, width),
            hotspot_pixel(hotspot.y * scale, height),
            pixels,
        )
    }

    /// The cursor on screen right now, whichever application set it.
    ///
    /// `currentSystemCursor` is deprecated, and Apple's header says it will
    /// answer nil in a future macOS. That answer is `None` here: the guest
    /// then has no shape to draw and shows its own arrow, which is still
    /// where the pointer is. The replacement Apple names, ScreenCaptureKit's
    /// `showsCursor`, can only draw the cursor into the picture — the very
    /// latency this exists to take away (ADR 0150).
    fn read_system_cursor() -> Option<CursorShapeData> {
        autoreleasepool(|_| {
            #[allow(
                deprecated,
                reason = "the only API that reads another application's cursor; see the doc comment"
            )]
            let cursor = NSCursor::currentSystemCursor()?;
            rasterize_cursor(
                &cursor,
                picture_scale(CAPTURED_DISPLAY.load(Ordering::Relaxed)),
            )
        })
    }

    /// The system cursor as [`CursorWatcher`]'s thread last read it,
    /// numbered so [`ScreenCapturer::cursor_shape`] can tell a new one from
    /// the one it already handed out.
    #[derive(Debug, Default)]
    struct CursorWatch {
        latest: Mutex<Option<(u64, CursorShapeData)>>,
        stop: AtomicBool,
    }

    /// The thread that reads the system cursor while a stream runs, for the
    /// guest to draw or for [`Active::picture`] to draw in, stopped when this
    /// is dropped.
    #[derive(Debug)]
    struct CursorWatcher(Arc<CursorWatch>);

    impl CursorWatcher {
        fn spawn() -> Self {
            let watch = Arc::new(CursorWatch::default());
            let theirs = Arc::clone(&watch);
            let spawned = std::thread::Builder::new()
                .name("lumepeer-cursor".to_owned())
                .spawn(move || {
                    let mut seq = 0_u64;
                    while !theirs.stop.load(Ordering::Relaxed) {
                        if let Some(shape) = read_system_cursor() {
                            let mut latest = lock(&theirs.latest);
                            if latest.as_ref().map(|(_, known)| known) != Some(&shape) {
                                seq += 1;
                                *latest = Some((seq, shape));
                            }
                        }
                        std::thread::sleep(CURSOR_POLL_INTERVAL);
                    }
                });
            if let Err(error) = spawned {
                // The cursor is out of every stream; the guest is left with
                // its own arrow, which is still where the pointer is.
                tracing::warn!(%error, "cannot start the thread that reads the cursor");
            }
            Self(watch)
        }

        /// The newest cursor, unless it is the one numbered `seen`.
        fn newer_than(&self, seen: Option<u64>) -> Option<(u64, CursorShapeData)> {
            let latest = lock(&self.0.latest);
            let (seq, shape) = latest.as_ref()?;
            (Some(*seq) != seen).then(|| (*seq, shape.clone()))
        }

        /// The newest cursor, whether or not it was handed out before.
        fn latest(&self) -> Option<(u64, CursorShapeData)> {
            lock(&self.0.latest).clone()
        }
    }

    /// `display`'s size in points as it is now, or `None` while it has none
    /// (a display that has just gone away).
    fn display_size(display: CGDirectDisplayID) -> Option<(f64, f64)> {
        let size = CGDisplayBounds(display).size;
        (size.width > 0.0 && size.height > 0.0).then_some((size.width, size.height))
    }

    /// Where the pointer is on `display`, in the pixels of a picture
    /// `picture_width` wide, or `None` when the window server cannot say.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "checked finite and within i32 just before the cast"
    )]
    fn pointer_in_picture(display: CGDirectDisplayID, picture_width: u32) -> Option<(i32, i32)> {
        let event = CGEvent::new(None)?;
        let at = CGEvent::location(Some(&event));
        let bounds = CGDisplayBounds(display);
        if bounds.size.width <= 0.0 {
            return None;
        }
        let scale = f64::from(picture_width) / bounds.size.width;
        let to_pixel = |points: f64| {
            let pixel = (points * scale).round();
            (pixel.is_finite() && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&pixel))
                .then_some(pixel as i32)
        };
        Some((
            to_pixel(at.x - bounds.origin.x)?,
            to_pixel(at.y - bounds.origin.y)?,
        ))
    }

    /// Draws `shape` (premultiplied BGRA) over `data` (BGRA, `width` x
    /// `height`, tightly packed) with its hotspot at `at`, clipped to the
    /// picture.
    fn composite_cursor(
        data: &mut [u8],
        width: u32,
        height: u32,
        at: (i32, i32),
        shape: &CursorShapeData,
    ) {
        let left = i64::from(at.0) - i64::from(shape.hotspot_x);
        let top = i64::from(at.1) - i64::from(shape.hotspot_y);
        for row in 0..i64::from(shape.height) {
            let y = top + row;
            if y < 0 || y >= i64::from(height) {
                continue;
            }
            for col in 0..i64::from(shape.width) {
                let x = left + col;
                if x < 0 || x >= i64::from(width) {
                    continue;
                }
                let (Ok(src), Ok(dst)) = (
                    usize::try_from((row * i64::from(shape.width) + col) * 4),
                    usize::try_from((y * i64::from(width) + x) * 4),
                ) else {
                    continue;
                };
                let (Some(src), Some(dst)) =
                    (shape.rgba.get(src..src + 4), data.get_mut(dst..dst + 4))
                else {
                    continue;
                };
                let alpha = u16::from(src[3]);
                if alpha == 0 {
                    continue;
                }
                for channel in 0..3 {
                    let under = u16::from(dst[channel]) * (255 - alpha) / 255;
                    dst[channel] = u8::try_from(u16::from(src[channel]) + under).unwrap_or(u8::MAX);
                }
                dst[3] = u8::MAX;
            }
        }
    }

    /// [`composite_cursor`] for an NV12 picture (`data`, `width` x `height`,
    /// both even, tightly packed), in BT.601's video range like the stream
    /// itself (ADR 0157).
    ///
    /// Premultiplied colour blends the same way in YCbCr as in RGB, because
    /// the conversion is linear: a pixel's share of the cursor converts
    /// without its offset, and the offset comes in with the cursor's
    /// coverage. Luma is blended pixel by pixel; each chroma sample takes the
    /// mean of the four cursor pixels over its 2x2 block, those off the
    /// cursor counting as transparent.
    fn composite_cursor_nv12(
        data: &mut [u8],
        width: u32,
        height: u32,
        at: (i32, i32),
        shape: &CursorShapeData,
    ) {
        let luma_len = width as usize * height as usize;
        if data.len() < luma_len + luma_len / 2 {
            return;
        }
        let (luma, chroma) = data.split_at_mut(luma_len);
        let left = i64::from(at.0) - i64::from(shape.hotspot_x);
        let top = i64::from(at.1) - i64::from(shape.hotspot_y);
        let (shape_wide, shape_high) = (i64::from(shape.width), i64::from(shape.height));
        let (wide, high) = (i64::from(width), i64::from(height));
        // The cursor's premultiplied blue, green, red and alpha at a picture
        // pixel, if it covers it.
        let cursor_at = |column: i64, line: i64| -> Option<[i32; 4]> {
            let (col, row) = (column - left, line - top);
            if !(0..shape_wide).contains(&col) || !(0..shape_high).contains(&row) {
                return None;
            }
            let at = usize::try_from((row * shape_wide + col) * 4).ok()?;
            let pixel: [u8; 4] = shape.rgba.get(at..at + 4)?.try_into().ok()?;
            Some(pixel.map(i32::from))
        };
        let blend = |under: u8, over: i32, alpha: i32| -> u8 {
            let mixed = over + i32::from(under) * (255 - alpha) / 255;
            u8::try_from(mixed.clamp(0, 255)).unwrap_or(u8::MAX)
        };

        for line in top.max(0)..(top + shape_high).min(high) {
            for column in left.max(0)..(left + shape_wide).min(wide) {
                let Some([blue, green, red, alpha]) = cursor_at(column, line) else {
                    continue;
                };
                let Ok(index) = usize::try_from(line * wide + column) else {
                    continue;
                };
                if alpha > 0 {
                    let over = ((66 * red + 129 * green + 25 * blue + 128) >> 8) + 16 * alpha / 255;
                    luma[index] = blend(luma[index], over, alpha);
                }
            }
        }

        // The chroma samples whose 2x2 block the cursor touches on one axis.
        let blocks =
            |from: i64, len: i64, limit: i64| from.max(0) / 2..((from + len).min(limit) + 1) / 2;
        for block_line in blocks(top, shape_high, high) {
            for block_column in blocks(left, shape_wide, wide) {
                let mut sum = [0_i32; 4];
                for (across, down) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let covered = cursor_at(block_column * 2 + across, block_line * 2 + down);
                    for (total, value) in sum.iter_mut().zip(covered.unwrap_or_default()) {
                        *total += value;
                    }
                }
                let [blue, green, red, alpha] = sum.map(|total| total / 4);
                let Ok(index) = usize::try_from(block_line * wide + block_column * 2) else {
                    continue;
                };
                if alpha > 0 {
                    let offset = 128 * alpha / 255;
                    let cb = ((-38 * red - 74 * green + 112 * blue + 128) >> 8) + offset;
                    let cr = ((112 * red - 94 * green - 18 * blue + 128) >> 8) + offset;
                    chroma[index] = blend(chroma[index], cb, alpha);
                    chroma[index + 1] = blend(chroma[index + 1], cr, alpha);
                }
            }
        }
    }

    /// Where the cursor sits in a picture handed out: the pixel its hotspot
    /// is drawn at and the number of the shape drawn there.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct DrawnCursor {
        at: (i32, i32),
        seq: u64,
    }

    impl Drop for CursorWatcher {
        fn drop(&mut self) {
            self.0.stop.store(true, Ordering::Relaxed);
        }
    }

    /// What delivers the picture, and everything that has to stay alive
    /// alongside it.
    enum PictureStream {
        ScreenCaptureKit {
            stream: Retained<SCStream>,
            /// The delegate. `SCStream` holds it weakly, the way Cocoa
            /// delegates always are, so dropping this would silently stop
            /// every callback.
            _sink: Retained<FrameSink>,
        },
        /// On a Mac without Metal (ADR 0185). It retains its own callback.
        Display(CFRetained<CGDisplayStream>),
    }

    impl PictureStream {
        /// Stops the stream. A failed stop still drops it, which releases it;
        /// there is nothing left for the caller to do about it, so the result
        /// is deliberately discarded rather than logged as an error.
        fn stop(self) {
            match self {
                Self::ScreenCaptureKit { stream, .. } => {
                    let _ = wait_for_completion("the stream stop", |handler| {
                        // SAFETY: as in `open_stream`; the handler outlives
                        // the call.
                        unsafe { stream.stopCaptureWithCompletionHandler(Some(handler)) };
                    });
                }
                Self::Display(stream) => {
                    #[allow(deprecated, reason = "see `open_display_stream`")]
                    let _ = CGDisplayStream::stop(Some(&stream));
                }
            }
        }
    }

    /// A running stream and everything that has to stay alive alongside it.
    struct Active {
        stream: PictureStream,
        shared: Arc<Shared>,
        /// The captured display, for where the pointer is on it.
        display: CGDirectDisplayID,
        /// The display's size in points when the stream was configured for
        /// it, and when that was last compared with its size now.
        size: Option<(f64, f64)>,
        size_checked: Instant,
        /// Reads the cursor for as long as the stream runs.
        cursor: CursorWatcher,
        /// Number of the cursor [`ScreenCapturer::cursor_shape`] last handed
        /// out, so the same one is never sent twice.
        reported_cursor: Option<u64>,
        /// The newest picture as the stream delivered it, without a cursor:
        /// the base a cursor that moved over a still screen is drawn on again.
        clean: Option<Frame>,
        /// The cursor in the last picture handed out, `None` when that
        /// picture had none.
        drawn: Option<DrawnCursor>,
    }

    impl Active {
        /// Whether the captured display is no longer the size this stream was
        /// configured for, asked at most every [`DISPLAY_SIZE_RECHECK`].
        fn display_resized(&mut self) -> bool {
            if self.size_checked.elapsed() < DISPLAY_SIZE_RECHECK {
                return false;
            }
            self.size_checked = Instant::now();
            match (self.size, display_size(self.display)) {
                (Some(was), Some(now)) => {
                    (was.0 - now.0).abs() >= 0.5 || (was.1 - now.1).abs() >= 0.5
                }
                _ => false,
            }
        }

        /// The picture to hand out for this tick: `fresh` from the stream,
        /// or the last one again when only the cursor drawn into it moved,
        /// or `None` when nothing a viewer sees has changed (§11.1).
        ///
        /// The stream never carries the cursor (ADR 0152), so this is where
        /// it goes into the picture for a guest that is not drawing it
        /// itself — the way `capture::windows` and `capture::linux_x11`
        /// composite it too.
        fn picture(&mut self, fresh: Option<Frame>, embed_cursor: bool) -> Option<Frame> {
            if let Some(frame) = &fresh {
                self.clean = Some(frame.clone());
            }
            if !embed_cursor {
                // A cursor drawn into the last picture has to come out of it,
                // even over a still screen.
                let had_cursor = self.drawn.take().is_some();
                return fresh.or_else(|| had_cursor.then(|| self.clean.clone()).flatten());
            }

            let base = self.clean.as_ref()?;
            let cursor = self.cursor.latest().and_then(|(seq, shape)| {
                let at = pointer_in_picture(self.display, base.width)?;
                Some((DrawnCursor { at, seq }, shape))
            });
            let now = cursor.as_ref().map(|(drawn, _)| *drawn);
            if fresh.is_none() && now == self.drawn {
                return None;
            }
            let mut frame = fresh.unwrap_or_else(|| base.clone());
            if let Some((drawn, shape)) = &cursor {
                match frame.format {
                    PixelFormat::Nv12 => composite_cursor_nv12(
                        &mut frame.data,
                        frame.width,
                        frame.height,
                        drawn.at,
                        shape,
                    ),
                    PixelFormat::Bgra8 => {
                        composite_cursor(
                            &mut frame.data,
                            frame.width,
                            frame.height,
                            drawn.at,
                            shape,
                        );
                    }
                }
            }
            self.drawn = now;
            Some(frame)
        }
    }

    /// `ScreenCaptureKit` capturer.
    pub struct MacosCapturer {
        active: Option<Active>,
        /// What the running stream captures, to start it again on when the
        /// display changes size.
        target: CaptureTarget,
        /// Whether the cursor is drawn into the frames this backend produces.
        /// Turned off when the guest has said it will draw the cursor itself
        /// (§11; `FEATURE_CURSOR_SHAPE`). Kept here rather than on the
        /// stream, so a capture restarted mid-session keeps it.
        embed_cursor: bool,
        /// Not part of `active`: it outlives a capture that stopped
        /// (ADR 0197). Its classes are used as Chromium uses them, from
        /// whichever thread owns it.
        virtual_display: Option<MacosVirtualDisplay>,
    }

    // SAFETY: the objc2 bindings do not claim thread-safety for any
    // ScreenCaptureKit class, so `Retained<SCStream>` is not `Send` by default,
    // nor for `CGDisplayStream`, which is likewise served on the dispatch queue
    // it was given and started and stopped from whichever thread owns it.
    // The framework is nonetheless free-threaded by construction: every one of
    // its APIs is asynchronous, it delivers frames on a dispatch queue the
    // caller nominates rather than the main queue, and none of the classes used
    // here is documented as main-thread-only (unlike, say, AppKit's views).
    // `Retained`'s reference counting is atomic. The only mutable state this
    // type reaches across a `Send` is `Arc<Shared>`, which is `Send + Sync`
    // through its own mutexes.
    unsafe impl Send for MacosCapturer {}

    // Mirrors `encode::windows`'s `Debug`: the Objective-C state is not
    // printable and must never be logged, only whether capture is running.
    impl std::fmt::Debug for MacosCapturer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MacosCapturer")
                .field("capturing", &self.active.is_some())
                .finish_non_exhaustive()
        }
    }

    impl Default for MacosCapturer {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MacosCapturer {
        /// Creates a capturer that opens the stream on
        /// [`ScreenCapturer::start`].
        #[must_use]
        pub const fn new() -> Self {
            Self {
                active: None,
                target: CaptureTarget::PrimaryDisplay,
                embed_cursor: true,
                virtual_display: None,
            }
        }

        /// Drops the virtual display and what was said about it.
        fn forget_virtual_display(&mut self) {
            self.virtual_display = None;
            VIRTUAL_DISPLAY.store(0, Ordering::Relaxed);
        }

        /// Frames per second the stream is configured to cap at; the encoder
        /// paces itself below this (§14).
        #[must_use]
        pub const fn suggested_fps() -> u8 {
            ENCODE_DEFAULT_FPS
        }

        /// Every display `ScreenCaptureKit` can capture, in the same order
        /// [`select_display`] walks (§11 `MonitorsList`; ADR 0028): `id` here
        /// and the index [`CaptureTarget::Display`] carries must agree, or a
        /// guest asking for the second monitor gets whichever one this
        /// enumeration put there instead.
        ///
        /// # Errors
        /// [`MediaError::CaptureUnavailable`] when `ScreenCaptureKit` cannot
        /// be reached at all — the same content-request failure
        /// [`ScreenCapturer::start`] reports through [`shareable_content`].
        pub fn attached_monitors_info() -> Result<Vec<crate::capture::HostMonitor>> {
            let content = shareable_content()?;
            // SAFETY: `displays` only reads the snapshot's own array;
            // `displayID`, `width` and `height` are `unsafe fn` solely
            // because they cross into ObjC.
            let displays = unsafe { content.displays() };
            let main = CGMainDisplayID();

            let mut monitors: Vec<crate::capture::HostMonitor> = Vec::with_capacity(displays.len());
            let mut primary_found = false;
            for (index, display) in displays.iter().enumerate() {
                // SAFETY: as above.
                let (display_id, width, height) =
                    unsafe { (display.displayID(), display.width(), display.height()) };
                let (width, height) = picture_size(display_id, (width, height));
                let primary = display_id == main;
                primary_found |= primary;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "enumeration index, far below u32::MAX"
                )]
                monitors.push(crate::capture::HostMonitor {
                    id: index as u32,
                    width: u32::try_from(width).unwrap_or(0),
                    height: u32::try_from(height).unwrap_or(0),
                    primary,
                });
            }
            // `CGMainDisplayID` matched nobody in the snapshot: the first
            // display carries `primary` instead, and only the first, rather
            // than leaving every entry false.
            if !primary_found && let Some(first) = monitors.first_mut() {
                first.primary = true;
            }
            Ok(monitors)
        }
    }

    /// Creates a stream of `filter` with `config` delivering to `sink` on
    /// `queue`, and starts it.
    fn open_stream(
        filter: &SCContentFilter,
        config: &SCStreamConfiguration,
        sink: &Retained<FrameSink>,
        queue: &DispatchQueue,
    ) -> Result<Retained<SCStream>> {
        // SAFETY: `filter` and `config` are live objects the caller built,
        // `sink` outlives the stream because the caller keeps it in `Active`
        // (a stream that fails here is dropped before it), and `queue` is a
        // serial queue owned for the same span.
        let stream = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                filter,
                config,
                Some(ProtocolObject::from_ref(&**sink)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&**sink),
                    SCStreamOutputType::Screen,
                    Some(queue),
                )
                .map_err(|e| {
                    ErrorInfo::from_ns(&e).into_media_error("attaching the capture output")
                })?;
            stream
        };

        if let Some(info) = wait_for_completion("the stream start", |handler| {
            // SAFETY: the handler outlives the call, since
            // `wait_for_completion` blocks until it has run.
            unsafe { stream.startCaptureWithCompletionHandler(Some(handler)) };
        })? {
            return Err(info.into_media_error("starting the ScreenCaptureKit stream"));
        }
        Ok(stream)
    }

    /// `display`'s size in its own pixels, or `None` when it has no mode.
    fn display_pixels(display: CGDirectDisplayID) -> Option<(usize, usize)> {
        let mode = CGDisplayCopyDisplayMode(display)?;
        let width = CGDisplayMode::pixel_width(Some(&mode));
        let height = CGDisplayMode::pixel_height(Some(&mode));
        (width > 0 && height > 0).then_some((width, height))
    }

    /// Starts a `CGDisplayStream` of `display` delivering to `shared` on
    /// `queue`: the picture of a Mac without Metal (ADR 0185).
    ///
    /// It copies the picture the window server already composited for the
    /// screen, where an `SCStream` always filters windows and so has it
    /// composited again, which is what aborts a software compositor. For the
    /// same reason the stream asks for nothing that would need a pass of its
    /// own: BGRA, no cursor, and exactly the display's own pixels, because the
    /// software window server fills a scaled picture with black.
    ///
    /// The caller has been through [`shareable_content`], so the Screen
    /// Recording permission is granted by the time this runs.
    #[allow(
        deprecated,
        reason = "Apple's replacement, ScreenCaptureKit, is what aborts this window server"
    )]
    fn open_display_stream(
        display: CGDirectDisplayID,
        shared: &Arc<Shared>,
        queue: &DispatchQueue,
    ) -> Result<CFRetained<CGDisplayStream>> {
        let (width, height) = display_pixels(display).ok_or_else(|| {
            MediaError::CaptureUnavailable("the display has no current mode".to_owned())
        })?;

        // Zero: no throttling, every update the display presents at whatever
        // rate it refreshes (ADR 0188). The encode loop paces itself.
        let frame_time = CFNumber::new_f64(0.0);
        let depth = CFNumber::new_isize(STREAM_QUEUE_DEPTH);
        // SAFETY: reading the framework's `CFString` constants.
        let keys: [&CFString; 3] = unsafe {
            [
                kCGDisplayStreamShowCursor,
                kCGDisplayStreamMinimumFrameTime,
                kCGDisplayStreamQueueDepth,
            ]
        };
        let values: [&CFType; 3] = [CFBoolean::new(false), &frame_time, &depth];
        let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);

        let shared = Arc::clone(shared);
        let handler = RcBlock::new(
            move |status: CGDisplayStreamFrameStatus,
                  _time: u64,
                  surface: *mut IOSurfaceRef,
                  _update: *const CGDisplayStreamUpdate| {
                match status {
                    CGDisplayStreamFrameStatus::FrameComplete => {
                        // SAFETY: null, or the frame's surface, valid for this
                        // call.
                        if let Some(surface) = unsafe { surface.as_ref() } {
                            shared.accept_surface(surface);
                        }
                    }
                    CGDisplayStreamFrameStatus::Stopped => {
                        shared.record_stop("the display stream stopped".to_owned());
                    }
                    _ => {}
                }
            },
        );
        // SAFETY: the properties are the documented keys with values of their
        // documented types, the queue is a serial one, and the stream copies
        // the handler, which captures only an `Arc` of `Send + Sync` state.
        let stream = unsafe {
            CGDisplayStream::with_dispatch_queue(
                display,
                width,
                height,
                PIXEL_FORMAT_32BGRA.cast_signed(),
                Some(properties.as_opaque()),
                queue,
                RcBlock::as_ptr(&handler),
            )
        }
        .ok_or_else(|| {
            MediaError::CaptureUnavailable("the display stream could not be created".to_owned())
        })?;
        let status = CGDisplayStream::start(Some(&stream));
        if status != CGError::Success {
            return Err(MediaError::CaptureUnavailable(format!(
                "starting the display stream failed: CGError {}",
                status.0
            )));
        }
        Ok(stream)
    }

    /// Starts an `SCStream` of `display` delivering to `shared` on `queue`.
    /// Never on a Mac without Metal (ADR 0185).
    fn open_screen_capture_kit(
        display: &SCDisplay,
        shared: &Arc<Shared>,
        queue: &DispatchQueue,
    ) -> Result<PictureStream> {
        // SAFETY: `display` came from a snapshot just fetched, the exclusion
        // list is a live empty array, and the `alloc`/`init` pair below
        // follows ObjC's ownership rules through `Allocated`/`Retained`.
        let (filter, width, height) = unsafe {
            let excluded: Retained<NSArray<SCWindow>> = NSArray::new();
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &excluded,
            );
            let points = (display.width(), display.height());
            let (width, height) = picture_size(display.displayID(), points);
            (filter, width, height)
        };
        let sink = FrameSink::new(Arc::clone(shared));

        // NV12 first, BGRA where the window server will not start that
        // (ADR 0157). Only a stream that failed to start is retried: a
        // refused permission is the same answer in any format.
        let mut formats = vec![PIXEL_FORMAT_32BGRA];
        if !NV12_REFUSED.load(Ordering::Relaxed) {
            formats.insert(0, PIXEL_FORMAT_NV12);
        }
        for pixel_format in formats {
            let config = stream_configuration(width, height, pixel_format);
            match open_stream(&filter, &config, &sink, queue) {
                Ok(stream) => {
                    return Ok(PictureStream::ScreenCaptureKit {
                        stream,
                        _sink: sink,
                    });
                }
                Err(MediaError::CaptureUnavailable(reason))
                    if pixel_format == PIXEL_FORMAT_NV12 =>
                {
                    tracing::info!(
                        %reason,
                        "ScreenCaptureKit would not start an NV12 stream here; capturing BGRA (ADR 0157)"
                    );
                    NV12_REFUSED.store(true, Ordering::Relaxed);
                }
                Err(error) => return Err(error),
            }
        }
        Err(MediaError::CaptureUnavailable(
            "ScreenCaptureKit started no stream".to_owned(),
        ))
    }

    impl ScreenCapturer for MacosCapturer {
        fn start(&mut self, target: CaptureTarget) -> Result<()> {
            // Starting twice must not leave an orphaned stream running: that
            // would be capture with no viewer attached to it (§8.1).
            self.stop();

            let content = shareable_content()?;
            let display = select_display(&content, target)?;

            // SAFETY: `display` came from the snapshot just fetched, and the
            // getters only read it.
            let (display_id, width, height) =
                unsafe { (display.displayID(), display.width(), display.height()) };
            if width <= 0 || height <= 0 {
                return Err(MediaError::CaptureUnavailable(format!(
                    "ScreenCaptureKit reports a {width}x{height} display"
                )));
            }

            let shared = Arc::new(Shared::new());
            let queue = DispatchQueue::new("dev.lumepeer.capture.macos", None);
            let stream = if has_metal() {
                open_screen_capture_kit(&display, &shared, &queue)?
            } else {
                PictureStream::Display(open_display_stream(display_id, &shared, &queue)?)
            };

            self.target = target;
            CAPTURED_DISPLAY.store(display_id, Ordering::Relaxed);
            self.active = Some(Active {
                stream,
                shared,
                display: display_id,
                size: display_size(display_id),
                size_checked: Instant::now(),
                cursor: CursorWatcher::spawn(),
                reported_cursor: None,
                clean: None,
                drawn: None,
            });
            Ok(())
        }

        fn next_frame(&mut self) -> Result<Option<Frame>> {
            // Started again rather than reconfigured: a start is the path every
            // session already takes, where `updateConfiguration` on a Mac with
            // no Metal is what took `WindowServer` down (ADR 0152). The picture
            // then has the display's own shape again, which is what the guest
            // maps the pointer against and what input is scaled to (ADR 0154).
            if self.active.as_mut().is_some_and(Active::display_resized) {
                tracing::info!(
                    "the captured display changed size: capturing it again at its new size"
                );
                self.start(self.target)?;
            }
            let active = self
                .active
                .as_mut()
                .ok_or_else(|| MediaError::CaptureUnavailable("capturer not started".to_owned()))?;

            // Sticky on purpose: once the stream is gone the caller must revoke
            // rather than keep polling a dead capture (§18).
            if let Some(reason) = active.shared.stop_reason() {
                return Err(MediaError::CaptureInterrupted(reason));
            }
            let fresh = active.shared.take_frame();
            Ok(active.picture(fresh, self.embed_cursor))
        }

        fn stop(&mut self) {
            if let Some(active) = self.active.take() {
                active.stream.stop();
            }
        }

        /// `next_frame` waits up to a frame interval for the stream's next
        /// picture while one is running (ADR 0139).
        fn waits_for_change(&self) -> bool {
            self.active.is_some()
        }

        /// The stream's newest picture again, as `next_frame` would hand it
        /// out: on a still screen the stream sends nothing, and a guest whose
        /// decoder needs a keyframe — or a loop that replaces another — would
        /// otherwise wait for something to move (ADR 0141, ADR 0154).
        fn snapshot(&mut self) -> Option<Frame> {
            let embed_cursor = self.embed_cursor;
            let active = self.active.as_mut()?;
            let base = active.clean.clone()?;
            active.picture(Some(base), embed_cursor)
        }

        fn input_capability(&self) -> InputCapability {
            // `CGEvent` injection can drive any application once the
            // Accessibility permission is granted; losing it mid-session
            // surfaces as `InputUnavailable` on the next event (§11.1, §18).
            InputCapability::Full
        }

        fn cursor_shape(&mut self) -> Option<CursorShapeData> {
            // Only while the guest draws it: a shape on top of a picture that
            // already carries the cursor would be a second cursor.
            if self.embed_cursor {
                return None;
            }
            let active = self.active.as_mut()?;
            let (seq, shape) = active.cursor.newer_than(active.reported_cursor)?;
            active.reported_cursor = Some(seq);
            Some(shape)
        }

        /// Only changes what [`Active::picture`] draws: the stream itself is
        /// never reconfigured for the cursor (ADR 0152).
        fn set_cursor_embedded(&mut self, embedded: bool) {
            if self.embed_cursor == embedded {
                return;
            }
            self.embed_cursor = embedded;
            if let Some(active) = self.active.as_mut() {
                // The guest that now draws the cursor needs the current
                // shape, even the one an earlier guest was already sent.
                active.reported_cursor = None;
            }
        }

        /// Never on a Mac without Metal: its window server does not survive a
        /// second compositing pass (ADR 0185), and nobody has tried it on a
        /// second display.
        fn virtual_display_supported(&self) -> bool {
            has_metal() && macos_virtual::supported()
        }

        fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> Result<()> {
            if !self.virtual_display_supported() {
                return Err(MediaError::CaptureUnavailable(
                    "this Mac cannot make a virtual display".to_owned(),
                ));
            }
            // In place where it can be, which leaves the windows on it alone.
            if let Some(display) = &self.virtual_display
                && display.resize(spec)
            {
                return Ok(());
            }
            self.forget_virtual_display();
            let display = MacosVirtualDisplay::create(spec)?;
            VIRTUAL_DISPLAY.store(display.id(), Ordering::Relaxed);
            self.virtual_display = Some(display);
            Ok(())
        }

        fn virtual_display(&mut self) -> VirtualDisplayState {
            let Some(display) = &self.virtual_display else {
                return VirtualDisplayState::None;
            };
            // macOS configures a new display over the next second or so, and
            // ScreenCaptureKit lists it a little after that.
            if display_pixels(display.id()).is_none() {
                return VirtualDisplayState::Starting;
            }
            let content = match shareable_content() {
                Ok(content) => content,
                Err(error) => {
                    self.forget_virtual_display();
                    return VirtualDisplayState::Failed(error.to_string());
                }
            };
            // SAFETY: as in `attached_monitors_info`, whose order this index
            // is into.
            let found = unsafe { content.displays() }
                .iter()
                .enumerate()
                .find(|(_, listed)| unsafe { listed.displayID() } == display.id())
                .map(|(index, listed)| {
                    // SAFETY: as above.
                    (index, unsafe { (listed.width(), listed.height()) })
                });
            let Some((index, points)) = found else {
                return VirtualDisplayState::Starting;
            };
            let (width, height) = picture_size(display.id(), points);
            VirtualDisplayState::Ready(HostMonitor {
                id: u32::try_from(index).unwrap_or(0),
                width: u32::try_from(width).unwrap_or(0),
                height: u32::try_from(height).unwrap_or(0),
                primary: display.id() == CGMainDisplayID(),
            })
        }

        fn remove_virtual_display(&mut self) {
            self.forget_virtual_display();
        }
    }

    /// Reads one `SCStreamOutputTypeAudio` sample buffer into interleaved f32
    /// PCM, at whatever rate, channel count and sample format the buffer's own
    /// `AudioStreamBasicDescription` reports.
    ///
    /// `SCStreamConfiguration.sampleRate`/`channelCount` ask ScreenCaptureKit
    /// for exactly `AUDIO_SAMPLE_RATE_HZ`/`AUDIO_CHANNELS`, but neither pins
    /// down float-vs-integer or interleaved-vs-planar, and Apple does not
    /// document a fixed answer — so this reads the format back rather than
    /// assuming it, the same discipline `capture_audio::linux_pipewire`
    /// applies to what PipeWire negotiates.
    #[cfg(feature = "audio-capture-screencapturekit")]
    struct ExtractedAudio {
        samples: Vec<f32>,
        rate: u32,
        channels: usize,
    }

    /// Decodes one raw PCM sample (`bytes.len() == bits / 8`) into a
    /// normalized `-1.0..=1.0` f32. Native-endian only: ScreenCaptureKit runs
    /// exclusively on little-endian Apple Silicon and `x86_64`, and a
    /// big-endian `AudioStreamBasicDescription` here would already be outside
    /// anything this backend or the §11 wire format supports.
    #[cfg(feature = "audio-capture-screencapturekit")]
    fn decode_sample(bytes: &[u8], is_float: bool, is_signed_int: bool, bits: u32) -> Option<f32> {
        match (is_float, is_signed_int, bits) {
            (true, _, 32) => Some(f32::from_le_bytes(bytes.try_into().ok()?)),
            (false, true, 16) => {
                Some(f32::from(i16::from_le_bytes(bytes.try_into().ok()?)) / f32::from(i16::MAX))
            }
            (false, true, 32) => {
                let raw = i32::from_le_bytes(bytes.try_into().ok()?);
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "audio sample scaling, not exact math"
                )]
                Some(raw as f32 / i32::MAX as f32)
            }
            _ => None,
        }
    }

    /// Decodes one interleaved `AudioBuffer` — every channel packed into a
    /// single buffer — into interleaved f32 PCM.
    #[cfg(feature = "audio-capture-screencapturekit")]
    fn decode_interleaved(
        buffer: &AudioBuffer,
        is_float: bool,
        is_signed_int: bool,
        bits: u32,
    ) -> Option<Vec<f32>> {
        let bytes_per_sample = usize::try_from(bits / 8).ok().filter(|n| *n > 0)?;
        if buffer.mData.is_null() {
            return None;
        }
        let len = usize::try_from(buffer.mDataByteSize).ok()?;
        // SAFETY: `buffer` is one of the `AudioBufferList` entries
        // `extract_audio` just populated via ScreenCaptureKit; its data stays
        // valid for as long as the retained block buffer that call is
        // holding is alive, which outlives this call.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.mData.cast::<u8>(), len) };
        let mut samples = Vec::with_capacity(len / bytes_per_sample);
        for chunk in bytes.chunks_exact(bytes_per_sample) {
            samples.push(decode_sample(chunk, is_float, is_signed_int, bits)?);
        }
        Some(samples)
    }

    /// Decodes `channels` non-interleaved (planar) `AudioBuffer`s — one mono
    /// buffer per channel — into interleaved f32 PCM.
    #[cfg(feature = "audio-capture-screencapturekit")]
    fn decode_planar(
        buffers: &[AudioBuffer],
        channels: usize,
        is_float: bool,
        is_signed_int: bool,
        bits: u32,
    ) -> Option<Vec<f32>> {
        let bytes_per_sample = usize::try_from(bits / 8).ok().filter(|n| *n > 0)?;
        if buffers.len() < channels {
            return None;
        }
        let mut per_channel: Vec<&[u8]> = Vec::with_capacity(channels);
        let mut frames = usize::MAX;
        for buffer in &buffers[..channels] {
            if buffer.mData.is_null() {
                return None;
            }
            let len = usize::try_from(buffer.mDataByteSize).ok()?;
            frames = frames.min(len / bytes_per_sample);
            // SAFETY: as in `decode_interleaved`.
            let bytes = unsafe { std::slice::from_raw_parts(buffer.mData.cast::<u8>(), len) };
            per_channel.push(bytes);
        }
        let mut samples = Vec::with_capacity(frames * channels);
        for frame in 0..frames {
            for channel_bytes in &per_channel {
                let offset = frame * bytes_per_sample;
                samples.push(decode_sample(
                    &channel_bytes[offset..offset + bytes_per_sample],
                    is_float,
                    is_signed_int,
                    bits,
                )?);
            }
        }
        Some(samples)
    }

    /// Reads one audio sample buffer's `AudioBufferList` and
    /// `AudioStreamBasicDescription` and decodes it into [`ExtractedAudio`].
    ///
    /// `Ok(None)` for a sample this backend cannot use without lying about
    /// it — no format description, a compressed format, a bit depth this
    /// decoder does not implement — so a caller skips one buffer instead of
    /// crashing or inventing silence for host audio that is not actually
    /// silent.
    #[cfg(feature = "audio-capture-screencapturekit")]
    #[allow(
        clippy::too_many_lines,
        reason = "the format, the two CoreMedia calls and the decode they feed, in the order they must happen"
    )]
    fn extract_audio(sample: &CMSampleBuffer) -> Result<Option<ExtractedAudio>> {
        // SAFETY: `sample` is the live buffer ScreenCaptureKit just handed to
        // the delegate; `format_description` only reads it and returns an
        // owned reference.
        let Some(format_desc) = (unsafe { sample.format_description() }) else {
            return Ok(None);
        };
        // SAFETY: `format_desc` is a live `CMFormatDescription` for this
        // sample; the function only reads it and returns a pointer owned by
        // the description itself, valid for exactly as long as `format_desc`
        // is.
        let asbd_ptr = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&format_desc) };
        let Some(asbd): Option<&AudioStreamBasicDescription> = (unsafe { asbd_ptr.as_ref() })
        else {
            return Ok(None);
        };
        if asbd.mFormatID != kAudioFormatLinearPCM || asbd.mChannelsPerFrame == 0 {
            return Ok(None);
        }
        let channels = usize::try_from(asbd.mChannelsPerFrame).unwrap_or(0);
        if channels == 0 || channels > MAX_AUDIO_BUFFERS {
            return Ok(None);
        }
        let is_float = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0;
        let is_signed_int = asbd.mFormatFlags & kAudioFormatFlagIsSignedInteger != 0;
        let non_interleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
        let bits = asbd.mBitsPerChannel;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a real device's sample rate is far below u32::MAX and never negative"
        )]
        let rate = asbd.mSampleRate.round() as u32;
        if rate == 0 {
            return Ok(None);
        }

        // How big the list has to be is asked first, and exactly that size is
        // passed back: CoreMedia answers kCMSampleBufferError_ArrayTooSmall
        // (-12737) to any other size, a larger one included (measured: 40
        // bytes needed, 40 accepted, 48 and 136 refused). A fixed 136-byte
        // list was refused for every buffer, so every Mac host sent silence
        // (ADR 0156).
        let mut needed_size: usize = 0;
        // SAFETY: `sample` is the live buffer; with no list and no block
        // buffer to fill, the call only writes `needed_size`, a local.
        let status = unsafe {
            sample.audio_buffer_list_with_retained_block_buffer(
                &raw mut needed_size,
                std::ptr::null_mut(),
                0,
                None,
                None,
                0,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(MediaError::CaptureUnavailable(format!(
                "sizing a ScreenCaptureKit audio buffer list failed: OSStatus {status}"
            )));
        }
        // Whole `AudioBuffer`s, so the list is aligned like one; never less
        // than the header and one buffer.
        let empty = AudioBuffer {
            mNumberChannels: 0,
            mDataByteSize: 0,
            mData: std::ptr::null_mut(),
        };
        let mut storage = vec![empty; needed_size.div_ceil(size_of::<AudioBuffer>()).max(2)];
        let storage_size = storage.len() * size_of::<AudioBuffer>();
        let list_ptr = storage.as_mut_ptr().cast::<AudioBufferList>();
        let mut block_buffer_ptr: *mut CMBlockBuffer = std::ptr::null_mut();
        let list_size = needed_size;
        // SAFETY: `sample` is the live buffer; `list_ptr` points at
        // `storage`, at least `list_size` bytes long and aligned for an
        // `AudioBufferList`; `needed_size` and `block_buffer_ptr` are locals
        // the call fills.
        let status = unsafe {
            sample.audio_buffer_list_with_retained_block_buffer(
                &raw mut needed_size,
                list_ptr,
                list_size,
                None,
                None,
                0,
                &raw mut block_buffer_ptr,
            )
        };
        if status != 0 {
            return Err(MediaError::CaptureUnavailable(format!(
                "reading a ScreenCaptureKit audio buffer failed: OSStatus {status} \
                 ({needed_size} bytes of list needed, {list_size} given; \
                 {channels} channel(s), format flags {:#x})",
                asbd.mFormatFlags
            )));
        }
        let Some(block_buffer_ptr) = NonNull::new(block_buffer_ptr) else {
            return Ok(None);
        };
        // SAFETY: a `noErr` status is
        // `CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer`'s own
        // contract for "the AudioBufferList's `mData` pointers, and the block
        // buffer that owns them, are both valid" — "WithRetainedBlockBuffer"
        // means the caller now holds a +1 reference. Every read of `storage`
        // below happens before this binding is dropped at the end of the
        // function, which is what releases it.
        let _block_buffer = unsafe { CFRetained::<CMBlockBuffer>::from_raw(block_buffer_ptr) };

        // SAFETY: the call above populated `storage` as an `AudioBufferList`
        // with `mNumberBuffers` trailing buffers (a `noErr` status guarantees
        // they fit inside the `storage_size` bytes passed in); reading
        // `mNumberBuffers` through `addr_of!` never forms a reference to the
        // flexible trailing array itself.
        let count = unsafe { std::ptr::addr_of!((*list_ptr).mNumberBuffers).read() };
        let fits = (storage_size - std::mem::offset_of!(AudioBufferList, mBuffers))
            / size_of::<AudioBuffer>();
        let count = usize::try_from(count).unwrap_or(0).min(fits);
        if count == 0 {
            return Ok(None);
        }
        // SAFETY: `count` buffers are valid starting at `mBuffers`, per the
        // same reasoning as above, and no more than `storage` holds; the
        // slice points into `storage`, which lives to the end of this
        // function, past every read of it.
        let buffers: &[AudioBuffer] = unsafe {
            std::slice::from_raw_parts(std::ptr::addr_of!((*list_ptr).mBuffers).cast(), count)
        };

        let samples = if non_interleaved {
            decode_planar(buffers, channels, is_float, is_signed_int, bits)
        } else {
            buffers
                .first()
                .and_then(|buffer| decode_interleaved(buffer, is_float, is_signed_int, bits))
        };
        let Some(samples) = samples else {
            return Ok(None);
        };

        Ok(Some(ExtractedAudio {
            samples,
            rate,
            channels,
        }))
    }

    /// A running audio-only stream and everything that has to stay alive
    /// alongside it.
    #[cfg(feature = "audio-capture-screencapturekit")]
    struct AudioActive {
        stream: Retained<SCStream>,
        /// The delegate. `SCStream` holds it weakly, the way Cocoa delegates
        /// always are, so dropping this would silently stop every callback.
        _sink: Retained<FrameSink>,
        shared: Arc<Shared>,
        rx: mpsc::Receiver<PcmChunk>,
    }

    /// `ScreenCaptureKit` desktop-audio capturer (§11; docs/gap-tasks/
    /// 01-macos-monitors-and-audio-capture.md task 2).
    ///
    /// Opens its own `SCStream`, separate from [`MacosCapturer`]'s: exactly
    /// like WASAPI loopback and the PipeWire monitor capturer on the other
    /// two platforms, this is its own backend with its own start/stop
    /// lifecycle, not a second consumer wired into whatever the screen
    /// capturer happens to be doing — `AudioCapturer` and `ScreenCapturer`
    /// are opened independently everywhere else in this crate, and a session
    /// can turn audio on and off without touching video at all (§11). The
    /// delegate class is the same [`FrameSink`] the video path uses, reused
    /// exactly as `did_output_sample_buffer`'s `Audio` branch above; only the
    /// `Shared` instance and the `SCStream` are this type's own.
    ///
    /// `SCStreamConfiguration.capturesAudio(true)` is what makes
    /// `ScreenCaptureKit` hand back the desktop output mix — no virtual
    /// output device, no `CoreAudio` loopback (ScreenCaptureKit already does
    /// the mixing, which is the whole reason this path was chosen over the
    /// classic one).
    #[cfg(feature = "audio-capture-screencapturekit")]
    pub struct MacosAudioCapturer {
        active: Option<AudioActive>,
    }

    // SAFETY: mirrors `MacosCapturer`'s justification above — ScreenCaptureKit
    // is free-threaded by construction, and the only mutable state this type
    // reaches across a `Send` besides the same kind of `Arc<Shared>` is the
    // receiving half of a `std::sync::mpsc` channel, which is itself `Send`.
    #[cfg(feature = "audio-capture-screencapturekit")]
    unsafe impl Send for MacosAudioCapturer {}

    #[cfg(feature = "audio-capture-screencapturekit")]
    impl std::fmt::Debug for MacosAudioCapturer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MacosAudioCapturer")
                .field("capturing", &self.active.is_some())
                .finish_non_exhaustive()
        }
    }

    #[cfg(feature = "audio-capture-screencapturekit")]
    impl Default for MacosAudioCapturer {
        fn default() -> Self {
            Self::new()
        }
    }

    #[cfg(feature = "audio-capture-screencapturekit")]
    impl MacosAudioCapturer {
        /// Creates a capturer that opens the stream on
        /// [`AudioCapturer::start`].
        #[must_use]
        pub const fn new() -> Self {
            Self { active: None }
        }
    }

    #[cfg(feature = "audio-capture-screencapturekit")]
    impl AudioCapturer for MacosAudioCapturer {
        fn start(&mut self) -> Result<()> {
            // Starting twice must not leave an orphaned stream running: that
            // would be capture with no active session behind it (§8.1).
            self.stop();

            // Desktop audio exists only as an `SCStream`, and without Metal
            // that logs the user out (ADR 0185): the session stays video-only.
            if !has_metal() {
                return Err(MediaError::CaptureUnavailable(
                    "this Mac has no Metal device, so its window server would not survive a \
                     ScreenCaptureKit audio stream"
                        .to_owned(),
                ));
            }

            let content = shareable_content()?;
            let display = select_display(&content, CaptureTarget::PrimaryDisplay)?;

            // SAFETY: as in `open_screen_capture_kit` — `display` came from the
            // snapshot just fetched, the exclusion list is a live empty
            // array, and the alloc/init pairs follow ObjC's ownership rules
            // through Allocated/Retained. The setters only write the
            // configuration's own properties.
            let (filter, config, width, height) = unsafe {
                let width = display.width();
                let height = display.height();
                let excluded: Retained<NSArray<SCWindow>> = NSArray::new();
                let filter = SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &excluded,
                );

                let config = SCStreamConfiguration::new();
                // This stream exists only for its audio output: the video
                // side is configured minimally rather than left at
                // ScreenCaptureKit's defaults, so a session with audio on but
                // no viewer does not also pay for a full-resolution capture
                // nobody reads.
                config.setWidth(usize::try_from(width).unwrap_or(0));
                config.setHeight(usize::try_from(height).unwrap_or(0));
                config.setPixelFormat(PIXEL_FORMAT_32BGRA);
                config.setQueueDepth(STREAM_QUEUE_DEPTH);
                config.setMinimumFrameInterval(CMTime::new(1, AUDIO_STREAM_VIDEO_FPS));
                // Out, like the video stream's: two streams of one display
                // that disagree on the cursor abort a software-compositing
                // `WindowServer` (ADR 0152). The default is in.
                config.setShowsCursor(false);
                config.setCapturesAudio(true);
                // What this process plays is the guest's microphone
                // (ADR 0028): captured with the rest, it would go straight
                // back to that guest as an echo of its own voice (ADR 0156).
                config.setExcludesCurrentProcessAudio(true);
                config.setSampleRate(isize::try_from(AUDIO_SAMPLE_RATE_HZ).unwrap_or(isize::MAX));
                config.setChannelCount(isize::from(AUDIO_CHANNELS));
                (filter, config, width, height)
            };
            if width <= 0 || height <= 0 {
                return Err(MediaError::CaptureUnavailable(format!(
                    "ScreenCaptureKit reports a {width}x{height} display"
                )));
            }

            let (tx, rx) = mpsc::sync_channel::<PcmChunk>(AUDIO_CHUNK_CHANNEL_DEPTH);
            let shared = Arc::new(Shared::new());
            shared.set_audio_sender(tx);
            let sink = FrameSink::new(Arc::clone(&shared));
            let queue = DispatchQueue::new("dev.lumepeer.capture.macos.audio", None);

            // SAFETY: as in `open_stream`.
            let stream = unsafe {
                let stream = SCStream::initWithFilter_configuration_delegate(
                    SCStream::alloc(),
                    &filter,
                    &config,
                    Some(ProtocolObject::from_ref(&*sink)),
                );
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*sink),
                        SCStreamOutputType::Audio,
                        Some(&queue),
                    )
                    .map_err(|e| {
                        ErrorInfo::from_ns(&e)
                            .into_media_error("attaching the audio capture output")
                    })?;
                stream
            };

            if let Some(info) = wait_for_completion("the audio stream start", |handler| {
                // SAFETY: the handler outlives the call, since
                // `wait_for_completion` blocks until it has run.
                unsafe { stream.startCaptureWithCompletionHandler(Some(handler)) };
            })? {
                return Err(info.into_media_error("starting the ScreenCaptureKit audio stream"));
            }

            self.active = Some(AudioActive {
                stream,
                _sink: sink,
                shared,
                rx,
            });
            Ok(())
        }

        fn next_chunk(&mut self) -> Result<PcmChunk> {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| MediaError::CaptureInterrupted("capture not started".to_owned()))?;
            // Sticky on purpose, matching `MacosCapturer::next_frame`: once
            // the stream is gone the caller must stop rather than keep
            // polling a dead capture (§18).
            if let Some(reason) = active.shared.stop_reason() {
                return Err(MediaError::CaptureInterrupted(reason));
            }
            match active.rx.recv_timeout(READ_TIMEOUT) {
                Ok(chunk) => Ok(chunk),
                // ScreenCaptureKit delivers no audio buffers while nothing
                // plays: a quiet host, not a dead stream — a stopped one
                // reports through `stop_reason` above (ADR 0137).
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    Ok(PcmChunk::silence(capture_timestamp_us()))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(MediaError::CaptureInterrupted(
                    "the ScreenCaptureKit audio stream is gone".to_owned(),
                )),
            }
        }

        fn stop(&mut self) {
            let Some(active) = self.active.take() else {
                return;
            };
            let stream = active.stream;
            // A failed stop still drops the stream, which releases it; there
            // is nothing left for the caller to do about it, so the result is
            // deliberately discarded rather than logged as an error, matching
            // `PictureStream::stop`.
            let _ = wait_for_completion("the audio stream stop", |handler| {
                // SAFETY: as in `PictureStream::stop`.
                unsafe { stream.stopCaptureWithCompletionHandler(Some(handler)) };
            });
        }
    }

    /// macOS virtual key codes for the named keys the guest can send
    /// (`Carbon.framework`/`HIToolbox`'s `kVK_*` constants, `Events.h`, read
    /// from the SDK header directly rather than transcribed from memory) —
    /// not bound by `objc2-core-graphics`, so listed here by hand, the same
    /// way `capture::linux_x11` hand-lists its XTEST event type codes.
    /// Matches `apps/desktop/src/view-window.ts`'s `NAMED_KEYS` table one to
    /// one, with the two renames Apple's naming inverts relative to the web:
    /// `kVK_Delete` is the key left of Return (the web's `Backspace`),
    /// `kVK_ForwardDelete` is the web's `Delete`. `Insert` (0xe008) and
    /// `F21`..`F24` (0xe115..=0xe118) have no `kVK_` constant at all and so
    /// have no entry here; `key` reports those explicitly rather than
    /// guessing a code.
    fn named_key_vk(logical: u32) -> Option<CGKeyCode> {
        Some(match logical {
            0x08 => 0x33,   // Backspace -> kVK_Delete
            0x09 => 0x30,   // Tab -> kVK_Tab
            0x0d => 0x24,   // Enter -> kVK_Return
            0x1b => 0x35,   // Escape -> kVK_Escape
            0x7f => 0x75,   // Delete -> kVK_ForwardDelete
            0xe000 => 0x7B, // ArrowLeft
            0xe001 => 0x7E, // ArrowUp
            0xe002 => 0x7C, // ArrowRight
            0xe003 => 0x7D, // ArrowDown
            0xe004 => 0x73, // Home
            0xe005 => 0x77, // End
            0xe006 => 0x74, // PageUp
            0xe007 => 0x79, // PageDown
            0xe010 => 0x38, // Shift
            0xe011 => 0x3B, // Control
            0xe012 => 0x3A, // Alt -> kVK_Option
            0xe013 => 0x37, // Meta -> kVK_Command
            0xe014 => 0x39, // CapsLock
            0xe101 => 0x7A, // F1
            0xe102 => 0x78, // F2
            0xe103 => 0x63, // F3
            0xe104 => 0x76, // F4
            0xe105 => 0x60, // F5
            0xe106 => 0x61, // F6
            0xe107 => 0x62, // F7
            0xe108 => 0x64, // F8
            0xe109 => 0x65, // F9
            0xe10a => 0x6D, // F10
            0xe10b => 0x67, // F11
            0xe10c => 0x6F, // F12
            0xe10d => 0x69, // F13
            0xe10e => 0x6B, // F14
            0xe10f => 0x71, // F15
            0xe110 => 0x6A, // F16
            0xe111 => 0x40, // F17
            0xe112 => 0x4F, // F18
            0xe113 => 0x50, // F19
            0xe114 => 0x5A, // F20
            _ => return None,
        })
    }

    /// How long [`MacosInjector`] trusts its last answer from
    /// [`may_post_events`] before asking macOS again: often enough that a
    /// permission granted mid-session starts working without a restart,
    /// rarely enough that a pointer move does not cost a trip to TCC.
    const POST_ACCESS_RECHECK: Duration = Duration::from_secs(2);

    /// What a refused event says, and so what the host's log says once.
    ///
    /// The second half is the case that actually happens: a grant given to a
    /// build signed differently (any build before ADR 0128, or an unsigned
    /// one) names that build's exact code hash, so System Settings shows the
    /// switch on while every later build is refused.
    const NO_POST_ACCESS: &str = "macOS does not let Lumepeer control this Mac: allow it in \
        System Settings > Privacy & Security > Accessibility (if Lumepeer is already listed and on, \
        remove it with - and add it again: a grant given to an older build does not cover this one)";

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        /// Whether this process holds the Accessibility permission. A plain
        /// query of the calling process's own TCC state, with no arguments.
        safe fn AXIsProcessTrusted() -> bool;
    }

    /// Whether macOS lets this process post input events (§11.1).
    ///
    /// Either grant will do: Accessibility, which is what System Settings
    /// shows and what this app asks users for, or the narrower `PostEvent`
    /// grant `CGRequestPostEventAccess` asks for. It has to be asked rather
    /// than read off a failed post: `CGEventPost` from a process with neither
    /// drops every event and reports nothing, so a host without it took the
    /// guest's whole session of input and performed none of it.
    fn may_post_events() -> bool {
        AXIsProcessTrusted() || CGPreflightPostEventAccess()
    }

    /// Puts the system's own "would like to control this computer" prompt on
    /// the host's screen, once per run — where the guest, who is looking at
    /// that screen, sees it too. Once, because asking again on every refused
    /// event would only stack the same dialog.
    fn request_post_access_once() {
        static ASKED: AtomicBool = AtomicBool::new(false);
        if !ASKED.swap(true, Ordering::Relaxed) {
            // The answer is the same `may_post_events` reads; what matters
            // here is the prompt this shows.
            let _ = CGRequestPostEventAccess();
        }
    }

    /// Where the captured display sits as it is now, in the global points
    /// `CGEvent` positions are given in, or `None` while it has no size. The
    /// primary display before anything was captured (ADR 0162).
    fn captured_display_area() -> Option<CGRect> {
        let display = match CAPTURED_DISPLAY.load(Ordering::Relaxed) {
            0 => CGMainDisplayID(),
            display => display,
        };
        let area = CGDisplayBounds(display);
        (area.size.width > 0.0 && area.size.height > 0.0).then_some(area)
    }

    /// Input injection through `CGEvent`, posted at the HID tap so it reaches
    /// every application, the same reach `SendInput` has on Windows and
    /// XTEST has on X11 (§11).
    ///
    /// Screen Recording (this file's own permission, for capture) and
    /// Accessibility (this type's permission, for posting events) are
    /// separate macOS grants. Without Accessibility `inject` returns
    /// [`MediaError::InputUnavailable`] instead of posting into nothing, and
    /// the permission is asked again every [`POST_ACCESS_RECHECK`], so losing
    /// it mid-session or granting it mid-session both take effect on their
    /// own (§18).
    #[derive(Debug)]
    pub struct MacosInjector {
        /// The captured display's place in global points, re-read on every
        /// `PointerMove` (the last nonzero answer is kept). Read once at
        /// `connect` only, it went stale the moment the display changed mode:
        /// a VM leaving full screen goes from 1920x1080 to 1718x920 under a
        /// running host, and every move then landed scaled by the old size —
        /// right at the top-left corner, ever further off towards the
        /// bottom-right. The captured display rather than the primary one,
        /// because a guest that picked another screen had its moves land on
        /// the primary one (ADR 0162).
        area: CGRect,
        /// Wherever `PointerMove` last put the pointer. `Press`/`Release`
        /// carry no coordinate of their own (`view-window.ts`'s `sink.press`
        /// takes no x/y at all — the guest always moves, then clicks), and
        /// `CGEventCreateMouseEvent` requires *some* position for a button
        /// event, unlike XTEST/`SendInput`, which post a click at wherever
        /// the pointer already is without being told.
        last_position: CGPoint,
        /// The button a `Press` last reported down, cleared on its matching
        /// `Release`. Drives whether the next `PointerMove` posts
        /// `MouseMoved` or a `*Dragged` variant: unlike X11/`SendInput`,
        /// Quartz event delivery genuinely distinguishes the two, and most
        /// `AppKit` views only receive `mouseMoved:` when a window has opted
        /// in, while `mouseDragged:` always fires while a button is down —
        /// so getting this wrong silently breaks drag-select and window
        /// dragging rather than just mislabeling an event.
        held: Option<CGMouseButton>,
        /// What [`may_post_events`] answered when it was last asked, and when
        /// that was.
        may_post: bool,
        may_post_checked: Instant,
    }

    impl MacosInjector {
        /// # Errors
        /// [`MediaError::InputUnavailable`] if the captured display's size
        /// cannot be read — implausible on a running desktop, but this keeps
        /// `PointerMove` from ever scaling against a size it never checked.
        pub fn connect() -> Result<Self> {
            let Some(area) = captured_display_area() else {
                return Err(MediaError::InputUnavailable(
                    "cannot read the captured display's size".to_owned(),
                ));
            };
            Ok(Self {
                area,
                last_position: CGPoint { x: 0.0, y: 0.0 },
                held: None,
                may_post: may_post_events(),
                may_post_checked: Instant::now(),
            })
        }

        fn post(event: Option<CFRetained<CGEvent>>) -> Result<()> {
            let Some(event) = event else {
                return Err(MediaError::InputUnavailable(
                    "CGEvent creation failed".to_owned(),
                ));
            };
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            Ok(())
        }

        fn key_vk(vk: CGKeyCode, pressed: bool) -> Result<()> {
            Self::post(CGEvent::new_keyboard_event(None, vk, pressed))
        }

        /// One code point, sent by value rather than by virtual key: the
        /// guest's `logical` is a Unicode code point, not a layout-dependent
        /// key, and `CGEventKeyboardSetUnicodeString` is the escape hatch
        /// macOS gives for that (matches any layout, any language) — the
        /// same role `KEYEVENTF_UNICODE` plays in the Windows backend.
        /// `virtual_key` 0 (`kVK_ANSI_A`) is an arbitrary placeholder: the
        /// Unicode string overrides whatever character it would have typed.
        fn key_unicode(unit: u16, pressed: bool) -> Result<()> {
            let Some(event) = CGEvent::new_keyboard_event(None, 0, pressed) else {
                return Err(MediaError::InputUnavailable(
                    "CGEvent creation failed".to_owned(),
                ));
            };
            let units = [unit];
            // SAFETY: `units` is a live, one-element `[u16]` for the length
            // (1) passed alongside it; `CGEvent` copies the string out before
            // this call returns and keeps no pointer into `units`.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), 1, units.as_ptr());
            }
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            Ok(())
        }

        /// Presses what the guest asked for, by position or by character.
        ///
        /// The order is the one `WindowsInjector::key` and `X11Injector::key`
        /// already use, and it is the whole decision (ADR 0065, ADR 0108):
        ///
        /// 1. **By position, whenever there is one and the character is not
        ///    the point.** That is every keystroke under Cmd, Ctrl or Option
        ///    — a command is addressed to a key, and `Cmd+C` is
        ///    `kVK_Command` plus `kVK_ANSI_C`, not the letter 'c'. A host
        ///    handed 'c' through `CGEventKeyboardSetUnicodeString` produces a
        ///    stray character with Cmd held and no copy at all, and on a
        ///    Cyrillic layout not even that. And it is every key that names
        ///    itself rather than a character, which must go by position for a
        ///    second reason: a browser reports `ctrlKey` on Ctrl's keydown
        ///    and not on its keyup, so a rule reading the modifiers alone
        ///    would press one modifier and release another.
        /// 2. **By key code** when the guest sent no position for a key it
        ///    named, which is every guest older than ADR 0065.
        /// 3. **By character** for the rest, which is typing, so the letter
        ///    the operator meant appears whatever layout the host is set to.
        ///    Shift is not a chord modifier for exactly this reason: it
        ///    *selects* a character rather than commanding with it.
        fn key(logical: u32, scancode: u32, modifiers: u32, pressed: bool) -> Result<()> {
            if let Some(vk) = crate::capture::macos_keys::key_code_at(scancode)
                && (lumepeer_core::protocol::is_chord(modifiers)
                    || lumepeer_core::protocol::names_a_key(logical))
            {
                return Self::key_vk(vk, pressed);
            }
            if let Some(vk) = named_key_vk(logical) {
                return Self::key_vk(vk, pressed);
            }
            // The guest's named-key identifiers sit in a private-use block,
            // and one this table has no key for is a key this host cannot
            // press — not a character to type. Typing it puts an
            // unassigned code point into whatever has focus, which is
            // indistinguishable from the session having gone wrong. Nothing
            // is the honest answer, and the error says which key it was.
            if (0xe000..=0xe1ff).contains(&logical) || logical == 0 {
                return Err(MediaError::InputUnavailable(format!(
                    "logical key {logical} has no macOS key code, and scancode {scancode} names no key this keyboard has"
                )));
            }
            let ch = char::from_u32(logical).ok_or_else(|| {
                MediaError::InputUnavailable(format!(
                    "logical key {logical} is neither a named key nor a valid code point"
                ))
            })?;
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                Self::key_unicode(*unit, pressed)?;
            }
            Ok(())
        }

        fn button(&mut self, logical: u32, pressed: bool) -> Result<()> {
            let index = logical.saturating_sub(POINTER_BUTTON_LOGICAL_BASE);
            let (event_type, mouse_button) = match (index, pressed) {
                (0, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
                (0, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
                (1, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
                (1, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
                (2, true) => (CGEventType::RightMouseDown, CGMouseButton::Right),
                (2, false) => (CGEventType::RightMouseUp, CGMouseButton::Right),
                _ => {
                    return Err(MediaError::InputUnavailable(format!(
                        "pointer button {index} is not supported"
                    )));
                }
            };
            self.held = pressed.then_some(mouse_button);
            Self::post(CGEvent::new_mouse_event(
                None,
                event_type,
                self.last_position,
                mouse_button,
            ))
        }

        /// `x`/`y` are normalized to 0..=65535 of the captured surface
        /// (§9.1); `CGEvent`'s mouse position is in points from the primary
        /// display's top-left, so this scales by the captured display's size
        /// `inject` just read and moves to where that display sits — the same
        /// role `X11Injector::onto` plays.
        fn point(&self, x: u16, y: u16) -> CGPoint {
            CGPoint {
                x: self.area.origin.x
                    + f64::from(x) * self.area.size.width / f64::from(POINTER_RANGE),
                y: self.area.origin.y
                    + f64::from(y) * self.area.size.height / f64::from(POINTER_RANGE),
            }
        }

        fn wheel(dx: i16, dy: i16) -> Result<()> {
            if dx == 0 && dy == 0 {
                return Ok(());
            }
            Self::post(CGEvent::new_scroll_wheel_event2(
                None,
                CGScrollEventUnit::Pixel,
                2,
                i32::from(dy),
                i32::from(dx),
                0,
            ))
        }
    }

    impl InputInjector for MacosInjector {
        fn inject(&mut self, event: &InputEventPayload) -> Result<()> {
            if self.may_post_checked.elapsed() >= POST_ACCESS_RECHECK {
                self.may_post = may_post_events();
                self.may_post_checked = Instant::now();
            }
            if !self.may_post {
                request_post_access_once();
                return Err(MediaError::InputUnavailable(NO_POST_ACCESS.to_owned()));
            }
            match event.detail {
                InputDetail::PointerMove { x, y } => {
                    if let Some(area) = captured_display_area() {
                        self.area = area;
                    }
                    self.last_position = self.point(x, y);
                    let (event_type, button) = match self.held {
                        Some(button @ CGMouseButton::Left) => {
                            (CGEventType::LeftMouseDragged, button)
                        }
                        Some(button @ CGMouseButton::Right) => {
                            (CGEventType::RightMouseDragged, button)
                        }
                        Some(button) => (CGEventType::OtherMouseDragged, button),
                        None => (CGEventType::MouseMoved, CGMouseButton::Left),
                    };
                    Self::post(CGEvent::new_mouse_event(
                        None,
                        event_type,
                        self.last_position,
                        button,
                    ))
                }
                InputDetail::Wheel { dx, dy } => Self::wheel(dx, dy),
                InputDetail::Press | InputDetail::Release => {
                    let pressed = matches!(event.detail, InputDetail::Press);
                    if event.logical >= POINTER_BUTTON_LOGICAL_BASE {
                        self.button(event.logical, pressed)
                    } else {
                        Self::key(event.logical, event.scancode, event.modifiers, pressed)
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
        #![allow(clippy::unwrap_used)]

        use super::*;

        /// The four-char code must be the one `CoreVideo` means by
        /// `kCVPixelFormatType_32BGRA`, or the stream would silently hand back
        /// a format the rest of the pipeline misreads.
        #[test]
        fn bgra_four_char_code_matches_core_video() {
            assert_eq!(PIXEL_FORMAT_32BGRA, 0x4247_5241);
        }

        /// Rows are copied without their padding, and a stride shorter than a
        /// row is refused rather than read past the end (ADR 0185: both the
        /// `CVPixelBuffer` and the `IOSurface` path go through here).
        #[test]
        fn packing_drops_the_row_padding_and_refuses_a_short_stride() {
            let (width, height, stride) = (2_usize, 2_usize, 12_usize);
            let source: Vec<u8> = (0..24).collect();
            // SAFETY: `source` is `height * stride` bytes and outlives the calls.
            let frame =
                unsafe { pack_bgra(source.as_ptr(), width, height, stride, Instant::now()) }
                    .unwrap();
            assert_eq!((frame.width, frame.height), (2, 2));
            assert_eq!(
                frame.data,
                [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]
            );
            // SAFETY: as above; the call returns before it reads anything.
            let short = unsafe { pack_bgra(source.as_ptr(), width, height, 7, Instant::now()) };
            assert!(short.is_err());
        }

        /// The capture itself, on the machine running the test. Ignored: it
        /// needs a window server and the Screen Recording permission. On a Mac
        /// without Metal this is the run that used to abort `WindowServer`
        /// (ADR 0185), so run it at the login screen, where nobody has a
        /// session to lose.
        #[test]
        #[ignore = "needs a screen and the Screen Recording permission"]
        fn the_screen_is_captured_and_captured_again() {
            for _ in 0..3 {
                let mut capturer = MacosCapturer::new();
                capturer.start(CaptureTarget::PrimaryDisplay).unwrap();
                let mut frames = 0;
                let until = Instant::now() + Duration::from_secs(4);
                while Instant::now() < until {
                    if let Some(frame) = capturer.next_frame().unwrap() {
                        assert!(frame.data.iter().any(|byte| *byte != 0 && *byte != u8::MAX));
                        frames += 1;
                    }
                }
                capturer.stop();
                println!("{frames} pictures");
                assert!(frames > 0);
            }
            #[cfg(feature = "audio-capture-screencapturekit")]
            assert_eq!(MacosAudioCapturer::new().start().is_ok(), has_metal());
        }

        /// A buffer in ScreenCaptureKit's own audio format — two planar
        /// float32 channels at 48 kHz, format flags 0x29 — is read, both
        /// channels in order. `CoreMedia` hands its list back only when asked
        /// with exactly the size it needs; while a larger list was passed,
        /// every buffer was refused and every Mac host sent silence
        /// (ADR 0156).
        #[cfg(feature = "audio-capture-screencapturekit")]
        #[test]
        fn a_screencapturekit_audio_buffer_is_read() {
            use objc2_core_media::{
                CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateWithPacketDescriptions,
                CMFormatDescription,
            };

            /// A two-buffer `AudioBufferList`: the C struct's trailing array,
            /// one element longer.
            #[repr(C)]
            struct TwoBuffers {
                list: AudioBufferList,
                #[allow(
                    dead_code,
                    reason = "read by CoreMedia through `list`'s trailing array"
                )]
                second: AudioBuffer,
            }
            const FRAMES: usize = 1024;

            let asbd = AudioStreamBasicDescription {
                mSampleRate: 48_000.0,
                mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagIsFloat
                    | objc2_core_audio_types::kAudioFormatFlagIsPacked
                    | kAudioFormatFlagIsNonInterleaved,
                mBytesPerPacket: 4,
                mFramesPerPacket: 1,
                mBytesPerFrame: 4,
                mChannelsPerFrame: 2,
                mBitsPerChannel: 32,
                mReserved: 0,
            };
            let mut format: *const CMFormatDescription = std::ptr::null();
            // SAFETY: every pointer is a local or null where null is allowed.
            let status = unsafe {
                CMAudioFormatDescriptionCreate(
                    None,
                    NonNull::from(&asbd),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    None,
                    NonNull::from(&mut format),
                )
            };
            assert_eq!(status, 0);
            // SAFETY: a +1 reference the create call just handed over.
            let format = unsafe { CFRetained::from_raw(NonNull::new(format.cast_mut()).unwrap()) };

            let mut sample: *mut CMSampleBuffer = std::ptr::null_mut();
            // SAFETY: as above; the data buffer is attached below.
            let status = unsafe {
                CMAudioSampleBufferCreateWithPacketDescriptions(
                    None,
                    None,
                    false,
                    None,
                    std::ptr::null_mut(),
                    &format,
                    isize::try_from(FRAMES).unwrap(),
                    CMTime::new(0, 48_000),
                    std::ptr::null(),
                    NonNull::from(&mut sample),
                )
            };
            assert_eq!(status, 0);
            // SAFETY: as above.
            let sample = unsafe { CFRetained::from_raw(NonNull::new(sample).unwrap()) };

            let mut left = vec![0.5_f32; FRAMES];
            let mut right = vec![-0.25_f32; FRAMES];
            let bytes = u32::try_from(FRAMES * 4).unwrap();
            let mut planar = TwoBuffers {
                list: AudioBufferList {
                    mNumberBuffers: 2,
                    mBuffers: [AudioBuffer {
                        mNumberChannels: 1,
                        mDataByteSize: bytes,
                        mData: left.as_mut_ptr().cast(),
                    }],
                },
                second: AudioBuffer {
                    mNumberChannels: 1,
                    mDataByteSize: bytes,
                    mData: right.as_mut_ptr().cast(),
                },
            };
            // SAFETY: `planar` is a two-buffer list over `left` and `right`,
            // which the call copies into a block buffer of its own.
            let status = unsafe {
                sample.set_data_buffer_from_audio_buffer_list(
                    None,
                    None,
                    0,
                    NonNull::from(&mut planar.list),
                )
            };
            assert_eq!(status, 0);

            let Some(audio) = extract_audio(&sample).unwrap() else {
                panic!("the buffer was not readable");
            };
            assert_eq!((audio.rate, audio.channels), (48_000, 2));
            assert_eq!(audio.samples.len(), FRAMES * 2);
            assert_eq!(&audio.samples[..4], &[0.5, -0.25, 0.5, -0.25]);
        }

        /// Named keys map to the `kVK_*` code the guest actually means,
        /// including the two spots Apple's naming inverts relative to the
        /// web (`Backspace` -> `kVK_Delete`, `Delete` ->
        /// `kVK_ForwardDelete`). Anything outside the table falls through to
        /// `key`'s Unicode path instead.
        #[test]
        fn named_keys_map_to_the_matching_virtual_key() {
            assert_eq!(named_key_vk(0x08), Some(0x33)); // Backspace -> kVK_Delete
            assert_eq!(named_key_vk(0x7f), Some(0x75)); // Delete -> kVK_ForwardDelete
            assert_eq!(named_key_vk(0x0d), Some(0x24)); // Enter -> kVK_Return
            assert_eq!(named_key_vk(0xe000), Some(0x7B)); // ArrowLeft
            assert_eq!(named_key_vk(0xe101), Some(0x7A)); // F1
            assert_eq!(named_key_vk(0xe114), Some(0x5A)); // F20, the last named one
            // A plain character code point is not a named key: `key` sends it
            // through `CGEventKeyboardSetUnicodeString` instead.
            assert_eq!(named_key_vk(u32::from(b'a')), None);
            // Insert and F21..F24 have no `kVK_` constant at all.
            assert_eq!(named_key_vk(0xe008), None);
            assert_eq!(named_key_vk(0xe115), None);
        }

        /// The real thing, against the real window server. `connect` cannot
        /// fail on a missing permission (reading the display size needs
        /// none), but posting the event can: skipped rather than failed when
        /// Accessibility is not granted to this test binary, the normal
        /// state for a run over SSH (matches this file's own
        /// `capture_produces_a_frame_when_screen_recording_is_granted`, one
        /// permission over from this one). Even when it runs, this only
        /// moves the pointer to the position it already has — read back from
        /// a fresh null `CGEvent`, which still carries the live HID location
        /// — so nothing visible happens (matches `capture::linux_x11`'s
        /// XTEST test).
        #[test]
        fn cgevent_injection_works_when_explicitly_enabled() {
            if std::env::var("LUMEPEER_TEST_CGEVENT").as_deref() != Ok("1") {
                return;
            }
            let mut injector = MacosInjector::connect().unwrap();
            assert_eq!(injector.capability(), InputCapability::Full);

            let probe = CGEvent::new(None).unwrap();
            let current = CGEvent::location(Some(&probe));
            #[allow(
                clippy::cast_possible_truncation,
                reason = "test-only: the u16::try_from right after already guards the range"
            )]
            let normalize = |value: f64, extent: f64| -> u16 {
                u16::try_from(((value / extent) * f64::from(POINTER_RANGE)) as i64)
                    .unwrap_or(u16::MAX)
            };
            let payload = InputEventPayload {
                logical: 0,
                scancode: 0,
                modifiers: 0,
                detail: InputDetail::PointerMove {
                    x: normalize(current.x - injector.area.origin.x, injector.area.size.width),
                    y: normalize(
                        current.y - injector.area.origin.y,
                        injector.area.size.height,
                    ),
                },
            };
            match injector.inject(&payload) {
                Ok(()) => {}
                Err(MediaError::InputUnavailable(reason)) => {
                    eprintln!(
                        "skipped: Accessibility is not granted to this test binary: {reason}"
                    );
                }
                Err(e) => panic!("injection failed for an unexpected reason: {e}"),
            }
        }

        /// The §18 matrix rows this backend can produce. Permission is the one
        /// that must never be reported as a generic failure.
        #[test]
        fn stream_errors_map_onto_the_error_matrix() {
            let info = |code| ErrorInfo {
                code,
                message: "test".to_owned(),
            };
            assert!(matches!(
                info(SC_ERROR_USER_DECLINED).into_media_error("x"),
                MediaError::PermissionDenied
            ));
            assert!(matches!(
                info(SC_ERROR_MISSING_ENTITLEMENTS).into_media_error("x"),
                MediaError::PermissionDenied
            ));
            for interrupted in [
                SC_ERROR_USER_STOPPED,
                SC_ERROR_SYSTEM_STOPPED,
                SC_ERROR_CONNECTION_INVALID,
                SC_ERROR_CONNECTION_INTERRUPTED,
            ] {
                assert!(matches!(
                    info(interrupted).into_media_error("x"),
                    MediaError::CaptureInterrupted(_)
                ));
            }
            assert!(matches!(
                info(-1).into_media_error("x"),
                MediaError::CaptureUnavailable(_)
            ));
        }

        /// An unchanged screen must yield `None`, not a duplicate frame
        /// (§11.1).
        #[test]
        fn an_identical_frame_is_not_published_twice() {
            let shared = Shared::new();
            let frame = || Frame {
                width: 2,
                height: 1,
                format: PixelFormat::Bgra8,
                timestamp_us: 0,
                data: vec![7; 8],
            };
            shared.publish(frame());
            assert!(shared.take_frame().is_some());
            shared.publish(frame());
            assert!(shared.take_frame().is_none(), "the screen did not change");

            let mut changed = frame();
            changed.data[0] = 9;
            shared.publish(changed);
            assert!(shared.take_frame().is_some());
        }

        /// The first stop reason wins and keeps being reported: a later,
        /// vaguer error must not paper over why the capture really died.
        #[test]
        fn the_first_stop_reason_is_the_one_reported() {
            let shared = Shared::new();
            assert!(shared.stop_reason().is_none());
            shared.record_stop("screen locked".to_owned());
            shared.record_stop("something else".to_owned());
            assert_eq!(shared.stop_reason().as_deref(), Some("screen locked"));
        }

        /// No frame may ever come out of a capturer that was never started —
        /// the "no capture without a viewer" rule of §19 phase 2 relies on it.
        #[test]
        fn nothing_is_produced_before_start() {
            let mut capturer = MacosCapturer::new();
            assert!(matches!(
                capturer.next_frame(),
                Err(MediaError::CaptureUnavailable(_))
            ));
        }

        /// `stop` is idempotent, including before any `start`.
        #[test]
        fn stop_is_idempotent() {
            let mut capturer = MacosCapturer::new();
            capturer.stop();
            capturer.stop();
            assert!(capturer.active.is_none());
        }

        /// The real thing, against the real window server. Skipped rather than
        /// failed when Screen Recording is not granted — which is the normal
        /// state for a test binary run over SSH, where macOS has no GUI session
        /// to show the prompt in. That skip is the point: the backend must
        /// report a clear `PermissionDenied` there, never capture anyway.
        #[test]
        fn capture_produces_a_frame_when_screen_recording_is_granted() {
            let mut capturer = MacosCapturer::new();
            match capturer.start(CaptureTarget::PrimaryDisplay) {
                Ok(()) => {}
                Err(MediaError::PermissionDenied) => {
                    eprintln!("skipped: Screen Recording is not granted to this test binary");
                    return;
                }
                Err(MediaError::CaptureUnavailable(reason)) => {
                    eprintln!("skipped: no usable ScreenCaptureKit session here: {reason}");
                    return;
                }
                Err(e) => panic!("capture failed for an unexpected reason: {e}"),
            }

            // The stream is asynchronous: the first frame arrives on the
            // dispatch queue a moment after `start` returns.
            let mut frame = None;
            for _ in 0..50 {
                match capturer.next_frame() {
                    Ok(Some(f)) => {
                        frame = Some(f);
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => panic!("capture failed on a live display: {e}"),
                }
            }
            let Some(frame) = frame else {
                panic!("a live stream must produce a frame within 2.5s");
            };

            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!((frame.width % 2, frame.height % 2), (0, 0));
            assert_eq!(frame.format, PixelFormat::Nv12);
            assert_eq!(
                frame.data.len(),
                (frame.width as usize) * (frame.height as usize) * 3 / 2
            );

            capturer.stop();
            assert!(capturer.next_frame().is_err());
        }

        #[test]
        fn cursor_sizes_round_up_to_whole_pixels_and_hotspots_stay_inside() {
            assert_eq!(whole_points(28.0), Some(28));
            assert_eq!(whole_points(27.25), Some(28));
            assert_eq!(whole_points(0.0), None);
            assert_eq!(whole_points(-4.0), None);
            assert_eq!(whole_points(f64::NAN), None);
            assert_eq!(whole_points(1e9), None);

            assert_eq!(hotspot_pixel(5.0, 28), 5);
            assert_eq!(hotspot_pixel(4.6, 28), 5);
            assert_eq!(hotspot_pixel(-1.0, 28), 0);
            assert_eq!(hotspot_pixel(40.0, 28), 27);
            assert_eq!(hotspot_pixel(f64::INFINITY, 28), 0);
        }

        /// The cursor goes in with its hotspot on the pointer, blended as
        /// premultiplied BGRA, and a cursor hanging off any edge is clipped
        /// rather than wrapped onto the next row or written past the end.
        #[test]
        fn the_cursor_is_composited_at_its_hotspot_and_clipped() {
            let (width, height) = (4_u32, 3_u32);
            let grey = [100_u8, 100, 100, 255];
            let picture = || grey.repeat((width * height) as usize);
            let pixel = |data: &[u8], x: u32, y: u32| {
                let at = ((y * width + x) * 4) as usize;
                [data[at], data[at + 1], data[at + 2], data[at + 3]]
            };
            // 2x2: opaque white, half-covering black, transparent, opaque red.
            let shape = cursor_shape(
                2,
                2,
                1,
                1,
                vec![255, 255, 255, 255, 0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 255, 255],
            )
            .unwrap();

            let mut data = picture();
            composite_cursor(&mut data, width, height, (2, 1), &shape);
            assert_eq!(pixel(&data, 1, 0), [255, 255, 255, 255]);
            assert_eq!(pixel(&data, 2, 0), [49, 49, 49, 255]);
            assert_eq!(pixel(&data, 1, 1), grey);
            assert_eq!(pixel(&data, 2, 1), [0, 0, 255, 255]);
            assert_eq!(pixel(&data, 3, 1), grey);
            assert_eq!(pixel(&data, 0, 0), grey);

            // Hotspot on the top-left pixel: only the shape's bottom-right
            // quarter lands, at (0, 0).
            let mut data = picture();
            composite_cursor(&mut data, width, height, (0, 0), &shape);
            let mut expected = picture();
            expected[..4].copy_from_slice(&[0, 0, 255, 255]);
            assert_eq!(data, expected);

            // Hotspot past the bottom-right corner: only (3, 2) is touched.
            let mut data = picture();
            composite_cursor(&mut data, width, height, (4, 3), &shape);
            assert_eq!(pixel(&data, 3, 2), [255, 255, 255, 255]);
            assert_eq!(data[..data.len() - 4], picture()[..data.len() - 4]);

            // Entirely off the picture: nothing changes.
            let mut data = picture();
            composite_cursor(&mut data, width, height, (-10, 50), &shape);
            assert_eq!(data, picture());
        }

        /// ADR 0157: over an NV12 picture the cursor lands where it does over
        /// a BGRA one — opaque white is video-range white with neutral
        /// chroma, a transparent pixel changes nothing, half-covering black
        /// halves the luma — and nothing off the picture is written.
        #[test]
        fn the_cursor_is_composited_into_nv12_at_its_hotspot() {
            let (width, height) = (4_u32, 4_u32);
            let grey = |w: u32, h: u32| {
                let mut data = vec![120_u8; (w * h) as usize];
                data.extend(vec![128_u8; (w * (h / 2)) as usize]);
                data
            };
            // 2x2: opaque white, half-covering black, transparent, transparent.
            let shape = cursor_shape(
                2,
                2,
                0,
                0,
                vec![255, 255, 255, 255, 0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 0, 0],
            )
            .unwrap();

            let mut data = grey(width, height);
            composite_cursor_nv12(&mut data, width, height, (2, 2), &shape);
            let luma = |x: u32, y: u32| data[(y * width + x) as usize];
            assert_eq!(luma(2, 2), 235, "opaque white");
            // 16 * 128 / 255 of the cursor over 120 * 127 / 255 of the grey.
            assert_eq!(luma(3, 2), 8 + 59, "half black");
            assert_eq!(luma(2, 3), 120, "transparent");
            assert_eq!(luma(1, 1), 120, "off the cursor");
            // Chroma of the block at (1, 1) — white and black are both
            // neutral, so it stays neutral.
            let chroma = &data[(width * height) as usize..];
            let at = (width + 2) as usize;
            assert!((126..=130).contains(&chroma[at]), "U {}", chroma[at]);
            assert!(
                (126..=130).contains(&chroma[at + 1]),
                "V {}",
                chroma[at + 1]
            );

            // Hanging off the bottom-right corner: only (3, 3) is touched.
            let mut data = grey(width, height);
            composite_cursor_nv12(&mut data, width, height, (3, 3), &shape);
            assert_eq!(data[(3 * width + 3) as usize], 235);
            let mut untouched = grey(width, height);
            untouched[(3 * width + 3) as usize] = 235;
            assert_eq!(
                data[..(width * height) as usize],
                untouched[..(width * height) as usize]
            );

            // Entirely off the picture: nothing changes.
            let mut data = grey(width, height);
            composite_cursor_nv12(&mut data, width, height, (-10, 50), &shape);
            assert_eq!(data, grey(width, height));
        }

        /// The cursor on screen, drawn the way the guest will draw it: at its
        /// size in points, upright, with something drawn at the hotspot — the
        /// arrow's tip, the I-beam's middle, the hand's fingertip. A bitmap
        /// filled upside down (Core Graphics counts rows from the bottom)
        /// would put the arrow's tip in the far corner and leave its hotspot
        /// on nothing. The system cursor rather than `arrowCursor`, which
        /// answers nil in a process with no `NSApplication`; skipped where
        /// no cursor is readable at all (see `read_system_cursor`).
        #[test]
        fn the_cursor_is_drawn_upright_at_its_size_in_points() {
            #[allow(deprecated, reason = "the call under test")]
            let Some(cursor) = NSCursor::currentSystemCursor() else {
                eprintln!("skipped: no system cursor readable from this process");
                return;
            };
            let size = cursor.image().size();
            let Some(shape) = rasterize_cursor(&cursor, 1.0) else {
                panic!("the system cursor is not drawable");
            };

            assert_eq!(Some(shape.width), whole_points(size.width));
            assert_eq!(Some(shape.height), whole_points(size.height));
            assert!(shape.hotspot_x < shape.width && shape.hotspot_y < shape.height);

            let alpha = |x: u16, y: u16| {
                shape.rgba[(usize::from(y) * usize::from(shape.width) + usize::from(x)) * 4 + 3]
            };
            let (hx, hy) = (shape.hotspot_x, shape.hotspot_y);
            let near_tip = (hy.saturating_sub(1)..=(hy + 1).min(shape.height - 1)).any(|y| {
                (hx.saturating_sub(1)..=(hx + 1).min(shape.width - 1)).any(|x| alpha(x, y) > 0)
            });
            let art: String = (0..shape.height)
                .map(|y| {
                    (0..shape.width)
                        .map(|x| if alpha(x, y) > 127 { '#' } else { '.' })
                        .chain(std::iter::once('\n'))
                        .collect::<String>()
                })
                .collect();
            eprintln!(
                "{}x{} hotspot ({hx}, {hy}):\n{art}",
                shape.width, shape.height
            );
            assert!(near_tip, "nothing is drawn at the hotspot ({hx}, {hy})");
            let Some(top) = (0..shape.height).find(|&y| (0..shape.width).any(|x| alpha(x, y) > 0))
            else {
                panic!("the cursor draws nothing");
            };
            assert!(
                top <= hy,
                "the first drawn row is {top}, below the hotspot row {hy}: upside down"
            );
        }

        /// The thread reads whatever cursor is on screen and numbers it once,
        /// not once per read. Skipped where this process cannot reach a
        /// window server's cursor at all, which is the answer a future macOS
        /// gives too (see `read_system_cursor`).
        #[test]
        fn the_watcher_numbers_a_cursor_once_however_often_it_reads_it() {
            if read_system_cursor().is_none() {
                eprintln!("skipped: no system cursor readable from this process");
                return;
            }
            let watcher = CursorWatcher::spawn();
            let mut first = None;
            for _ in 0..30 {
                first = watcher.newer_than(None);
                if first.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let Some((seq, shape)) = first else {
                panic!("the watcher did not read the cursor within 1.5s");
            };
            assert!(shape.width > 0 && shape.height > 0);
            // Several reads later, the same cursor is still the same number.
            std::thread::sleep(CURSOR_POLL_INTERVAL * 3);
            if let Some((later, again)) = watcher.newer_than(Some(seq)) {
                assert_ne!(again, shape, "an unchanged cursor got a new number {later}");
            }
        }

        /// The real thing, against the real window server. Skipped rather
        /// than failed when Screen Recording is not granted, for the same
        /// reason `capture_produces_a_frame_when_screen_recording_is_granted`
        /// skips: `SCShareableContent` is what raises the TCC prompt in the
        /// first place, and a test binary run over SSH has no GUI session to
        /// show one in.
        #[test]
        fn attached_monitors_info_reports_at_least_one_sized_display() {
            let monitors = match MacosCapturer::attached_monitors_info() {
                Ok(monitors) => monitors,
                Err(MediaError::PermissionDenied) => {
                    eprintln!("skipped: Screen Recording is not granted to this test binary");
                    return;
                }
                Err(e) => panic!("enumeration failed for an unexpected reason: {e}"),
            };
            assert!(
                !monitors.is_empty(),
                "a live desktop has at least one display"
            );
            assert_eq!(
                monitors.iter().filter(|m| m.primary).count(),
                1,
                "exactly one entry must carry primary"
            );
            for monitor in &monitors {
                assert!(monitor.width > 0 && monitor.height > 0);
            }
            // `id` is the enumeration index, and `select_display` matches
            // `CaptureTarget::Display` against it the same way (falling back
            // to position when no `displayID` matches) — the two orders must
            // not drift apart.
            for (index, monitor) in monitors.iter().enumerate() {
                assert_eq!(monitor.id, u32::try_from(index).unwrap());
            }
        }
    }
}

/// The stub this file carries on every target the `capture-screencapturekit`
/// feature is not built for, so the type exists unconditionally on macOS and
/// `cargo build --workspace` needs no platform SDK.
#[cfg(not(all(target_os = "macos", feature = "capture-screencapturekit")))]
mod unavailable {
    use lumepeer_core::protocol::InputEventPayload;

    use crate::capture::{CaptureTarget, Frame, InputCapability, InputInjector, ScreenCapturer};
    use crate::error::{MediaError, Result};

    /// `ScreenCaptureKit` capturer, not built in.
    #[derive(Debug, Default)]
    pub struct MacosCapturer {
        _private: (),
    }

    impl MacosCapturer {
        /// Creates a capturer that refuses to start.
        #[must_use]
        pub const fn new() -> Self {
            Self { _private: () }
        }

        /// Not built in: the stub cannot enumerate anything (ADR 0028).
        ///
        /// # Errors
        /// Always [`MediaError::CaptureUnavailable`].
        pub fn attached_monitors_info() -> Result<Vec<crate::capture::HostMonitor>> {
            Err(MediaError::CaptureUnavailable(
                "macOS capture needs the `capture-screencapturekit` feature".to_owned(),
            ))
        }
    }

    impl ScreenCapturer for MacosCapturer {
        fn start(&mut self, _target: CaptureTarget) -> Result<()> {
            Err(MediaError::CaptureUnavailable(
                "macOS capture needs the `capture-screencapturekit` feature".to_owned(),
            ))
        }

        fn next_frame(&mut self) -> Result<Option<Frame>> {
            Err(MediaError::CaptureUnavailable(
                "macOS capture needs the `capture-screencapturekit` feature".to_owned(),
            ))
        }

        fn stop(&mut self) {}

        fn input_capability(&self) -> InputCapability {
            InputCapability::Full
        }
    }

    /// `CGEvent` injector, not built in.
    #[derive(Debug, Default)]
    pub struct MacosInjector {
        _private: (),
    }

    impl MacosInjector {
        /// Refuses: rebuild with `capture-screencapturekit` to get real
        /// injection.
        ///
        /// # Errors
        /// Always.
        pub fn connect() -> Result<Self> {
            Err(MediaError::InputUnavailable(
                "macOS input injection needs the `capture-screencapturekit` feature".to_owned(),
            ))
        }
    }

    impl InputInjector for MacosInjector {
        fn inject(&mut self, _event: &InputEventPayload) -> Result<()> {
            Err(MediaError::InputUnavailable(
                "macOS input injection needs the `capture-screencapturekit` feature".to_owned(),
            ))
        }

        fn capability(&self) -> InputCapability {
            InputCapability::Full
        }
    }
}
