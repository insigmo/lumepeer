//! One `SendInput` on the desktop that is receiving input, ADR 0057.
//!
//! The mirror of `secure_desktop.rs`: that module takes one GDI snapshot of
//! the desktop the worker was launched onto, this one performs one input
//! event. Both run in the worker process the service put on `Winlogon` in the
//! console session (`secure_desktop_launch.rs`), which is the only place a
//! thread can be attached to that desktop — no integrity level puts an
//! ordinary process's thread there, so `SendInput` from the elevated client
//! itself would land on the wrong desktop and vanish.
//!
//! Being on `Winlogon` is necessary and not sufficient: see [`perform`] for
//! why this worker asks which desktop currently holds input rather than
//! assuming it is the one it was launched onto, and
//! [`attach_to_input_desktop`] for the right it has to ask for while doing so
//! (ADR 0104).
//!
//! The `SendInput` mapping here is deliberately the same one
//! `crates/media/src/capture/windows.rs`'s `WindowsInjector` uses — logical
//! codes at or above [`POINTER_BUTTON_LOGICAL_BASE`] are pointer buttons, the
//! rest are named virtual keys or Unicode code points — so a click or a
//! keystroke on the secure desktop does exactly what the same event does on
//! the ordinary one. It is reimplemented rather than shared because
//! `crates/service` does not depend on `crates/media` (ADR 0043's
//! dependency-minimalism argument, the same reason `secure_desktop.rs`
//! reimplements the GDI capture).

#![allow(
    unsafe_code,
    reason = "SendInput has no safe binding; same justification standard as the rest of this crate's Win32 surface (ADR 0012, ADR 0043, ADR 0057)"
)]

use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_JOURNALPLAYBACK,
    DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, GetThreadDesktop, HDESK, OpenInputDesktop,
    SetThreadDesktop,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VIRTUAL_KEY, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_TAB, VK_UP,
};

use lumepeer_service::protocol::InjectAction;

/// `mouseData` value for the first X button, as `WindowsInjector` names it —
/// not exposed as a constant by this `windows` build, so the documented
/// literal, the same as `crates/media`'s own copy.
const XBUTTON1: u32 = 0x0001;
/// `mouseData` value for the second X button.
const XBUTTON2: u32 = 0x0002;

/// Logical codes at or above this are pointer buttons; the value is the same
/// one `lumepeer_core::protocol::POINTER_BUTTON_LOGICAL_BASE` defines, kept as
/// a literal here for the dependency reason in the module header (the two are
/// checked to agree by review, the same way the frame-capacity bound is).
const POINTER_BUTTON_LOGICAL_BASE: u32 = 0xF000_0000;

/// Performs one event on the desktop that is currently receiving input.
///
/// Returns whether `SendInput` accepted every synthesized event. The worker
/// turns this into its exit code, which is the only thing the service learns
/// (ADR 0057).
///
/// The service launches this worker onto `Winsta0\Winlogon`, because that is
/// the desktop the elevated client's own thread can never reach. But
/// `SendInput` does not merely need *a* desktop — it needs the thread to be on
/// the one Windows is currently sending input to, and it answers
/// `ERROR_ACCESS_DENIED` for every other. `Winlogon` is that desktop while a
/// UAC prompt or the credential screen is up, and is *not* while a screen
/// saver, a session switch or an ordinary desktop holds input, all of which
/// the capturer reports the same way: `DuplicateOutput` refused. Those were
/// the episodes where every guest click was accepted, dispatched, and
/// silently dropped by the OS at the last step
/// (`docs/bugs/15-secure-desktop-capture.md`).
///
/// So the worker asks which desktop that is instead of assuming, and moves
/// onto it. It can ask because the service already put it in the console
/// session on `WinSta0` — `OpenInputDesktop` answers for the caller's own
/// window station, which is exactly why the *service*, isolated in session 0
/// on `Service-0x0-3e7$`, could never have made this call itself. The thread
/// is returned to the desktop it was launched on afterwards, and a failure to
/// move performs the event where it stands, which is what this did before.
///
/// This does not widen what a guest may do. Reaching here at all takes the
/// `secure_desktop_input` grant, which only a full-control session carries
/// (ADR 0061), and such a session already drives the ordinary desktop through
/// the in-session injector.
#[must_use]
pub fn perform(action: InjectAction) -> bool {
    // SAFETY: reads this thread's own current desktop handle, borrowed — it is
    // restored below, never closed here.
    let launched_on = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok();
    let input_desktop = attach_to_input_desktop();

    let performed = match action {
        InjectAction::Move { x, y } => move_to(x, y),
        InjectAction::Press { logical } => press(logical, true),
        InjectAction::Release { logical } => press(logical, false),
    };
    if !performed {
        // Read before the restore below, or it would name where the worker
        // ended up rather than where it was refused. This is what `send`'s
        // `ERROR_ACCESS_DENIED` does not carry on its own, and what ADR 0104
        // cost nine reproductions for want of: a refusal that says the worker
        // *was* on the desktop receiving input rules out the whole family of
        // "it was on the wrong desktop" explanations in one line.
        tracing::warn!(
            input_desktop = input_desktop_name().as_deref().unwrap_or("unknown"),
            moved_onto_it = input_desktop.is_some(),
            "the secure-desktop input worker could not perform the event"
        );
    }

    if let Some(desktop) = input_desktop {
        if let Some(original) = launched_on
            && !original.is_invalid()
        {
            // SAFETY: `original` is the handle this thread already had before
            // the switch; setting it back is always valid.
            unsafe {
                let _ = SetThreadDesktop(original);
            }
        }
        // SAFETY: `desktop` came from `OpenInputDesktop` in
        // `attach_to_input_desktop` and is not used again.
        unsafe {
            let _ = CloseDesktop(desktop);
        }
    }
    performed
}

