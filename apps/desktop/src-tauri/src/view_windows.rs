//! The Tauri half of the view surface (ADR 0085 §1).
//!
//! `lumepeer_runtime::view` says *when* a window should exist and what is in
//! it; this says *how* one is made, because a window is the one thing the
//! runtime crate deliberately does not know about. Everything here is a call
//! into Tauri and nothing here decides anything: the actor asked, and this
//! carries it out on the platform's main thread.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use lumepeer_core::consent::HostAttendance;
use lumepeer_runtime::view::{TerminalWindow, ViewSurface, ViewWindows};

use crate::commands::{FILES_WINDOW_PREFIX, TERMINAL_WINDOW_PREFIX};

/// Default width of a freshly opened view window.
const VIEW_WINDOW_WIDTH: f64 = 1280.0;
/// Default height of a freshly opened view window.
const VIEW_WINDOW_HEIGHT: f64 = 720.0;
/// How far a window may be from the size it was given and still have it, in
/// logical pixels: the system rounds to whole physical ones.
const GIVEN_SIZE_SLACK: f64 = 2.0;
/// Default width of a file manager window (ADR 0124): two panes of a name, a
/// size and a date side by side, with room for a real file name in each.
const FILES_WINDOW_WIDTH: f64 = 1180.0;
/// Default height of a file manager window.
const FILES_WINDOW_HEIGHT: f64 = 720.0;
/// Smallest a file manager window may be made before its two panes stop
/// being two panes.
const FILES_WINDOW_MIN_WIDTH: f64 = 760.0;
/// Smallest height, with room for the transfer list under the panes.
const FILES_WINDOW_MIN_HEIGHT: f64 = 460.0;
/// The page a file manager window loads.
const FILES_PAGE: &str = "files.html";
/// Default width of a terminal window beside a session (ADR 0131): room for
/// a hundred-odd columns of a shell.
const TERMINAL_WINDOW_WIDTH: f64 = 960.0;
/// Default height of a terminal window beside a session.
const TERMINAL_WINDOW_HEIGHT: f64 = 600.0;
/// The page a terminal window beside a session loads.
const TERMINAL_PAGE: &str = "terminal.html";

/// Label of the host's always-on-top session bar.
pub const HOST_BAR_LABEL: &str = "hostbar";

/// Logical width of the session bar while it is open.
pub const HOST_BAR_WIDTH: f64 = 262.0;
/// Logical height of the session bar while it is open.
pub const HOST_BAR_HEIGHT: f64 = 188.0;
/// Logical width of the collapsed edge tab — just the chevron that brings the
/// bar back.
pub const HOST_BAR_TAB_WIDTH: f64 = 20.0;
/// Logical height of the collapsed edge tab.
pub const HOST_BAR_TAB_HEIGHT: f64 = 58.0;

/// [`ViewWindows`] backed by the real Tauri application.
#[derive(Debug)]
pub struct TauriViewWindows {
    app: tauri::AppHandle,
}

