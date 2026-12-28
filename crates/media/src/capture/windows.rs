//! Windows capture (design doc §11, §5.1, §18; ADR 0012).
//!
//! DXGI Desktop Duplication (`IDXGIOutputDuplication`), not
//! Windows.Graphics.Capture and not the `scap` crate. Desktop Duplication is
//! the one Windows capture API whose shape already matches the
//! [`ScreenCapturer`] contract instead of having to be bent into it:
//!
//! - `AcquireNextFrame` is a synchronous poll with a timeout, so
//!   [`ScreenCapturer::next_frame`] needs no `WinRT` dispatcher, no callback
//!   thread and no frame-pool bookkeeping.
//! - `DXGI_ERROR_ACCESS_LOST` is documented as the error for a desktop
//!   switch, a session lock or a mode change, which is §18's capture
//!   interruption verbatim (see [`MediaError::CaptureInterrupted`] and, for
//!   the secure-desktop case specifically,
//!   [`MediaError::SecureDesktopActive`] — `docs/bugs/11-uac-degradation.md`).
//!   Nothing has to infer an interruption from a timeout or a silent stream.
//! - Adapter/output enumeration is native to DXGI, so
//!   [`CaptureTarget::Display`] is a real monitor index rather than a
//!   platform-specific handle, and the primary display is the output whose
//!   desktop rectangle starts at the virtual-screen origin.
//!
//! What Desktop Duplication does *not* give away for free is §11.1's "return
//! `None` when the frame is identical to the previous one". Neither
//! `LastPresentTime` nor the dirty-rect metadata means "the pixels changed" —
//! both only mean "something was repainted", and on a real desktop that is
//! routinely true of a screen that ends up byte-identical. So this backend
//! takes the cheap OS signal as a first filter and then hashes the frame the
//! way the X11 backend does, which is the only thing that answers the actual
//! question (ADR 0012).
//!
//! Frames arrive as `DXGI_FORMAT_B8G8R8A8_UNORM` GPU textures, which is
//! [`PixelFormat::Bgra8`] — the same format the X11 backend produces and the
//! one `encode::windows`/`encode::software` already consume, so nothing on the
//! encoder side changes.
//!
//! Like `encode::software`, the implementation is kept as an inline module so
//! the file list of §6 stays exact. It is gated on the `capture-windows`
//! feature rather than on `target_os` alone: `cargo build --workspace` keeps
//! building the stub below and pulls in none of the Direct3D 11/DXGI bindings
//! (ADR 0012).

#[cfg(feature = "encode-mf-zero-copy")]
pub use dxgi::GpuTexture;
#[cfg(feature = "capture-windows")]
pub use dxgi::{WindowsCapturer, WindowsInjector, onto_virtual_desktop};
#[cfg(all(test, feature = "encode-mf-zero-copy"))]
pub(crate) use dxgi::{gpu_test_frame, gpu_test_frame_of};
#[cfg(not(feature = "capture-windows"))]
pub use stub::{WindowsCapturer, WindowsInjector};