/// The name of the desktop currently receiving input — `"Default"` for an
/// ordinary one, `"Winlogon"` or a GUID for a secure one (ADR 0217) — or
/// `None` when this process cannot ask.
///
/// The one fact that tells a genuine secure-desktop episode from the several
/// other things that refuse `DuplicateOutput` in exactly the same way: a
/// full-screen exclusive application, a display-mode change, a graphics-driver
/// reset. All of them made the host report "the secure desktop is in the
/// foreground" and route every guest keystroke to a `Winlogon` worker that
/// could only answer `ERROR_ACCESS_DENIED`, with nothing anywhere saying
/// which had happened (ADR 0092).
///
/// Read-only, and it changes nothing: it opens the input desktop, asks its
/// name and closes it again. `None` for a caller that may not open it at all,
/// which is itself informative — an unprivileged process in the user's
/// session cannot open `Winlogon`.
#[must_use]
pub fn input_desktop_name() -> Option<String> {
    // SAFETY: no arguments beyond flags; the handle is owned here and closed
    // before returning.
    let desktop = unsafe {
        OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS.0),
        )
    }
    .ok()?;
    let name = desktop_name(desktop);
    // SAFETY: `desktop` is live and owned here, and is not used again.
    unsafe {
        let _ = CloseDesktop(desktop);
    }
    name
}

/// The name of an open desktop, or `None` if the system does not give it.
#[must_use]
pub fn desktop_name(desktop: HDESK) -> Option<String> {
    use windows::Win32::System::StationsAndDesktops::{GetUserObjectInformationW, UOI_NAME};

    // Desktop names are short; 64 wide characters is far more than any of
    // them needs and the call reports its own truncation rather than writing
    // past the buffer.
    let mut name = [0u16; 64];
    let mut needed = 0u32;
    // SAFETY: `name` is a live buffer of exactly the byte length passed, and
    // `needed` is a live `u32`. Nothing retains either past the call.
    let asked = unsafe {
        GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desktop.0.cast()),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            u32::try_from(size_of_val(&name)).unwrap_or(0),
            Some(&raw mut needed),
        )
    };
    asked.ok()?;
    let end = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..end]))
}