impl TauriViewWindows {
    /// Wraps the handle `spawn_actor` was given.
    #[must_use]
    pub const fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl ViewWindows for TauriViewWindows {
    fn open(
        &self,
        label: &str,
        peer_label: &str,
        host_label: &str,
        input: bool,
        surface: ViewSurface,
    ) {
        // A file manager that is the whole session is the same window a
        // screen or a terminal would be — same label, same close that ends
        // the session — with the file manager's own page in it (ADR 0124).
        if surface == ViewSurface::Files {
            let url = files_url(peer_label, host_label, true);
            let label = label.to_owned();
            let app = self.app.clone();
            let queued = self
                .app
                .run_on_main_thread(move || build_files_window(&app, &label, url));
            if let Err(error) = queued {
                tracing::warn!(%error, "cannot reach the main thread to open a file manager");
            }
            return;
        }
        let terminal_only = surface == ViewSurface::Terminal;
        // Only pseudonymized labels ever reach a URL (§15), and both are hex
        // — `peer_tag` for the session, `host_tag` for the remembered host —
        // so there is nothing to escape.
        let url = format!(
            "view.html?peer={peer_label}&host={host_label}&input={}&terminal={}",
            u8::from(input),
            u8::from(terminal_only)
        );
        let label = label.to_owned();
        let peer = peer_label.to_owned();
        let app = self.app.clone();
        // Window creation must happen on the platform's main thread; the actor
        // runs on a tokio worker.
        let queued = self.app.run_on_main_thread(move || {
            use tauri::Manager as _;

            let built = tauri::WebviewWindowBuilder::new(
                &app,
                label.clone(),
                tauri::WebviewUrl::App(url.into()),
            )
            .title(if terminal_only {
                "Lumepeer — remote terminal"
            } else {
                "Lumepeer — remote screen"
            })
            .inner_size(VIEW_WINDOW_WIDTH, VIEW_WINDOW_HEIGHT)
            .resizable(true)
            .build();
            match built {
                Ok(window) => {
                    // A window Tauri built while the user was working in
                    // another application does not reliably come to the front
                    // on Windows: the session is live and the remote screen is
                    // drawing behind whatever they were looking at. Raise it
                    // the same way a consent request raises the main window.
                    crate::raise_window(&window);
                    if !terminal_only {
                        window
                            .state::<GivenSizes>()
                            .opened(&window.as_ref().window());
                    }
                    // Before anything is typed into it: a webview that still
                    // holds its own accelerator keys answers Ctrl+R by
                    // reloading the page the remote picture is drawn on, and
                    // the host never sees the chord at all (ADR 0090).
                    give_the_chords_to_the_remote_machine(&window);
                    watch_focus_for_the_keyboard_grab(&window, &peer, input);
                    tracing::info!(window = %label, input, "view window opened");
                }
                Err(error) => {
                    tracing::warn!(window = %label, %error, "cannot open the view window");
                }
            }
        });
        if let Err(error) = queued {
            tracing::warn!(%error, "cannot reach the main thread to open a view window");
        }
    }

    fn close(&self, label: &str) {
        let label = label.to_owned();
        let app = self.app.clone();
        let queued = self.app.run_on_main_thread(move || {
            use tauri::Manager as _;
            if let Some(window) = app.get_webview_window(&label)
                && let Err(error) = window.close()
            {
                tracing::warn!(window = %label, %error, "cannot close the view window");
            }
            // The file manager opened beside this view is the same session's
            // files, and goes with it (ADR 0124): left open, it would poll a
            // session that no longer exists and show a host nobody is
            // connected to.
            if let Some(peer) = label.strip_prefix("view-")
                && let Some(files) = app.get_webview_window(&format!("{FILES_WINDOW_PREFIX}{peer}"))
            {
                let _ = files.destroy();
            }
            // And the terminal window beside it, for the same reason
            // (ADR 0131): its shells ended with the session.
            if let Some(peer) = label.strip_prefix("view-")
                && let Some(terminal) =
                    app.get_webview_window(&format!("{TERMINAL_WINDOW_PREFIX}{peer}"))
            {
                let _ = terminal.destroy();
            }
        });
        if let Err(error) = queued {
            tracing::warn!(%error, "cannot reach the main thread to close a view window");
        }
    }

    fn set_host_bar(&self, visible: bool) {
        let app = self.app.clone();
        // Same reason the view windows queue: a window is created and
        // destroyed on the platform's main thread, and the actor is on a
        // tokio worker.
        let queued = self.app.run_on_main_thread(move || {
            use tauri::Manager as _;

            let existing = app.get_webview_window(HOST_BAR_LABEL);
            match (visible, existing) {
                (false, None) => {}
                // A bar that is already up stays as it is, except for one
                // case: anything that hid it rather than closing it leaves a
                // live window nobody can see, and the next session would find
                // it here and do nothing. `show` on a visible window is a
                // no-op, so this costs nothing in the ordinary case.
                (true, Some(bar)) => {
                    let _ = bar.show();
                }
                // `destroy`, not `close`: the application-wide close handler
                // in `main.rs` turns a close request into a hide, which is
                // right for the main window and would leave this one alive
                // and invisible.
                (false, Some(bar)) => {
                    if let Err(error) = bar.destroy() {
                        tracing::warn!(%error, "cannot take the host bar down");
                    }
                }
                (true, None) => open_host_bar(&app),
            }
        });
        if let Err(error) = queued {
            tracing::warn!(%error, "cannot reach the main thread to move the host bar");
        }
    }

    /// Always attended: this implementation exists only inside somebody's own
    /// desktop session, which is what an `AppHandle` is. Whether they are
    /// looking at the screen is not something any process can know, and
    /// [`HostAttendance`] does not claim to — it answers whether a dialog
    /// this host renders could be seen and answered at all (ADR 0085 §2).
    fn attendance(&self) -> HostAttendance {
        HostAttendance::Attended
    }

    /// Never: a desktop client notices the secure desktop per media session,
    /// from its own capture, and routes input by that (ADR 0057). This seam is
    /// for a host that has no capture of its own (ADR 0088 §1).
    fn on_secure_desktop(&self) -> bool {
        false
    }

    /// Never: this process runs inside somebody's signed-in session, so there
    /// is always somebody signed in (ADR 0088 §3).
    fn nobody_signed_in(&self) -> bool {
        false
    }
}

/// The size this application gave each view window, by label: one that has
/// another was sized by a person, and is theirs from then on (ADR 0214).
#[derive(Debug, Default)]
pub struct GivenSizes(Mutex<HashMap<String, (f64, f64)>>);

impl GivenSizes {
    fn sizes(&self) -> std::sync::MutexGuard<'_, HashMap<String, (f64, f64)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes the size a window opened with, which the system may have cut
    /// down from the one it was asked for.
    fn opened(&self, window: &tauri::Window) {
        if let Ok((size, _)) = inner_size(window) {
            self.sizes().insert(window.label().to_owned(), size);
        }
    }