/// DXGI Desktop Duplication capture, plus `SendInput` injection (§11, §18;
/// ADR 0012).
///
/// The fourth place in the crate that needs `unsafe`, after `decode::shm`
/// (ADR 0005), `decode::windows_sandbox` (ADR 0007) and `encode::windows`
/// (ADR 0011): every `IDXGIOutputDuplication`/`ID3D11Device` call in the
/// `windows` crate's Direct3D 11 and DXGI bindings is `unsafe fn` because it
/// crosses into COM, and `SendInput` (below, `WindowsInjector`) is `unsafe`
/// for the same FFI reason even though it touches no COM interface. Each
/// `unsafe` block in this module carries a `SAFETY:` note, as §21 requires.
#[cfg(feature = "capture-windows")]
#[allow(
    unsafe_code,
    reason = "DXGI Desktop Duplication is COM and SendInput is raw FFI; every IDXGIOutputDuplication/ID3D11Device call in the `windows` crate is `unsafe fn`. See ADR 0012."
)]
pub(super) mod dxgi {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use lumepeer_core::constants::{ENCODE_DEFAULT_FPS, SECURE_DESKTOP_RECOVERY_BACKOFF_MS};
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, E_INVALIDARG, HMODULE};
    #[cfg(all(test, feature = "encode-mf-zero-copy"))]
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    #[cfg(feature = "encode-mf-zero-copy")]
    use windows::Win32::Graphics::Direct3D::Fxc::{
        D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile,
    };
    #[cfg(feature = "encode-mf-zero-copy")]
    use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
    #[cfg(feature = "encode-mf-zero-copy")]
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_BUFFER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE,
        D3D11_VIEWPORT, ID3D11Buffer, ID3D11DepthStencilView, ID3D11Multithread, ID3D11PixelShader,
        ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11VertexShader,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
        ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    #[cfg(feature = "encode-mf-zero-copy")]
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90,
        DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, DXGI_ERROR_NOT_FOUND,
        DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT,
        DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
        DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIFactory1,
        IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CDS_TEST, CDS_TYPE, ChangeDisplaySettingsExW,
        CreateCompatibleDC, CreateDCW, CreateDIBSection, DEVMODEW, DIB_RGB_COLORS,
        DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, DeleteDC,
        DeleteObject, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW,
        SRCCOPY, SelectObject,
    };
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayout, GetLastInputInfo, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
        KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        KEYEVENTF_UNICODE, LASTINPUTINFO, MAPVK_VK_TO_VSC, MAPVK_VK_TO_VSC_EX, MOUSE_EVENT_FLAGS,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
        MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyExW, MapVirtualKeyW, SendInput, ToUnicodeEx,
        VIRTUAL_KEY, VK_ADD, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DECIMAL, VK_DELETE,
        VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT,
        VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_MULTIPLY, VK_NEXT, VK_NUMLOCK, VK_NUMPAD0,
        VK_NUMPAD9, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7,
        VK_OEM_102, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR,
        VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SHIFT,
        VK_SNAPSHOT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP, VkKeyScanExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXSCREEN,
        SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    use windows::core::{Interface as _, PCWSTR, PWSTR};

    use lumepeer_core::protocol::{
        CursorShapeData, InputDetail, InputEventPayload, MODIFIER_SHIFT,
        POINTER_BUTTON_LOGICAL_BASE, is_chord, names_a_key,
    };

    use lumepeer_core::constants::{
        KEEP_AWAKE_MAX_IDLE_MS, KEEP_AWAKE_MIN_IDLE_MS, MAX_CURSOR_SHAPE_PIXELS,
    };

    #[cfg(feature = "encode-mf-zero-copy")]
    use crate::capture::windows_hdr::{self, ToSdr};
    use crate::capture::windows_virtual::{self, Progress, WindowsVirtualDisplay};
    use crate::capture::{
        CaptureTarget, Frame, InputCapability, InputInjector, PixelFormat, ScreenCapturer,
        VirtualDisplaySpec, VirtualDisplayState, cursor_shape as bounded_cursor_shape,
    };
    use crate::error::{MediaError, Result};

    /// Bytes per pixel of `DXGI_FORMAT_B8G8R8A8_UNORM`, the only format
    /// Desktop Duplication hands back for the desktop image.
    const BYTES_PER_PIXEL: usize = 4;

    /// Milliseconds in a second, for turning [`ENCODE_DEFAULT_FPS`] into the
    /// `AcquireNextFrame` timeout.
    const MILLIS_PER_SEC: u32 = 1_000;

    /// How long one [`ScreenCapturer::next_frame`] waits for the compositor to
    /// present something new before reporting "nothing changed".
    ///
    /// One frame interval at §14's [`ENCODE_DEFAULT_FPS`]: long enough that a
    /// caller polling at the encoder's own rate does not spin, short enough
    /// that a `stop()` from a revoke is never more than a frame away. Unlike
    /// X11's `GetImage`, Desktop Duplication has a frame clock of its own, so
    /// this is a real wait rather than a poll interval.
    fn acquire_timeout_ms() -> u32 {
        MILLIS_PER_SEC / u32::from(ENCODE_DEFAULT_FPS.max(1))
    }

    /// One GDI `BitBlt` of the monitor named by a DXGI `DeviceName`
    /// (`\\.\DISPLAY1` and friends) into a tightly packed BGRA8 buffer.
    ///
    /// This is the "give a freshly attached viewer something real" path: it
    /// reads whatever is on screen right now, with no dependence on presents,
    /// which is exactly what Desktop Duplication cannot do before its first
    /// real one. It runs once per duplication, on the frame clock, so the
    /// extra copy is amortized to nothing.
    ///
    /// # Errors
    /// [`MediaError::CaptureInterrupted`] if any GDI step fails; the encode
    /// loop treats that like any other capture error and retries from a
    /// fresh duplication.
    fn gdi_snapshot(device_name: &[u16; 32], width: i32, height: i32) -> Result<Vec<u8>> {
        // SAFETY: every call below takes plain values or owns what it
        // creates; the DCs and bitmap are released on every exit path via
        // `DeleteDC`/`DeleteObject`, and `SelectObject`'s return value is
        // deliberately left selected — the DC dies immediately afterwards.
        unsafe {
            let dc = CreateDCW(
                PCWSTR::null(),
                PCWSTR(device_name.as_ptr()),
                PCWSTR::null(),
                None,
            );
            if dc.is_invalid() {
                return Err(MediaError::CaptureInterrupted(
                    "GDI could not open a DC for this display".to_owned(),
                ));
            }

            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>())
                        .unwrap_or(u32::MAX),
                    biWidth: width,
                    // A negative height asks for top-down rows, which is the
                    // order both Desktop Duplication and the wire format use;
                    // bottom-up GDI order would ship the picture flipped.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let section = CreateDIBSection(
                Some(dc),
                core::ptr::from_ref(&bi),
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )
            .map_err(|e| MediaError::CaptureInterrupted(format!("CreateDIBSection failed: {e}")))?;
            let memory_dc = CreateCompatibleDC(Some(dc));
            let old = SelectObject(memory_dc, section.into());

            let blitted = BitBlt(memory_dc, 0, 0, width, height, Some(dc), 0, 0, SRCCOPY).is_ok();

            let bytes = usize::try_from(width).unwrap_or(0)
                * usize::try_from(height).unwrap_or(0)
                * BYTES_PER_PIXEL;
            let data = if blitted && !bits.is_null() {
                Some(std::slice::from_raw_parts(bits.cast::<u8>(), bytes).to_vec())
            } else {
                None
            };

            SelectObject(memory_dc, old);
            let _ = DeleteObject(section.into());
            let _ = DeleteDC(memory_dc);
            let _ = DeleteDC(dc);

            match data {
                Some(data) => Ok(data),
                None => Err(MediaError::CaptureInterrupted(
                    "the GDI snapshot BitBlt failed".to_owned(),
                )),
            }
        }
    }

    /// One attached monitor, with the adapter that drives it.
    ///
    /// The device handed to `DuplicateOutput` has to live on the same adapter
    /// as the output, so the two are kept together rather than looked up
    /// separately.
    struct Monitor {
        adapter: IDXGIAdapter1,
        output: IDXGIOutput,
        desc: DXGI_OUTPUT_DESC,
    }

    impl Monitor {
        /// Whether this is the OS's primary display.
        ///
        /// In virtual-screen coordinates the primary monitor's upper-left
        /// corner is always the origin (MSDN, "Multiple Display Monitors"), so
        /// this needs no `GetMonitorInfoW` round trip and no
        /// `Win32_UI_WindowsAndMessaging` bindings.
        fn is_primary(&self) -> bool {
            self.desc.DesktopCoordinates.left == 0 && self.desc.DesktopCoordinates.top == 0
        }

        fn width(&self) -> i32 {
            self.desc.DesktopCoordinates.right - self.desc.DesktopCoordinates.left
        }

        fn height(&self) -> i32 {
            self.desc.DesktopCoordinates.bottom - self.desc.DesktopCoordinates.top
        }
    }

    // The COM state is not printable and must never be logged; only the
    // geometry matters for logs, exactly as `encode::windows` treats the
    // transform.
    impl std::fmt::Debug for Monitor {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Monitor")
                .field("primary", &self.is_primary())
                .field("width", &self.width())
                .field("height", &self.height())
                .finish_non_exhaustive()
        }
    }

    /// A rectangle in virtual-screen pixels: `left, top, right, bottom`.
    type DesktopRect = (i32, i32, i32, i32);

    /// Where on the desktop the monitor this process last opened a
    /// duplication of sits (ADR 0162).
    ///
    /// A guest normalizes its pointer against the picture, and the picture is
    /// whichever monitor it picked. The injectors mapped every position onto
    /// the primary monitor whatever the picture showed, so a guest that
    /// switched to a second screen moved the host's cursor about on the first.
    /// `None` until a duplication opens, when a position maps onto the primary
    /// monitor — the one a session's first picture shows.
    static CAPTURED_MONITOR: std::sync::Mutex<Option<DesktopRect>> = std::sync::Mutex::new(None);

    /// A pointer position normalized over the captured monitor (§9.1), as
    /// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` reads one: normalized
    /// over the whole virtual desktop (ADR 0162).
    ///
    /// Done in the process that captures, because that is the one that knows
    /// which monitor the guest is looking at: the injector that performs the
    /// move may be another process altogether (ADR 0114).
    pub fn onto_virtual_desktop(x: u16, y: u16) -> (u16, u16) {
        let monitor = CAPTURED_MONITOR
            .lock()
            .ok()
            .and_then(|captured| *captured)
            .unwrap_or_else(primary_rect);
        normalize_onto(x, y, monitor, virtual_screen())
    }

    /// The primary monitor: its upper-left corner is the virtual screen's
    /// origin (see [`Monitor::is_primary`]).
    fn primary_rect() -> DesktopRect {
        // SAFETY: `GetSystemMetrics` takes an index by value and returns an
        // `i32`; it borrows nothing and answers 0 for an index it does not
        // know.
        let (width, height) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        (0, 0, width, height)
    }

    /// The bounding rectangle of every monitor, which is what
    /// `MOUSEEVENTF_VIRTUALDESK` normalizes over.
    fn virtual_screen() -> DesktopRect {
        // SAFETY: as `primary_rect`.
        let (left, top, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        (
            left,
            top,
            left.saturating_add(width),
            top.saturating_add(height),
        )
    }

    /// The pure half of [`onto_virtual_desktop`]: the pixel `x`/`y` names on
    /// `monitor`, normalized over `desktop`.
    fn normalize_onto(x: u16, y: u16, monitor: DesktopRect, desktop: DesktopRect) -> (u16, u16) {
        let axis = |value: u16, (low, high): (i32, i32), (desk_low, desk_high): (i32, i32)| {
            let span = (high - low).max(1);
            let pixel = low + i32::from(value) * (span - 1) / ABSOLUTE_RANGE;
            let desk_span = i64::from((desk_high - desk_low).max(2) - 1);
            // Rounded up, so reading it back the way `absolute_pixels` does,
            // rounding down, names the same pixel.
            let normalized = (i64::from(pixel - desk_low) * i64::from(ABSOLUTE_RANGE) + desk_span
                - 1)
                / desk_span;
            u16::try_from(normalized.clamp(0, i64::from(ABSOLUTE_RANGE))).unwrap_or(u16::MAX)
        };
        (
            axis(x, (monitor.0, monitor.2), (desktop.0, desktop.2)),
            axis(y, (monitor.1, monitor.3), (desktop.1, desktop.3)),
        )
    }

    /// Every monitor currently attached to the desktop, in DXGI enumeration
    /// order: adapter 0's outputs first, then adapter 1's, and so on. That
    /// order is what [`CaptureTarget::Display`] indexes into.
    ///
    /// Outputs that are not attached to the desktop are skipped rather than
    /// counted: they cannot be duplicated, so leaving them in would make
    /// `Display(n)` name a display the host cannot see.
    fn attached_monitors() -> Result<Vec<Monitor>> {
        // SAFETY: CreateDXGIFactory1 is a plain dxgi.dll export that returns
        // an owned interface pointer of the requested type on success. It
        // needs no COM apartment of its own, which is why this module - unlike
        // `encode::windows`, which drives Media Foundation - never calls
        // CoInitializeEx and so cannot disturb the apartment of a caller that
        // already joined one.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|e| {
            MediaError::CaptureUnavailable(format!("CreateDXGIFactory1 failed: {e}"))
        })?;

        let mut monitors = Vec::new();
        for adapter_index in 0.. {
            // SAFETY: EnumAdapters1 either yields an owned IDXGIAdapter1 or
            // reports DXGI_ERROR_NOT_FOUND once the index runs past the last
            // adapter; it reads nothing this side owns.
            let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
                Ok(adapter) => adapter,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(MediaError::CaptureUnavailable(format!(
                        "enumerating display adapters failed: {e}"
                    )));
                }
            };

            for output_index in 0.. {
                // SAFETY: as EnumAdapters1 above, for this adapter's outputs.
                let output = match unsafe { adapter.EnumOutputs(output_index) } {
                    Ok(output) => output,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => {
                        return Err(MediaError::CaptureUnavailable(format!(
                            "enumerating displays failed: {e}"
                        )));
                    }
                };
                // SAFETY: GetDesc writes the output's description into a
                // plain `#[repr(C)]` struct it returns by value.
                let desc = unsafe { output.GetDesc() }.map_err(|e| {
                    MediaError::CaptureUnavailable(format!(
                        "reading a display's geometry failed: {e}"
                    ))
                })?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                monitors.push(Monitor {
                    adapter: adapter.clone(),
                    output,
                    desc,
                });
            }
        }
        Ok(monitors)
    }

    /// [`crate::capture::host_monitors`] of `monitors`, in their order.
    fn host_monitors(monitors: &[Monitor]) -> Vec<crate::capture::HostMonitor> {
        monitors
            .iter()
            .enumerate()
            .map(|(index, monitor)| {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "enumeration index, far below u32::MAX"
                )]
                crate::capture::HostMonitor {
                    id: index as u32,
                    // DesktopCoordinates are i32 RECT edges; a monitor
                    // rectangle is non-degenerate, and saturating on the
                    // subtraction keeps a broken driver report a zero
                    // size instead of a wrapped one.
                    width: u32::try_from(
                        monitor
                            .desc
                            .DesktopCoordinates
                            .right
                            .saturating_sub(monitor.desc.DesktopCoordinates.left),
                    )
                    .unwrap_or(0),
                    height: u32::try_from(
                        monitor
                            .desc
                            .DesktopCoordinates
                            .bottom
                            .saturating_sub(monitor.desc.DesktopCoordinates.top),
                    )
                    .unwrap_or(0),
                    primary: monitor.is_primary(),
                }
            })
            .collect()
    }

    /// Picks the monitor `target` names out of `monitors`.
    fn select(monitors: Vec<Monitor>, target: CaptureTarget) -> Result<Monitor> {
        let index = match target {
            // Falling back to the first attached monitor keeps a host whose
            // desktop origin is not where Windows says it is capturing
            // something real instead of refusing the session outright.
            CaptureTarget::PrimaryDisplay => {
                monitors.iter().position(Monitor::is_primary).unwrap_or(0)
            }
            CaptureTarget::Display(n) => usize::try_from(n).map_err(|_| {
                MediaError::CaptureUnavailable(format!("display index {n} is out of range"))
            })?,
        };
        let count = monitors.len();
        monitors.into_iter().nth(index).ok_or_else(|| {
            MediaError::CaptureUnavailable(format!(
                "no display {index}: this host has {count} attached display(s)"
            ))
        })
    }

    /// CPU-readable copy target, kept across frames so a steady-state capture
    /// allocates nothing on the GPU per frame.
    struct Staging {
        texture: ID3D11Texture2D,
        width: u32,
        height: u32,
    }

    /// What one `AcquireNextFrame` came back with.
    enum Acquired {
        /// Nothing was presented within the wait.
        Nothing,
        /// A present, and the frame it made — `None` when it carried nothing
        /// to send (§11.1).
        Present(Option<Frame>),
    }

    /// A live duplication of one monitor.
    struct Active {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        staging: Staging,
        /// Whether this device may hand frames out as GPU textures at all
        /// (ADR 0073): false when Direct3D refused the multithread protection
        /// that sharing the immediate context with the encoder depends on.
        #[cfg(feature = "encode-mf-zero-copy")]
        gpu_ready: bool,
        /// The texture the previous GPU frame was handed out in, reused for
        /// the next one as soon as nothing downstream still holds it — a
        /// steady-state zero-copy session then allocates nothing per frame,
        /// exactly as [`Staging`] does for the readback path.
        #[cfg(feature = "encode-mf-zero-copy")]
        last_gpu: Option<std::sync::Arc<GpuTexture>>,
        /// What reduces this device's GPU frames on the GPU (ADR 0139), held
        /// here and only weakly by the frames, so it ends with the capture.
        /// `None` on a device with no video processing.
        #[cfg(feature = "encode-mf-zero-copy")]
        scaler: Option<std::sync::Arc<GpuScaler>>,
        /// What brings a desktop in HDR back to the eight bits the rest of
        /// the capture works in (ADR 0205). `None` on any other desktop.
        #[cfg(feature = "encode-mf-zero-copy")]
        hdr: Option<ToSdr>,
        /// Hash of the last frame handed out, so a screen that was repainted
        /// without actually changing yields `None` instead of a duplicate
        /// (§11.1), exactly as the X11 backend does it.
        last_hash: Option<[u8; 32]>,
        /// The last cursor bitmap Desktop Duplication reported, kept across
        /// frames because a shape update is only reported when it changes,
        /// not on every acquire (MSDN, `PointerShapeBufferSize`).
        pointer_shape: Option<PointerShape>,
        /// Bumped each time Desktop Duplication reports a *new* bitmap.
        ///
        /// The DXGI reply carries no identity for a shape, so this stands in
        /// for one: [`ScreenCapturer::cursor_shape`] answers "unchanged" by
        /// comparing this against what it last handed out, rather than by
        /// comparing up to `MAX_CURSOR_SHAPE_PIXELS` of pixels every frame.
        pointer_shape_seq: u64,
        /// `pointer_shape_seq` of the shape already sent to the guest.
        reported_shape_seq: Option<u64>,
        /// Whether the cursor is drawn into the frames this backend produces.
        /// Turned off when the guest has said it will draw the cursor itself
        /// (§11; `FEATURE_CURSOR_SHAPE`).
        embed_cursor: bool,
        /// Top-left corner to draw `pointer_shape` at, in this monitor's
        /// frame coordinates, or `None` while the OS reports the pointer
        /// hidden. Already hotspot-adjusted by DXGI (MSDN,
        /// `DXGI_OUTDUPL_POINTER_POSITION`), so no offset is applied here.
        pointer_position: Option<(i32, i32)>,
        /// The last desktop image read back from the GPU, without the cursor
        /// composited in, so a pointer-only update (see `next_frame`) can
        /// redraw the cursor at its new spot without leaving a trail of
        /// previous positions baked into the picture.
        last_frame_data: Option<Vec<u8>>,
        /// The DXGI `DeviceName` of the duplicated monitor
        /// (`\\.\DISPLAY1` and friends), so the one-shot first-frame GDI
        /// snapshot can address the same display Desktop Duplication was
        /// opened for.
        device_name: [u16; 32],
        /// Whether no frame has been handed out yet. Desktop Duplication's
        /// surface is uninitialized garbage until its first real present
        /// (ADR 0012), but a freshly attached viewer must see *something*
        /// immediately — a static desktop may not present again for minutes.
        /// The very first `next_frame` therefore answers with a plain GDI
        /// snapshot instead; from the second frame on, duplication alone
        /// drives delivery (§11.1).
        awaiting_first_frame: bool,
        started_at: Instant,
        /// How the monitor is turned (ADR 0162). Desktop Duplication hands the
        /// desktop back as the panel scans it out, so a monitor turned to
        /// portrait arrives landscape, on its side, and has to be turned back
        /// before anybody sees it. A change of it is a mode change, which
        /// loses the duplication and opens a new one.
        rotation: DXGI_MODE_ROTATION,
    }

    // As `Monitor` above: COM state is not printable and must never be logged.
    impl std::fmt::Debug for Active {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Active")
                .field("width", &self.staging.width)
                .field("height", &self.staging.height)
                .finish_non_exhaustive()
        }
    }

    impl Active {
        /// Opens a duplication of the monitor `target` names. `embed_cursor`
        /// says whether its frames carry the cursor.
        fn open(target: CaptureTarget, embed_cursor: bool) -> Result<Self> {
            let monitor = select(attached_monitors()?, target)?;
            // Before the duplication itself, which a secure desktop can refuse:
            // the monitor is the one the guest picked either way.
            let area = monitor.desc.DesktopCoordinates;
            if let Ok(mut captured) = CAPTURED_MONITOR.lock() {
                *captured = Some((area.left, area.top, area.right, area.bottom));
            }

            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            // SAFETY: D3D11CreateDevice is a plain d3d11.dll export. The
            // adapter reference is only borrowed for the call;
            // D3D_DRIVER_TYPE_UNKNOWN is the driver type MSDN requires when an
            // adapter is supplied, and the two out-parameters are locals that
            // outlive the call and receive owned interface pointers on
            // success. A null HMODULE means "no software rasterizer", which is
            // what D3D_DRIVER_TYPE_UNKNOWN wants.
            unsafe {
                D3D11CreateDevice(
                    &monitor.adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE(std::ptr::null_mut()),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    Some(&raw mut context),
                )
            }
            .map_err(|e| {
                MediaError::CaptureUnavailable(format!(
                    "no Direct3D 11 device on this display's adapter: {e}"
                ))
            })?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err(MediaError::CaptureUnavailable(
                    "Direct3D reported success with no device".to_owned(),
                ));
            };

            // SAFETY: QueryInterface for the IDXGIOutput1 the duplication API
            // lives on; `output` is an interface this function owns.
            let output1 = monitor.output.cast::<IDXGIOutput1>().map_err(|e| {
                MediaError::CaptureUnavailable(format!(
                    "this display has no IDXGIOutput1 (Windows 8 or newer is required): {e}"
                ))
            })?;

            #[cfg(feature = "encode-mf-zero-copy")]
            let (opened, hdr) = windows_hdr::duplicate(&monitor.output, &device, &context).unzip();
            #[cfg(not(feature = "encode-mf-zero-copy"))]
            let opened = None;
            let duplication = match opened {
                Some(duplication) => duplication,
                // SAFETY: DuplicateOutput borrows the device for the call and
                // returns an owned IDXGIOutputDuplication on success.
                None => {
                    unsafe { output1.DuplicateOutput(&device) }.map_err(|e| map_start_error(&e))?
                }
            };

            // SAFETY: GetDesc returns the duplication's description by value
            // and reads nothing this side owns.
            let desc = unsafe { duplication.GetDesc() };
            let mode = desc.ModeDesc;
            // The GDI first-frame snapshot has to address the same display
            // this duplication was opened for; the duplication description
            // does not carry a device name, but the output's own does.
            //
            // SAFETY: GetDesc returns the output's description by value; it
            // reads nothing this side owns.
            let output_desc = unsafe { monitor.output.GetDesc() }.map_err(|e| {
                MediaError::CaptureUnavailable(format!(
                    "the duplicated display reported no description: {e}"
                ))
            })?;
            // The mode size is only a starting point: a rotated desktop and a
            // resolution change both show up in the acquired texture's own
            // description, which `frame_from` re-reads every frame and which
            // re-creates this staging texture whenever it disagrees.
            let staging = Staging::new(&device, mode.Width.max(1), mode.Height.max(1))?;

            // Sharing this device with the encoder (ADR 0073) means two
            // threads call into the same immediate context — the capture
            // thread copying the acquired surface, the encode thread blitting
            // it into NV12. Direct3D 11 serializes that only once the
            // multithread protection is on, which is also what Media
            // Foundation requires of a device handed to an MFT (MSDN,
            // "Direct3D Device Manager"). A driver that refuses it leaves
            // this device on the readback path for the whole session.
            #[cfg(feature = "encode-mf-zero-copy")]
            let gpu_ready = enable_multithread_protection(&device);
            #[cfg(feature = "encode-mf-zero-copy")]
            let scaler = if gpu_ready {
                GpuScaler::new(&device, &context)
            } else {
                None
            };

            Ok(Self {
                device,
                context,
                duplication,
                staging,
                #[cfg(feature = "encode-mf-zero-copy")]
                gpu_ready,
                #[cfg(feature = "encode-mf-zero-copy")]
                last_gpu: None,
                #[cfg(feature = "encode-mf-zero-copy")]
                scaler,
                #[cfg(feature = "encode-mf-zero-copy")]
                hdr,
                last_hash: None,
                pointer_shape: None,
                pointer_shape_seq: 0,
                reported_shape_seq: None,
                embed_cursor,
                pointer_position: None,
                last_frame_data: None,
                device_name: output_desc.DeviceName,
                awaiting_first_frame: true,
                started_at: Instant::now(),
                rotation: desc.Rotation,
            })
        }

        /// The size of the picture as the desktop shows it: the duplicated
        /// surface's, turned upright (ADR 0162).
        const fn picture_size(&self) -> (u32, u32) {
            if quarter_turns(self.rotation) % 2 == 1 {
                (self.staging.height, self.staging.width)
            } else {
                (self.staging.width, self.staging.height)
            }
        }

        /// One `AcquireNextFrame`/`ReleaseFrame` cycle.
        fn next_frame(&mut self) -> Result<Option<Frame>> {
            // The very first frame a viewer sees must be the screen as it is
            // *now*, not whenever the desktop next happens to present (a
            // static desktop may not present for minutes, and ADR 0012 rules
            // out trusting the uninitialized pre-present surface). One GDI
            // snapshot answers that; from here on duplication drives
            // delivery.
            if self.awaiting_first_frame {
                let data = {
                    let (width, height) = self.picture_size();
                    gdi_snapshot(&self.device_name, width.cast_signed(), height.cast_signed())?
                };
                self.last_frame_data = Some(data.clone());
                self.awaiting_first_frame = false;
                return Ok(self.finish_frame(data));
            }

            // "Nothing changed" only once the whole wait has run out
            // (ADR 0139): an acquire that carried nothing to send — the
            // pointer moving over a picture the guest draws its own cursor
            // on, a repaint with identical pixels — goes back to waiting for
            // what is left of it. The caller asks again the moment this says
            // `None`, so a `None` that had not waited would be a loop turning
            // at the rate the mouse moves.
            let deadline = Instant::now() + Duration::from_millis(u64::from(acquire_timeout_ms()));
            loop {
                let left = u32::try_from(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis(),
                )
                .unwrap_or(u32::MAX);
                match self.acquire(left)? {
                    // Nothing was presented within the timeout: §11.1's
                    // "identical to the previous one", straight from the
                    // compositor.
                    Acquired::Nothing => return Ok(None),
                    Acquired::Present(frame) => {
                        if frame.is_some() || Instant::now() >= deadline {
                            return Ok(frame);
                        }
                    }
                }
            }
        }

        /// One `AcquireNextFrame`/`ReleaseFrame` pair, waiting at most
        /// `timeout_ms` for a present.
        fn acquire(&mut self, timeout_ms: u32) -> Result<Acquired> {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            // SAFETY: both out-parameters are locals that outlive the call.
            // On success the duplication owes this side exactly one
            // ReleaseFrame, which every path below pays before returning.
            match unsafe {
                self.duplication
                    .AcquireNextFrame(timeout_ms, &raw mut info, &raw mut resource)
            } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Acquired::Nothing),
                Err(e) => return Err(map_runtime_error(&e)),
            }

            let outcome = self.frame_from(resource.as_ref(), &info);

            // SAFETY: balances the AcquireNextFrame above. It has to run on
            // the failure paths too: an unreleased frame makes every later
            // AcquireNextFrame fail with DXGI_ERROR_INVALID_CALL, turning one
            // bad frame into a permanently dead capture.
            let released = unsafe { self.duplication.ReleaseFrame() };

            let frame = outcome?;
            released.map_err(|e| map_runtime_error(&e))?;
            Ok(Acquired::Present(frame))
        }

        /// The screen as it is now, for an encode loop that starts on this
        /// duplication with nothing to show its guest yet
        /// ([`ScreenCapturer::snapshot`]; ADR 0141).
        ///
        /// The duplication is asked first, without waiting. Nobody may have
        /// polled it since the previous loop ended, and a lock screen, a UAC
        /// prompt or a mode change in that gap has already invalidated it. A
        /// GDI snapshot taken regardless fails on the secure desktop and
        /// would end the new loop, where a poll meets
        /// `DXGI_ERROR_ACCESS_LOST` and starts the secure-desktop recovery;
        /// that error therefore comes back from here, for
        /// `WindowsCapturer::snapshot` to start the recovery with. A present
        /// waiting there is the screen as it is now and is handed out like
        /// any frame. Only when there is none — the still screen this exists
        /// for — is GDI asked, at the size the healthy duplication still
        /// has.
        ///
        /// The GDI picture is recorded as the first frame's is — as the
        /// cursor-free copy a pointer move is redrawn on, and as the hash —
        /// so the poll after it does not repeat it, and on the zero-copy
        /// path a pointer move over it hashes the same and stays a "no
        /// change" rather than a CPU frame for the GPU encoder.
        fn snapshot(&mut self) -> Result<Option<Frame>> {
            // Freshly opened, so known good a moment ago: the poll that
            // would answer next is the GDI first frame, and this is it.
            if self.awaiting_first_frame {
                return self.next_frame();
            }
            if let Acquired::Present(Some(frame)) = self.acquire(0)? {
                return Ok(Some(frame));
            }
            let (width, height) = self.picture_size();
            let data = gdi_snapshot(&self.device_name, width.cast_signed(), height.cast_signed())?;
            self.last_frame_data = Some(data.clone());
            let data = self.with_cursor(data);
            self.last_hash = Some(*blake3::hash(&data).as_bytes());
            Ok(Some(self.cpu_frame(data)))
        }

        /// Turns an acquired desktop surface into an owned, tightly packed
        /// BGRA8 [`Frame`] with the cursor composited on top (ADR 0012's
        /// "drawing it is left to a later change"), or `None` when nothing
        /// visible changed.
        fn frame_from(
            &mut self,
            resource: Option<&IDXGIResource>,
            info: &DXGI_OUTDUPL_FRAME_INFO,
        ) -> Result<Option<Frame>> {
            // A shape update is only reported when it actually changes, not
            // on every acquire, so this is fetched before anything else and
            // cached on `self` regardless of which path below returns.
            if info.PointerShapeBufferSize > 0 {
                self.pointer_shape = Some(fetch_pointer_shape(
                    &self.duplication,
                    info.PointerShapeBufferSize,
                )?);
                self.pointer_shape_seq = self.pointer_shape_seq.wrapping_add(1);
            }
            if info.LastMouseUpdateTime != 0 {
                self.pointer_position = info.PointerPosition.Visible.as_bool().then_some((
                    info.PointerPosition.Position.x,
                    info.PointerPosition.Position.y,
                ));
            }

            // A zero `LastPresentTime` means nothing was presented since the
            // last acquire, and the surface handed back with it carries no
            // desktop image at all - not a stale one, an uninitialized one.
            // Measured on real hardware, not inferred from the docs: the very
            // first acquire after `DuplicateOutput` reports
            // `LastPresentTime == 0, AccumulatedFrames == 0` and its surface
            // is uniformly zero, so treating it as "the current screen" (to
            // give a newly attached viewer something immediately) publishes a
            // black frame of the host's desktop. There is no such thing as a
            // valid image without a present; the honest answer is "nothing
            // changed" and the first real present delivers a full frame a few
            // milliseconds later (§11.1, ADR 0012).
            if info.LastPresentTime == 0 {
                // The cursor alone can still have moved: DXGI reports that as
                // a real acquire with a new PointerPosition but no new
                // desktop image. Recompositing it onto the last delivered
                // (cursor-free) desktop pixels keeps cursor motion visible
                // over an otherwise static screen instead of it going stale
                // between real repaints.
                if info.LastMouseUpdateTime == 0 {
                    return Ok(None);
                }
                let Some(base) = self.last_frame_data.clone() else {
                    return Ok(None);
                };
                return Ok(self.finish_frame(base));
            }
            let Some(resource) = resource else {
                return Err(MediaError::CaptureInterrupted(
                    "desktop duplication acquired a frame with no surface".to_owned(),
                ));
            };
            // SAFETY: QueryInterface on a resource this function borrows; the
            // desktop image is always a 2D texture.
            let texture = resource.cast::<ID3D11Texture2D>().map_err(|e| {
                MediaError::CaptureInterrupted(format!(
                    "the acquired desktop surface is not a texture: {e}"
                ))
            })?;

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: GetDesc writes into a plain `#[repr(C)]` local that
            // outlives the call and reads only the texture's own state.
            unsafe { texture.GetDesc(&raw mut desc) };

            // Every step below sees the picture an SDR desktop would have given.
            #[cfg(feature = "encode-mf-zero-copy")]
            let texture = match &mut self.hdr {
                Some(hdr) if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT => {
                    let picture = hdr.picture(&texture, desc.Width, desc.Height)?;
                    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
                    picture
                }
                _ => texture,
            };

            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                return Err(MediaError::CaptureInterrupted(format!(
                    "desktop duplication handed back an unexpected pixel format: {:?}",
                    desc.Format.0
                )));
            }
            let (width, height) = (desc.Width, desc.Height);
            if width == 0 || height == 0 {
                return Err(MediaError::CaptureInterrupted(
                    "desktop duplication handed back an empty surface".to_owned(),
                ));
            }

            // A resolution change, a rotation or a monitor swap all show up
            // here as a texture that no longer matches the copy target.
            if self.staging.width != width || self.staging.height != height {
                self.staging = Staging::new(&self.device, width, height)?;
            }

            // The frame can stay on the GPU only if nothing on this side
            // still has to look at its pixels, and the cursor is exactly that
            // (ADR 0073): compositing it is a CPU pass over the picture, and
            // so is the hash that answers §11.1. A guest that draws its own
            // cursor (`FEATURE_CURSOR_SHAPE`) has already turned the first
            // one off, and the second goes with it.
            //
            // A turned monitor stays on this path too: turning the picture
            // back is a CPU pass as well (ADR 0162).
            #[cfg(feature = "encode-mf-zero-copy")]
            if self.gpu_ready && !self.embed_cursor && quarter_turns(self.rotation) == 0 {
                return self.gpu_frame(&texture, width, height);
            }

            // SAFETY: CopyResource is a GPU-side copy between two textures of
            // identical description, both created on or owned by this
            // struct's device. The immediate context is only ever touched
            // through `&mut self`, so no other thread can be inside it.
            unsafe {
                self.context.CopyResource(&self.staging.texture, &texture);
            }

            let data = turn_upright(
                read_back(&self.context, &self.staging.texture, width, height)?,
                width,
                height,
                quarter_turns(self.rotation),
            );
            // Cached cursor-free, so a later pointer-only update (above) has
            // a clean base to redraw the cursor onto instead of compositing
            // on top of wherever it last was.
            self.last_frame_data = Some(data.clone());
            Ok(self.finish_frame(data))
        }

        /// Composites the cached cursor onto `data` (if one is visible),
        /// hashes the result and turns it into a [`Frame`], or `None` when
        /// §11.1's "identical to the previous one" holds even with the
        /// cursor included.
        fn finish_frame(&mut self, data: Vec<u8>) -> Option<Frame> {
            let data = self.with_cursor(data);

            // A present is not a change: Windows repaints regions that end up
            // pixel-identical (measured here - 13 consecutive presents, each
            // with dirty rects, all byte-identical), so `LastPresentTime` and
            // the dirty-rect metadata both say "new frame" for a screen that
            // did not visibly change. Hashing is what actually answers §11.1's
            // "identical to the previous one", and it is far cheaper than
            // encoding and shipping a duplicate 4K frame (ADR 0012). Hashing
            // after compositing means cursor motion over a static screen
            // still counts as a change, which is correct: the picture a
            // viewer sees did change.
            let hash = *blake3::hash(&data).as_bytes();
            if self.last_hash == Some(hash) {
                return None;
            }
            self.last_hash = Some(hash);
            Some(self.cpu_frame(data))
        }

        /// `data` with the cached cursor composited on, if one is visible and
        /// the guest is not drawing it itself.
        fn with_cursor(&self, mut data: Vec<u8>) -> Vec<u8> {
            if self.embed_cursor
                && let (Some(pos), Some(shape)) =
                    (self.pointer_position, self.pointer_shape.as_ref())
            {
                let (width, height) = self.picture_size();
                composite_pointer(&mut data, width, height, pos, shape);
            }
            data
        }

        /// A desktop image of the staging size as a main-memory [`Frame`].
        fn cpu_frame(&self, data: Vec<u8>) -> Frame {
            let timestamp_us =
                u64::try_from(self.started_at.elapsed().as_micros()).unwrap_or(u64::MAX);
            let (width, height) = self.picture_size();
            Frame::cpu(width, height, PixelFormat::Bgra8, timestamp_us, data)
        }

        /// Hands the acquired desktop surface on as a GPU texture, without it
        /// ever passing through main memory (ADR 0073).
        ///
        /// The copy is still a copy — the surface DXGI lends out has to be
        /// given back at `ReleaseFrame`, so it cannot be held past this
        /// function — but it is a GPU-to-GPU one, which is what this path
        /// exists to reduce the cost to.
        ///
        /// Unlike [`Active::finish_frame`] this cannot answer §11.1's
        /// "identical to the previous one": hashing the picture would mean
        /// reading it back. What is left is the compositor's own signal, the
        /// `LastPresentTime` check above, which is a weaker filter — a screen
        /// repainted with identical pixels is encoded here where the readback
        /// path would have dropped it (ADR 0073).
        #[cfg(feature = "encode-mf-zero-copy")]
        fn gpu_frame(
            &mut self,
            source: &ID3D11Texture2D,
            width: u32,
            height: u32,
        ) -> Result<Option<Frame>> {
            let recycled = self
                .last_gpu
                .take()
                .filter(|held| held.width == width && held.height == height)
                .and_then(|mut held| {
                    // Only when the previous frame is gone downstream: while
                    // anything still holds it, overwriting its pixels would
                    // change a picture somebody is already encoding.
                    std::sync::Arc::get_mut(&mut held)?.readback.take();
                    Some(held)
                });
            let gpu = match recycled {
                Some(held) => held,
                None => std::sync::Arc::new(GpuTexture::new(
                    &self.device,
                    &self.context,
                    width,
                    height,
                    self.scaler.as_ref().map(std::sync::Arc::downgrade),
                )?),
            };

            // SAFETY: CopyResource is a GPU-side copy between two textures of
            // identical description, both on this struct's device, and the
            // destination is one this side owns exclusively (see the
            // `Arc::get_mut` above). The immediate context is shared with the
            // encoder, which is what `gpu_ready` established the multithread
            // protection for.
            unsafe {
                self.context.CopyResource(&gpu.texture, source);
            }

            // Neither of these means anything once frames stop going through
            // main memory, and a stale one would be worse than none: the hash
            // would dedupe against a picture from before this path took over,
            // and the cached pixels would redraw a cursor onto it.
            self.last_hash = None;
            self.last_frame_data = None;

            self.last_gpu = Some(std::sync::Arc::clone(&gpu));
            let timestamp_us =
                u64::try_from(self.started_at.elapsed().as_micros()).unwrap_or(u64::MAX);
            Ok(Some(Frame {
                width,
                height,
                format: PixelFormat::Bgra8,
                timestamp_us,
                data: Vec::new(),
                gpu: Some(gpu),
            }))
        }
    }

    /// Turns on Direct3D 11's multithread protection, reporting whether the
    /// device accepted it (ADR 0073).
    ///
    /// Without it the immediate context may only be touched from one thread,
    /// and the zero-copy path touches it from two: capture copies into the
    /// frame's texture, the encoder blits that texture into NV12 on its own
    /// thread. A `false` here is not a failure of the session — it only means
    /// this device stays on the readback path.
    #[cfg(feature = "encode-mf-zero-copy")]
    fn enable_multithread_protection(device: &ID3D11Device) -> bool {
        let Ok(multithread) = device.cast::<ID3D11Multithread>() else {
            tracing::info!(
                "this Direct3D device exposes no ID3D11Multithread; capture stays on the readback path"
            );
            return false;
        };
        // SAFETY: SetMultithreadProtected takes a plain BOOL by value and
        // returns the previous setting, which is of no interest here — what
        // matters is what it reads back as below.
        let _previous = unsafe { multithread.SetMultithreadProtected(true) };
        // SAFETY: as above — a plain getter on an interface this function
        // owns, used to confirm the driver honoured the request rather than
        // trusting that it did.
        let protected = unsafe { multithread.GetMultithreadProtected() }.as_bool();
        if !protected {
            tracing::info!(
                "this Direct3D device refused multithread protection; capture stays on the readback path"
            );
        }
        protected
    }

    /// A captured frame's pixels while they are still on the GPU (ADR 0073).
    ///
    /// Carries the device and immediate context it was made on, because the
    /// two things anybody does with it — read it back into main memory, or
    /// hand it to the Media Foundation encoder — both need them, and because
    /// "the same device on both ends" is the whole point: two devices would
    /// be a copy through main memory wearing a GPU texture's clothes.
    #[cfg(feature = "encode-mf-zero-copy")]
    pub struct GpuTexture {
        texture: ID3D11Texture2D,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        width: u32,
        height: u32,
        /// Filled by [`GpuTexture::pixels`] the first time somebody needs the
        /// picture in main memory after all, and reset when the capture
        /// backend recycles the texture for the next frame.
        readback: std::sync::OnceLock<Vec<u8>>,
        /// The CPU-readable copy [`GpuTexture::pixels`] goes through, kept
        /// with the texture: a host whose encoder reads every frame back
        /// (`openh264`) would otherwise allocate one per frame (ADR 0139).
        staging: std::sync::Mutex<Option<Staging>>,
        /// What reduces this picture on the GPU, while the capture that made
        /// it is still open (ADR 0139).
        scaler: Option<std::sync::Weak<GpuScaler>>,
    }

    // SAFETY: `GpuTexture` holds Direct3D 11 COM interfaces, which
    // `windows-rs` does not mark `Send`/`Sync` because arbitrary COM objects
    // may be apartment-affine. Direct3D 11 is not: a device created without
    // `D3D11_CREATE_DEVICE_SINGLETHREADED` is free-threaded, and its
    // immediate context becomes safe to call from more than one thread once
    // `ID3D11Multithread::SetMultithreadProtected` is on — which is exactly
    // what `enable_multithread_protection` above establishes before a single
    // `GpuTexture` is ever made, and a device that refuses it produces none.
    // The interior state is a `OnceLock` and a `Mutex`, which bring their own
    // synchronization, and a `Weak` to a `GpuScaler`, which is `Sync` by the
    // same reasoning.
    #[cfg(feature = "encode-mf-zero-copy")]
    unsafe impl Send for GpuTexture {}
    // SAFETY: as above.
    #[cfg(feature = "encode-mf-zero-copy")]
    unsafe impl Sync for GpuTexture {}

    // As `Active` and `Monitor` above: COM state is not printable and must
    // never be logged.
    #[cfg(feature = "encode-mf-zero-copy")]
    impl std::fmt::Debug for GpuTexture {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("GpuTexture")
                .field("width", &self.width)
                .field("height", &self.height)
                .finish_non_exhaustive()
        }
    }

    #[cfg(feature = "encode-mf-zero-copy")]
    impl GpuTexture {
        /// Allocates a GPU-resident BGRA8 texture the video processor of
        /// `encode::windows` can read as an input view, and [`GpuScaler`]
        /// can read from and render into.
        fn new(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            width: u32,
            height: u32,
            scaler: Option<std::sync::Weak<GpuScaler>>,
        ) -> Result<Self> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                // What a `ID3D11VideoProcessorInputView` over an RGB texture
                // is documented to need; nothing here is ever mapped, which
                // is the difference from `Staging`.
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0)
                    .cast_unsigned(),
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            // SAFETY: `desc` is a local that outlives the call and is only
            // read; `texture` receives an owned interface pointer on success.
            unsafe { device.CreateTexture2D(&raw const desc, None, Some(&raw mut texture)) }
                .map_err(|e| {
                    MediaError::CaptureUnavailable(format!(
                        "allocating a {width}x{height} capture texture failed: {e}"
                    ))
                })?;
            let texture = texture.ok_or_else(|| {
                MediaError::CaptureUnavailable(
                    "Direct3D reported success with no capture texture".to_owned(),
                )
            })?;
            Ok(Self {
                texture,
                device: device.clone(),
                context: context.clone(),
                width,
                height,
                readback: std::sync::OnceLock::new(),
                staging: std::sync::Mutex::new(None),
                scaler,
            })
        }

        /// The picture in main memory, copied out of the GPU on the first
        /// call and remembered for every later one.
        ///
        /// This is the cost the zero-copy path exists to avoid, so reaching
        /// it means something downstream — the software encoder, a test —
        /// needed the pixels after all. It is still the correct answer, and it
        /// is why nothing had to learn about GPU frames to keep working
        /// (ADR 0073).
        ///
        /// # Errors
        /// [`MediaError::CaptureInterrupted`] when the copy or the map fails.
        pub(crate) fn pixels(&self) -> Result<&[u8]> {
            if let Some(cached) = self.readback.get() {
                return Ok(cached);
            }
            // Held across the copy and the map: two readers of one texture
            // must not interleave on the one staging copy it keeps.
            let mut slot = self
                .staging
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.is_none() {
                *slot = Some(Staging::new(&self.device, self.width, self.height)?);
            }
            let staging = slot.as_ref().ok_or_else(|| {
                MediaError::CaptureInterrupted("the readback copy is gone".to_owned())
            })?;
            // SAFETY: a GPU-side copy between two textures of identical
            // description on this struct's own device, into a staging texture
            // only this texture owns and the lock above keeps to one caller.
            unsafe {
                self.context.CopyResource(&staging.texture, &self.texture);
            }
            let data = read_back(&self.context, &staging.texture, self.width, self.height)?;
            Ok(self.readback.get_or_init(|| data))
        }

        /// This picture reduced to `width`x`height` on the GPU it is already
        /// on, without a trip through main memory (ADR 0139).
        ///
        /// # Errors
        /// [`MediaError::CaptureUnavailable`] when this device has no video
        /// processing, the capture that made the texture has ended, or the
        /// video processor refuses — the caller reduces on the CPU instead.
        pub(crate) fn scaled(&self, width: u32, height: u32) -> Result<std::sync::Arc<Self>> {
            let scaler = self
                .scaler
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .ok_or_else(|| {
                    MediaError::CaptureUnavailable(
                        "no video processor to reduce this picture with".to_owned(),
                    )
                })?;
            GpuScaler::scale(&scaler, self, width, height)
        }

        /// The texture itself, for the encoder's video processor.
        pub(crate) const fn texture(&self) -> &ID3D11Texture2D {
            &self.texture
        }

        /// The device this texture lives on — the one the encoder has to
        /// share for the path to mean anything.
        pub(crate) const fn device(&self) -> &ID3D11Device {
            &self.device
        }

        /// Width in pixels.
        pub(crate) const fn width(&self) -> u32 {
            self.width
        }

        /// Height in pixels.
        pub(crate) const fn height(&self) -> u32 {
            self.height
        }
    }

    /// Most size pairs one capture device keeps a constant buffer for: a
    /// viewer each, and a host serves at most a handful.
    #[cfg(feature = "encode-mf-zero-copy")]
    const SCALE_PATHS: usize = 4;

    /// The reduction, as a pixel shader: [`crate::scale`]'s box filter, step
    /// for step and in the same integer arithmetic, so a picture reduced on
    /// the GPU is the very picture the CPU would have made (ADR 0139).
    ///
    /// Every destination pixel averages the source rectangle
    /// `[x*sw/dw, max((x+1)*sw/dw, x0+1))` by `[y*sh/dh, …)`, summing whole
    /// bytes and dividing with truncation. A UNORM texel reads back as
    /// `byte/255`, which `round(v*255)` turns into the byte exactly, and the
    /// quotient written out as `q/255` stores `q` exactly again.
    ///
    /// The vertex shader is the usual single triangle that covers the whole
    /// target, made from the vertex index alone, so there is no vertex buffer
    /// and no input layout.
    #[cfg(feature = "encode-mf-zero-copy")]
    pub(in crate::capture) const SCALE_SHADER: &str = r"