/// Moves this thread onto whichever desktop is currently receiving input, and
/// hands back the handle so [`perform`] can undo it.
///
/// `None` means the thread stayed where it was — either the input desktop
/// could not be opened, or it could not be switched to. Both are the
/// pre-existing behaviour, not a new failure: the event is still attempted on
/// the desktop the service launched this worker onto.
///
/// **The access mask is the whole of ADR 0104.** `DESKTOP_JOURNALPLAYBACK` is
/// what `SendInput` checks for on the thread's desktop handle, and asking for
/// `DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS` alone is why every event this
/// worker was ever given came back `ERROR_ACCESS_DENIED`. Nothing about the
/// refusal said so: `OpenInputDesktop` granted the handle, `SetThreadDesktop`
/// moved onto it, both reported success, and the rights the handle did not
/// carry were only consulted at the last step. Measured side by side on one
/// machine, same process, same desktop, microseconds apart:
///
/// ```text
/// DIAG ladder mask="0x81" switched=true sent=0 err=5
/// DIAG ladder mask="0xa1" switched=true sent=1
/// ```
///
/// The name is a historical one — journal playback is the old hook-based way
/// of feeding synthetic input, and `SendInput` inherited its access check.
/// Nothing here plays back a journal.
fn attach_to_input_desktop() -> Option<HDESK> {
    // SAFETY: no arguments beyond flags; the returned handle is owned by this
    // function's caller and closed there.
    let desktop = unsafe {
        OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(
                DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0 | DESKTOP_JOURNALPLAYBACK.0,
            ),
        )
    }
    .inspect_err(|error| tracing::warn!(%error, "cannot open the desktop receiving input"))
    .ok()?;

    // SAFETY: `desktop` was just opened and is live for this call. This thread
    // owns no windows or hooks — the worker does nothing but this one event —
    // which is the whole precondition `SetThreadDesktop` has.
    if let Err(error) = unsafe { SetThreadDesktop(desktop) } {
        tracing::warn!(%error, "cannot move onto the desktop receiving input");
        // SAFETY: `desktop` is live and owned here; nothing else holds it.
        unsafe {
            let _ = CloseDesktop(desktop);
        }
        return None;
    }
    Some(desktop)
}

/// Sends a batch of inputs, reporting whether the OS accepted all of them.
///
/// A refusal is logged with the reason the OS gave, which is the difference
/// between "the guest's click did not land" and knowing why: `SendInput`
/// answers `ERROR_ACCESS_DENIED` for a thread that is not on the desktop
/// receiving input, and that one code has always been the whole story behind
/// every dropped secure-desktop event.
fn send(inputs: &[INPUT]) -> bool {
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
    // SAFETY: `inputs` is a fully initialized `&[INPUT]` for its own length,
    // exactly what `SendInput` requires; no pointer into it is retained.
    let sent = unsafe { SendInput(inputs, size) };
    let accepted = sent as usize == inputs.len();
    if !accepted {
        tracing::warn!(
            sent,
            offered = inputs.len(),
            error = %windows::core::Error::from_thread(),
            "the OS refused a secure-desktop input event"
        );
    }
    accepted
}

/// A pointer move, or a key/button press or release.
fn press(logical: u32, pressed: bool) -> bool {
    if logical >= POINTER_BUTTON_LOGICAL_BASE {
        button(logical, pressed)
    } else {
        key(logical, pressed)
    }
}

/// `x`/`y` are normalized `0..=65535` over the whole virtual desktop, which the
/// host mapped them onto from the monitor its guest is looking at
/// (`lumepeer_media::capture::for_injection`, ADR 0162) — exactly what
/// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` reads, so no scaling is
/// needed here, as in `WindowsInjector::move_to`.
fn move_to(x: u16, y: u16) -> bool {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: i32::from(x),
                dy: i32::from(y),
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }])
}

/// One pointer button, indexed off [`POINTER_BUTTON_LOGICAL_BASE`] the same
/// way `WindowsInjector::button` indexes it.
fn button(logical: u32, pressed: bool) -> bool {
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
        _ => return false,
    };
    send(&[INPUT {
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

/// A key: a named virtual key if `logical` is one, otherwise the Unicode code
/// point `logical` names, sent with `KEYEVENTF_UNICODE` — the same two-path
/// mapping `WindowsInjector::key` uses so any layout and language work.
fn key(logical: u32, pressed: bool) -> bool {
    if let Some(vk) = named_key_vk(logical) {
        return key_vk(vk, pressed);
    }
    let Some(ch) = char::from_u32(logical) else {
        return false;
    };
    let mut buf = [0u16; 2];
    for unit in ch.encode_utf16(&mut buf) {
        if !key_unicode(*unit, pressed) {
            return false;
        }
    }
    true
}

/// A press or release of a virtual key.
fn key_vk(vk: VIRTUAL_KEY, pressed: bool) -> bool {
    send(&[INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if pressed {
                    KEYBD_EVENT_FLAGS::default()
                } else {
                    KEYEVENTF_KEYUP
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }])
}

/// One UTF-16 code unit sent by value rather than by virtual key.
fn key_unicode(unit: u16, pressed: bool) -> bool {
    send(&[INPUT {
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

/// The named virtual key a logical code maps to, if any — the same table
/// `WindowsInjector::named_key_vk` carries, reproduced for the dependency
/// reason in the module header.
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
        0xe101..=0xe118 => VIRTUAL_KEY(VK_F1.0 + u16::try_from(logical - 0xe101).unwrap_or(0)),
        _ => return None,
    })
}