    fn closed(&self, label: &str) {
        self.sizes().remove(label);
    }

    /// Gives `window` the shape of a `picture`, unless a person has sized it.
    /// `false` if it cannot be told now, or not be done: it fills the screen,
    /// or is not on one.
    pub fn fit(&self, window: &tauri::Window, picture: (u32, u32)) -> bool {
        self.try_fit(window, picture).unwrap_or_else(|error| {
            tracing::warn!(window = %window.label(), %error, "cannot shape the view window");
            true
        })
    }

    fn try_fit(&self, window: &tauri::Window, picture: (u32, u32)) -> tauri::Result<bool> {
        if window.is_fullscreen()? || window.is_maximized()? || window.is_minimized()? {
            return Ok(false);
        }
        let (now, scale) = inner_size(window)?;
        let given = self.sizes().get(window.label()).copied();
        if !given.is_some_and(|given| same_size(given, now)) {
            return Ok(true);
        }
        let Some(monitor) = window.current_monitor()? else {
            return Ok(true);
        };
        let area = monitor.work_area();
        let outer = window.outer_size()?;
        let inner = window.inner_size()?;
        // The title bar and the borders, which the work area has to hold too.
        let frame = (
            outer.width.saturating_sub(inner.width),
            outer.height.saturating_sub(inner.height),
        );
        let room = (
            f64::from(area.size.width.saturating_sub(frame.0)) / scale,
            f64::from(area.size.height.saturating_sub(frame.1)) / scale,
        );
        let Some(size) = size_for(picture, room) else {
            return Ok(true);
        };
        let at = window.outer_position()?;
        let middle = |at: i32, length: u32| f64::from(at) + f64::from(length) / 2.0;
        let whole = |inner: f64, frame: u32| inner.mul_add(scale, f64::from(frame));
        let position = tauri::PhysicalPosition::new(
            kept_inside(
                middle(at.x, outer.width),
                whole(size.0, frame.0),
                area.position.x,
                area.size.width,
            ),
            kept_inside(
                middle(at.y, outer.height),
                whole(size.1, frame.1),
                area.position.y,
                area.size.height,
            ),
        );
        self.sizes().insert(window.label().to_owned(), size);
        window.set_size(tauri::LogicalSize::new(size.0, size.1))?;
        window.set_position(position)?;
        Ok(true)
    }
}

/// The size of what a window shows, in logical pixels, and its scale.
fn inner_size(window: &tauri::Window) -> tauri::Result<((f64, f64), f64)> {
    let scale = window.scale_factor()?;
    let size = window.inner_size()?.to_logical::<f64>(scale);
    Ok(((size.width, size.height), scale))
}

fn same_size(given: (f64, f64), now: (f64, f64)) -> bool {
    (given.0 - now.0).abs() <= GIVEN_SIZE_SLACK && (given.1 - now.1).abs() <= GIVEN_SIZE_SLACK
}

/// The window for a `picture`: as long on its longer side as a view window is
/// wide, or smaller where `room` has not that much, and with the picture's own
/// proportions either way. `None` for a picture without a size.
fn size_for(picture: (u32, u32), room: (f64, f64)) -> Option<(f64, f64)> {
    if picture.0 == 0 || picture.1 == 0 {
        return None;
    }
    let (width, height) = (f64::from(picture.0), f64::from(picture.1));
    let scale = (VIEW_WINDOW_WIDTH / width.max(height))
        .min(room.0 / width)
        .min(room.1 / height);
    (scale.is_finite() && scale > 0.0).then(|| ((width * scale).floor(), (height * scale).floor()))
}

/// Where a window `length` long begins so that its middle is at `middle`, or
/// as near to that as the work area allows.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a place on a screen, and `as` saturates"
)]
fn kept_inside(middle: f64, length: f64, start: i32, room: u32) -> i32 {
    let start = f64::from(start);
    let last = (start + f64::from(room) - length).max(start);
    (middle - length / 2.0).clamp(start, last).round() as i32
}