Texture2D<float4> source : register(t0);
cbuffer Sizes : register(b0) { uint sw; uint sh; uint dw; uint dh; };

float4 cover(uint id : SV_VertexID) : SV_Position {
    float2 corner = float2((id << 1) & 2, id & 2);
    return float4(corner * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float4 reduce(float4 position : SV_Position) : SV_Target {
    uint x = (uint)position.x;
    uint y = (uint)position.y;
    uint x0 = x * sw / dw;
    uint x1 = max((x + 1) * sw / dw, x0 + 1);
    uint y0 = y * sh / dh;
    uint y1 = max((y + 1) * sh / dh, y0 + 1);
    uint4 sum = uint4(0, 0, 0, 0);
    [loop] for (uint row = y0; row < y1; row++) {
        [loop] for (uint column = x0; column < x1; column++) {
            sum += (uint4)round(source.Load(int3(column, row, 0)) * 255.0);
        }
    }
    uint count = (y1 - y0) * (x1 - x0);
    return float4(sum / count) / 255.0;
}
";

    /// Reduces this capture device's GPU frames on the GPU (ADR 0139).
    ///
    /// The picture a guest asks for is often smaller than the host's screen —
    /// a 4K host in a 1080p window, or a preset's own reduction — and the
    /// reduction used to read the whole frame back and box-filter it on one
    /// CPU thread: 50 ms a frame at 4K, measured, against 13 ms for the
    /// encode itself. [`SCALE_SHADER`] does the same on the GPU the frame is
    /// already on, and what comes out is again a [`GpuTexture`], so the
    /// encoder's zero-copy path takes it as it is.
    ///
    /// A pixel shader and not the Direct3D 11 video processor, which can scale
    /// too: its filter is the driver's choice, and the one measured here
    /// sharpened — a white page next to text came out brighter than white, at
    /// 22 dB against the exact area average where the box filter makes 59.
    #[cfg(feature = "encode-mf-zero-copy")]
    pub(crate) struct GpuScaler {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        vertex: ID3D11VertexShader,
        pixel: ID3D11PixelShader,
        state: std::sync::Mutex<ScalerState>,
    }

    // SAFETY: as `GpuTexture`: Direct3D 11 interfaces on a free-threaded
    // device whose immediate context has multithread protection on before a
    // scaler is ever made (`Active::open` builds one only when
    // `enable_multithread_protection` succeeded). The mutable state is behind
    // a `Mutex`.
    #[cfg(feature = "encode-mf-zero-copy")]
    unsafe impl Send for GpuScaler {}
    // SAFETY: as above.
    #[cfg(feature = "encode-mf-zero-copy")]
    unsafe impl Sync for GpuScaler {}

    #[cfg(feature = "encode-mf-zero-copy")]
    impl std::fmt::Debug for GpuScaler {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("GpuScaler").finish_non_exhaustive()
        }
    }

    /// What a [`GpuScaler`] remembers between frames.
    #[cfg(feature = "encode-mf-zero-copy")]
    #[derive(Default)]
    struct ScalerState {
        /// One per size pair, least recently made first.
        paths: Vec<ScalePath>,
        /// Latched the first time a pass fails, so a capture says so once and
        /// stays on the CPU filter rather than failing — and logging — every
        /// frame.
        refused: bool,
    }

    /// The constant buffer for one source size and one target size.
    #[cfg(feature = "encode-mf-zero-copy")]
    struct ScalePath {
        from: (u32, u32),
        to: (u32, u32),
        sizes: ID3D11Buffer,
        /// The texture the previous reduction went out in, written again as
        /// soon as nothing downstream still holds it — the same recycling
        /// `Active::gpu_frame` does for the captured frame.
        last: Option<std::sync::Arc<GpuTexture>>,
    }

    /// Compiles one entry point of `shader` for `target`.
    #[cfg(feature = "encode-mf-zero-copy")]
    pub(in crate::capture) fn compile(
        shader: &str,
        entry: windows::core::PCSTR,
        target: windows::core::PCSTR,
    ) -> Result<Vec<u8>> {
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: the source pointer and length describe `shader`, borrowed
        // for the call; the entry point and target are NUL-terminated
        // literals; both out-parameters are locals that receive owned blobs.
        let compiled = unsafe {
            D3DCompile(
                shader.as_ptr().cast(),
                shader.len(),
                windows::core::s!("lumepeer-capture"),
                None,
                None,
                entry,
                target,
                D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &raw mut code,
                Some(&raw mut errors),
            )
        };
        let bytes = |blob: &ID3DBlob| {
            // SAFETY: a blob's pointer addresses `GetBufferSize` bytes for as
            // long as the blob lives, and the slice is copied out before it
            // is dropped.
            unsafe {
                std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                )
                .to_vec()
            }
        };
        if let Err(error) = compiled {
            let message = errors
                .as_ref()
                .map(|blob| String::from_utf8_lossy(&bytes(blob)).into_owned())
                .unwrap_or_default();
            return Err(MediaError::CaptureUnavailable(format!(
                "a capture shader did not compile: {error} {message}"
            )));
        }
        code.as_ref().map(bytes).ok_or_else(|| {
            MediaError::CaptureUnavailable("the shader compiler returned no code".to_owned())
        })
    }

    #[cfg(feature = "encode-mf-zero-copy")]
    impl GpuScaler {
        /// A scaler on `device`, or `None` when the shader will not build on
        /// it — that capture then reduces on the CPU, as before.
        fn new(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
        ) -> Option<std::sync::Arc<Self>> {
            match Self::build(device, context) {
                Ok(scaler) => Some(std::sync::Arc::new(scaler)),
                Err(error) => {
                    tracing::info!(%error, "no GPU reduction on this device; reducing on the CPU");
                    None
                }
            }
        }

        fn build(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
            let vertex_code = compile(
                SCALE_SHADER,
                windows::core::s!("cover"),
                windows::core::s!("vs_4_0"),
            )?;
            let pixel_code = compile(
                SCALE_SHADER,
                windows::core::s!("reduce"),
                windows::core::s!("ps_4_0"),
            )?;
            let refused = |what: &str, e: windows::core::Error| {
                MediaError::CaptureUnavailable(format!("{what} failed: {e}"))
            };
            let mut vertex: Option<ID3D11VertexShader> = None;
            // SAFETY: the bytecode is a local the call only reads; the
            // out-parameter receives an owned interface pointer.
            unsafe { device.CreateVertexShader(&vertex_code, None, Some(&raw mut vertex)) }
                .map_err(|e| refused("CreateVertexShader", e))?;
            let mut pixel: Option<ID3D11PixelShader> = None;
            // SAFETY: as above.
            unsafe { device.CreatePixelShader(&pixel_code, None, Some(&raw mut pixel)) }
                .map_err(|e| refused("CreatePixelShader", e))?;
            let (Some(vertex), Some(pixel)) = (vertex, pixel) else {
                return Err(MediaError::CaptureUnavailable(
                    "Direct3D reported success with no shader".to_owned(),
                ));
            };
            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                vertex,
                pixel,
                state: std::sync::Mutex::new(ScalerState::default()),
            })
        }

        /// `source` reduced to `width`x`height`, in a texture of this device.
        fn scale(
            this: &std::sync::Arc<Self>,
            source: &GpuTexture,
            width: u32,
            height: u32,
        ) -> Result<std::sync::Arc<GpuTexture>> {
            let mut state = this
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.refused {
                return Err(MediaError::CaptureUnavailable(
                    "this device would not reduce a picture".to_owned(),
                ));
            }
            let scaled = Self::scale_with(this, &mut state, source, width, height);
            if let Err(error) = &scaled {
                tracing::info!(
                    %error,
                    "the GPU will not reduce the picture; reducing on the CPU for the rest of this capture"
                );
                state.refused = true;
            }
            scaled
        }

        fn scale_with(
            this: &std::sync::Arc<Self>,
            state: &mut ScalerState,
            source: &GpuTexture,
            width: u32,
            height: u32,
        ) -> Result<std::sync::Arc<GpuTexture>> {
            let from = (source.width, source.height);
            let to = (width, height);
            let index = if let Some(index) = state
                .paths
                .iter()
                .position(|path| path.from == from && path.to == to)
            {
                index
            } else {
                if state.paths.len() >= SCALE_PATHS {
                    state.paths.remove(0);
                }
                state.paths.push(this.path(from, to)?);
                state.paths.len() - 1
            };
            let path = &mut state.paths[index];
            let recycled = path.last.take().and_then(|mut held| {
                // Only once the previous reduction is gone downstream:
                // overwriting it would change a picture somebody is encoding.
                std::sync::Arc::get_mut(&mut held)?.readback.take();
                Some(held)
            });
            let output = match recycled {
                Some(held) => held,
                None => std::sync::Arc::new(GpuTexture::new(
                    &this.device,
                    &this.context,
                    width,
                    height,
                    Some(std::sync::Arc::downgrade(this)),
                )?),
            };
            draw_over(
                &this.device,
                &this.context,
                (&this.vertex, &this.pixel),
                &path.sizes,
                &source.texture,
                (&output.texture, width, height),
            )?;
            path.last = Some(std::sync::Arc::clone(&output));
            Ok(output)
        }

        /// The constant buffer that tells [`SCALE_SHADER`] one size pair.
        fn path(&self, from: (u32, u32), to: (u32, u32)) -> Result<ScalePath> {
            let sizes = [from.0, from.1, to.0, to.1];
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: u32::try_from(std::mem::size_of_val(&sizes)).unwrap_or(u32::MAX),
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0.cast_unsigned(),
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: sizes.as_ptr().cast(),
                SysMemPitch: 0,
                SysMemSlicePitch: 0,
            };
            let mut buffer: Option<ID3D11Buffer> = None;
            // SAFETY: the descriptor and the initial data are locals that
            // outlive the call, and `data` addresses exactly `ByteWidth`
            // bytes; the out-parameter receives an owned interface pointer.
            unsafe {
                self.device.CreateBuffer(
                    &raw const desc,
                    Some(&raw const data),
                    Some(&raw mut buffer),
                )
            }
            .map_err(|e| MediaError::CaptureUnavailable(format!("CreateBuffer failed: {e}")))?;
            let sizes = buffer.ok_or_else(|| {
                MediaError::CaptureUnavailable(
                    "Direct3D reported success with no buffer".to_owned(),
                )
            })?;
            Ok(ScalePath {
                from,
                to,
                sizes,
                last: None,
            })
        }
    }

    #[cfg(feature = "encode-mf-zero-copy")]
    #[allow(
        clippy::cast_precision_loss,
        reason = "a viewport is in floats; texture sizes are far inside f32's exact integer range"
    )]
    /// One pass of a pixel shader over the whole of `source` into `output`,
    /// which is as large as the numbers with it say.
    pub(in crate::capture) fn draw_over(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        (vertex, pixel): (&ID3D11VertexShader, &ID3D11PixelShader),
        constants: &ID3D11Buffer,
        source: &ID3D11Texture2D,
        (output, width, height): (&ID3D11Texture2D, u32, u32),
    ) -> Result<()> {
        let refused = |what: &str, e: windows::core::Error| {
            MediaError::CaptureUnavailable(format!("{what} failed: {e}"))
        };
        let multithread = context
            .cast::<ID3D11Multithread>()
            .map_err(|e| refused("ID3D11Multithread", e))?;
        let mut read: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: the texture is borrowed for the call, no descriptor
        // means "the whole texture as it is", and the out-parameter
        // receives an owned view.
        unsafe { device.CreateShaderResourceView(source, None, Some(&raw mut read)) }
            .map_err(|e| refused("CreateShaderResourceView", e))?;
        let mut write: Option<ID3D11RenderTargetView> = None;
        // SAFETY: as above.
        unsafe { device.CreateRenderTargetView(output, None, Some(&raw mut write)) }
            .map_err(|e| refused("CreateRenderTargetView", e))?;
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // SAFETY: every call borrows interfaces this function holds and
        // locals that outlive it. `Enter`/`Leave` bracket the pass so the
        // state it sets cannot be interleaved with another thread's use
        // of the same immediate context, and the views are unbound again
        // before `Leave`, so the output is never still a render target
        // when the encoder's video processor reads it.
        unsafe {
            multithread.Enter();
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(vertex, None);
            context.PSSetShader(pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(constants.clone())]));
            context.PSSetShaderResources(0, Some(&[read]));
            context.RSSetState(None);
            context.RSSetViewports(Some(&[viewport]));
            context.OMSetBlendState(None, None, u32::MAX);
            context.OMSetDepthStencilState(None, 0);
            context.OMSetRenderTargets(Some(&[write]), None::<&ID3D11DepthStencilView>);
            context.Draw(3, 0);
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            context.PSSetShaderResources(0, Some(&[None]));
            multithread.Leave();
        }
        Ok(())
    }

    /// A GPU-resident frame of one flat colour, on a Direct3D device of this
    /// function's own (ADR 0073).
    ///
    /// What a test of the zero-copy path needs and a live duplication cannot
    /// give it: a frame whose exact pixels are known, on a machine that may
    /// have no duplicable desktop, and without taking the one duplication
    /// this process is allowed. `None` means this machine has no Direct3D 11
    /// hardware device at all, which is a skip and not a failure.
    #[cfg(all(test, feature = "encode-mf-zero-copy"))]
    pub(crate) fn gpu_test_frame(width: u32, height: u32, fill: u8) -> Option<Frame> {
        let pixels = vec![fill; (width as usize) * (height as usize) * BYTES_PER_PIXEL];
        gpu_test_frame_of(width, height, &pixels).map(|(frame, _scaler)| frame)
    }

    /// [`gpu_test_frame`] with pixels of the caller's choosing, and the
    /// scaler of its device, which the caller holds for as long as it wants
    /// the frame to be reducible on the GPU (ADR 0139). `None` also when
    /// `pixels` is not `width`x`height` BGRA, or the device has no video
    /// processing.
    #[cfg(all(test, feature = "encode-mf-zero-copy"))]
    pub(crate) fn gpu_test_frame_of(
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Option<(Frame, std::sync::Arc<GpuScaler>)> {
        if pixels.len() != (width as usize) * (height as usize) * BYTES_PER_PIXEL {
            return None;
        }
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: as `Active::open`'s call, except that no adapter is named,
        // which is what D3D_DRIVER_TYPE_HARDWARE means: "the default one".
        // Both out-parameters are locals that outlive the call.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        }
        .ok()?;
        let (device, context) = (device?, context?);
        if !enable_multithread_protection(&device) {
            return None;
        }
        let scaler = GpuScaler::new(&device, &context)?;
        let texture = GpuTexture::new(
            &device,
            &context,
            width,
            height,
            Some(std::sync::Arc::downgrade(&scaler)),
        )
        .ok()?;
        // SAFETY: with no destination box the whole subresource is written,
        // reading `RowPitch * Height` bytes from `pixels`, which is exactly
        // that long and outlives the call.
        unsafe {
            context.UpdateSubresource(
                &texture.texture,
                0,
                None,
                pixels.as_ptr().cast(),
                width * u32::try_from(BYTES_PER_PIXEL).ok()?,
                0,
            );
        }
        Some((
            Frame {
                width,
                height,
                format: PixelFormat::Bgra8,
                timestamp_us: 0,
                data: Vec::new(),
                gpu: Some(std::sync::Arc::new(texture)),
            },
            scaler,
        ))
    }

    impl Staging {
        /// Allocates a CPU-readable BGRA8 texture of exactly `width`x`height`.
        fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                // A staging texture is never bound to the pipeline; it exists
                // only to be mapped, which is what makes the CPU read legal.
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
                MiscFlags: 0,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            // SAFETY: `desc` is a local that outlives the call and is only
            // read; `texture` receives an owned interface pointer on success.
            unsafe { device.CreateTexture2D(&raw const desc, None, Some(&raw mut texture)) }
                .map_err(|e| {
                    MediaError::CaptureUnavailable(format!(
                        "allocating a {width}x{height} readback texture failed: {e}"
                    ))
                })?;
            let texture = texture.ok_or_else(|| {
                MediaError::CaptureUnavailable(
                    "Direct3D reported success with no readback texture".to_owned(),
                )
            })?;
            Ok(Self {
                texture,
                width,
                height,
            })
        }
    }

    /// The pixels of a BGRA8 texture, for the tests of what draws one.
    #[cfg(all(test, feature = "encode-mf-zero-copy"))]
    pub(in crate::capture) fn read_picture(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        picture: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        let staging = Staging::new(device, width, height)?;
        // SAFETY: a GPU-side copy between two textures of one description.
        unsafe { context.CopyResource(&staging.texture, picture) };
        read_back(context, &staging.texture, width, height)
    }

    /// Copies a mapped staging texture into an owned, tightly packed buffer.
    ///
    /// Direct3D's `RowPitch` is at least `width * 4` and usually more, while
    /// [`Frame::data`] is what the encoders index with a `width * 4` stride, so
    /// the rows are repacked rather than handed over as-is.
    fn read_back(
        context: &ID3D11DeviceContext,
        staging: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `staging` was created with D3D11_USAGE_STAGING and
        // D3D11_CPU_ACCESS_READ, which is what makes a D3D11_MAP_READ of
        // subresource 0 legal; `mapped` is a local that outlives the call.
        unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped)) }.map_err(
            |e| MediaError::CaptureInterrupted(format!("mapping the captured frame failed: {e}")),
        )?;

        let row_pitch = mapped.RowPitch as usize;
        let row_bytes = (width as usize) * BYTES_PER_PIXEL;
        let mapped_len = row_pitch.checked_mul(height as usize);

        let copied = match mapped_len {
            Some(len) if !mapped.pData.is_null() && row_pitch >= row_bytes => {
                // SAFETY: Map guarantees `pData` addresses `RowPitch * Height`
                // readable bytes of a 2D staging texture until the matching
                // Unmap below, and the pointer is checked non-null here. The
                // slice is confined to this block: every byte read out of it
                // is copied into an owned Vec before Unmap runs.
                Some(unsafe {
                    let src = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len);
                    let mut out = Vec::with_capacity(row_bytes * (height as usize));
                    for row in 0..(height as usize) {
                        let start = row * row_pitch;
                        out.extend_from_slice(&src[start..start + row_bytes]);
                    }
                    out
                })
            }
            _ => None,
        };

        // SAFETY: balances the Map above. It has to run even on the rejected
        // path: a staging texture left mapped can never be copied into again.
        unsafe { context.Unmap(staging, 0) };

        copied.ok_or_else(|| {
            MediaError::CaptureInterrupted(
                "desktop duplication mapped an unusable frame buffer".to_owned(),
            )
        })
    }

    /// How many quarter turns clockwise take a duplicated surface of a monitor
    /// turned by `rotation` to the desktop as it is shown (ADR 0162).
    ///
    /// Desktop Duplication hands the surface back unturned, the way the panel
    /// scans it out: Microsoft's duplication sample draws a `ROTATE90`
    /// surface's top-left corner at the desktop's top-right, so `ROTATE90` is
    /// one quarter turn clockwise and `ROTATE270` three.
    const fn quarter_turns(rotation: DXGI_MODE_ROTATION) -> u8 {
        match rotation {
            DXGI_MODE_ROTATION_ROTATE90 => 1,
            DXGI_MODE_ROTATION_ROTATE180 => 2,
            DXGI_MODE_ROTATION_ROTATE270 => 3,
            // `IDENTITY`, and `UNSPECIFIED`, which a duplication never reports.
            _ => 0,
        }
    }

    /// A tightly packed BGRA8 picture `width` x `height`, turned `turns`
    /// quarter turns clockwise. A picture with no turn comes back as it was.
    fn turn_upright(data: Vec<u8>, width: u32, height: u32, turns: u8) -> Vec<u8> {
        /// Pixels per side of the square the copy walks in, so both the rows
        /// it reads and the rows it writes stay in cache.
        const TILE: usize = 64;

        if turns.is_multiple_of(4) {
            return data;
        }
        let (width, height) = (width as usize, height as usize);
        let (out_width, out_height) = if turns % 2 == 1 {
            (height, width)
        } else {
            (width, height)
        };
        let mut out = vec![0u8; data.len()];
        for tile_y in (0..out_height).step_by(TILE) {
            for tile_x in (0..out_width).step_by(TILE) {
                for y in tile_y..(tile_y + TILE).min(out_height) {
                    for x in tile_x..(tile_x + TILE).min(out_width) {
                        // The source pixel the upright one at `x`, `y` is.
                        let (from_x, from_y) = match turns % 4 {
                            1 => (y, height - 1 - x),
                            2 => (width - 1 - x, height - 1 - y),
                            _ => (width - 1 - y, x),
                        };
                        let from = (from_y * width + from_x) * BYTES_PER_PIXEL;
                        let to = (y * out_width + x) * BYTES_PER_PIXEL;
                        out[to..to + BYTES_PER_PIXEL]
                            .copy_from_slice(&data[from..from + BYTES_PER_PIXEL]);
                    }
                }
            }
        }
        out
    }

    /// A cursor bitmap as `GetFramePointerShape` hands it back: still in
    /// whichever of the three DXGI shape encodings the OS chose, since that
    /// choice is what [`composite_pointer`] switches on.
    struct PointerShape {
        kind: u32,
        width: u32,
        height: u32,
        pitch: u32,
        /// The point under the pointer, from the shape's top-left. Compositing
        /// never needs it — `PointerPosition` already names the top-left —
        /// but a guest drawing the cursor at its own pointer does (ADR 0138).
        hotspot: (i32, i32),
        pixels: Vec<u8>,
    }

    /// Reads the current cursor bitmap off `duplication`.
    ///
    /// Only called when `DXGI_OUTDUPL_FRAME_INFO::PointerShapeBufferSize` is
    /// nonzero, i.e. the shape changed since the last acquire - Desktop
    /// Duplication does not repeat it on every frame.
    fn fetch_pointer_shape(
        duplication: &IDXGIOutputDuplication,
        buffer_size: u32,
    ) -> Result<PointerShape> {
        let mut buffer = vec![0u8; buffer_size as usize];
        let mut required = 0u32;
        let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        // SAFETY: `buffer` is a locally owned allocation exactly
        // `buffer_size` bytes long, which is what `GetFramePointerShape`
        // requires the capacity argument to match; `required` and
        // `shape_info` are locals that outlive the call and are only written
        // to.
        unsafe {
            duplication.GetFramePointerShape(
                buffer_size,
                buffer.as_mut_ptr().cast(),
                &raw mut required,
                &raw mut shape_info,
            )
        }
        .map_err(|e| {
            MediaError::CaptureInterrupted(format!("reading the cursor shape failed: {e}"))
        })?;
        buffer.truncate(required as usize);
        Ok(PointerShape {
            kind: shape_info.Type,
            width: shape_info.Width,
            height: shape_info.Height,
            pitch: shape_info.Pitch,
            hotspot: (shape_info.HotSpot.x, shape_info.HotSpot.y),
            pixels: buffer,
        })
    }

    /// Draws `shape` onto `data` with its top-left corner at `pos`, clipped
    /// to `frame_width`x`frame_height`.
    ///
    /// `pos` needs no hotspot adjustment: DXGI's `PointerPosition.Position`
    /// already names where the shape's top-left corner belongs (MSDN,
    /// `DXGI_OUTDUPL_POINTER_POSITION`).
    fn composite_pointer(
        data: &mut [u8],
        frame_width: u32,
        frame_height: u32,
        pos: (i32, i32),
        shape: &PointerShape,
    ) {
        if shape.kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0.cast_unsigned() {
            composite_monochrome(data, frame_width, frame_height, pos, shape);
        } else if shape.kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned() {
            composite_color(data, frame_width, frame_height, pos, shape, false);
        } else if shape.kind
            == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                .0
                .cast_unsigned()
        {
            composite_color(data, frame_width, frame_height, pos, shape, true);
        }
        // Any other value is a shape type this DXGI version does not
        // document; leaving the frame undrawn is the honest degradation.
    }

    /// `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR` / `..._MASKED_COLOR`: a 32bpp
    /// BGRA bitmap.
    ///
    /// Plain `COLOR` alpha-blends normally. `MASKED_COLOR` reuses the alpha
    /// byte as a 1-bit AND mask instead of real alpha (MSDN): a set bit means
    /// XOR the color onto the background (used for cursors like the text
    /// I-beam that must stay visible over any background), a clear bit means
    /// draw the color opaque.
    fn composite_color(
        data: &mut [u8],
        frame_width: u32,
        frame_height: u32,
        pos: (i32, i32),
        shape: &PointerShape,
        masked: bool,
    ) {
        let (pos_x, pos_y) = pos;
        for row in 0..shape.height {
            let Some(dst_y) = pos_y
                .checked_add_unsigned(row)
                .filter(|y| u32::try_from(*y).is_ok_and(|y| y < frame_height))
            else {
                continue;
            };
            let src_row = (row * shape.pitch) as usize;
            for col in 0..shape.width {
                let Some(dst_x) = pos_x
                    .checked_add_unsigned(col)
                    .filter(|x| u32::try_from(*x).is_ok_and(|x| x < frame_width))
                else {
                    continue;
                };
                let src_off = src_row + (col as usize) * BYTES_PER_PIXEL;
                let Some(src) = shape.pixels.get(src_off..src_off + BYTES_PER_PIXEL) else {
                    continue;
                };
                #[allow(
                    clippy::cast_sign_loss,
                    reason = "dst_x/dst_y were just checked non-negative and in range above"
                )]
                let dst_off =
                    ((dst_y as u32 * frame_width + dst_x as u32) as usize) * BYTES_PER_PIXEL;
                let Some(dst) = data.get_mut(dst_off..dst_off + BYTES_PER_PIXEL) else {
                    continue;
                };
                if masked {
                    if src[3] == 0 {
                        dst[0] = src[0];
                        dst[1] = src[1];
                        dst[2] = src[2];
                    } else {
                        dst[0] ^= src[0];
                        dst[1] ^= src[1];
                        dst[2] ^= src[2];
                    }
                    dst[3] = 0xFF;
                } else {
                    let alpha = u16::from(src[3]);
                    if alpha == 0 {
                        continue;
                    }
                    if alpha == 0xFF {
                        dst[..3].copy_from_slice(&src[..3]);
                    } else {
                        for c in 0..3 {
                            let s = u16::from(src[c]);
                            let d = u16::from(dst[c]);
                            // s, d in 0..=255 and alpha in 1..=254 here (0 and
                            // 255 are handled above), so the blend is always
                            // in 0..=255: never a truncating cast.
                            #[allow(
                                clippy::cast_possible_truncation,
                                reason = "blend of two u8 channels by a u8 alpha over 255 is bounded to 0..=255"
                            )]
                            let blended = ((s * alpha + d * (255 - alpha)) / 255) as u8;
                            dst[c] = blended;
                        }
                    }
                    dst[3] = 0xFF;
                }
            }
        }
    }

    /// `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME`: a 1bpp AND mask stacked
    /// directly above a 1bpp XOR mask of the same size, so `shape.height` is
    /// double the actual cursor height (MSDN).
    ///
    /// Per-pixel result follows the classic Win32 monochrome cursor rule:
    /// AND=1,XOR=0 leaves the background alone (transparent), AND=0,XOR=0 is
    /// opaque black, AND=0,XOR=1 is opaque white, AND=1,XOR=1 inverts
    /// whatever is already there.
    fn composite_monochrome(
        data: &mut [u8],
        frame_width: u32,
        frame_height: u32,
        pos: (i32, i32),
        shape: &PointerShape,
    ) {
        let (pos_x, pos_y) = pos;
        let cursor_height = shape.height / 2;
        for row in 0..cursor_height {
            let Some(dst_y) = pos_y
                .checked_add_unsigned(row)
                .filter(|y| u32::try_from(*y).is_ok_and(|y| y < frame_height))
            else {
                continue;
            };
            let and_row = (row * shape.pitch) as usize;
            let xor_row = ((row + cursor_height) * shape.pitch) as usize;
            for col in 0..shape.width {
                let Some(dst_x) = pos_x
                    .checked_add_unsigned(col)
                    .filter(|x| u32::try_from(*x).is_ok_and(|x| x < frame_width))
                else {
                    continue;
                };
                let byte_index = (col / 8) as usize;
                let bit = 7 - (col % 8);
                let (Some(&and_byte), Some(&xor_byte)) = (
                    shape.pixels.get(and_row + byte_index),
                    shape.pixels.get(xor_row + byte_index),
                ) else {
                    continue;
                };
                let and_bit = (and_byte >> bit) & 1;
                let xor_bit = (xor_byte >> bit) & 1;
                #[allow(
                    clippy::cast_sign_loss,
                    reason = "dst_x/dst_y were just checked non-negative and in range above"
                )]
                let dst_off =
                    ((dst_y as u32 * frame_width + dst_x as u32) as usize) * BYTES_PER_PIXEL;
                let Some(dst) = data.get_mut(dst_off..dst_off + BYTES_PER_PIXEL) else {
                    continue;
                };
                match (and_bit, xor_bit) {
                    (0, 0) => {
                        dst[0] = 0;
                        dst[1] = 0;
                        dst[2] = 0;
                        dst[3] = 0xFF;
                    }
                    (0, 1) => {
                        dst[0] = 0xFF;
                        dst[1] = 0xFF;
                        dst[2] = 0xFF;
                        dst[3] = 0xFF;
                    }
                    (1, 0) => {}
                    _ => {
                        dst[0] ^= 0xFF;
                        dst[1] ^= 0xFF;
                        dst[2] ^= 0xFF;
                    }
                }
            }
        }
    }

    /// Maps a failure while opening a duplication.
    ///
    /// Everything here is "capture cannot run right now", never
    /// [`MediaError::PermissionDenied`]: Desktop Duplication has no user-facing
    /// prompt to decline, so reporting one would tell the UI to blame the host
    /// for something they were never asked (§18).
    fn map_start_error(error: &windows::core::Error) -> MediaError {
        let code = error.code();
        if code == E_ACCESSDENIED {
            // Distinct from the generic branch below: `WindowsCapturer`'s own
            // reopen loop (see `next_frame`) matches on this variant to keep
            // retrying instead of giving up on the first failed reopen
            // (docs/bugs/11-uac-degradation.md).
            return MediaError::SecureDesktopActive(
                "the secure desktop (lock screen, UAC prompt or fast user switch) is in the foreground"
                    .to_owned(),
            );
        }
        let reason = if code == E_INVALIDARG {
            // MSDN: DuplicateOutput reports E_INVALIDARG when the calling
            // process is already duplicating this output. One duplication per
            // output per process is the hard limit, which is why `start`
            // drops any previous one first.
            "this process is already duplicating this display"
        } else if code == DXGI_ERROR_UNSUPPORTED {
            "this display does not support desktop duplication (a hybrid-graphics or remote session can do this)"
        } else if code == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE {
            "the maximum number of desktop duplications on this display is already in use"
        } else if code == DXGI_ERROR_SESSION_DISCONNECTED {
            "this session is disconnected"
        } else {
            return MediaError::CaptureUnavailable(format!("DuplicateOutput failed: {error}"));
        };
        MediaError::CaptureUnavailable(format!("desktop duplication is unavailable: {reason}"))
    }

    /// Maps a failure on a duplication that was already running.
    ///
    /// Once frames have started, a failure means capture stopped, which is
    /// [`MediaError::CaptureInterrupted`] rather than "unavailable" — the
    /// distinction the caller needs to revoke instead of retrying (§18).
    ///
    /// One exception, since `docs/bugs/11-uac-degradation.md`:
    /// `DXGI_ERROR_ACCESS_LOST`/`E_ACCESSDENIED` come back
    /// [`MediaError::SecureDesktopActive`] instead. That is still "stop
    /// capturing this instant", but `WindowsCapturer::next_frame` absorbs it
    /// with its own reopen-with-backoff loop and only turns it into a real
    /// [`MediaError::CaptureInterrupted`] — the caller's cue to revoke —
    /// once that loop's attempt budget is exhausted. Every other code here
    /// still means revoke immediately; the caller is not expected to retry
    /// them.
    ///
    /// The recognized codes get a specific reason so the UI can say what
    /// happened; the rest still stop capture rather than being swallowed.
    fn map_runtime_error(error: &windows::core::Error) -> MediaError {
        let code = error.code();
        if code == DXGI_ERROR_ACCESS_LOST || code == E_ACCESSDENIED {
            return MediaError::SecureDesktopActive(
                "the desktop changed: a screen lock, a UAC prompt, a user switch or a mode change"
                    .to_owned(),
            );
        }
        let reason = if code == DXGI_ERROR_SESSION_DISCONNECTED {
            "the session was disconnected"
        } else if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
            "the graphics device was reset or removed"
        } else {
            return MediaError::CaptureInterrupted(format!("desktop duplication failed: {error}"));
        };
        MediaError::CaptureInterrupted(format!("capture stopped: {reason}"))
    }

    /// Bookkeeping for `WindowsCapturer::next_frame`'s reopen-with-backoff
    /// loop, kept apart from `Active` so it survives the duplication being
    /// dropped and can be driven with an injected clock in tests
    /// (`docs/bugs/11-uac-degradation.md`).
    #[derive(Debug)]
    struct Recovery {
        /// Earliest instant the next reopen attempt may run.
        next_attempt_at: Instant,
        /// Reason from the most recent failed reopen (or the failure that
        /// started this recovery), surfaced to the caller on every poll.
        reason: String,
    }

    impl Recovery {
        /// Starts tracking a recovery whose first attempt is due immediately:
        /// there is no reason to wait out a backoff before ever trying once.
        fn started(reason: String) -> Self {
            Self {
                next_attempt_at: Instant::now(),
                reason,
            }
        }

        /// Whether a reopen attempt is due at `now`.
        fn due(&self, now: Instant) -> bool {
            now >= self.next_attempt_at
        }

        /// Schedules the next attempt one backoff interval after `now`, and
        /// updates the reason a caller polling in between should see.
        fn schedule_next(&mut self, now: Instant, reason: String) {
            self.reason = reason;
            self.next_attempt_at = now + Duration::from_millis(SECURE_DESKTOP_RECOVERY_BACKOFF_MS);
        }
    }

    /// What [`WindowsCapturer::start`] keeps from one attempt to open a
    /// duplication: the duplication itself, or — when the secure desktop
    /// refused it — a recovery due at once. Generic over the duplication so
    /// the decision can be tested without a display.
    fn begin<A>(opened: Result<A>) -> Result<(Option<A>, Option<Recovery>)> {
        match opened {
            Ok(active) => Ok((Some(active), None)),
            Err(MediaError::SecureDesktopActive(reason)) => {
                Ok((None, Some(Recovery::started(reason))))
            }
            Err(other) => Err(other),
        }
    }

    /// DXGI Desktop Duplication capturer (§11; ADR 0012).
    #[derive(Debug, Default)]
    pub struct WindowsCapturer {
        active: Option<Active>,
        /// What [`ScreenCapturer::start`] was last asked to capture, kept so a
        /// reopen after the secure desktop clears targets the same monitor.
        target: Option<CaptureTarget>,
        /// Set while a duplication lost to the secure desktop is being
        /// retried; cleared as soon as a reopen succeeds or the attempt
        /// budget in [`Recovery::record_attempt`] is exhausted.
        recovering: Option<Recovery>,
        /// Whether the guest draws the cursor itself, as last set through
        /// [`ScreenCapturer::set_cursor_embedded`]. Kept here and not only on
        /// the duplication, which is replaced after every UAC prompt, lock
        /// screen and mode change: a fresh one drew the cursor into the
        /// picture, next to the one the guest already draws, and kept every
        /// frame off the GPU path.
        separate_cursor: bool,
        /// The monitor that exists only in software (ADR 0198). Outlives
        /// [`ScreenCapturer::stop`].
        virtual_display: Option<WindowsVirtualDisplay>,
        /// The virtual display's index, once it is there.
        virtual_target: Option<CaptureTarget>,
        /// The monitor being captured is away while it changes its size.
        /// There is nothing to capture until [`ScreenCapturer::start`] is
        /// told where it came back.
        target_away: bool,
    }

    impl WindowsCapturer {
        /// Creates a capturer that opens a duplication on
        /// [`ScreenCapturer::start`].
        #[must_use]
        pub const fn new() -> Self {
            Self {
                active: None,
                target: None,
                recovering: None,
                separate_cursor: false,
                virtual_display: None,
                virtual_target: None,
                target_away: false,
            }
        }

        /// Frames per second this backend is polled at (§11, §14).
        #[must_use]
        pub const fn suggested_fps() -> u8 {
            ENCODE_DEFAULT_FPS
        }

        /// How many displays this host can currently capture, which is the
        /// exclusive upper bound of [`CaptureTarget::Display`].
        ///
        /// # Errors
        /// [`MediaError::CaptureUnavailable`] if DXGI cannot be reached at all.
        pub fn display_count() -> Result<usize> {
            attached_monitors().map(|monitors| monitors.len())
        }

        /// Every display this host can capture, in the order
        /// [`CaptureTarget::Display`] indexes (§11 `MonitorsList`; ADR 0028).
        ///
        /// # Errors
        /// [`MediaError::CaptureUnavailable`] if DXGI cannot be reached at all.
        pub fn attached_monitors_info() -> Result<Vec<crate::capture::HostMonitor>> {
            attached_monitors().map(|monitors| host_monitors(&monitors))
        }

        /// Every mode `target`'s monitor supports, via `EnumDisplaySettingsW`
        /// against the DXGI `DeviceName` of that same output
        /// (docs/bugs/16-host-display-mode.md #1).
        ///
        /// Never fails outward: any step this cannot complete (no such
        /// monitor, DXGI unreachable) collapses to an empty list, the same
        /// honest-empty contract [`crate::capture::ScreenCapturer::
        /// display_modes`]'s default documents.
        fn display_modes_for(target: CaptureTarget) -> Vec<crate::capture::DisplayMode> {
            let Ok(monitors) = attached_monitors() else {
                return Vec::new();
            };
            let Ok(monitor) = select(monitors, target) else {
                return Vec::new();
            };

            let mut modes = Vec::new();
            for index in 0u32.. {
                let mut devmode = DEVMODEW {
                    dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).unwrap_or(0),
                    ..Default::default()
                };
                // SAFETY: `devmode` is a zero-initialized DEVMODEW with
                // `dmSize` set as the API requires, and `DeviceName` is a
                // fixed-size buffer this DXGI output description already
                // owns — `EnumDisplaySettingsW` only ever reads it and
                // writes into `devmode`.
                let found = unsafe {
                    EnumDisplaySettingsW(
                        PCWSTR(monitor.desc.DeviceName.as_ptr()),
                        ENUM_DISPLAY_SETTINGS_MODE(index),
                        &raw mut devmode,
                    )
                };
                if !found.as_bool() {
                    // Past the last mode this device reports.
                    break;
                }
                if devmode.dmPelsWidth == 0 || devmode.dmPelsHeight == 0 {
                    continue;
                }
                modes.push(crate::capture::DisplayMode {
                    width: devmode.dmPelsWidth,
                    height: devmode.dmPelsHeight,
                    // 0 and 1 are MSDN's "use the display's default" sentinel
                    // values rather than a real rate; every mode this driver
                    // actually offers for switching reports a real one, so
                    // there is nothing honest to show for these and they are
                    // dropped rather than displayed as "@0Hz".
                    refresh_hz: devmode.dmDisplayFrequency,
                });
            }
            modes.retain(|mode| mode.refresh_hz > 1);
            // The rate this monitor runs at right now, so folding one mode
            // per resolution keeps it wherever the target resolution offers
            // it rather than pushing the screen to the highest rate the
            // driver lists there.
            let current_hz = Self::current_display_mode_for(target).map(|mode| mode.refresh_hz);
            crate::capture::fold_display_modes_by_resolution(modes, current_hz)
        }

        /// Switches `target`'s monitor to `mode` via `ChangeDisplaySettingsExW`
        /// (docs/bugs/16-host-display-mode.md #2, #3).
        ///
        /// Two-step, as task 3 asks: `CDS_TEST` first, so a driver that would
        /// refuse the mode is caught before anything on screen actually
        /// moves, and only then the real, permanent-for-this-session apply.
        /// Deliberately **not** `CDS_UPDATEREGISTRY`: this is a change for
        /// the current session only, so a crash or a hard power loss between
        /// this call and the caller's own restore leaves nothing behind for
        /// the registry to remember — a reboot alone recovers the monitor's
        /// configured mode (ADR 0048).
        fn apply_display_mode(
            target: CaptureTarget,
            mode: crate::capture::DisplayMode,
        ) -> Result<()> {
            let monitors = attached_monitors()?;
            let monitor = select(monitors, target)?;

            let devmode = DEVMODEW {
                dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).unwrap_or(0),
                dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
                dmPelsWidth: mode.width,
                dmPelsHeight: mode.height,
                dmDisplayFrequency: mode.refresh_hz,
                ..Default::default()
            };
            // SAFETY: `devmode` is a plain, fully initialized DEVMODEW with
            // `dmSize`/`dmFields` set as the API requires; `DeviceName` comes
            // from a DXGI output description this process already owns, and
            // `ChangeDisplaySettingsExW` only reads both.
            let test = unsafe {
                ChangeDisplaySettingsExW(
                    PCWSTR(monitor.desc.DeviceName.as_ptr()),
                    Some(&raw const devmode),
                    None,
                    CDS_TEST,
                    None,
                )
            };
            if test != DISP_CHANGE_SUCCESSFUL {
                return Err(MediaError::CaptureUnavailable(format!(
                    "the driver refused a test apply of {}x{}@{}Hz: {test:?}",
                    mode.width, mode.height, mode.refresh_hz
                )));
            }
            // SAFETY: same as above; this is the real apply of a mode the
            // test just confirmed the driver accepts.
            let result = unsafe {
                ChangeDisplaySettingsExW(
                    PCWSTR(monitor.desc.DeviceName.as_ptr()),
                    Some(&raw const devmode),
                    None,
                    CDS_TYPE(0),
                    None,
                )
            };
            if result == DISP_CHANGE_SUCCESSFUL {
                Ok(())
            } else {
                Err(MediaError::CaptureUnavailable(format!(
                    "ChangeDisplaySettingsExW refused {}x{}@{}Hz: {result:?}",
                    mode.width, mode.height, mode.refresh_hz
                )))
            }
        }

        /// The mode `target`'s monitor is set up with right now, via
        /// `EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)` (docs/bugs/
        /// 16-host-display-mode.md #3).
        fn current_display_mode_for(target: CaptureTarget) -> Option<crate::capture::DisplayMode> {
            let monitors = attached_monitors().ok()?;
            let monitor = select(monitors, target).ok()?;
            let mut devmode = DEVMODEW {
                dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).unwrap_or(0),
                ..Default::default()
            };
            // SAFETY: as `display_modes_for` above, with the `ENUM_CURRENT_
            // SETTINGS` sentinel in place of an enumeration index.
            let found = unsafe {
                EnumDisplaySettingsW(
                    PCWSTR(monitor.desc.DeviceName.as_ptr()),
                    ENUM_CURRENT_SETTINGS,
                    &raw mut devmode,
                )
            };
            if !found.as_bool()
                || devmode.dmPelsWidth == 0
                || devmode.dmPelsHeight == 0
                || devmode.dmDisplayFrequency <= 1
            {
                return None;
            }
            Some(crate::capture::DisplayMode {
                width: devmode.dmPelsWidth,
                height: devmode.dmPelsHeight,
                refresh_hz: devmode.dmDisplayFrequency,
            })
        }
    }

    impl ScreenCapturer for WindowsCapturer {
        /// Opens a duplication on `target` — or, when the secure desktop is
        /// in the foreground right now, starts already inside the reopen loop
        /// of [`next_frame`](Self::next_frame).
        ///
        /// A lock screen at the moment a viewer arrives is not a platform
        /// that cannot capture: it is the same episode `next_frame` rides out
        /// for a viewer who was already watching, and it clears the same way.
        /// Refusing here registered no viewer at all, so a session that
        /// resumed after a network drop while the host was locked had no
        /// picture for the rest of its life — every media dial ended on "no
        /// viewer holds a view grant", unlocked or not. Every other failure
        /// still refuses: a monitor that does not exist is the caller's
        /// mistake, not an episode to wait out.
        fn start(&mut self, target: CaptureTarget) -> Result<()> {
            // Drop any previous duplication first: Windows caps how many a
            // display may have, so a restart must not compete with itself.
            self.active = None;
            self.recovering = None;
            self.target_away = false;
            self.target = Some(target);
            (self.active, self.recovering) = begin(Active::open(target, !self.separate_cursor))?;
            Ok(())
        }

        /// One poll, plus the secure-desktop reopen loop of
        /// `docs/bugs/11-uac-degradation.md`.
        ///
        /// A duplication lost to `MediaError::SecureDesktopActive` is not
        /// handed back to the caller as a failure on the spot: it is dropped
        /// here and reopening is retried on later polls, at most once per
        /// [`SECURE_DESKTOP_RECOVERY_BACKOFF_MS`]. Every poll while that is
        /// running returns `Err(MediaError::SecureDesktopActive)` — never
        /// `Ok` — so the caller
        /// (`crates/runtime/src/view.rs::spawn_encode_loop`) knows to
        /// keep the session up and say so rather than to revoke.
        ///
        /// The retry has no attempt budget, and that is the point. It used to
        /// give up after two minutes and return `CaptureInterrupted`, which
        /// ended the encode loop for good and left this capturer with a
        /// target but no duplication and no recovery — so every later media
        /// session died on "capturer not started" too, and the guest's
        /// session fell apart minutes after the host's screen locked, never
        /// to come back when it unlocked. A lock screen is under the host
        /// operator's control and clears on its own schedule, which is not a
        /// deadline this side gets to set: the honest answer is to keep
        /// saying "blocked" for as long as it lasts. Every failure that is
        /// *not* the secure desktop still returns immediately, so a genuinely
        /// dead display still ends the session.
        fn next_frame(&mut self) -> Result<Option<Frame>> {
            if self.target_away {
                return Ok(None);
            }
            if let Some(active) = self.active.as_mut() {
                match active.next_frame() {
                    Err(MediaError::SecureDesktopActive(reason)) => {
                        self.active = None;
                        self.recovering = Some(Recovery::started(reason));
                    }
                    other => {
                        // A frame (or "nothing changed") is proof the
                        // duplication is healthy; a failure of any other kind
                        // is the caller's to handle, unrelated to recovery.
                        self.recovering = None;
                        return other;
                    }
                }
            }

            let (Some(target), Some(recovery)) = (self.target, self.recovering.as_mut()) else {
                // Reached only if `next_frame` is called before `start`:
                // `self.active` being `None` above would then leave
                // `recovering` unset too, since only the branch that just
                // set it falls through to here.
                return Err(MediaError::CaptureUnavailable(
                    "capturer not started".to_owned(),
                ));
            };

            let now = Instant::now();
            if !recovery.due(now) {
                return Err(MediaError::SecureDesktopActive(recovery.reason.clone()));
            }
            match Active::open(target, !self.separate_cursor) {
                Ok(active) => {
                    self.active = Some(active);
                    self.recovering = None;
                    // The duplication is fresh; nothing has been acquired
                    // from it yet, so honestly there is no frame this poll.
                    Ok(None)
                }
                Err(MediaError::SecureDesktopActive(reason)) => {
                    recovery.schedule_next(now, reason.clone());
                    Err(MediaError::SecureDesktopActive(reason))
                }
                Err(other) => {
                    self.recovering = None;
                    Err(other)
                }
            }
        }

        fn stop(&mut self) {
            // Releasing IDXGIOutputDuplication is what actually stops Windows
            // from handing this process desktop frames; there is nothing else
            // to tear down, and dropping twice is a no-op.
            self.active = None;
            self.recovering = None;
            self.target_away = false;
            self.target = None;
        }

        /// While a duplication is live, `None` comes back only once
        /// `Active::next_frame` has waited out its whole timeout for something
        /// to send (ADR 0139). Without one — mid-recovery — the answers are
        /// immediate.
        fn waits_for_change(&self) -> bool {
            self.active.is_some()
        }

        fn input_capability(&self) -> InputCapability {
            // SendInput reaches the whole desktop, the same way XTEST does on
            // X11. `lumepeer-core` has already authorized every event by the
            // time an injector sees it (§2.3, §11).
            InputCapability::Full
        }

        fn cursor_shape(&mut self) -> Option<CursorShapeData> {
            let active = self.active.as_mut()?;
            if active.reported_shape_seq == Some(active.pointer_shape_seq) {
                return None;
            }
            let shape = to_cursor_shape(active.pointer_shape.as_ref()?)?;
            // Recorded only once the shape passed the bound of §14: one that
            // was refused must be reconsidered if a later frame reports it.
            active.reported_shape_seq = Some(active.pointer_shape_seq);
            Some(shape)
        }

        fn set_cursor_embedded(&mut self, embedded: bool) {
            self.separate_cursor = !embedded;
            if let Some(active) = self.active.as_mut()
                && active.embed_cursor != embedded
            {
                active.embed_cursor = embedded;
                // The picture genuinely changed: the next frame either gains
                // or loses a cursor, and the §11.1 hash must not call it a
                // duplicate.
                active.last_hash = None;
            }
        }

        /// Desktop Duplication only answers a present, and a still desktop
        /// may not present for minutes; GDI is the one way to have the screen
        /// as it is now (ADR 0141), once the duplication has been checked
        /// ([`Active::snapshot`]).
        fn snapshot(&mut self) -> Option<Frame> {
            let active = self.active.as_mut()?;
            match active.snapshot() {
                Ok(frame) => frame,
                // Lost while no loop was polling it: dropped, and the reopen
                // loop started, exactly as `next_frame` does, so the caller's
                // first poll answers `SecureDesktopActive` and the guest gets
                // the secure-desktop path (docs/bugs/11-uac-degradation.md,
                // ADR 0049) rather than a stream that ends.
                Err(MediaError::SecureDesktopActive(reason)) => {
                    self.active = None;
                    self.recovering = Some(Recovery::started(reason));
                    None
                }
                // Anything else the caller's next poll meets the ordinary
                // way: a snapshot is best effort and never ends a loop.
                Err(error) => {
                    tracing::debug!(%error, "no snapshot of the screen");
                    None
                }
            }
        }

        fn display_modes(&self, target: CaptureTarget) -> Vec<crate::capture::DisplayMode> {
            Self::display_modes_for(target)
        }

        /// Windows enumerates and switches modes through `ChangeDisplaySettingsEx`
        /// (ADR 0048).
        fn display_modes_supported(&self) -> bool {
            true
        }

        fn set_display_mode(
            &mut self,
            target: CaptureTarget,
            mode: crate::capture::DisplayMode,
        ) -> Result<()> {
            Self::apply_display_mode(target, mode)
        }

        fn current_display_mode(
            &self,
            target: CaptureTarget,
        ) -> Option<crate::capture::DisplayMode> {
            Self::current_display_mode_for(target)
        }

        fn virtual_display_supported(&self) -> bool {
            windows_virtual::supported()
        }

        fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> Result<()> {
            if !self.virtual_display_supported() {
                return Err(MediaError::CaptureUnavailable(
                    "this process cannot make a virtual display on this Windows".to_owned(),
                ));
            }
            let Some(display) = &self.virtual_display else {
                let display = WindowsVirtualDisplay::new(spec).map_err(|error| {
                    MediaError::CaptureUnavailable(format!("no virtual display: {error}"))
                })?;
                self.virtual_display = Some(display);
                return Ok(());
            };
            // Let go of the monitor before Windows takes it away: a capture
            // that finds it gone is a capture that has failed.
            if self.target.is_some() && self.target == self.virtual_target {
                self.active = None;
                self.recovering = None;
                self.target_away = true;
            }
            self.virtual_target = None;
            display.resize(spec);
            Ok(())
        }

        fn virtual_display(&mut self) -> VirtualDisplayState {
            let Some(display) = &self.virtual_display else {
                return VirtualDisplayState::None;
            };
            let output = match display.progress() {
                Progress::Starting => return VirtualDisplayState::Starting,
                Progress::Ready(output) => output,
                Progress::Failed(reason) => {
                    self.virtual_display = None;
                    return VirtualDisplayState::Failed(reason);
                }
            };
            // DXGI may list the monitor a moment after GDI does.
            let Ok(monitors) = attached_monitors() else {
                return VirtualDisplayState::Starting;
            };
            let found = monitors
                .iter()
                .position(|monitor| monitor.desc.DeviceName == output)
                .and_then(|index| host_monitors(&monitors).get(index).copied());
            let Some(monitor) = found else {
                return VirtualDisplayState::Starting;
            };
            self.virtual_target = Some(CaptureTarget::Display(monitor.id));
            VirtualDisplayState::Ready(monitor)
        }

        fn remove_virtual_display(&mut self) {
            self.virtual_target = None;
            self.virtual_display = None;
        }
    }

    /// Turns a DXGI cursor bitmap into the premultiplied BGRA of §11's
    /// `CursorShapeData`, or `None` when it is not a shape that can travel.
    ///
    /// Three encodings arrive here and only one of them is already what the
    /// wire wants:
    ///
    /// - `COLOR` is 32bpp BGRA with **straight** alpha, so it is premultiplied
    ///   on the way out. Skipping that step doubles the brightness of every
    ///   antialiased edge on the guest's screen.
    /// - `MASKED_COLOR` reuses the alpha byte as a 1-bit AND mask: clear means
    ///   draw the colour opaque, set means XOR it onto whatever is behind.
    /// - `MONOCHROME` is a 1bpp AND mask stacked above a 1bpp XOR mask, so its
    ///   reported height is twice the cursor's.
    ///
    /// XOR with black changes nothing, so those pixels are transparent: that is
    /// how a masked cursor marks everything around its picture, and painting it
    /// put a black square behind the hand a program shows while dragging.
    ///
    /// XOR with any other colour is the case an RGBA overlay cannot express at
    /// all: it is a function of the pixels underneath, and the guest is drawing
    /// on a layer above the video where those are not available. Every remote-desktop client has to
    /// choose, and this one renders an inverting pixel as opaque black —
    /// the overwhelmingly common inverting cursor is the text I-beam, and it
    /// sits over a light background almost every time it is used. The
    /// alternative is not "better colours", it is keeping the cursor composited
    /// into the video, which is exactly what a host without this channel does.
    fn to_cursor_shape(shape: &PointerShape) -> Option<CursorShapeData> {
        // Before the conversion buffer is sized, not after: §14's bound is
        // checked on both sides of the wire, and this is the side that would
        // otherwise allocate first and refuse second.
        let area = (shape.width as usize).checked_mul(shape.height as usize)?;
        if area == 0 || area > MAX_CURSOR_SHAPE_PIXELS {
            return None;
        }
        let kind = shape.kind;
        if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0.cast_unsigned() {
            return monochrome_cursor(shape);
        }
        let masked = kind
            == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                .0
                .cast_unsigned();
        if !masked && kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned() {
            // A shape type this DXGI version does not document. Sending
            // nothing keeps the guest's overlay empty, which is honest;
            // guessing at the layout would draw noise over the picture.
            return None;
        }
        color_cursor(shape, masked)
    }

    /// `COLOR` and `MASKED_COLOR`, both 32bpp with the same geometry.
    fn color_cursor(shape: &PointerShape, masked: bool) -> Option<CursorShapeData> {
        let (width, height) = (shape.width, shape.height);
        let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * BYTES_PER_PIXEL);
        for row in 0..height {
            let row_start = (row * shape.pitch) as usize;
            for column in 0..width {
                let offset = row_start + (column as usize) * BYTES_PER_PIXEL;
                let source = shape.pixels.get(offset..offset + BYTES_PER_PIXEL)?;
                if masked {
                    // Alpha is an AND mask here, not alpha: clear draws the
                    // colour, set XORs it onto what is behind (see
                    // `to_cursor_shape`).
                    pixels.extend_from_slice(&match source {
                        [blue, green, red, 0] => [*blue, *green, *red, 0xFF],
                        [0, 0, 0, _] => [0, 0, 0, 0],
                        _ => [0, 0, 0, 0xFF],
                    });
                } else {
                    let alpha = u16::from(source[3]);
                    for channel in source.iter().take(3) {
                        pixels.push(premultiply(*channel, alpha));
                    }
                    pixels.push(source[3]);
                }
            }
        }
        bounded_cursor_shape(
            u16::try_from(width).ok()?,
            u16::try_from(height).ok()?,
            u16::try_from(shape.hotspot.0).ok()?,
            u16::try_from(shape.hotspot.1).ok()?,
            pixels,
        )
    }

    /// `MONOCHROME`: a 1bpp AND mask stacked directly above a 1bpp XOR mask,
    /// so the reported height is twice the cursor's.
    ///
    /// Halving the height is the step `composite_monochrome` also takes and
    /// the one that is easiest to lose when this logic is moved; without it
    /// the shape is twice as tall as the cursor and its bottom half is the
    /// XOR mask drawn as if it were pixels.
    fn monochrome_cursor(shape: &PointerShape) -> Option<CursorShapeData> {
        let height = shape.height / 2;
        let width = shape.width;
        let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * BYTES_PER_PIXEL);
        for row in 0..height {
            let and_row = (row * shape.pitch) as usize;
            let xor_row = ((row + height) * shape.pitch) as usize;
            for column in 0..width {
                let byte_index = (column / 8) as usize;
                let bit = 7 - (column % 8);
                let and_byte = *shape.pixels.get(and_row + byte_index)?;
                let xor_byte = *shape.pixels.get(xor_row + byte_index)?;
                let and_bit = (and_byte >> bit) & 1;
                let xor_bit = (xor_byte >> bit) & 1;
                // Opaque white where the XOR mask paints through a clear AND
                // bit, transparent where the AND bit alone is set, and opaque
                // black for both the plain-black case and the inverting one
                // (see `to_cursor_shape` for why inversion lands here).
                pixels.extend_from_slice(match (and_bit, xor_bit) {
                    (0, 1) => &[0xFF, 0xFF, 0xFF, 0xFF],
                    (1, 0) => &[0, 0, 0, 0],
                    _ => &[0, 0, 0, 0xFF],
                });
            }
        }
        bounded_cursor_shape(
            u16::try_from(width).ok()?,
            u16::try_from(height).ok()?,
            u16::try_from(shape.hotspot.0).ok()?,
            u16::try_from(shape.hotspot.1).ok()?,
            pixels,
        )
    }

    /// One straight-alpha channel, premultiplied.
    fn premultiply(channel: u8, alpha: u16) -> u8 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a product of two bytes divided by 255 is itself a byte"
        )]
        let scaled = (u16::from(channel) * alpha / 255) as u8;
        scaled
    }

    /// Extra mouse buttons carried in `MOUSEINPUT.mouseData` alongside
    /// `MOUSEEVENTF_XDOWN`/`MOUSEEVENTF_XUP` (winuser.h; a stable Win32 ABI
    /// constant, not re-exposed under `Win32_UI_Input_KeyboardAndMouse`).
    const XBUTTON1: u32 = 0x0001;
    const XBUTTON2: u32 = 0x0002;

    /// Named keys the guest can send that are not a single character (§9.1's
    /// `logical`, matching `apps/desktop/src/view-window.ts`'s `NAMED_KEYS`
    /// table plus its `0xe100 + N` F-key encoding one to one). Everything
    /// else `Self::key` treats as a Unicode code point.
    fn named_key_vk(logical: u32) -> Option<VIRTUAL_KEY> {
        Some(match logical {
            0x08 => VK_BACK,
            0x09 => VK_TAB,
            0x0d => VK_RETURN,
            0x1b => VK_ESCAPE,
            0x7f => VK_DELETE,
            0xe000 => VK_LEFT,
            0xe001 => VK_UP,
            0xe002 => VK_RIGHT,
            0xe003 => VK_DOWN,
            0xe004 => VK_HOME,
            0xe005 => VK_END,
            0xe006 => VK_PRIOR,
            0xe007 => VK_NEXT,
            0xe008 => VK_INSERT,
            0xe010 => VK_SHIFT,
            0xe011 => VK_CONTROL,
            0xe012 => VK_MENU,
            0xe013 => VK_LWIN,
            0xe014 => VK_CAPITAL,
            0xe015 => VK_APPS,
            0xe016 => VK_SNAPSHOT,
            0xe017 => VK_SCROLL,
            0xe018 => VK_PAUSE,
            0xe019 => VK_NUMLOCK,
            0xe101..=0xe118 => VIRTUAL_KEY(VK_F1.0 + u16::try_from(logical - 0xe101).unwrap_or(0)),
            _ => return None,
        })
    }

    /// One physical key, as this injector has to press it: the virtual key
    /// Windows names it by, and whether its scan code carries the `E0`
    /// prefix.
    ///
    /// Both halves matter. The virtual key is what an accelerator listens for
    /// — Ctrl+C is `VK_CONTROL` plus `'C'`, not the letter 'c'. The scan code
    /// is what anything reading the keyboard *below* the window sees, and
    /// there is one on every desktop that matters here: a `VMware` Workstation
    /// window with a virtual machine in it takes the keyboard through a
    /// low-level hook and hands the guest OS scan codes. A `KEYEVENTF_UNICODE`
    /// press carries the character where the scan code belongs, which the VM
    /// reads as a key: '1' arrived as N (docs/bugs/17-remote-hotkeys.md,
    /// ADR 0115).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct PhysicalKey {
        vk: VIRTUAL_KEY,
        /// Set for the keys the `E0` prefix distinguishes from a same-named
        /// one elsewhere on the keyboard: the right-hand modifiers, the
        /// navigation cluster (as opposed to the numpad), and the numpad's
        /// own Enter and divide.
        extended: bool,
    }

    /// A numpad virtual key, `offset` digits along from `VK_NUMPAD0`.
    const fn numpad(offset: u16) -> VIRTUAL_KEY {
        VIRTUAL_KEY(VK_NUMPAD0.0 + offset)
    }

    /// A function-key virtual key, `offset` along from `VK_F1`.
    const fn function_key(offset: u16) -> VIRTUAL_KEY {
        VIRTUAL_KEY(VK_F1.0 + offset)
    }

    /// The key an evdev code names, or `None` for one this table does not
    /// know.
    ///
    /// evdev because that is what `InputEventPayload::scancode` has always
    /// meant on this wire — the X11 injector reads it as `keycode - 8` — so
    /// one physical encoding crosses the network and each host platform
    /// translates from it. A code outside the table is not an error: the
    /// caller falls back to typing the character, which is what every key did
    /// before this existed.
    fn physical_key(scancode: u32) -> Option<PhysicalKey> {
        // Every arm below is a bounded range, so the subtraction cannot wrap
        // and the result cannot exceed a `u16`; `unwrap_or` is there because
        // the compiler has no way to know that, not because 0 is a sensible
        // answer.
        let from = |base: u32| u16::try_from(scancode.saturating_sub(base)).unwrap_or(0);
        let (vk, extended) = match scancode {
            1 => (VK_ESCAPE, false),
            // The digit row. ASCII '1'..'9' then '0' are their own virtual
            // keys, in the order the row is laid out.
            2..=10 => (VIRTUAL_KEY(u16::from(b'1') + from(2)), false),
            11 => (VIRTUAL_KEY(u16::from(b'0')), false),
            12 => (VK_OEM_MINUS, false),
            13 => (VK_OEM_PLUS, false),
            14 => (VK_BACK, false),
            15 => (VK_TAB, false),
            16 => (VIRTUAL_KEY(u16::from(b'Q')), false),
            17 => (VIRTUAL_KEY(u16::from(b'W')), false),
            18 => (VIRTUAL_KEY(u16::from(b'E')), false),
            19 => (VIRTUAL_KEY(u16::from(b'R')), false),
            20 => (VIRTUAL_KEY(u16::from(b'T')), false),
            21 => (VIRTUAL_KEY(u16::from(b'Y')), false),
            22 => (VIRTUAL_KEY(u16::from(b'U')), false),
            23 => (VIRTUAL_KEY(u16::from(b'I')), false),
            24 => (VIRTUAL_KEY(u16::from(b'O')), false),
            25 => (VIRTUAL_KEY(u16::from(b'P')), false),
            26 => (VK_OEM_4, false),
            27 => (VK_OEM_6, false),
            28 => (VK_RETURN, false),
            29 => (VK_LCONTROL, false),
            30 => (VIRTUAL_KEY(u16::from(b'A')), false),
            31 => (VIRTUAL_KEY(u16::from(b'S')), false),
            32 => (VIRTUAL_KEY(u16::from(b'D')), false),
            33 => (VIRTUAL_KEY(u16::from(b'F')), false),
            34 => (VIRTUAL_KEY(u16::from(b'G')), false),
            35 => (VIRTUAL_KEY(u16::from(b'H')), false),
            36 => (VIRTUAL_KEY(u16::from(b'J')), false),
            37 => (VIRTUAL_KEY(u16::from(b'K')), false),
            38 => (VIRTUAL_KEY(u16::from(b'L')), false),
            39 => (VK_OEM_1, false),
            40 => (VK_OEM_7, false),
            41 => (VK_OEM_3, false),
            42 => (VK_LSHIFT, false),
            43 => (VK_OEM_5, false),
            44 => (VIRTUAL_KEY(u16::from(b'Z')), false),
            45 => (VIRTUAL_KEY(u16::from(b'X')), false),
            46 => (VIRTUAL_KEY(u16::from(b'C')), false),
            47 => (VIRTUAL_KEY(u16::from(b'V')), false),
            48 => (VIRTUAL_KEY(u16::from(b'B')), false),
            49 => (VIRTUAL_KEY(u16::from(b'N')), false),
            50 => (VIRTUAL_KEY(u16::from(b'M')), false),
            51 => (VK_OEM_COMMA, false),
            52 => (VK_OEM_PERIOD, false),
            53 => (VK_OEM_2, false),
            54 => (VK_RSHIFT, false),
            55 => (VK_MULTIPLY, false),
            56 => (VK_LMENU, false),
            57 => (VK_SPACE, false),
            58 => (VK_CAPITAL, false),
            59..=68 => (function_key(from(59)), false),
            69 => (VK_NUMLOCK, false),
            70 => (VK_SCROLL, false),
            71 => (numpad(7), false),
            72 => (numpad(8), false),
            73 => (numpad(9), false),
            74 => (VK_SUBTRACT, false),
            75 => (numpad(4), false),
            76 => (numpad(5), false),
            77 => (numpad(6), false),
            78 => (VK_ADD, false),
            79 => (numpad(1), false),
            80 => (numpad(2), false),
            81 => (numpad(3), false),
            82 => (numpad(0), false),
            83 => (VK_DECIMAL, false),
            86 => (VK_OEM_102, false),
            87 => (function_key(10), false),
            88 => (function_key(11), false),
            // The numpad's Enter is the same virtual key as the main one and
            // is told apart only by the prefix — which is exactly what the
            // flag is for.
            96 => (VK_RETURN, true),
            97 => (VK_RCONTROL, true),
            98 => (VK_DIVIDE, true),
            99 => (VK_SNAPSHOT, true),
            100 => (VK_RMENU, true),
            102 => (VK_HOME, true),
            103 => (VK_UP, true),
            104 => (VK_PRIOR, true),
            105 => (VK_LEFT, true),
            106 => (VK_RIGHT, true),
            107 => (VK_END, true),
            108 => (VK_DOWN, true),
            109 => (VK_NEXT, true),
            110 => (VK_INSERT, true),
            111 => (VK_DELETE, true),
            119 => (VK_PAUSE, false),
            125 => (VK_LWIN, true),
            126 => (VK_RWIN, true),
            127 => (VK_APPS, true),
            183..=194 => (function_key(from(183) + 12), false),
            _ => return None,
        };
        Some(PhysicalKey { vk, extended })
    }

    /// A key exactly as this host pressed it — what `SendInput` was given,
    /// less the key-up flag — so that its release can go out the same way.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct HostKey {
        vk: VIRTUAL_KEY,
        scan: u16,
        flags: KEYBD_EVENT_FLAGS,
    }

    /// `ToUnicodeEx`'s "leave the keyboard state alone" bit (Windows 10 1607
    /// and later): asking what a dead key types must not leave that dead key
    /// pending for whoever types next.
    const TO_UNICODE_KEEP_STATE: u32 = 0x4;

    /// The keyboard layout Windows will read an injected scan code with: the
    /// one of the thread that owns the foreground window. Layouts are per
    /// thread, and this process's own — a `LocalSystem` worker's especially
    /// (ADR 0114) — says nothing about the one the operator is typing into.
    fn foreground_layout() -> HKL {
        // SAFETY: no arguments; answers a window handle, null when nothing
        // is in the foreground.
        let window = unsafe { GetForegroundWindow() };
        // SAFETY: a lookup by handle that answers 0 for a null or dead
        // window; no process id is asked for.
        let thread = unsafe { GetWindowThreadProcessId(window, None) };
        // SAFETY: a lookup by thread id; 0 is this thread, which is the
        // right fallback when there is no foreground window to ask about.
        unsafe { GetKeyboardLayout(thread) }
    }

    /// Image names of the programs that hand this machine's keyboard on to
    /// another machine by scan code: virtual-machine consoles and remote
    /// desktop clients (ADR 0119). Compared lower-case.
    const SCAN_CODE_CONSOLES: [&str; 9] = [
        "vmware.exe",
        "vmware-vmx.exe",
        "vmplayer.exe",
        "vmrc.exe",
        "virtualboxvm.exe",
        "virtualbox.exe",
        "vmconnect.exe",
        "mstsc.exe",
        "msrdc.exe",
    ];

    /// Whether the window in front hands the keyboard on by scan code, so
    /// that every key has to go as the key under the guest's finger and
    /// nothing else (ADR 0119).
    ///
    /// Such a window reads the keyboard below itself and passes the scan code
    /// to another machine, which applies *its own* layout. What this host's
    /// layout would make of the key does not matter there, and a character
    /// sent as itself (`KEYEVENTF_UNICODE`) is the worst answer of all: its
    /// code goes where the scan code belongs, so 'h' arrived in a `VMware`
    /// guest as F6 and 'o' as Page Up whenever the host's layout could not
    /// type the letter (ADR 0115's fallback) — the stream of stray function
    /// and navigation keys that read as a Ctrl stuck down.
    fn foreground_reads_scan_codes() -> bool {
        // SAFETY: no arguments; answers a window handle, null when nothing is
        // in the foreground.
        let window = unsafe { GetForegroundWindow() };
        let mut pid = 0u32;
        // SAFETY: a window handle (a null or dead one answers 0) and a stack
        // slot for the process id.
        unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
        if pid == 0 {
            return false;
        }
        // SAFETY: opening by id with the narrowest right that names the image;
        // the handle is closed below on every path.
        let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let mut path = [0u16; 1024];
        let mut len = u32::try_from(path.len()).unwrap_or(0);
        // SAFETY: a live process handle, a buffer of `len` UTF-16 units and
        // the slot the written length comes back in.
        let named = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &raw mut len,
            )
        };
        // SAFETY: the handle OpenProcess returned above, closed once.
        unsafe {
            let _ = CloseHandle(process);
        }
        if named.is_err() {
            return false;
        }
        let path = String::from_utf16_lossy(path.get(..len as usize).unwrap_or_default());
        let name = path
            .rsplit('\\')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        is_scan_code_console(&name)
    }

    /// The lookup half of [`foreground_reads_scan_codes`], on the image name
    /// alone so it can be tested.
    fn is_scan_code_console(name: &str) -> bool {
        SCAN_CODE_CONSOLES.contains(&name) || name.starts_with("qemu-system-")
    }

    /// The key under the guest's finger as a keyboard's own set-1 scan code
    /// (ADR 0119).
    ///
    /// The evdev codes of the main block, 1 through 88, *are* set-1 scan codes
    /// with no prefix — Q is 16 in both, `LeftCtrl` 29 — so those go out as
    /// exactly that, independent of any layout. [`Self::by_position`] goes
    /// through the host's virtual key instead, which is right for an
    /// accelerator but asks the host's layout where the key is: on an AZERTY
    /// host the key a US guest calls Q is the one Windows maps to A. The rest,
    /// the `E0` block included, have no such identity and go the ordinary way.
    fn by_hardware_position(scancode: u32, key: PhysicalKey) -> HostKey {
        match u16::try_from(scancode) {
            Ok(scan @ 1..=88) if !key.extended => HostKey {
                vk: VIRTUAL_KEY(0),
                scan,
                flags: KEYEVENTF_SCANCODE,
            },
            _ => WindowsInjector::by_position(key),
        }
    }

    /// The key on `layout` that types exactly `ch` at the guest's shift
    /// level, as the scan code a real keyboard would send — or `None`, and
    /// then the character goes as itself (ADR 0115).
    ///
    /// This is what makes typing reach a virtual machine. A `VMware` window
    /// reads the scan code of every keystroke and hands it to the guest OS,
    /// and `KEYEVENTF_UNICODE` puts the *character* in that field: '1' is
    /// 0x31, which is the scan code of N, and a letter is 0x61..0x7A, which
    /// names no key at all. So typed digits came out as letters inside the
    /// VM and typed letters as nothing.
    ///
    /// Two candidates, and a candidate counts only if the host really types
    /// `ch` with it: the key under the guest's own finger, and whichever key
    /// the host's layout carries `ch` on. They are the same key when the two
    /// layouts agree; when they do not (a Russian guest's '.' sits where a US
    /// host has '/'), the second finds the host's own. A numpad digit's own
    /// key is never a candidate — what it presses depends on the host's
    /// `NumLock`, which may not be the guest's — so the digit row types it.
    fn typed_key(
        ch: char,
        position: Option<PhysicalKey>,
        shifted: bool,
        layout: HKL,
    ) -> Option<HostKey> {
        // Outside the BMP a character is two UTF-16 units, and no key types
        // that.
        let unit = u16::try_from(u32::from(ch)).ok()?;
        let follows_num_lock =
            |vk: VIRTUAL_KEY| (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk.0) || vk == VK_DECIMAL;
        let under_finger = position
            .map(|key| key.vk)
            .filter(|vk| !follows_num_lock(*vk));
        // SAFETY: a pure lookup against a layout handle, integers in and out.
        let scanned = unsafe { VkKeyScanExW(unit, layout) };
        // The low byte is the virtual key; -1 is "no key types this".
        let on_layout = (scanned != -1).then(|| VIRTUAL_KEY(scanned.cast_unsigned() & 0x00FF));
        [under_finger, on_layout]
            .into_iter()
            .flatten()
            .find_map(|vk| {
                // SAFETY: a pure lookup against a layout handle, integers in and
                // out; 0 for a virtual key with no scan code.
                let scan =
                    unsafe { MapVirtualKeyExW(u32::from(vk.0), MAPVK_VK_TO_VSC_EX, Some(layout)) };
                let low = u16::try_from(scan & 0x00FF).ok()?;
                if low == 0 || !types_exactly(vk, u32::from(low), unit, shifted, layout) {
                    return None;
                }
                let mut flags = KEYEVENTF_SCANCODE;
                if scan >> 8 == 0xE0 {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                Some(HostKey {
                    vk: VIRTUAL_KEY(0),
                    scan: low,
                    flags,
                })
            })
    }

    /// Whether pressing `vk` on `layout` types exactly the one UTF-16 unit
    /// `unit`, with Shift as the guest holds it and `CapsLock` either way.
    ///
    /// Either way because this host cannot read its own `CapsLock` reliably
    /// from a thread that never receives keyboard input, and the guest's
    /// `CapsLock` presses reach it anyway, so the two normally agree. A dead
    /// key answers negative and an `AltGr` character is not produced without
    /// `AltGr` held, so both stay characters.
    fn types_exactly(vk: VIRTUAL_KEY, scan: u32, unit: u16, shifted: bool, layout: HKL) -> bool {
        let mut state = [0u8; 256];
        if shifted {
            state[usize::from(VK_SHIFT.0)] = 0x80;
        }
        [false, true].into_iter().any(|caps| {
            state[usize::from(VK_CAPITAL.0)] = u8::from(caps);
            let mut typed = [0u16; 4];
            // SAFETY: `state` and `typed` are live, fully initialized arrays
            // for the call and nothing retains them; the keep-state flag
            // means the call changes no keyboard state of anybody's.
            let count = unsafe {
                ToUnicodeEx(
                    u32::from(vk.0),
                    scan,
                    &state,
                    &mut typed,
                    TO_UNICODE_KEEP_STATE,
                    Some(layout),
                )
            };
            count == 1 && typed[0] == unit
        })
    }

    /// Consecutive absolute moves that must fail to land before the injector
    /// decides something has taken the pointer and starts sending relative
    /// motion instead.
    ///
    /// More than one because a single miss is also what an ordinary race
    /// looks like — the host's own mouse moving between the injection and the
    /// read-back — and a session must not flip modes over one of those.
    const GRAB_MISSES_BEFORE_RELATIVE: u8 = 3;

    /// How far, in pixels, an absolute move may land from where it was aimed
    /// and still count as having landed. Absolute injection is normalized
    /// through a 0..=65535 grid, so a pixel or two of rounding is expected;
    /// a grabbed pointer does not move at all.
    const GRAB_TOLERANCE_PX: i32 = 4;

    /// While relative, how many moves to send before spending one on an
    /// absolute probe to find out whether the grab is over. About a second at
    /// the frame rates §11 paces input at.
    const GRAB_PROBE_EVERY: u8 = 30;

    /// Denominator of the absolute-move coordinate space `MOUSEEVENTF_ABSOLUTE`
    /// normalizes the primary display to.
    const ABSOLUTE_RANGE: i32 = 65_535;

    /// Whether an absolute move counts as having landed, given where it was
    /// aimed, where the cursor was read back, and the same two facts from the
    /// move before it.
    ///
    /// **The question is not "is the cursor where it was aimed".** That is
    /// what this asked at first, and it is the wrong question, because
    /// `SendInput` is asynchronous: the injected move is processed by the raw
    /// input thread, and a `GetCursorPos` issued immediately afterwards can
    /// still answer with the position from *before* it. On a machine where
    /// that race goes the same way every time — and there is nothing to stop
    /// it doing so — every single move read back as a miss, the injector
    /// concluded after three of them that something held the pointer, and it
    /// switched a perfectly ordinary desktop to relative motion for the rest
    /// of the session. Relative motion is subject to the host's own pointer
    /// acceleration, so the cursor then drifted away from wherever the
    /// operator was pointing and clicks landed somewhere else: the same
    /// symptom as the grab this was written to survive (ADR 0065, ADR 0092).
    ///
    /// The question that distinguishes them is **did the cursor move at all
    /// when it was asked to**. A grabbed pointer is pinned: `GetCursorPos`
    /// answers the same coordinates however far the aim travels. A read-back
    /// that is merely late answers *the previous aim*, which changes as the
    /// operator moves. So:
    ///
    /// - Close to the aim: landed, and no further argument needed.
    /// - Nothing was asked of it (the aim did not move): no evidence either
    ///   way, and a still pointer must not accumulate misses.
    /// - Otherwise: a miss only if the cursor is at exactly the coordinates
    ///   the last read-back gave. Anything else is a pointer this injector is
    ///   moving, whatever lag it is showing.
    fn absolute_move_landed(
        aimed: (i32, i32),
        previous_aim: Option<(i32, i32)>,
        landed: (i32, i32),
        previous_landed: Option<(i32, i32)>,
    ) -> bool {
        if (landed.0 - aimed.0).abs() <= GRAB_TOLERANCE_PX
            && (landed.1 - aimed.1).abs() <= GRAB_TOLERANCE_PX
        {
            return true;
        }
        if previous_aim == Some(aimed) {
            return true;
        }
        // No previous read-back to compare against: the first move of a
        // session says nothing about whether anything holds the pointer.
        previous_landed != Some(landed)
    }

    /// Input injection through `SendInput` (§11).
    ///
    /// Almost stateless: every call synthesizes one already-authorized event
    /// and nothing here ever consults a grant (§2.3, §11), matching
    /// `X11Injector`. The one thing it does remember is where the pointer was
    /// last asked to go, which is what {@link `Self::move_to`} needs to send
    /// motion as a delta when the pointer has been taken away from it.
    #[derive(Debug, Default)]
    pub struct WindowsInjector {
        /// Where the last absolute move read the cursor back, which is what
        /// [`absolute_move_landed`] compares against to tell a pinned pointer
        /// from a late read-back (ADR 0092).
        read_back: Option<(i32, i32)>,
        /// The normalized position the guest last asked for, whether or not
        /// the pointer actually went there.
        asked: Option<(u16, u16)>,
        /// Which mechanism is currently reaching the pointer.
        grab: Grab,
        /// Guest keys this host pressed by scan code and has not released,
        /// by the guest's evdev code. The release — and every auto-repeat —
        /// goes out as the key that went down, whatever character the guest
        /// reports for it by then: Shift pressed mid-hold turns a Russian
        /// guest's '.' into ',', which a US host has on another key, and
        /// the first key would stay down (ADR 0115).
        down: BTreeMap<u32, HostKey>,
    }

    /// How the next pointer move has to be sent.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum PointerMode {
        /// Straight to a position, which is what works while nothing else
        /// holds the pointer.
        Absolute,
        /// As a delta, which is the only thing that reaches a pointer
        /// something else has taken.
        Relative,
    }

    /// Whether something else is holding the pointer, worked out from
    /// whether absolute moves are landing.
    ///
    /// Separate from the injection itself so the decision can be tested
    /// without a desktop: it is the part with states in it, and the part that
    /// decides whether an operator can drive a virtual machine at all
    /// (ADR 0065; docs/bugs/17-remote-hotkeys.md).
    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    struct Grab {
        /// Consecutive absolute moves that did not land where they were
        /// aimed.
        misses: u8,
        /// Whether this has concluded something else is holding the pointer.
        held: bool,
        /// Relative moves sent since the last absolute probe.
        since_probe: u8,
    }

    impl Grab {
        /// How the next move goes out, spending a probe slot when it is one.
        fn next_mode(&mut self) -> PointerMode {
            if !self.held {
                return PointerMode::Absolute;
            }
            self.since_probe = self.since_probe.saturating_add(1);
            if self.since_probe < GRAB_PROBE_EVERY {
                return PointerMode::Relative;
            }
            // A probe: one absolute move spent finding out whether the grab
            // is over. It is how a session recovers without the operator
            // having to do anything.
            self.since_probe = 0;
            PointerMode::Absolute
        }

        /// Records whether an absolute move landed where it was aimed, and
        /// answers whether that changed which mechanism is in use.
        fn landed(&mut self, on_target: bool) -> bool {
            if on_target {
                let changed = self.held;
                self.misses = 0;
                self.held = false;
                return changed;
            }
            // Already relative: a probe that missed says only that the grab
            // is still on, which is what was already believed.
            if self.held {
                return false;
            }
            self.misses = self.misses.saturating_add(1);
            if self.misses < GRAB_MISSES_BEFORE_RELATIVE {
                return false;
            }
            self.held = true;
            self.since_probe = 0;
            true
        }
    }

    impl WindowsInjector {
        /// Nothing to set up: `SendInput` needs no connection or handle.
        /// Fallible signature only to match `X11Injector::connect` and leave
        /// room for a future capability probe.
        ///
        /// # Errors
        /// Never, today.
        pub const fn connect() -> Result<Self> {
            Ok(Self {
                asked: None,
                read_back: None,
                grab: Grab {
                    misses: 0,
                    held: false,
                    since_probe: 0,
                },
                down: BTreeMap::new(),
            })
        }

        fn send(inputs: &[INPUT]) -> Result<()> {
            let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
            // SAFETY: `inputs` is a fully initialized, valid `&[INPUT]` for its
            // own length, exactly what `SendInput` requires; no pointer into it
            // is retained past this call.
            let sent = unsafe { SendInput(inputs, size) };
            if sent as usize != inputs.len() {
                // The Win32 error code is the only thing that tells UIPI
                // rejection (desktop locked, elevated foreground window, a
                // secure desktop from UAC) apart from every other cause; the
                // previous message swallowed it, which made this failure mode
                // indistinguishable from any other in the log (§18).
                let last_error = unsafe { windows::Win32::Foundation::GetLastError() };
                return Err(MediaError::InputUnavailable(format!(
                    "SendInput accepted {sent} of {} synthesized events (GetLastError = {last_error:?}; desktop locked or blocked by UIPI?)",
                    inputs.len()
                )));
            }
            Ok(())
        }

        fn key_vk(vk: VIRTUAL_KEY, pressed: bool) -> Result<()> {
            Self::press(
                Self::by_position(PhysicalKey {
                    vk,
                    // Windows works the prefix out from the virtual key on
                    // its own for the keys that only exist in one place; the
                    // ones that exist twice come through `physical_key`,
                    // which knows which of the two it is.
                    extended: false,
                }),
                pressed,
            )
        }

        /// One key by *position*, as the hardware scan code a real
        /// keyboard would have put on the wire — `KEYEVENTF_SCANCODE`, with no
        /// virtual key at all.
        ///
        /// This is the difference that lets a chord reach more than an ordinary
        /// window, and it is why `RustDesk`'s default "map mode" injects this way
        /// (`rdev::simulate_code`, which sets `KEYEVENTF_SCANCODE` and leaves
        /// `wVk` at 0). A `VMware`/`VirtualBox` window with a virtual machine in
        /// it, a full-screen game reading `DirectInput`, and an RDP client all
        /// read the keyboard *below* the window through the scan code; a press
        /// addressed by virtual key alone carries a scan code Windows fills in
        /// only as a hint and those consumers never see it, so keys typed
        /// towards a VM arrived nowhere (docs/bugs/17-remote-hotkeys.md). Sent
        /// by scan code, Windows itself resolves the virtual key from the host's
        /// current layout on the way up, so an accelerator (Ctrl+C) still fires
        /// for the ordinary window while the raw scan code also reaches the VM.
        ///
        /// `MapVirtualKeyW` answers for the host's own current layout, which is
        /// the layout the key is about to be pressed on. A virtual key with no
        /// scan code at all (some media and browser keys) answers 0; there is
        /// nothing to press by position then, so it falls back to the virtual
        /// key, which is exactly what it was before this existed.
        fn by_position(key: PhysicalKey) -> HostKey {
            // SAFETY: a pure lookup against the calling thread's keyboard
            // layout. It takes and returns plain integers, borrows nothing,
            // and answers 0 for a virtual key with no scan code.
            let scan =
                u16::try_from(unsafe { MapVirtualKeyW(u32::from(key.vk.0), MAPVK_VK_TO_VSC) })
                    .unwrap_or(0);
            let mut flags = KEYBD_EVENT_FLAGS::default();
            if key.extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            // By scan code whenever there is one — the path that reaches a VM;
            // by virtual key only for a key that has none to send.
            let vk = if scan == 0 {
                key.vk
            } else {
                flags |= KEYEVENTF_SCANCODE;
                VIRTUAL_KEY(0)
            };
            HostKey { vk, scan, flags }
        }

        /// Presses or releases a key exactly as `key` describes it.
        fn press(key: HostKey, pressed: bool) -> Result<()> {
            Self::send(&[INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key.vk,
                        wScan: key.scan,
                        dwFlags: if pressed {
                            key.flags
                        } else {
                            key.flags | KEYEVENTF_KEYUP
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }])
        }

        /// One UTF-16 code unit, sent by value rather than by virtual key: the
        /// guest's `logical` is a Unicode code point, not a layout-dependent
        /// key, and `KEYEVENTF_UNICODE` is exactly the escape hatch Windows
        /// gives for that (matches any layout, any language).
        fn key_unicode(unit: u16, pressed: bool) -> Result<()> {
            Self::send(&[INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: if pressed {
                            KEYEVENTF_UNICODE
                        } else {
                            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }])
        }

        /// Presses what the guest asked for, by position or by character.
        ///
        /// The order is the whole decision (docs/bugs/17-remote-hotkeys.md):
        ///
        /// 1. **By position, whenever there is one and the character is not
        ///    the point.** That is every keystroke under Ctrl, Alt or Meta —
        ///    a command is addressed to a virtual key, and Ctrl+C is
        ///    `VK_CONTROL` plus `'C'`, not the letter 'c'; a host handed 'c'
        ///    through `KEYEVENTF_UNICODE` produces a stray character with
        ///    Ctrl held and no copy at all, and on a Cyrillic layout not even
        ///    that, because the guest reports 'с' and a US-layout host cannot
        ///    type it. And it is every key that names itself rather than a
        ///    character: Enter, an arrow, a modifier, `PrintScreen`. Those
        ///    have to go by position for a second reason — a browser reports
        ///    `ctrlKey` on Ctrl's keydown and not on its keyup, so a rule
        ///    that read the modifiers alone would press the right-hand Ctrl
        ///    by position and release a generic one, which on Windows clears
        ///    the *left* key and leaves the right one held.
        /// 2. **By virtual key** when the guest sent no position for a key it
        ///    named, which is every guest older than this rule.
        /// 3. **Typing, by the host's own key for the character** when the
        ///    host's layout has one at the guest's shift level
        ///    ([`typed_key`], ADR 0115). The letter the operator meant still
        ///    appears, and it arrives with a real scan code, which is the only
        ///    thing a virtual machine's window reads.
        /// 4. **By character** for the rest — a character the host's layout
        ///    cannot type — so it appears whatever layout the host is set to.
        ///    Shift is not a chord modifier for exactly this reason: it
        ///    *selects* a character rather than commanding with it.
        ///
        /// Whatever went down by scan code comes back up — and repeats — as
        /// the same key, before any of that is asked again.
        fn key(
            &mut self,
            logical: u32,
            scancode: u32,
            modifiers: u32,
            pressed: bool,
        ) -> Result<()> {
            let held = if pressed {
                self.down.get(&scancode).copied()
            } else {
                self.down.remove(&scancode)
            };
            if let Some(key) = held {
                return Self::press(key, pressed);
            }
            let physical = physical_key(scancode);
            let host_key = match physical {
                // A virtual machine or a remote desktop in front: the key
                // itself, whatever it is and whatever it types here — the
                // machine behind that window reads scan codes and applies its
                // own layout (ADR 0119).
                Some(key) if foreground_reads_scan_codes() => {
                    Some(by_hardware_position(scancode, key))
                }
                Some(key) if is_chord(modifiers) || names_a_key(logical) => {
                    Some(Self::by_position(key))
                }
                // Only on the way down: a typed key that went down as a
                // character comes back up as one.
                _ if pressed && scancode != 0 && !names_a_key(logical) => char::from_u32(logical)
                    .and_then(|ch| {
                        typed_key(
                            ch,
                            physical,
                            modifiers & MODIFIER_SHIFT != 0,
                            foreground_layout(),
                        )
                    }),
                _ => None,
            };
            if let Some(key) = host_key {
                if pressed {
                    self.down.insert(scancode, key);
                }
                return Self::press(key, pressed);
            }
            if let Some(vk) = named_key_vk(logical) {
                return Self::key_vk(vk, pressed);
            }
            match char::from_u32(logical).filter(|_| !names_a_key(logical)) {
                Some(ch) => {
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        Self::key_unicode(*unit, pressed)?;
                    }
                    Ok(())
                }
                None => Err(MediaError::InputUnavailable(format!(
                    "logical key {logical} is neither a named key nor a valid code point, and scancode {scancode} names no key"
                ))),
            }
        }

        fn button(logical: u32, pressed: bool) -> Result<()> {
            let index = logical.saturating_sub(POINTER_BUTTON_LOGICAL_BASE);
            let (flags, mouse_data) = match (index, pressed) {
                (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
                (3, false) => (MOUSEEVENTF_XUP, XBUTTON1),
                (4, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
                (4, false) => (MOUSEEVENTF_XUP, XBUTTON2),
                _ => {
                    return Err(MediaError::InputUnavailable(format!(
                        "pointer button {index} is not supported"
                    )));
                }
            };
            Self::send(&[INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: mouse_data,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }])
        }

        /// One mouse event carrying `dx`/`dy` under `flags`.
        fn mouse(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS) -> Result<()> {
            Self::send(&[INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }])
        }

        /// Where a position normalized over the virtual desktop lands, in
        /// virtual-screen pixels — the coordinates `GetCursorPos` answers in.
        ///
        /// The virtual desktop, because that is what `MOUSEEVENTF_ABSOLUTE`
        /// with `MOUSEEVENTF_VIRTUALDESK` normalizes to, and the host has
        /// already mapped the guest's position onto it from the monitor the
        /// guest is looking at ([`onto_virtual_desktop`], ADR 0162) — this is
        /// the read-back of the very mapping `Self::mouse` is about to use,
        /// so it has to be the same one.
        fn absolute_pixels(x: u16, y: u16) -> (i32, i32) {
            let (left, top, right, bottom) = virtual_screen();
            // A metric that could not be read is a one-pixel screen here
            // rather than a division by zero.
            let across = |value: u16, span: i32| {
                (i32::from(value) * (span.max(1) - 1).max(1)) / ABSOLUTE_RANGE
            };
            (
                left + across(x, right - left),
                top + across(y, bottom - top),
            )
        }

        /// Where the pointer actually is, or `None` when this desktop will
        /// not say.
        fn cursor_now() -> Option<(i32, i32)> {
            let mut point = windows::Win32::Foundation::POINT::default();
            // SAFETY: `point` is a live, fully initialized `POINT` for the
            // duration of the call, which is all `GetCursorPos` requires; it
            // retains no pointer into it. It fails rather than writing
            // anything when the calling thread's desktop is not the input
            // desktop, which is exactly the case this must not guess at.
            unsafe { GetCursorPos(&raw mut point) }.ok()?;
            Some((point.x, point.y))
        }

        /// Moves the pointer to a normalized position, by whichever mechanism
        /// currently reaches it.
        ///
        /// Absolute motion is the right thing and stops working the moment
        /// something takes the pointer. A `VMware` Workstation window with a
        /// virtual machine in it does exactly that: while it holds the grab
        /// the host cursor is pinned and hidden, and every absolute move —
        /// injected or from the physical mouse — lands nowhere. What the VM
        /// is being driven by then is *relative* motion, read below the
        /// cursor, which is why a physical mouse still steers it and this
        /// injector did not (docs/bugs/17-remote-hotkeys.md; the grab itself
        /// is in docs/bugs/11-uac-degradation.md's neighbourhood but is not
        /// UIPI — running elevated changes nothing).
        ///
        /// So the mechanism is chosen by measurement rather than by
        /// configuration: aim, read the cursor back, and if it is not where
        /// it was aimed enough times running, send deltas instead. A probe
        /// every {@link `GRAB_PROBE_EVERY`} moves is what finds the grab has
        /// ended. Nothing here needs the operator to know a grab is happening
        /// or to press anything.
        fn move_to(&mut self, x: u16, y: u16) -> Result<()> {
            let previous = self.asked.replace((x, y));
            let aimed = Self::absolute_pixels(x, y);
            let previous_aim = previous.map(|(px, py)| Self::absolute_pixels(px, py));
            if self.grab.next_mode() == PointerMode::Relative {
                let from = previous_aim.unwrap_or(aimed);
                // A delta of nothing is not an event.
                if aimed == from {
                    return Ok(());
                }
                return Self::mouse(aimed.0 - from.0, aimed.1 - from.1, MOUSEEVENTF_MOVE);
            }

            Self::mouse(
                i32::from(x),
                i32::from(y),
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            )?;
            // A desktop that will not report the cursor tells this nothing
            // either way, so it changes nothing either way.
            let Some(landed) = Self::cursor_now() else {
                return Ok(());
            };
            let previous_landed = self.read_back.replace(landed);
            let on_target = absolute_move_landed(aimed, previous_aim, landed, previous_landed);
            if self.grab.landed(on_target) {
                if on_target {
                    tracing::info!("the pointer is free again: back to absolute motion");
                } else {
                    tracing::info!(
                        "absolute pointer moves are not landing; something holds the pointer, sending relative motion"
                    );
                }
            }
            Ok(())
        }

        fn wheel(dx: i16, dy: i16) -> Result<()> {
            let mut inputs = Vec::with_capacity(2);
            for (delta, flags) in [(dy, MOUSEEVENTF_WHEEL), (dx, MOUSEEVENTF_HWHEEL)] {
                if delta == 0 {
                    continue;
                }
                inputs.push(INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            // `mouseData` is a `DWORD` in WinAPI but read as a
                            // signed wheel delta; sign-extend through `i32` so
                            // a negative (scroll down/left) delta round-trips
                            // through the same two's-complement bit pattern.
                            mouseData: i32::from(delta).cast_unsigned(),
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
            if inputs.is_empty() {
                return Ok(());
            }
            Self::send(&inputs)
        }
    }

    impl InputInjector for WindowsInjector {
        fn inject(&mut self, event: &InputEventPayload) -> Result<()> {
            match event.detail {
                InputDetail::PointerMove { x, y } => self.move_to(x, y),
                InputDetail::Wheel { dx, dy } => Self::wheel(dx, dy),
                InputDetail::Press | InputDetail::Release => {
                    let pressed = matches!(event.detail, InputDetail::Press);
                    if event.logical >= POINTER_BUTTON_LOGICAL_BASE {
                        Self::button(event.logical, pressed)
                    } else {
                        self.key(event.logical, event.scancode, event.modifiers, pressed)
                    }
                }
            }
        }

        fn capability(&self) -> InputCapability {
            InputCapability::Full
        }

        fn keep_awake(&mut self) -> Result<()> {
            // Only between the two bounds (ADR 0123). Below the lower one,
            // somebody's recent input keeps the desktop awake already — and if
            // that input was a wake that took `beta`'s network, more input
            // would hold the network down. Past the upper one the desktop has
            // gone idle, and this would be the wake. A desktop that will not
            // say how long it has been idle is left alone for the same reason.
            let idle_ms = desktop_idle_ms();
            if !keep_awake_due(idle_ms) {
                tracing::debug!(?idle_ms, "the desktop does not need keeping awake now");
                return Ok(());
            }
            // A relative move of nothing. The cursor stays where it is, and it
            // still counts as input to the idle timer that screen-off, the
            // screen saver and the lock all run on (measured, ADR 0123).
            Self::mouse(0, 0, MOUSEEVENTF_MOVE)
        }

        fn wake_display(&mut self) -> Result<bool> {
            if !may_be_dark(desktop_idle_ms()) {
                return Ok(false);
            }
            // The same move of nothing. A power request keeps a display on but
            // does not turn one on; input does (measured, ADR 0217).
            Self::mouse(0, 0, MOUSEEVENTF_MOVE).map(|()| true)
        }
    }

    /// Whether a desktop idle for `idle_ms` may have turned its display off:
    /// past the point [`keep_awake_due`] stops at, which is under the shortest
    /// timeout there is.
    fn may_be_dark(idle_ms: Option<u64>) -> bool {
        idle_ms.is_some_and(|ms| ms >= KEEP_AWAKE_MAX_IDLE_MS)
    }

    /// Whether a desktop idle for `idle_ms` gets the keep-awake (ADR 0123):
    /// only between the two bounds, and never when the idle time is unknown.
    fn keep_awake_due(idle_ms: Option<u64>) -> bool {
        idle_ms.is_some_and(|ms| (KEEP_AWAKE_MIN_IDLE_MS..KEEP_AWAKE_MAX_IDLE_MS).contains(&ms))
    }

    /// Milliseconds since the last input of this session, or `None` when the
    /// session will not say.
    fn desktop_idle_ms() -> Option<u64> {
        let mut last = LASTINPUTINFO {
            cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).unwrap_or(0),
            dwTime: 0,
        };
        // SAFETY: `last` is a live `LASTINPUTINFO` with `cbSize` set, which is
        // all `GetLastInputInfo` requires; it keeps no pointer into it.
        if !unsafe { GetLastInputInfo(&raw mut last) }.as_bool() {
            return None;
        }
        // Both are the same 32-bit millisecond tick, so the difference is
        // right across its 49-day wrap as long as it is taken wrapping.
        // SAFETY: no arguments, no preconditions.
        let now = unsafe { GetTickCount() };
        Some(u64::from(now.wrapping_sub(last.dwTime)))
    }

    #[cfg(test)]
    mod tests {
        #![allow(
            clippy::unwrap_used,
            clippy::expect_used,
            reason = "a failed assumption must fail the test"
        )]

        use std::sync::Mutex;

        use super::*;

        /// A guest's position lands on the monitor it is looking at, wherever
        /// that monitor sits on the virtual desktop (ADR 0162).
        #[test]
        fn a_pointer_lands_on_the_captured_monitor() {
            // The pixel `onto` names, read back the way `absolute_pixels` reads
            // a virtual-desktop position.
            let back = |(x, y): (u16, u16), desktop: DesktopRect| {
                let across =
                    |value: u16, span: i32| (i32::from(value) * (span - 1)) / ABSOLUTE_RANGE;
                (
                    desktop.0 + across(x, desktop.2 - desktop.0),
                    desktop.1 + across(y, desktop.3 - desktop.1),
                )
            };
            let close = |(ax, ay): (i32, i32), (bx, by): (i32, i32)| {
                (ax - bx).abs() <= 1 && (ay - by).abs() <= 1
            };
            // One monitor: the virtual desktop is the monitor, and nothing moves.
            let single = (0, 0, 1920, 1080);
            assert_eq!(normalize_onto(0, 0, single, single), (0, 0));
            assert_eq!(
                normalize_onto(u16::MAX, u16::MAX, single, single),
                (u16::MAX, u16::MAX)
            );
            // A second monitor to the right of a 4K primary, and one above-left.
            let desktop = (-1080, -1920, 3840 + 2560, 2160);
            let right = (3840, 0, 3840 + 2560, 1440);
            let above_left = (-1080, -1920, 0, 0);
            for (monitor, (x, y), pixel) in [
                (right, (0, 0), (3840, 0)),
                (right, (u16::MAX, u16::MAX), (3840 + 2559, 1439)),
                (right, (32_768, 32_768), (3840 + 1279, 719)),
                (above_left, (0, 0), (-1080, -1920)),
                (above_left, (u16::MAX, u16::MAX), (-1, -1)),
            ] {
                let landed = back(normalize_onto(x, y, monitor, desktop), desktop);
                assert!(
                    close(landed, pixel),
                    "{monitor:?} {x},{y}: {landed:?}, not {pixel:?}"
                );
            }
        }

        /// A monitor turned to portrait comes out portrait, the right way up
        /// (ADR 0162): the duplicated surface is the panel's, on its side.
        #[test]
        fn a_turned_monitor_is_turned_back_upright() {
            // 3 x 2, each pixel's first byte its index: 0 1 2 / 3 4 5.
            let surface: Vec<u8> = (0u8..6).flat_map(|index| [index, 0, 0, 255]).collect();
            let firsts =
                |picture: &[u8]| picture.chunks(4).map(|pixel| pixel[0]).collect::<Vec<_>>();
            assert_eq!(quarter_turns(DXGI_MODE_ROTATION_ROTATE90), 1);
            assert_eq!(quarter_turns(DXGI_MODE_ROTATION_ROTATE270), 3);
            assert_eq!(
                quarter_turns(windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY),
                0
            );
            // A quarter turn clockwise: the top-left corner ends up top-right.
            assert_eq!(
                firsts(&turn_upright(surface.clone(), 3, 2, 1)),
                [3, 0, 4, 1, 5, 2]
            );
            assert_eq!(
                firsts(&turn_upright(surface.clone(), 3, 2, 2)),
                [5, 4, 3, 2, 1, 0]
            );
            assert_eq!(
                firsts(&turn_upright(surface.clone(), 3, 2, 3)),
                [2, 5, 1, 4, 0, 3]
            );
            assert_eq!(turn_upright(surface.clone(), 3, 2, 0), surface);
        }

        /// The keep-awake never wakes a desktop that may have gone idle, never
        /// piles onto input that just happened, and does nothing when it
        /// cannot tell which is which (ADR 0123).
        #[test]
        fn the_keep_awake_only_runs_between_its_bounds() {
            assert!(!keep_awake_due(None));
            assert!(!keep_awake_due(Some(0)));
            assert!(!keep_awake_due(Some(KEEP_AWAKE_MIN_IDLE_MS - 1)));
            assert!(keep_awake_due(Some(KEEP_AWAKE_MIN_IDLE_MS)));
            assert!(keep_awake_due(Some(KEEP_AWAKE_MAX_IDLE_MS - 1)));
            assert!(!keep_awake_due(Some(KEEP_AWAKE_MAX_IDLE_MS)));
            assert!(!keep_awake_due(Some(u64::from(u32::MAX))));
        }

        /// A desktop is either kept awake or woken, never both.
        #[test]
        fn only_a_desktop_idle_past_the_keep_awake_is_woken() {
            assert!(!may_be_dark(None));
            assert!(!may_be_dark(Some(KEEP_AWAKE_MAX_IDLE_MS - 1)));
            assert!(may_be_dark(Some(KEEP_AWAKE_MAX_IDLE_MS)));
        }

        /// Windows allows exactly one duplication of a given output per
        /// process: a second `DuplicateOutput` on the same display reports
        /// `E_INVALIDARG` while the first is alive. `cargo test` runs test
        /// functions in parallel threads of one process, so the tests that
        /// actually duplicate the screen take this first, or they would race
        /// each other into a false "no duplicable desktop" skip.
        static ONE_DUPLICATION_AT_A_TIME: Mutex<()> = Mutex::new(());

        /// Named keys map to the virtual key the guest actually means;
        /// anything outside the named table falls through to `key`'s
        /// Unicode path instead (matches `view-window.ts`'s `NAMED_KEYS`).
        #[test]
        fn named_keys_map_to_the_matching_virtual_key() {
            assert_eq!(named_key_vk(0x08), Some(VK_BACK));
            assert_eq!(named_key_vk(0x0d), Some(VK_RETURN));
            assert_eq!(named_key_vk(0xe000), Some(VK_LEFT));
            assert_eq!(named_key_vk(0xe014), Some(VK_CAPITAL));
            // F1 and F24, the ends of the 0xe100+N encoding.
            assert_eq!(named_key_vk(0xe101), Some(VK_F1));
            assert_eq!(named_key_vk(0xe118).map(|vk| vk.0), Some(VK_F1.0 + 23));
            // A plain character code point is not a named key: `key` sends it
            // through `KEYEVENTF_UNICODE` instead.
            assert_eq!(named_key_vk(u32::from(b'a')), None);
        }

        /// The evdev codes a guest reports for the keys a chord is built out
        /// of land on the virtual key an accelerator listens for — which is
        /// the whole reason Ctrl+C copied nothing
        /// (docs/bugs/17-remote-hotkeys.md).
        /// ADR 0119: the consoles that read scan codes are recognised by
        /// their image name, and an ordinary program is not one of them.
        #[test]
        fn virtual_machine_and_remote_desktop_windows_read_scan_codes() {
            for name in [
                "vmware.exe",
                "vmware-vmx.exe",
                "virtualboxvm.exe",
                "mstsc.exe",
            ] {
                assert!(is_scan_code_console(name), "{name}");
            }
            assert!(is_scan_code_console("qemu-system-x86_64.exe"));
            for name in ["notepad.exe", "lumepeer-desktop.exe", "chrome.exe", ""] {
                assert!(!is_scan_code_console(name), "{name}");
            }
        }

        /// ADR 0119: into a virtual machine a key goes as its own set-1 scan
        /// code — the evdev code of the main block — whatever the host's
        /// layout makes of it, and a key with the `E0` prefix goes the
        /// ordinary way, prefix and all.
        #[test]
        fn a_key_for_a_virtual_machine_is_the_key_under_the_finger() {
            let q = physical_key(16).expect("Q is in the table");
            let pressed = by_hardware_position(16, q);
            assert_eq!(pressed.scan, 0x10);
            assert_eq!(pressed.vk, VIRTUAL_KEY(0));
            assert_eq!(pressed.flags, KEYEVENTF_SCANCODE);
            let ctrl = physical_key(29).expect("LeftCtrl is in the table");
            assert_eq!(by_hardware_position(29, ctrl).scan, 0x1D);
            let up = physical_key(103).expect("Up is in the table");
            let arrow = by_hardware_position(103, up);
            assert_eq!(
                arrow.flags.0 & KEYEVENTF_EXTENDEDKEY.0,
                KEYEVENTF_EXTENDEDKEY.0
            );
        }

        #[test]
        fn physical_keys_land_on_the_virtual_key_an_accelerator_listens_for() {
            let letter = |code| physical_key(code).map(|key| key.vk);
            assert_eq!(letter(46), Some(VIRTUAL_KEY(u16::from(b'C'))));
            assert_eq!(letter(47), Some(VIRTUAL_KEY(u16::from(b'V'))));
            assert_eq!(letter(30), Some(VIRTUAL_KEY(u16::from(b'A'))));
            assert_eq!(letter(44), Some(VIRTUAL_KEY(u16::from(b'Z'))));
            // The digit row, at both ends: evdev lays '1'..'9' out in order
            // and puts '0' after them, which ASCII does not.
            assert_eq!(letter(2), Some(VIRTUAL_KEY(u16::from(b'1'))));
            assert_eq!(letter(10), Some(VIRTUAL_KEY(u16::from(b'9'))));
            assert_eq!(letter(11), Some(VIRTUAL_KEY(u16::from(b'0'))));
            // Both ends of each function-key run.
            assert_eq!(letter(59), Some(VK_F1));
            assert_eq!(letter(68).map(|vk| vk.0), Some(VK_F1.0 + 9));
            assert_eq!(letter(87).map(|vk| vk.0), Some(VK_F1.0 + 10));
            assert_eq!(letter(88).map(|vk| vk.0), Some(VK_F1.0 + 11));
            assert_eq!(letter(183).map(|vk| vk.0), Some(VK_F1.0 + 12));
            assert_eq!(letter(194).map(|vk| vk.0), Some(VK_F1.0 + 23));
            // Keys the guest could not name at all before this existed.
            assert_eq!(letter(99), Some(VK_SNAPSHOT));
            assert_eq!(letter(127), Some(VK_APPS));
            assert_eq!(letter(82), Some(VK_NUMPAD0));
            // Nothing at all is a scancode this table does not know, which is
            // not an error: the caller falls back to typing the character.
            assert_eq!(physical_key(0), None);
            assert_eq!(physical_key(255), None);
        }

        /// The `E0` prefix is the only thing telling two keys of the same
        /// name apart, so it has to be carried: without it the navigation
        /// cluster reads as the numpad, and a right-hand modifier as a
        /// left-hand one.
        #[test]
        fn the_keys_that_exist_twice_carry_the_extended_flag() {
            let extended = |code| physical_key(code).map(|key| key.extended);
            // Left half plain, right half prefixed.
            assert_eq!(extended(29), Some(false), "left control");
            assert_eq!(extended(97), Some(true), "right control");
            assert_eq!(extended(56), Some(false), "left alt");
            assert_eq!(extended(100), Some(true), "right alt");
            // The navigation cluster, against the numpad keys it shares its
            // virtual keys with.
            assert_eq!(extended(111), Some(true), "delete");
            assert_eq!(extended(83), Some(false), "numpad decimal");
            assert_eq!(extended(28), Some(false), "main enter");
            assert_eq!(extended(96), Some(true), "numpad enter");
            assert_eq!(physical_key(28).map(|key| key.vk), Some(VK_RETURN));
            assert_eq!(physical_key(96).map(|key| key.vk), Some(VK_RETURN));
        }

        /// Both halves of the split, on one key: the letter C is a character
        /// when typed and a position when commanded with.
        #[test]
        fn a_chord_takes_the_position_and_typing_takes_the_character() {
            use lumepeer_core::protocol::{MODIFIER_CTRL, MODIFIER_SHIFT};

            // `key` cannot be observed without actually injecting, so the
            // decision it makes is asserted through the predicates it is
            // built out of.
            assert!(is_chord(MODIFIER_CTRL));
            assert!(!is_chord(MODIFIER_SHIFT));
            assert!(!is_chord(0));
            // Under a chord there is a position to press...
            assert!(physical_key(46).is_some());
            // ...and the character that arrives alongside it is whatever the
            // *guest's* layout puts there, which on a Cyrillic layout this
            // host cannot type at all.
            assert_eq!(named_key_vk(0x0441), None, "Cyrillic es is not a named key");
            assert!(!names_a_key(0x0441));
        }

        /// The US layout, when this machine has it loaded, which is what
        /// makes the scan codes below mean something to assert.
        fn us_layout() -> Option<HKL> {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;

            let mut layouts = [HKL::default(); 64];
            // SAFETY: `layouts` is a live buffer of the length passed, and
            // nothing retains it past the call.
            let count = unsafe { GetKeyboardLayoutList(Some(&mut layouts)) };
            layouts
                .into_iter()
                .take(usize::try_from(count).ok()?)
                .find(|layout| layout.0.addr() & 0xFFFF_FFFF == 0x0409_0409)
        }

        /// Typing goes out as the host's own key for the character, with the
        /// scan code a real keyboard would send — the only thing a `VMware`
        /// window reads (ADR 0115).
        #[test]
        fn a_typed_character_goes_out_as_the_host_key_that_types_it() {
            let Some(us) = us_layout() else {
                eprintln!("skipped: the US keyboard layout is not loaded on this machine");
                return;
            };
            let scan = |ch: char, evdev: u32, shifted: bool| {
                typed_key(ch, physical_key(evdev), shifted, us).map(|key| key.scan)
            };

            // The report: '1' went into the VM as 0x31, which is N, and '2'
            // as 0x32, which is M. The digit row is 0x02 onwards.
            assert_eq!(scan('1', 2, false), Some(0x02));
            assert_eq!(scan('2', 3, false), Some(0x03));
            // Letters were 0x61..0x7A, which is no key at all.
            assert_eq!(scan('a', 30, false), Some(0x1E));
            assert_eq!(scan('A', 30, true), Some(0x1E));
            // Unshifted 'A' is the same key with CapsLock on.
            assert_eq!(scan('A', 30, false), Some(0x1E));
            // Space was 0x20, which is D.
            assert_eq!(scan(' ', 57, false), Some(0x39));
            assert_eq!(scan('!', 2, true), Some(0x02));

            // The key would type '1' without Shift, not '!'.
            assert_eq!(scan('!', 2, false), None);
            // Nothing on a US layout types Cyrillic: it goes as itself.
            assert_eq!(scan('ф', 30, false), None);
            // A Russian guest's '.' is under its '/' key; the host types it
            // with its own '.' key.
            assert_eq!(scan('.', 53, false), Some(0x34));
            // The numpad's '*' needs no Shift on its own key...
            assert_eq!(scan('*', 55, false), Some(0x37));
            // ...but a numpad digit is typed on the digit row, since what its
            // own key presses depends on the host's NumLock.
            assert_eq!(scan('1', 79, false), Some(0x02));
            // The numpad's '/' is told from the main one by the E0 prefix.
            let divide = typed_key('/', physical_key(98), false, us).unwrap();
            assert_eq!(divide.scan, 0x35);
            assert!(divide.flags.contains(KEYEVENTF_EXTENDEDKEY));
            assert!(divide.flags.contains(KEYEVENTF_SCANCODE));
        }

        /// A modifier is released by the same route it was pressed by.
        ///
        /// The browser reports `ctrlKey` on Ctrl's keydown and not on its
        /// keyup, so a rule reading the modifiers alone pressed the
        /// right-hand Ctrl as `VK_RCONTROL` and released a generic
        /// `VK_CONTROL` — which Windows resolves to the *left* key, leaving
        /// the right one held for the rest of the session
        /// (docs/bugs/17-remote-hotkeys.md). `AltGr` is the right-hand Alt on
        /// every European layout, so this is not a corner case.
        #[test]
        fn a_modifier_is_released_by_the_route_it_was_pressed_by() {
            use lumepeer_core::protocol::MODIFIER_CTRL;

            // The press carries the modifier; the release does not. Both take
            // the physical path, because the key names itself.
            for modifiers in [MODIFIER_CTRL, 0] {
                assert!(is_chord(modifiers) || names_a_key(0xe011));
            }
            // And the position really does distinguish the two sides, which
            // is what makes the asymmetry matter in the first place.
            assert_eq!(physical_key(29).map(|key| key.vk), Some(VK_LCONTROL));
            assert_eq!(physical_key(97).map(|key| key.vk), Some(VK_RCONTROL));
            assert_eq!(
                named_key_vk(0xe011),
                Some(VK_CONTROL),
                "and the old route did not"
            );
        }

        /// ADR 0092: what counts as a move that did not land. The rule this
        /// replaces asked whether the cursor was *where it was aimed*, which a
        /// late `GetCursorPos` answers wrongly every time — and a machine
        /// whose read-back is consistently one sample behind therefore
        /// switched every session to relative motion within three moves,
        /// pointer acceleration and all, with nothing holding the pointer at
        /// all.
        #[test]
        fn a_late_read_back_is_not_a_pointer_somebody_else_is_holding() {
            // The pinned pointer of a `VMware` grab: the aim travels and the
            // cursor answers the same coordinates every time.
            let pinned = (640, 400);
            assert!(!absolute_move_landed(
                (100, 100),
                Some((50, 50)),
                pinned,
                Some(pinned)
            ));
            assert!(!absolute_move_landed(
                (200, 200),
                Some((100, 100)),
                pinned,
                Some(pinned)
            ));

            // A read-back one sample behind: the cursor is at the *previous*
            // aim, which is nowhere near this one — and is still a pointer
            // this injector is moving.
            assert!(absolute_move_landed(
                (200, 200),
                Some((100, 100)),
                (100, 100),
                Some((50, 50))
            ));

            // Landed, within the rounding the 0..=65535 grid costs.
            assert!(absolute_move_landed(
                (200, 200),
                Some((100, 100)),
                (200 + GRAB_TOLERANCE_PX, 200),
                Some((100, 100))
            ));
            assert!(!absolute_move_landed(
                (200, 200),
                Some((100, 100)),
                (200 + GRAB_TOLERANCE_PX + 1, 200),
                Some((200 + GRAB_TOLERANCE_PX + 1, 200))
            ));

            // Nothing was asked of it: a pointer the operator is holding still
            // must not accumulate misses, wherever the host's own mouse has
            // since left the cursor.
            assert!(absolute_move_landed(
                (200, 200),
                Some((200, 200)),
                pinned,
                Some(pinned)
            ));

            // The first move of a session has nothing to compare against and
            // is evidence of nothing.
            assert!(absolute_move_landed((200, 200), None, pinned, None));
        }

        /// docs/bugs/17-remote-hotkeys.md: while a `VMware` Workstation window
        /// holds the pointer, the host cursor is pinned and every absolute
        /// move lands nowhere — injected or from the physical mouse alike.
        /// Relative motion is what still reaches the virtual machine, so the
        /// injector has to notice and switch to it.
        #[test]
        fn a_pointer_something_else_is_holding_switches_to_relative_motion() {
            let mut grab = Grab::default();
            assert_eq!(grab.next_mode(), PointerMode::Absolute);

            // One miss is also what a race with the host's own mouse looks
            // like, so it is not enough on its own.
            for _ in 1..GRAB_MISSES_BEFORE_RELATIVE {
                assert!(!grab.landed(false));
                assert_eq!(grab.next_mode(), PointerMode::Absolute);
            }
            assert!(grab.landed(false), "the switch is worth saying out loud");
            assert_eq!(grab.next_mode(), PointerMode::Relative);
        }

        /// A single move that lands is proof the pointer is free, so the run
        /// of misses starts again from nothing rather than accumulating
        /// across a whole session.
        #[test]
        fn one_move_that_lands_clears_the_misses_before_them() {
            let mut grab = Grab::default();
            for _ in 1..GRAB_MISSES_BEFORE_RELATIVE {
                grab.landed(false);
            }
            assert!(!grab.landed(true));
            assert_eq!(grab.next_mode(), PointerMode::Absolute);

            // And the count really did reset: one more miss must not be
            // enough to trip it.
            assert!(!grab.landed(false));
            assert_eq!(grab.next_mode(), PointerMode::Absolute);
        }

        /// The grab ends when the operator presses Ctrl+Alt over there, and
        /// nothing tells this side that it did. A probe every so often is
        /// what finds out, so a session recovers on its own.
        #[test]
        fn a_probe_finds_the_grab_is_over_without_anyone_pressing_anything() {
            let mut grab = Grab::default();
            for _ in 0..GRAB_MISSES_BEFORE_RELATIVE {
                grab.landed(false);
            }
            assert_eq!(grab.next_mode(), PointerMode::Relative);

            // Everything up to the probe is a delta; the probe itself is one
            // absolute move spent asking.
            for _ in 1..GRAB_PROBE_EVERY - 1 {
                assert_eq!(grab.next_mode(), PointerMode::Relative);
            }
            assert_eq!(
                grab.next_mode(),
                PointerMode::Absolute,
                "no probe was ever spent"
            );

            // Still grabbed: a probe that misses changes nothing, and the
            // next moves are deltas again.
            assert!(!grab.landed(false));
            assert_eq!(grab.next_mode(), PointerMode::Relative);

            // Free again: the very next probe goes back to absolute. One
            // move of the cycle has already been spent above, so this is the
            // rest of it.
            for _ in 2..GRAB_PROBE_EVERY {
                assert_eq!(grab.next_mode(), PointerMode::Relative);
            }
            assert_eq!(grab.next_mode(), PointerMode::Absolute);
            assert!(grab.landed(true), "the recovery is worth saying out loud");
            assert_eq!(grab.next_mode(), PointerMode::Absolute);
        }

        /// A desktop nothing is holding must never spend a move on a delta:
        /// absolute motion is the accurate mechanism and stays the default
        /// for the whole of an ordinary session.
        #[test]
        fn an_ordinary_session_never_leaves_absolute_motion() {
            let mut grab = Grab::default();
            for _ in 0..1_000 {
                assert_eq!(grab.next_mode(), PointerMode::Absolute);
                assert!(!grab.landed(true));
            }
        }

        /// The reopen loop's own logic, independent of DXGI: due immediately
        /// on the first attempt, not due again until a full backoff elapses,
        /// and never exhausted — a lock screen that outlasts any budget this
        /// side could pick must not end the session
        /// (docs/bugs/11-uac-degradation.md).
        #[test]
        fn recovery_backoff_paces_attempts_and_never_gives_up() {
            let mut recovery = Recovery::started("secure desktop".to_owned());
            let start = Instant::now();

            // The very first attempt needs no wait.
            assert!(recovery.due(start));

            recovery.schedule_next(start, "still blocked".to_owned());
            assert!(!recovery.due(start));
            assert!(
                recovery.due(start + Duration::from_millis(SECURE_DESKTOP_RECOVERY_BACKOFF_MS))
            );

            // An hour of lock screen, at one attempt per backoff, still leaves
            // the recovery willing to try again.
            let backoff = Duration::from_millis(SECURE_DESKTOP_RECOVERY_BACKOFF_MS);
            // The `schedule_next` above already put the next attempt one
            // backoff out, so that is where this walk starts.
            let mut now = start + backoff;
            for _ in 0..3_600 {
                assert!(recovery.due(now));
                recovery.schedule_next(now, "still blocked".to_owned());
                now += backoff;
            }
            assert!(recovery.due(now));
        }

        /// A viewer who arrives while the host is locked — a session resuming
        /// after a network drop, a guest dialing a locked machine — is started
        /// inside the reopen loop rather than refused. Refused, it was never
        /// registered as a viewer, and its picture stayed dead after the
        /// unlock too. Anything that is not the secure desktop still refuses.
        #[test]
        fn a_start_behind_the_secure_desktop_waits_instead_of_refusing() {
            let (active, recovery) =
                begin::<()>(Err(MediaError::SecureDesktopActive("locked".to_owned()))).unwrap();
            assert!(active.is_none());
            let recovery = recovery.expect("the start is a recovery");
            assert!(
                recovery.due(Instant::now()),
                "the first reopen is due at once"
            );
            assert_eq!(recovery.reason, "locked");

            let (active, recovery) = begin(Ok(())).unwrap();
            assert!(active.is_some());
            assert!(recovery.is_none());

            assert!(matches!(
                begin::<()>(Err(MediaError::CaptureUnavailable(
                    "no such display".to_owned()
                ))),
                Err(MediaError::CaptureUnavailable(_))
            ));
        }

        /// `COLOR` arrives with straight alpha and the wire wants it
        /// premultiplied. Skipping that step is invisible on the opaque
        /// pixels and doubles the brightness of every antialiased edge.
        #[test]
        fn a_colour_cursor_is_premultiplied_on_the_way_out() {
            // Two pixels: opaque red, and half-transparent red.
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 2,
                height: 1,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![0, 0, 255, 255, 0, 0, 255, 128],
            };
            let converted = to_cursor_shape(&shape).expect("a 2x1 colour cursor is a valid shape");
            assert_eq!((converted.width, converted.height), (2, 1));
            assert_eq!(&converted.rgba[..4], &[0, 0, 255, 255]);
            // 255 * 128 / 255 == 128, and the alpha byte is untouched.
            assert_eq!(&converted.rgba[4..], &[0, 0, 128, 128]);
        }

        /// The guest draws the cursor at its own pointer, so the point that
        /// belongs under it has to travel. Sent as the top-left corner, every
        /// cursor but the arrow sat off by its hotspot — an I-beam by half its
        /// size, down and to the right (ADR 0138).
        #[test]
        fn the_hotspot_dxgi_reports_travels_with_the_shape() {
            let colour = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 2,
                height: 2,
                pitch: 8,
                hotspot: (1, 1),
                pixels: vec![0u8; 16],
            };
            let converted = to_cursor_shape(&colour).expect("a 2x2 colour cursor is a valid shape");
            assert_eq!((converted.hotspot_x, converted.hotspot_y), (1, 1));

            // Monochrome halves the height; the hotspot is already relative
            // to the cursor, not to the stacked masks.
            let monochrome = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0.cast_unsigned(),
                width: 8,
                height: 4,
                pitch: 1,
                hotspot: (3, 1),
                pixels: vec![0u8; 4],
            };
            let converted =
                to_cursor_shape(&monochrome).expect("an 8x2 monochrome cursor is a valid shape");
            assert_eq!((converted.hotspot_x, converted.hotspot_y), (3, 1));
        }

        /// `MASKED_COLOR` has no alpha at all: the fourth byte is a 1-bit AND
        /// mask, and reading it as alpha would make every cursor drawn this
        /// way almost invisible.
        #[test]
        fn a_masked_colour_cursor_is_opaque_where_the_mask_is_clear() {
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                    .0
                    .cast_unsigned(),
                width: 2,
                height: 1,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![10, 20, 30, 0, 10, 20, 30, 0xFF],
            };
            let converted = to_cursor_shape(&shape).expect("a 2x1 masked cursor is a valid shape");
            assert_eq!(&converted.rgba[..4], &[10, 20, 30, 0xFF]);
            // The inverting half is rendered opaque rather than dropped.
            assert_eq!(converted.rgba[7], 0xFF);
        }

        /// XOR with black leaves the screen as it is. Painted opaque, it was
        /// a black square around the hand of a drag.
        #[test]
        fn a_masked_colour_cursor_is_transparent_where_it_inverts_nothing() {
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                    .0
                    .cast_unsigned(),
                width: 2,
                height: 1,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0xFF],
            };
            let converted = to_cursor_shape(&shape).expect("a 2x1 masked cursor is a valid shape");
            assert_eq!(converted.rgba, [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
        }

        /// A duplication lost to a UAC prompt or a mode change is reopened
        /// without asking the runtime again, so the choice has to outlive it.
        #[test]
        fn a_reopened_duplication_keeps_who_draws_the_cursor() {
            // See `capture_produces_a_frame_when_a_display_is_available`.
            let _serialized = ONE_DUPLICATION_AT_A_TIME.lock();
            let mut capturer = WindowsCapturer::new();
            capturer.set_cursor_embedded(false);
            if let Err(e) = capturer.start(CaptureTarget::PrimaryDisplay) {
                eprintln!("skipping: no duplicable desktop on this machine ({e})");
                return;
            }
            // What `next_frame` does when the duplication is lost.
            capturer.active = None;
            capturer.recovering = Some(Recovery::started(String::new()));
            for _ in 0..POLL_ATTEMPTS {
                if capturer.active.is_some() {
                    break;
                }
                let _ = capturer.next_frame();
                std::thread::sleep(Duration::from_millis(50));
            }
            let Some(active) = capturer.active.as_ref() else {
                eprintln!("skipping: the duplication did not reopen on this machine");
                return;
            };
            assert!(!active.embed_cursor);
        }

        /// The monochrome trap: DXGI reports a height that is twice the
        /// cursor's, because the XOR mask is stacked under the AND mask.
        /// Losing the halving gives a shape twice as tall with the mask drawn
        /// into its bottom half.
        #[test]
        fn a_monochrome_cursor_is_half_the_height_dxgi_reports() {
            // 8x2 reported, so a 8x1 cursor. AND row then XOR row, 1bpp with
            // one byte per row.
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0.cast_unsigned(),
                width: 8,
                height: 2,
                pitch: 1,
                hotspot: (0, 0),
                // AND: 0b1100_0000 — the first two pixels are "leave alone".
                // XOR: 0b1010_0000 — pixel 0 inverts, pixel 2 is white.
                pixels: vec![0b1100_0000, 0b1010_0000],
            };
            let converted = to_cursor_shape(&shape).expect("a monochrome cursor is a valid shape");
            assert_eq!((converted.width, converted.height), (8, 1));
            assert_eq!(converted.rgba.len(), 8 * 4);
            // AND=1, XOR=1: the inverting case, rendered opaque black.
            assert_eq!(&converted.rgba[0..4], &[0, 0, 0, 0xFF]);
            // AND=1, XOR=0: transparent.
            assert_eq!(&converted.rgba[4..8], &[0, 0, 0, 0]);
            // AND=0, XOR=1: opaque white.
            assert_eq!(&converted.rgba[8..12], &[0xFF, 0xFF, 0xFF, 0xFF]);
            // AND=0, XOR=0: opaque black.
            assert_eq!(&converted.rgba[12..16], &[0, 0, 0, 0xFF]);
        }

        /// A shape type this DXGI version does not document produces nothing
        /// rather than a guess: the guest's overlay stays empty, which is
        /// honest, instead of drawing noise over the picture.
        #[test]
        fn an_unknown_shape_type_produces_no_cursor_at_all() {
            let shape = PointerShape {
                kind: 0xDEAD_BEEF,
                width: 1,
                height: 1,
                pitch: 4,
                hotspot: (0, 0),
                pixels: vec![0, 0, 0, 0],
            };
            assert!(to_cursor_shape(&shape).is_none());
        }

        /// The bound of §14 is checked before the shape leaves this backend,
        /// not only on the way back in.
        #[test]
        fn a_cursor_over_the_pixel_bound_is_refused_before_it_is_sent() {
            let side = 256u32; // 65536 pixels, four times MAX_CURSOR_SHAPE_PIXELS.
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: side,
                height: side,
                pitch: side * 4,
                hotspot: (0, 0),
                pixels: vec![0u8; (side * side * 4) as usize],
            };
            assert!(to_cursor_shape(&shape).is_none());
        }

        /// A truncated buffer is a shape to drop, never an index past the end.
        #[test]
        fn a_short_cursor_buffer_is_refused_rather_than_indexed_out_of_bounds() {
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 4,
                height: 4,
                pitch: 16,
                hotspot: (0, 0),
                pixels: vec![0u8; 8],
            };
            assert!(to_cursor_shape(&shape).is_none());
        }

        /// A capture backend must never claim it is running when it is not.
        #[test]
        fn frames_are_refused_before_start_and_after_stop() {
            let mut capturer = WindowsCapturer::new();
            assert!(matches!(
                capturer.next_frame(),
                Err(MediaError::CaptureUnavailable(_))
            ));
            // Idempotent per the trait contract, including before any start.
            capturer.stop();
            capturer.stop();
            assert!(matches!(
                capturer.next_frame(),
                Err(MediaError::CaptureUnavailable(_))
            ));
            assert_eq!(capturer.input_capability(), InputCapability::Full);
        }

        /// `CaptureTarget::Display` indexes real monitors, so an index past
        /// the last one must be refused rather than silently captured as
        /// something else.
        #[test]
        fn a_display_index_past_the_last_monitor_is_refused() {
            let Ok(count) = WindowsCapturer::display_count() else {
                eprintln!("skipping: DXGI is unreachable on this machine");
                return;
            };
            let past_the_end = u32::try_from(count).unwrap_or(u32::MAX);
            let mut capturer = WindowsCapturer::new();
            assert!(matches!(
                capturer.start(CaptureTarget::Display(past_the_end)),
                Err(MediaError::CaptureUnavailable(_))
            ));
        }

        /// Exactly one monitor is the primary, and it is the one
        /// `PrimaryDisplay` resolves to.
        #[test]
        fn the_primary_display_is_found_among_the_attached_monitors() {
            let Ok(monitors) = attached_monitors() else {
                eprintln!("skipping: DXGI is unreachable on this machine");
                return;
            };
            if monitors.is_empty() {
                eprintln!("skipping: no display is attached to this desktop");
                return;
            }
            eprintln!("{} attached display(s): {monitors:?}", monitors.len());
            assert_eq!(
                monitors.iter().filter(|m| m.is_primary()).count(),
                1,
                "exactly one attached monitor sits at the virtual-screen origin"
            );
            for monitor in &monitors {
                assert!(monitor.width() > 0 && monitor.height() > 0);
            }
            let primary = select(monitors, CaptureTarget::PrimaryDisplay).unwrap();
            assert!(primary.is_primary());
        }

        /// Read-only: enumerates the primary monitor's real modes and checks
        /// the shape of the answer, without ever calling
        /// `apply_display_mode` — actually switching this machine's own
        /// display is not something an automated test suite should do
        /// (docs/bugs/16-host-display-mode.md #1).
        #[test]
        fn the_primary_displays_modes_include_its_current_resolution() {
            let modes = WindowsCapturer::display_modes_for(CaptureTarget::PrimaryDisplay);
            if modes.is_empty() {
                eprintln!("skipping: DXGI is unreachable or reported no modes on this machine");
                return;
            }
            for mode in &modes {
                assert!(mode.width > 0 && mode.height > 0 && mode.refresh_hz > 1);
            }
            // One entry per resolution, largest first, per docs/bugs/
            // 16-host-display-mode.md #1, #3: no size appears twice, and the
            // native/current resolution is kept ahead of legacy VESA modes
            // rather than truncated away by the cap.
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

        /// Read-only: whatever `current_display_mode_for` reports must be one
        /// of the modes `display_modes_for` itself announced — the "remember
        /// the original mode" bookkeeping of docs/bugs/16-host-display-
        /// mode.md #3 depends on the two agreeing.
        #[test]
        fn the_current_mode_is_one_of_the_announced_modes() {
            let modes = WindowsCapturer::display_modes_for(CaptureTarget::PrimaryDisplay);
            if modes.is_empty() {
                eprintln!("skipping: DXGI is unreachable or reported no modes on this machine");
                return;
            }
            let Some(current) =
                WindowsCapturer::current_display_mode_for(CaptureTarget::PrimaryDisplay)
            else {
                eprintln!("skipping: the current mode could not be read back");
                return;
            };
            assert!(
                modes.contains(&current),
                "current mode {current:?} is not among the announced modes {modes:?}"
            );
        }

        /// The real thing: a live desktop must produce a real, tightly packed
        /// BGRA8 frame. Skipped rather than failed where there is no desktop
        /// session to duplicate (a headless or session-0 CI runner), the same
        /// way the X11 backend's equivalent test degrades.
        #[test]
        fn capture_produces_a_frame_when_a_display_is_available() {
            // Declared first so it outlives `capturer`, which only releases
            // the duplication when it drops.
            let _serialized = ONE_DUPLICATION_AT_A_TIME.lock();
            let mut capturer = WindowsCapturer::new();
            if let Err(e) = capturer.start(CaptureTarget::PrimaryDisplay) {
                eprintln!("skipping: no duplicable desktop on this machine ({e})");
                return;
            }

            // The first frame is the contract this backend exists to keep:
            // whatever the desktop's present clock is doing, a freshly started
            // capturer answers with the screen as it is right now (the GDI
            // snapshot path), never with "nothing changed yet".
            let frame = match capturer.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => panic!("the first frame after start cannot be a duplicate"),
                Err(e) => panic!("capture failed on a live desktop: {e}"),
            };

            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!(frame.format, PixelFormat::Bgra8);
            assert_eq!(
                frame.data.len(),
                (frame.width as usize) * (frame.height as usize) * BYTES_PER_PIXEL,
                "frames must be tightly packed, not RowPitch-strided"
            );

            // The regression guard for the bug real hardware caught: the
            // surface that comes back with `LastPresentTime == 0` is
            // uniformly zero, so a backend that hands it out publishes a
            // black picture of the host's screen. A frame that reached a
            // viewer must never be uniform - a live desktop with a present
            // behind it never is.
            let uniform = frame.data.windows(2).all(|w| w[0] == w[1]);
            eprintln!(
                "captured {}x{} BGRA8, {} bytes, first pixel {:?}, uniform={uniform}",
                frame.width,
                frame.height,
                frame.data.len(),
                &frame.data[..BYTES_PER_PIXEL]
            );
            assert!(
                !uniform,
                "a delivered frame must be a real desktop image, not the empty \
                 surface of a present-less acquire"
            );

            capturer.stop();
            assert!(matches!(
                capturer.next_frame(),
                Err(MediaError::CaptureUnavailable(_))
            ));
        }

        /// A frame that never went through main memory still has to be able
        /// to produce the picture, byte for byte, for anything that needs it
        /// there after all (ADR 0073's `as_cpu`).
        #[test]
        #[cfg(feature = "encode-mf-zero-copy")]
        fn a_frame_left_on_the_gpu_reads_back_to_exactly_what_was_put_there() {
            const FILL: u8 = 0x5a;
            const WIDTH: u32 = 64;
            const HEIGHT: u32 = 32;
            let Some(frame) = gpu_test_frame(WIDTH, HEIGHT, FILL) else {
                eprintln!("skipping: no Direct3D 11 hardware device on this machine");
                return;
            };

            assert!(
                frame.gpu.is_some(),
                "this frame was supposed to be on the GPU"
            );
            assert!(
                frame.data.is_empty(),
                "a GPU frame carries no pixels in main memory until it is asked for them"
            );

            let pixels = frame
                .as_cpu()
                .expect("the readback must produce the picture");
            assert_eq!(
                pixels.len(),
                (WIDTH as usize) * (HEIGHT as usize) * BYTES_PER_PIXEL,
                "the readback must be tightly packed, not RowPitch-strided"
            );
            assert!(
                pixels.iter().all(|byte| *byte == FILL),
                "the readback must be the picture that was uploaded"
            );

            // The second call is the memoized one: same bytes, same address,
            // no second trip across the bus.
            let again = frame.as_cpu().expect("the readback is remembered");
            assert_eq!(again.as_ptr(), pixels.as_ptr());
        }

        /// Which path a live session takes is decided by one thing and said
        /// out loud here (ADR 0073): while the host draws the cursor into the
        /// picture, compositing it is a CPU pass and the frame has to be in
        /// main memory; once the guest draws its own, the frame can stay on
        /// the GPU.
        #[test]
        #[cfg(feature = "encode-mf-zero-copy")]
        fn the_cursor_is_what_decides_whether_a_frame_stays_on_the_gpu() {
            // See `capture_produces_a_frame_when_a_display_is_available`.
            let _serialized = ONE_DUPLICATION_AT_A_TIME.lock();
            let mut capturer = WindowsCapturer::new();
            if let Err(e) = capturer.start(CaptureTarget::PrimaryDisplay) {
                eprintln!("skipping: no duplicable desktop on this machine ({e})");
                return;
            }

            for _ in 0..POLL_ATTEMPTS {
                match capturer.next_frame() {
                    Ok(Some(frame)) => {
                        assert!(
                            frame.gpu.is_none(),
                            "a frame with the cursor embedded must carry its pixels in main memory"
                        );
                        assert!(!frame.data.is_empty());
                    }
                    Ok(None) => {}
                    Err(e) => panic!("capture failed on a live desktop: {e}"),
                }
            }

            capturer.set_cursor_embedded(false);
            let mut seen = 0_u32;
            for _ in 0..POLL_ATTEMPTS {
                match capturer.next_frame() {
                    Ok(Some(frame)) => {
                        seen += 1;
                        assert!(
                            frame.gpu.is_some(),
                            "with the cursor off the frame has no reason to be in main memory"
                        );
                        assert!(frame.data.is_empty());
                        assert!(frame.as_cpu().is_ok_and(|pixels| !pixels.is_empty()));
                    }
                    Ok(None) => {}
                    Err(e) => panic!("capture failed on a live desktop: {e}"),
                }
            }
            if seen == 0 {
                eprintln!("skipping the GPU half: this desktop presented nothing new");
            }
        }

        /// The first picture of a session is GDI's and every later one the
        /// duplication's, so on a desktop in HDR a wrong white shows as a
        /// jump between the two (ADR 0205). Skips on any other desktop.
        #[test]
        #[cfg(feature = "encode-mf-zero-copy")]
        fn a_desktop_in_hdr_looks_the_same_through_the_duplication() {
            // See `capture_produces_a_frame_when_a_display_is_available`.
            let _serialized = ONE_DUPLICATION_AT_A_TIME.lock();
            let mut capturer = WindowsCapturer::new();
            if let Err(e) = capturer.start(CaptureTarget::PrimaryDisplay) {
                eprintln!("skipping: no duplicable desktop on this machine ({e})");
                return;
            }
            if capturer.active.as_ref().is_none_or(|a| a.hdr.is_none()) {
                eprintln!("skipping: this desktop is not in HDR");
                return;
            }
            let first = capturer.next_frame().expect("a first frame");
            let first = first.expect("the first frame is always there");
            for _ in 0..POLL_ATTEMPTS {
                let started = Instant::now();
                let Some(frame) = capturer.next_frame().expect("a live desktop") else {
                    continue;
                };
                let same = first
                    .data
                    .iter()
                    .zip(&frame.data)
                    .filter(|(a, b)| a.abs_diff(**b) <= 3)
                    .count();
                let share = same * 100 / first.data.len();
                eprintln!(
                    "{share}% of the picture is the same, {:?}",
                    started.elapsed()
                );
                assert!(share >= 90, "only {share}% of the picture is the same");
                return;
            }
            eprintln!("skipping: this desktop presented nothing new");
        }

        /// Every frame that does reach a viewer has to be a distinct picture:
        /// §11.1 says `None` for "identical to the previous one", and Windows
        /// presents often enough that taking its word for it would ship
        /// duplicate 4K frames down the wire.
        #[test]
        fn no_two_delivered_frames_in_a_row_are_identical() {
            // See `capture_produces_a_frame_when_a_display_is_available`.
            let _serialized = ONE_DUPLICATION_AT_A_TIME.lock();
            let mut capturer = WindowsCapturer::new();
            if let Err(e) = capturer.start(CaptureTarget::PrimaryDisplay) {
                eprintln!("skipping: no duplicable desktop on this machine ({e})");
                return;
            }

            let mut hashes = Vec::new();
            for _ in 0..POLL_ATTEMPTS {
                match capturer.next_frame() {
                    Ok(Some(frame)) => hashes.push(*blake3::hash(&frame.data).as_bytes()),
                    Ok(None) => {}
                    Err(e) => panic!("capture failed on a live desktop: {e}"),
                }
            }
            if hashes.len() < 2 {
                eprintln!("skipping: this desktop produced fewer than two frames");
                return;
            }
            eprintln!("{} frame(s) delivered over the poll window", hashes.len());
            let mut deduped = hashes.clone();
            deduped.dedup();
            assert_eq!(
                deduped.len(),
                hashes.len(),
                "a repeated frame was delivered instead of None"
            );
        }

        /// Bounded poll for the tests above: at `ENCODE_DEFAULT_FPS` this is a
        /// couple of seconds of real desktop time, plenty for a blinking
        /// caret or a clock, and it cannot hang the suite.
        const POLL_ATTEMPTS: usize = 60;

        /// A 4x4 opaque-black frame, tightly packed BGRA8 - the canvas the
        /// cursor-compositing tests below draw onto.
        fn blank_frame() -> Vec<u8> {
            [0, 0, 0, 0xFF].repeat(16)
        }

        fn pixel(data: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
            let off = ((y * width + x) as usize) * BYTES_PER_PIXEL;
            data[off..off + BYTES_PER_PIXEL].try_into().unwrap()
        }

        /// A fully opaque red pixel, `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR`,
        /// draws its color straight onto the frame.
        #[test]
        fn color_cursor_draws_opaque_pixels() {
            let mut data = blank_frame();
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 1,
                height: 1,
                pitch: 4,
                hotspot: (0, 0),
                pixels: vec![0, 0, 0xFF, 0xFF], // BGRA: opaque red
            };
            composite_pointer(&mut data, 4, 4, (1, 1), &shape);
            assert_eq!(pixel(&data, 4, 1, 1), [0, 0, 0xFF, 0xFF]);
            // Untouched neighbor stays the canvas's original black.
            assert_eq!(pixel(&data, 4, 0, 0), [0, 0, 0, 0xFF]);
        }

        /// A zero-alpha `COLOR` pixel is fully transparent: the background
        /// underneath must be left alone, not overwritten with garbage.
        #[test]
        fn color_cursor_skips_transparent_pixels() {
            let mut data = blank_frame();
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 1,
                height: 1,
                pitch: 4,
                hotspot: (0, 0),
                pixels: vec![0xFF, 0xFF, 0xFF, 0],
            };
            composite_pointer(&mut data, 4, 4, (2, 2), &shape);
            assert_eq!(pixel(&data, 4, 2, 2), [0, 0, 0, 0xFF]);
        }

        /// `MASKED_COLOR` reuses the alpha byte as a 1-bit AND mask (MSDN):
        /// alpha 0 means draw the color opaque, alpha 0xFF means XOR the
        /// color onto whatever is already there.
        #[test]
        fn masked_color_cursor_replaces_or_xors_by_the_mask_bit() {
            let mut data = blank_frame();
            // Seed a known background so the XOR branch has something to
            // combine with.
            let bg_off = 5 * BYTES_PER_PIXEL; // row 1, col 1 of a 4-wide frame
            data[bg_off..bg_off + 4].copy_from_slice(&[0x0F, 0x0F, 0x0F, 0xFF]);
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                    .0
                    .cast_unsigned(),
                width: 2,
                height: 1,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![
                    0xF0, 0xF0, 0xF0, 0x00, // col 0: mask clear -> opaque replace
                    0xF0, 0xF0, 0xF0, 0xFF, // col 1: mask set -> XOR
                ],
            };
            composite_pointer(&mut data, 4, 4, (0, 1), &shape);
            assert_eq!(pixel(&data, 4, 0, 1), [0xF0, 0xF0, 0xF0, 0xFF]);
            assert_eq!(pixel(&data, 4, 1, 1), [0xFF, 0xFF, 0xFF, 0xFF]);
        }

        /// `MONOCHROME` stacks a 1bpp AND mask directly above a 1bpp XOR
        /// mask of the same size (MSDN), so all four AND/XOR combinations
        /// have to land on the classic Win32 monochrome-cursor outcomes:
        /// invert, white, transparent, black.
        #[test]
        fn monochrome_cursor_covers_all_four_mask_combinations() {
            let mut data = blank_frame();
            let bg_off = 0usize;
            data[bg_off..bg_off + 4].copy_from_slice(&[0x33, 0x55, 0x77, 0xFF]);
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0.cast_unsigned(),
                width: 4,
                height: 2, // one real row: AND row then XOR row
                pitch: 1,
                hotspot: (0, 0),
                pixels: vec![
                    0b1010_0000, // AND row: col0=1 col1=0 col2=1 col3=0
                    0b1100_0000, // XOR row: col0=1 col1=1 col2=0 col3=0
                ],
            };
            composite_pointer(&mut data, 4, 4, (0, 0), &shape);
            // col0: AND=1,XOR=1 -> invert the seeded background.
            assert_eq!(pixel(&data, 4, 0, 0), [0xCC, 0xAA, 0x88, 0xFF]);
            // col1: AND=0,XOR=1 -> opaque white.
            assert_eq!(pixel(&data, 4, 1, 0), [0xFF, 0xFF, 0xFF, 0xFF]);
            // col2: AND=1,XOR=0 -> transparent, background untouched.
            assert_eq!(pixel(&data, 4, 2, 0), [0, 0, 0, 0xFF]);
            // col3: AND=0,XOR=0 -> opaque black.
            assert_eq!(pixel(&data, 4, 3, 0), [0, 0, 0, 0xFF]);
        }

        /// A cursor partly off the frame's top-left edge (negative position,
        /// routine near a monitor's corner) must clip instead of panicking
        /// or wrapping into an unrelated pixel via a negative-to-unsigned
        /// cast.
        #[test]
        fn cursor_partially_off_the_top_left_edge_is_clipped_not_panicking() {
            let mut data = blank_frame();
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 2,
                height: 2,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![0xFF; 32], // 2x2 opaque white
            };
            composite_pointer(&mut data, 4, 4, (-1, -1), &shape);
            // Only the in-bounds corner (shape-local (1,1) -> frame (0,0))
            // was drawable.
            assert_eq!(pixel(&data, 4, 0, 0), [0xFF, 0xFF, 0xFF, 0xFF]);
        }

        /// A cursor running off the bottom-right edge must likewise clip
        /// rather than writing past the end of `data`.
        #[test]
        fn cursor_partially_off_the_bottom_right_edge_is_clipped_not_panicking() {
            let mut data = blank_frame();
            let shape = PointerShape {
                kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned(),
                width: 2,
                height: 2,
                pitch: 8,
                hotspot: (0, 0),
                pixels: vec![0xFF; 32],
            };
            composite_pointer(&mut data, 4, 4, (3, 3), &shape);
            assert_eq!(pixel(&data, 4, 3, 3), [0xFF, 0xFF, 0xFF, 0xFF]);
        }
    }
}