/// Opens the file manager beside the session `peer`, or raises the one that
/// is already open (ADR 0124).
///
/// A session that *is* a file manager — dialled from "File manager" on a
/// remembered host — already has one in its view window, and that one is
/// raised rather than a second opened next to it.
pub fn open_files_window(app: &tauri::AppHandle, peer: &str) {
    let app_for_thread = app.clone();
    let peer = peer.to_owned();
    let queued = app.run_on_main_thread(move || {
        use tauri::Manager as _;

        let label = format!("{FILES_WINDOW_PREFIX}{peer}");
        if let Some(window) = app_for_thread.get_webview_window(&label) {
            let _ = window.unminimize();
            crate::raise_window(&window);
            return;
        }
        if let Some(view) = app_for_thread.get_webview_window(&format!("view-{peer}"))
            && view.url().is_ok_and(|url| url.path().ends_with(FILES_PAGE))
        {
            let _ = view.unminimize();
            crate::raise_window(&view);
            return;
        }
        build_files_window(&app_for_thread, &label, files_url(&peer, "", false));
    });
    if let Err(error) = queued {
        tracing::warn!(%error, "cannot reach the main thread to open a file manager");
    }
}

/// Opens a terminal window beside the session `peer`, or raises the one that
/// is already open (ADR 0131).
///
/// One per session: its shells ride that session, and a second click on
/// "Connect to terminal" is somebody looking for the window they already
/// have. A session that is itself a shell still gets one — that click asked
/// for another shell, and its own window has room for only the one.
pub fn open_terminal_window(app: &tauri::AppHandle, peer: &str) {
    let app_for_thread = app.clone();
    let peer = peer.to_owned();
    let queued = app.run_on_main_thread(move || {
        use tauri::Manager as _;

        let label = format!("{TERMINAL_WINDOW_PREFIX}{peer}");
        if let Some(window) = app_for_thread.get_webview_window(&label) {
            let _ = window.unminimize();
            crate::raise_window(&window);
            return;
        }
        build_terminal_window(&app_for_thread, &label, &peer);
    });
    if let Err(error) = queued {
        tracing::warn!(%error, "cannot reach the main thread to open a terminal window");
    }
}

/// Builds one terminal window beside a session. Called on the main thread.
fn build_terminal_window(app: &tauri::AppHandle, label: &str, peer: &str) {
    // A hex label only, as for the view window: nothing to escape (§15).
    let url = format!("{TERMINAL_PAGE}?peer={peer}");
    let built = tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(url.into()))
        .title("Lumepeer — remote terminal")
        .inner_size(TERMINAL_WINDOW_WIDTH, TERMINAL_WINDOW_HEIGHT)
        .resizable(true)
        .build();
    match built {
        Ok(window) => {
            crate::raise_window(&window);
            // A shell needs Ctrl+R and the rest as much as a remote screen
            // does, and a webview that answers Ctrl+R itself reloads the page
            // the shell is drawn on (ADR 0090).
            give_the_chords_to_the_remote_machine(&window);
            end_the_shells_of_a_closed_window(&window, peer);
            tracing::info!(window = %label, "terminal window opened");
        }
        Err(error) => {
            tracing::warn!(window = %label, %error, "cannot open the terminal window");
        }
    }
}

/// Ends the shells of a terminal window beside a session once it is gone
/// (ADR 0131), and leaves the session alone.
///
/// The page closes its own shell when it is closed, but that request can be
/// lost for the reason [`end_the_session_of_a_closed_window`] gives, and a
/// shell nobody can see is still a process on somebody else's machine.
fn end_the_shells_of_a_closed_window(window: &tauri::WebviewWindow, peer: &str) {
    use tauri::Manager as _;

    let app = window.app_handle().clone();
    let peer = peer.to_owned();
    window.on_window_event(move |event| {
        if !matches!(event, tauri::WindowEvent::Destroyed) {
            return;
        }
        let network = app.state::<crate::AppState>().network.clone();
        let peer = peer.clone();
        // Outside any runtime here too, like every window event.
        let runtime = app.state::<tokio::runtime::Runtime>().handle().clone();
        runtime.spawn(async move {
            if network
                .terminal_window_closed(peer, TerminalWindow::Beside)
                .await
                .is_ok()
            {
                tracing::info!("a closed terminal window ended its shells");
            }
        });
    });
}

/// The file manager page for one session. `standalone` is a window that is
/// the whole session, whose close ends it; otherwise it sits beside a view.
fn files_url(peer_label: &str, host_label: &str, standalone: bool) -> String {
    // Hex labels only, as for the view window: nothing to escape (§15).
    format!(
        "{FILES_PAGE}?peer={peer_label}&host={host_label}&standalone={}",
        u8::from(standalone)
    )
}

/// Builds one file manager window. Called on the main thread.
///
/// Native drag and drop stays on — it is Tauri's default and what lets a file
/// dragged in from the desktop arrive with its path — which is also why the
/// page moves entries between its own panes with pointer events rather than
/// the HTML drag events that handler swallows on Windows.
fn build_files_window(app: &tauri::AppHandle, label: &str, url: String) {
    let built = tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(url.into()))
        .title("Lumepeer — files")
        .inner_size(FILES_WINDOW_WIDTH, FILES_WINDOW_HEIGHT)
        .min_inner_size(FILES_WINDOW_MIN_WIDTH, FILES_WINDOW_MIN_HEIGHT)
        .resizable(true)
        .build();
    match built {
        Ok(window) => {
            crate::raise_window(&window);
            tracing::info!(window = %label, "file manager window opened");
        }
        Err(error) => {
            tracing::warn!(window = %label, %error, "cannot open the file manager window");
        }
    }
}