/// Capture stub for a Windows build without the `capture-windows` feature.
///
/// Kept so `cargo build --workspace` (the CI default path) still compiles this
/// module, needs no Direct3D 11/DXGI bindings, and still exposes
/// `capture::windows::WindowsCapturer` to anything that names it.
#[cfg(not(feature = "capture-windows"))]
mod stub {
    use lumepeer_core::protocol::InputEventPayload;

    use crate::capture::{CaptureTarget, Frame, InputCapability, InputInjector, ScreenCapturer};
    use crate::error::{MediaError, Result};

    /// DXGI/WGC capturer, not built in.
    #[derive(Debug, Default)]
    pub struct WindowsCapturer {
        _private: (),
    }

    impl WindowsCapturer {
        /// Creates the stub capturer.
        #[must_use]
        pub const fn new() -> Self {
            Self { _private: () }
        }

        /// Not built in: the stub cannot enumerate anything (ADR 0028).
        ///
        /// # Errors
        /// Always [`MediaError::CaptureUnavailable`].
        pub fn attached_monitors_info() -> Result<Vec<crate::capture::HostMonitor>> {
            Err(not_built_in())
        }

        /// Not built in: the stub cannot enumerate anything (ADR 0028).
        ///
        /// # Errors
        /// Always [`MediaError::CaptureUnavailable`].
        pub fn display_count() -> Result<usize> {
            Err(not_built_in())
        }
    }