/// Arms the keyboard grab while this window is focused, and hands the chords
/// back when it is not (ADR 0090).
///
/// The grab is global — `WH_KEYBOARD_LL` sees every keystroke on the desktop —
/// so focus is what bounds it to the window that is actually showing a remote
/// machine. Tracked here, from Tauri's own window events, rather than from
/// `blur`/`focus` inside the webview: a webview that has not finished loading
/// reports neither, and the grab must never be left armed over a window the
/// operator has walked away from.
fn watch_focus_for_the_keyboard_grab(window: &tauri::WebviewWindow, peer: &str, input: bool) {
    use tauri::Manager as _;

    let app = window.app_handle().clone();
    let peer = peer.to_owned();
    let label = window.label().to_owned();
    window.on_window_event(move |event| {
        let grab = app.state::<crate::keyboard_grab::KeyboardGrab>();
        match event {
            tauri::WindowEvent::Focused(focused) => grab.focus_changed(&peer, input, *focused),
            // A window that is going away takes its grab with it, whether or
            // not a blur arrived first — a revoked session closes the window
            // without one.
            tauri::WindowEvent::CloseRequested { .. } => grab.window_closed(&peer),
            tauri::WindowEvent::Destroyed => {
                grab.window_closed(&peer);
                app.state::<GivenSizes>().closed(&label);
                end_the_session_of_a_closed_window(&app, &peer);
            }
            _ => {}
        }
    });
}

/// Ends the session of a view window that is gone (ADR 0119).
///
/// The page asks for this itself when it is closed, but that request can be
/// lost: Tauri destroys the window once the page's close handler returns, and
/// a webview that never loaded or already hung has no handler at all. Asking
/// again from here costs nothing — a window the actor closed itself, or one
/// whose page got through, has no session left, and the actor answers with an
/// unknown peer that is dropped.
fn end_the_session_of_a_closed_window(app: &tauri::AppHandle, peer: &str) {
    use tauri::Manager as _;

    let network = app.state::<crate::AppState>().network.clone();
    let peer = peer.to_owned();
    // Window events run on the platform's main thread, outside any runtime, so
    // a bare `tokio::spawn` would panic here.
    let runtime = app.state::<tokio::runtime::Runtime>().handle().clone();
    runtime.spawn(async move {
        if network.leave_view(peer).await.is_ok() {
            tracing::info!("a closed view window ended its session");
        }
    });
}

/// Stops one view window's webview acting on the chords that belong to the
/// machine it is showing (ADR 0090).
///
/// `WebView2` ships with its browser accelerator keys on and Tauri exposes no
/// way to turn them off, so `Ctrl+R`, `F5`, `Ctrl+P`, `Ctrl+F`, `Ctrl+U`,
/// `Ctrl+S`, `Ctrl+0`, `Ctrl+±`, `Alt+Left` and `F12` were all answered
/// locally — by the window showing the remote screen — and never reached the
/// host. The COM call that fixes it lives in `lumepeer-guestkeys` because
/// this crate forbids `unsafe`.
///
/// Every failure is a warning inside that crate and nothing here: a window
/// that keeps a handful of chords still shows the remote screen.
fn give_the_chords_to_the_remote_machine(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let queued = window.with_webview(|webview| {
            lumepeer_guestkeys::keep_accelerators_for_the_remote_machine(&webview.controller());
        });
        if let Err(error) = queued {
            tracing::warn!(%error, "cannot reach this view window's webview");
        }
    }
    // Neither `WebKitGTK` nor `WKWebView` claims the set `WebView2` does, and
    // what each of them does claim is its own task (ADR 0090).
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}

/// Builds the session bar, docked to the right edge of the primary screen.
///
/// Undecorated, out of the taskbar and above everything else, because the
/// whole point is to survive the main window being minimized. It deliberately
/// does not take focus: it appears while the host is working in another
/// application, and stealing the keyboard at that moment would be worse than
/// the problem it solves.
fn open_host_bar(app: &tauri::AppHandle) {
    // Docked to the right edge of the primary screen, halfway down, which is
    // where its collapsed tab lives. A monitor that cannot be read is not a
    // reason to skip the bar: Tauri centres what it cannot place, and
    // `keep_host_bar_docked` moves it to the edge once it can read one.
    let placement = app.primary_monitor().ok().flatten().map(|monitor| {
        let scale = monitor.scale_factor();
        let size = monitor.size().to_logical::<f64>(scale);
        let origin = monitor.position().to_logical::<f64>(scale);
        (
            origin.x + size.width - HOST_BAR_WIDTH,
            origin.y + (size.height - HOST_BAR_HEIGHT) / 2.0,
        )
    });

    let mut builder = tauri::WebviewWindowBuilder::new(
        app,
        HOST_BAR_LABEL,
        tauri::WebviewUrl::App("hostbar.html".into()),
    )
    .title("Lumepeer")
    .inner_size(HOST_BAR_WIDTH, HOST_BAR_HEIGHT)
    .decorations(false)
    // GTK sizes a window the user cannot resize from its content's natural
    // size, and a webview's natural size is the page it is already showing,
    // so the collapse to the tab was clamped straight back to the open card
    // (ADR 0118). On Linux the bar is resizable in name only and pinned by
    // min = max instead, which `host_bar_expand` moves with each change.
    .resizable(cfg!(target_os = "linux"))
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false);
    if let Some((x, y)) = placement {
        builder = builder.position(x, y);
    }
    #[cfg(target_os = "linux")]
    {
        builder = builder
            .min_inner_size(HOST_BAR_WIDTH, HOST_BAR_HEIGHT)
            .max_inner_size(HOST_BAR_WIDTH, HOST_BAR_HEIGHT);
    }
    // The card is rounded, and an opaque window round it showed its white
    // corners as an outline on macOS and Linux. Windows 11 rounds an
    // undecorated window itself, so it keeps the window it had.
    #[cfg(not(target_os = "windows"))]
    {
        builder = builder.transparent(true);
    }
    match builder.build() {
        Ok(_) => {
            tracing::info!("host session bar opened");
            keep_host_bar_docked(app);
        }
        Err(error) => tracing::warn!(%error, "cannot open the host session bar"),
    }
}

/// How often the session bar checks that it is still flush with the right
/// edge of its screen.
const HOST_BAR_DOCK_CHECK: std::time::Duration = std::time::Duration::from_millis(250);

/// Keeps the session bar against the right edge of the screen it is on, for
/// as long as it is up.
///
/// The host may still slide it up and down that edge, but not away from it: a
/// bar dragged into the middle of the screen goes back to the edge once it is
/// let go, and one left behind when the screen changed size — a virtual
/// machine's display going full screen, a resolution switched — follows the
/// new edge. "Let go" is a position that held still for one check, so a drag
/// in progress is never fought over.
fn keep_host_bar_docked(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    let app = app.clone();
    // Called from the main thread, outside any runtime, where a bare
    // `tokio::spawn` would panic.
    let runtime = app.state::<tokio::runtime::Runtime>().handle().clone();
    runtime.spawn(async move {
        let mut seen = None;
        loop {
            tokio::time::sleep(HOST_BAR_DOCK_CHECK).await;
            let Some(bar) = app.get_webview_window(HOST_BAR_LABEL) else {
                return;
            };
            let Some((now, docked)) = docked_position(&bar) else {
                continue;
            };
            if now != docked && seen == Some(now) {
                let _ = bar.set_position(tauri::PhysicalPosition::new(docked.0, docked.1));
            }
            seen = Some(now);
        }
    });
}