    /// Why every call below refuses, in one place.
    fn not_built_in() -> MediaError {
        MediaError::CaptureUnavailable(
            "windows capture is not built in: rebuild with the `capture-windows` feature"
                .to_owned(),
        )
    }

    impl ScreenCapturer for WindowsCapturer {
        fn start(&mut self, _target: CaptureTarget) -> Result<()> {
            Err(not_built_in())
        }

        fn next_frame(&mut self) -> Result<Option<Frame>> {
            Err(not_built_in())
        }

        fn stop(&mut self) {}

        fn input_capability(&self) -> InputCapability {
            InputCapability::Full
        }
    }

    /// `SendInput` injector, not built in.
    #[derive(Debug, Default)]
    pub struct WindowsInjector {
        _private: (),
    }

    /// Why every call below refuses, in one place.
    fn injection_not_built_in() -> MediaError {
        MediaError::InputUnavailable(
            "windows input injection is not built in: rebuild with the `capture-windows` feature"
                .to_owned(),
        )
    }

    impl WindowsInjector {
        /// Refuses: rebuild with `capture-windows` to get real injection.
        ///
        /// # Errors
        /// Always.
        pub fn connect() -> Result<Self> {
            Err(injection_not_built_in())
        }
    }

    impl InputInjector for WindowsInjector {
        fn inject(&mut self, _event: &InputEventPayload) -> Result<()> {
            Err(injection_not_built_in())
        }

        fn capability(&self) -> InputCapability {
            InputCapability::Full
        }
    }
}