/// Where the bar is now, and where it would be flush with the right edge of
/// its screen at the same height, both in physical pixels.
///
/// Read in the frame `set_position` writes: the window itself on Linux, the
/// outer frame elsewhere (ADR 0118).
fn docked_position(bar: &tauri::WebviewWindow) -> Option<((i32, i32), (i32, i32))> {
    #[cfg(target_os = "linux")]
    let (position, size) = (bar.inner_position().ok()?, bar.inner_size().ok()?);
    #[cfg(not(target_os = "linux"))]
    let (position, size) = (bar.outer_position().ok()?, bar.outer_size().ok()?);
    let monitor = bar.current_monitor().ok().flatten()?;
    let (left, top) = (monitor.position().x, monitor.position().y);
    let right = left.checked_add(i32::try_from(monitor.size().width).ok()?)?;
    let bottom = top.checked_add(i32::try_from(monitor.size().height).ok()?)?;
    let width = i32::try_from(size.width).ok()?;
    let height = i32::try_from(size.height).ok()?;
    let docked = (
        (right - width).max(left),
        position.y.clamp(top, (bottom - height).max(top)),
    );
    Some(((position.x, position.y), docked))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A screen of 1920 by 1080 less its taskbar and a window's frame.
    const ROOM: (f64, f64) = (1904.0, 1001.0);

    /// Whether `size` shows `picture` with bars of less than a pixel or so.
    fn without_bars(picture: (u32, u32), size: (f64, f64)) -> bool {
        let across = size.0 / f64::from(picture.0);
        let down = size.1 / f64::from(picture.1);
        let shown = across.min(down);
        let bar = |length: f64, side: u32| length - shown * f64::from(side);
        bar(size.0, picture.0) <= 2.0 && bar(size.1, picture.1) <= 2.0
    }

    #[test]
    fn an_upright_phone_gets_an_upright_window_no_higher_than_the_screen() {
        let picture = (862, 1920);
        let size = size_for(picture, ROOM).unwrap();
        assert!(size.0 < size.1 && size.1 <= ROOM.1, "{size:?}");
        assert!(without_bars(picture, size), "{size:?}");
    }

    #[test]
    fn a_phone_on_its_side_gets_a_window_as_wide_as_any() {
        let picture = (1920, 862);
        let size = size_for(picture, ROOM).unwrap();
        assert!((size.0 - VIEW_WINDOW_WIDTH).abs() < 1.0, "{size:?}");
        assert!(without_bars(picture, size), "{size:?}");
    }

    #[test]
    fn a_small_screen_holds_the_window_in_both_directions() {
        for picture in [(862, 1920), (1920, 862), (1600, 1200)] {
            let size = size_for(picture, (700.0, 500.0)).unwrap();
            assert!(size.0 <= 700.0 && size.1 <= 500.0, "{size:?}");
            assert!(without_bars(picture, size), "{size:?}");
        }
    }

    #[test]
    fn a_picture_without_a_size_changes_nothing() {
        for picture in [(0, 0), (0, 720), (1280, 0)] {
            assert_eq!(size_for(picture, ROOM), None);
        }
        assert_eq!(size_for((862, 1920), (0.0, 0.0)), None);
    }

    #[test]
    fn a_size_a_person_chose_is_told_from_rounding() {
        assert!(same_size((449.0, 1001.0), (449.33, 1000.67)));
        assert!(!same_size((449.0, 1001.0), (460.0, 1001.0)));
        assert!(!same_size((449.0, 1001.0), (449.0, 900.0)));
    }

    #[test]
    fn a_window_keeps_its_middle_but_not_off_the_screen() {
        assert_eq!(kept_inside(960.0, 460.0, 0, 1920), 730);
        // Too high for where its middle was: it starts at the top.
        assert_eq!(kept_inside(400.0, 1040.0, 0, 1040), 0);
        assert_eq!(kept_inside(900.0, 600.0, 0, 1040), 440);
        // A screen to the left of the first one.
        assert_eq!(kept_inside(-1900.0, 460.0, -1920, 1920), -1920);
        // Longer than there is room for: from the start, and out at the end.
        assert_eq!(kept_inside(500.0, 2000.0, 0, 1040), 0);
    }
}
