//! Lumepeer desktop application (design doc §4, §13).
//!
//! The Tauri layer owns the window and forwards typed IPC calls into the
//! network actor. It holds no authority of its own: the webview is an
//! untrusted presentation layer (§2.3).

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(
    unreachable_pub,
    reason = "binary crate: `pub` marks the IPC surface of §13, not a library API"
)]

// This same binary as the elevated access-settings window only (ADR 0169 §5).
mod access_settings;
mod autostart;
mod bootstrap;
mod cli_server;
mod commands;
// The donate button: the two pages it may open (ADR 0186).
mod donate;
// The channel between the session host and this client (ADR 0169 §4).
mod host_panel;
// The session host installs this machine's updates (ADR 0169 §8).
#[cfg(target_os = "windows")]
mod host_update;
// When the operator's own keyboard belongs to the remote machine (ADR 0090).
mod keyboard_grab;
// Invites as links and QR codes (ADR 0192).
mod invite_link;
#[cfg(target_os = "windows")]
mod lan_firewall;
mod logging;
// The macOS permissions screen: Screen Recording, Accessibility, Microphone.
mod mac_permissions;
// This same binary, run as `LocalSystem` on the logon screen while nobody is
// signed in (ADR 0126). Windows only: the logon screen it hosts is Windows'.
#[cfg(target_os = "windows")]
mod logon_host;
// This same binary, run as `root` on the sign-in screen while nobody is
// signed in (ADR 0151). Linux and macOS: the Windows version is `logon_host`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod logon_host_unix;
// Where the stores live: the profile, or where only administrators can write
// (ADR 0123).
mod placement;
mod service_control;
// This same binary, run as a machine's session agent (ADR 0085 §1). Windows
// only: there is no session-0 host on the other platforms to launch one.
#[cfg(target_os = "windows")]
mod session_agent;
// This same binary, run as `LocalSystem` on the signed-in desktop as this
// machine's host (ADR 0169). Windows only, like the logon host it pairs with.
#[cfg(target_os = "windows")]
mod session_host;
// The session host's own consent dialog: what it asks and what an answer does
// (ADR 0169 §5).
#[cfg(target_os = "windows")]
mod session_host_consent;
// What the logon host and the session host share.
#[cfg(target_os = "windows")]
mod system_host;
// This same binary, run as a machine's `LocalSystem` desktop injector
// (ADR 0114). Windows only, for the same reason the agent is.
#[cfg(target_os = "windows")]
mod system_input_worker;
mod view_windows;
mod wake_readiness;

// The session runtime itself lives in `crates/runtime` (ADR 0085 §1): the
// actor, the stores, capture, encode and every decision, with no idea what a
// window is. What is left here is the Tauri application around it.
use lumepeer_runtime::{config, network};

/// State shared by every IPC command: a handle into the network actor.
#[derive(Debug)]
pub struct AppState {
    /// Channel handle into the `NetworkActor` (§2.3): the only way commands
    /// reach `SessionManager` or the transport.
    pub network: network::ActorHandle,
    /// Update manifest this client checks, already resolved for the configured
    /// channel (§21; ADR 0042). `None` when updates are not configured.
    pub update_url: Option<String>,
    /// Whether this build starts with the user's session (ADR 0042), as the
    /// settings panel reads and writes it.
    pub autostart: autostart::Autostart,
    /// This machine's host role, while this process holds it (ADR 0085 §4).
    ///
    /// Kept here for its lifetime, not for its contents: dropping the guard
    /// hands the role back, so parking it in the state that lives as long as
    /// the app is what makes "this process is the host until it exits" true.
    /// `None` means something else on this machine is hosting, or — off
    /// Windows, where there is no host service to contend with — that there is
    /// no such token at all.
    #[allow(
        dead_code,
        reason = "held for its Drop; reading it would be reading a fact the \
                  actor was already told at spawn time"
    )]
    pub host_role: Option<HostRoleGuard>,
    /// Whether this process hosts this machine (ADR 0085 §4) — `false` when
    /// something else does, which the window then says (ADR 0169).
    pub hosting: bool,
    /// The session host's channel, while it — not this process — hosts this
    /// machine (ADR 0169 §4): what the host panel, the session list and the
    /// host's chat read, and what their buttons narrow. `None` while this
    /// process hosts, and off Windows.
    pub host_panel: Option<std::sync::Arc<host_panel::HostPanel>>,
    /// Whether this process actually put a tray icon up.
    ///
    /// `false` only on a Linux desktop with no ayatana-appindicator library
    /// installed (docs/bugs/19-startup-autostart-and-linux-tray.md #2). Read
    /// by the window-close handler in [`main`], which hides a window instead
    /// of closing it — and with no tray there would be nothing left to bring
    /// it back from.
    pub tray: bool,
    /// Whether this machine uses H.265 (ADR 0190), as the settings show it
    /// and the update check hears it.
    pub h265: std::sync::Arc<lumepeer_runtime::h265::H265Switch>,
    /// Whether the main window has said yet which codecs it decodes; a
    /// connect waits for it (ADR 0218).
    pub codecs_reported: tokio::sync::watch::Sender<bool>,
}

/// The platform's host-role guard, or a placeholder where there is none.
///
/// Only Windows has a host service to contend with (ADR 0085 does not extend
/// to Linux or macOS, for ADR 0043 §7's reason), so everywhere else this is an
/// uninhabited stand-in and [`claim_host_role`] always answers "host".
#[cfg(target_os = "windows")]
pub type HostRoleGuard = lumepeer_service::host_role::HostRole;
/// See [`HostRoleGuard`].
#[cfg(not(target_os = "windows"))]
pub type HostRoleGuard = std::convert::Infallible;

/// How long a starting client waits for the process that holds the host role
/// to hand it over once asked (ADR 0085 §4, ADR 0126).
///
/// Longer than the service's own wait for the logon host
/// (`logon_host_launch::LOGON_HOST_STOP_TIMEOUT_MS`), which terminates it at
/// the end of that: a client that gave up first would be a non-host for its
/// whole run on a machine whose role came free a second later.
#[cfg(target_os = "windows")]
const HOST_ROLE_HANDOVER_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// Where the person's LAN/VPN-only switch is kept (ADR 0195): their
/// configuration directory, which the sign-in screen's host on macOS and the
/// copy handed to the one on Linux are read from as well.
fn network_mode_directory() -> Option<std::path::PathBuf> {
    config::config_dir()
}

/// Takes this machine's host role, if there is one to take.
///
/// Returns the guard to hold and whether this process may host. The two are
/// not the same question: on a platform or a build where the token cannot be
/// created at all the answer is "host, with no guard", because a development
/// build on a machine that has no host service must not be stopped by a
/// question it cannot ask (`host_role::HostRoleClaim`).
fn claim_host_role() -> (Option<HostRoleGuard>, bool) {
    #[cfg(target_os = "windows")]
    {
        use lumepeer_service::host_role::HostRoleClaim;

        // Where ADR 0169 is on, the service's session host is this machine's
        // host and this window is its guest and its panel: not a second host,
        // and not the one to ask it to leave — elevated or not, since either
        // way it keeps the guest's stores only (`placement::session_host_guest`,
        // ADR 0169 §3) and has nothing a host would host with.
        if crate::placement::session_host_guest() {
            tracing::info!(
                "this machine is hosted by the Lumepeer service (ADR 0169); this window connects \
                 out and views other machines, and is not a second host"
            );
            return (None, false);
        }
        // The person at the machine wins the tie (ADR 0085 §4): whoever holds
        // the role — the logon host, still leaving after a sign-in (ADR 0126) —
        // is asked to give it up, and it is waited for before this run settles
        // on not hosting at all.
        let mut claim = lumepeer_service::host_role::claim();
        if matches!(claim, HostRoleClaim::Taken) && lumepeer_service::host_role::request_release() {
            tracing::info!("asked the process hosting this machine to hand the role over");
            let deadline = std::time::Instant::now() + HOST_ROLE_HANDOVER_WAIT;
            while matches!(claim, HostRoleClaim::Taken) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(200));
                claim = lumepeer_service::host_role::claim();
            }
        }
        match claim {
            HostRoleClaim::Held(role) => (Some(role), true),
            HostRoleClaim::Taken => {
                tracing::warn!(
                    "the Lumepeer service is hosting this machine; this window will not be a \
                     second host. It still connects out and views other machines normally."
                );
                (None, false)
            }
            HostRoleClaim::Unavailable => {
                tracing::info!(
                    "cannot read this machine's host role; hosting as usual (a development run: \
                     a shipped client is the session host's guest and does not land here)"
                );
                (None, true)
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // No host service on this platform, so nothing to contend with.
        (None, true)
    }
}

/// Brings one window back to the user: out of the tray, out of a minimized
/// state and in front of whatever they were doing.
///
/// The first two calls are the obvious half — `show` undoes the hide the close
/// handler in [`main`] does and `unminimize` undoes a minimize. `set_focus`
/// alone is *not* the other half on Windows: the foreground-lock rules refuse
/// `SetForegroundWindow` to a process the user is not already working in, so a
/// consent request arriving while they are in another application would raise
/// nothing and the guest would wait on a dialog nobody can see (the whole
/// complaint behind ADR 0061's sibling fix). `HWND_TOPMOST` is not subject to
/// that rule, so flipping always-on-top on and straight back off puts the
/// window above everything without leaving it pinned there. A window that was
/// deliberately always-on-top already — the host bar — is left as it is.
///
/// This lives here, rather than being copied into the tray handlers, the
/// single-instance callback, the consent listener and the view-window builder,
/// because every one of them wants exactly this sequence.
pub fn raise_window(window: &tauri::WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.show();
    let pinned = window.is_always_on_top().unwrap_or(false);
    if !pinned {
        let _ = window.set_always_on_top(true);
    }
    let _ = window.set_focus();
    if !pinned {
        let _ = window.set_always_on_top(false);
    }
}

/// [`raise_window`] on the main window, if it exists.
fn focus_main_window(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    if let Some(window) = app.get_webview_window("main") {
        raise_window(&window);
    }
}

/// Whether the library the Linux tray is built on can be loaded at all.
///
/// `tray-icon` reaches the system tray through `libappindicator-sys`, which
/// loads `libayatana-appindicator3` lazily — inside `TrayIconBuilder::build`,
/// at the first call into it — and **panics** when no version of it is on the
/// machine. A panic is not the `Err` [`install_tray`] could degrade on, and
/// `catch_unwind` cannot turn it into one either: the release profile is
/// `panic = "abort"` (workspace `Cargo.toml`), so the process is gone before
/// anything gets to log why. That is a desktop on which this app does not
/// start at all (docs/bugs/19-startup-autostart-and-linux-tray.md #2).
///
/// So the load is tried here first, with the same four names in the same
/// order and through the same `RTLD_LOCAL | RTLD_LAZY` that crate uses — the
/// list includes the two unversioned names its `backcompat` feature adds,
/// which is on by default and which nothing in this tree turns off. A handle
/// that opens is deliberately leaked rather than closed: the library registers
/// `GType`s as it loads, and unloading it again only for `libappindicator-sys`
/// to load it a second time is how that becomes a crash instead of a tray.
///
/// `dlopen2` rather than the `libloading` that crate itself uses, for one
/// reason: its `Library::open` is a safe function and this crate is
/// `#![forbid(unsafe_code)]`. Same dependency tree, same version — `tao`
/// already pulls it into every Linux build.
#[cfg(target_os = "linux")]
fn appindicator_is_loadable() -> bool {
    const NAMES: [&str; 4] = [
        "libayatana-appindicator3.so.1",
        "libappindicator3.so.1",
        "libayatana-appindicator3.so",
        "libappindicator3.so",
    ];

    NAMES
        .iter()
        .any(|name| match dlopen2::raw::Library::open(name) {
            Ok(library) => {
                std::mem::forget(library);
                true
            }
            Err(_) => false,
        })
}

/// Puts this process's windows on X11 — through `XWayland` on a Wayland
/// desktop — before GTK opens its display (ADR 0118).
///
/// The host's session bar (ADR 0055) has to sit at a screen edge and stay
/// above every other window, and a Wayland client can do neither: nothing in
/// `xdg-shell` lets a window place itself or keep itself on top, so the
/// compositor dropped the bar in the middle of the screen like any other
/// window. An X11 window under `XWayland` can do both, on GNOME and KDE alike,
/// which is how the comparable tools' own panels get there.
///
/// `x11` first and `wayland` second rather than `x11` alone, so a compositor
/// running without `XWayland` still gets a working app, only with the bar where
/// the compositor puts it. A `GDK_BACKEND` the user set still wins, as GDK
/// always lets it. Capture and input do not follow this: they pick the portal
/// from `XDG_SESSION_TYPE`, which stays whatever the session says it is.
#[cfg(target_os = "linux")]
fn prefer_x11_windows() {
    gdk::set_allowed_backends("x11,wayland");
}

/// The display driver of a virtual machine, when this is one (ADR 0125).
///
/// Read from the kernel's own record of which driver took each display
/// device, rather than from what the machine calls itself: what breaks is the
/// GPU, and a VM given a real GPU passed through draws like any other machine.
#[cfg(target_os = "linux")]
fn virtual_gpu() -> Option<String> {
    const VIRTUAL_GPU_DRIVERS: [&str; 7] = [
        // VMware's SVGA, and VirtualBox's VMSVGA, which uses the same driver.
        "vmwgfx",
        "vboxvideo",
        "virtio_gpu",
        "qxl",
        "bochs-drm",
        "cirrus",
        "hyperv_drm",
    ];
    std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .find_map(|card| {
            let driver = std::fs::read_link(card.path().join("device/driver")).ok()?;
            let driver = driver.file_name()?.to_str()?;
            VIRTUAL_GPU_DRIVERS
                .contains(&driver)
                .then(|| driver.to_owned())
        })
}

/// Mesa's switch to its software renderer (ADR 0129).
#[cfg(target_os = "linux")]
const SOFTWARE_GL: &str = "LIBGL_ALWAYS_SOFTWARE";

/// Starts this process over on Mesa's software renderer when the display is a
/// virtual GPU and nobody has chosen a renderer (ADR 0129).
///
/// `WebKitGTK` composites every page through EGL whatever its hardware
/// acceleration policy says, and on `VMware`'s `vmwgfx`
/// creating the fence it asks for after a frame never returns: Mesa resubmits
/// for as long as the kernel answers busy, the page's thread waits on the
/// compositor, and the window stays white. Only an environment variable reaches the web
/// processes `WebKit` starts, and this crate forbids the `unsafe` that setting
/// one in a running process now is, so the variable goes to a fresh image of
/// the same process instead, before anything else has started. Returns when
/// there is nothing to do, or when the restart failed, and the run goes on.
#[cfg(target_os = "linux")]
fn restart_on_software_gl() {
    use std::os::unix::process::CommandExt as _;

    if std::env::var_os(SOFTWARE_GL).is_some() || virtual_gpu().is_none() {
        return;
    }
    let mut argv = std::env::args_os();
    let name = argv.next().unwrap_or_default();
    // `/proc/self/exe` rather than a path: it still names this binary after a
    // package upgrade has replaced the file on disk.
    let error = std::process::Command::new("/proc/self/exe")
        .arg0(name)
        .args(argv)
        .env(SOFTWARE_GL, "1")
        .exec();
    eprintln!("cannot restart on Mesa's software renderer: {error}");
}

/// Installs the tray icon and its menu, and answers whether one went up.
///
/// Closing the window must not stop remote sessions: the app keeps running in
/// the tray, and the close handler in [`main`] hides the window rather than
/// destroying it. That makes the tray the only way back to the UI, so a
/// missing bundled icon degrades to a blank tray entry and a warning rather
/// than taking the start down with it (§18).
///
/// A machine that cannot have a tray at all answers `false`, and that is what
/// stops the same close handler hiding windows: without an icon to click,
/// hiding the window would leave a running process nobody can reach, which is
/// the other half of the same failure.
///
/// This is the only tray icon the app has. `tauri.conf.json` deliberately
/// declares no `app.trayIcon`: Tauri would build a second entry from it, with
/// neither this menu nor this click handler, and an inert icon next to the
/// working one is what the user sees as "one of them does nothing".
fn install_tray(app: &tauri::App) -> tauri::Result<bool> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    #[cfg(target_os = "linux")]
    if !appindicator_is_loadable() {
        tracing::error!(
            "no ayatana-appindicator library on this machine, so there will be no tray icon \
             and closing the window will quit lumepeer instead of hiding it; install \
             libayatana-appindicator3-1 (Debian/Ubuntu) or libayatana-appindicator-gtk3 \
             (Fedora) to get the tray back"
        );
        return Ok(false);
    }

    let show_item = MenuItem::with_id(app, "show", "Show Lumepeer", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let tray_menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut tray = TrayIconBuilder::new();
    // On macOS the menu bar draws a template image: only its alpha counts,
    // tinted for a light or a dark bar. The app icon is an opaque tile, so as
    // a template it was a solid square; the Mac gets the glyph alone (ADR 0158).
    #[cfg(target_os = "macos")]
    {
        tray = tray
            .icon(tauri::include_image!("icons/tray-template.png"))
            .icon_as_template(true);
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = app.default_window_icon().cloned() {
        tray = tray.icon(icon);
    } else {
        tracing::warn!("no bundled window icon: the tray entry will be blank");
    }

    tray.menu(&tray_menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "quit" => app.exit(0),
            "show" => focus_main_window(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                focus_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(true)
}

/// Whether this process has a tray icon to bring a hidden window back from.
///
/// "No" while the state is not up yet, which is the safe direction: a window
/// closing before [`setup_app`] has run is one no tray could restore either.
fn has_tray(window: &tauri::Window) -> bool {
    use tauri::Manager as _;

    window
        .app_handle()
        .try_state::<AppState>()
        .is_some_and(|state| state.tray)
}

/// Binds the endpoint, publishes the state every IPC command reads, and puts
/// the tray up.
///
/// Runs inside Tauri's `setup` hook because the actor now owns the remote-view
/// windows, and an `AppHandle` only exists once Tauri has set the application
/// up.
fn setup_app(
    app: &tauri::App,
    runtime: tokio::runtime::Runtime,
    settings: &config::Settings,
) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::Manager as _;

    // Before anything binds: one host per machine, and which process it is
    // decided here rather than by whichever one started first (ADR 0085 §4).
    let (host_role, may_host) = claim_host_role();
    let policy = if may_host {
        network::ActorPolicy::hosting(settings.obfuscated())
    } else {
        network::ActorPolicy::not_hosting(settings.obfuscated())
    };
    // Beside the remembered hosts, in the profile: the person's own choice
    // and what this client heard from the update channel (ADR 0190).
    let h265 = std::sync::Arc::new(lumepeer_runtime::h265::H265Switch::open(
        tauri::Manager::path(app).app_local_data_dir().ok(),
    ));
    let network_mode = std::sync::Arc::new(
        lumepeer_runtime::network_mode::NetworkModeSwitch::open(network_mode_directory()),
    );
    let network = runtime
        .block_on(bootstrap::spawn_actor(
            app.handle().clone(),
            settings,
            policy,
            std::sync::Arc::clone(&h265),
            network_mode,
        ))
        .unwrap_or_else(|error| {
            // Into the log file as well: a GUI start has nowhere to show
            // stderr, and this is where a refused keychain read ends up — a
            // Mac user who pressed Deny saw the app vanish and the log said
            // nothing (ADR 0128).
            tracing::error!(%error, "fatal: failed to bind the network endpoint");
            eprintln!("fatal: failed to bind the network endpoint: {error}");
            std::process::exit(1);
        });
    let update_url = settings.update_manifest_url();
    if let Some(url) = update_url.as_deref() {
        tracing::info!(channel = ?settings.update_channel(), url, "update channel");
    } else {
        tracing::warn!("no usable update manifest URL configured; updates are off");
    }
    let notifications = network.subscribe();
    let autostart = autostart::Autostart::for_this_app();
    // Autostart is on by default, and the app itself is what turns it on —
    // once, the first time an installed copy runs (ADR 0103). No installer
    // can: the Windows one is `perMachine` and runs elevated, so the `HKCU`
    // it would write is the administrator's hive and not this user's, and
    // macOS's `.dmg` is a drag-install with no hook at all. The same call
    // removes a macOS login item a since-deleted copy left behind, which a
    // drag-install has no uninstall hook to have done either
    // (docs/bugs/12-service-lifecycle.md task 4; D6).
    autostart.reconcile_first_launch();
    // Off the setup thread: `ensure_installed` shells out, and start-up is
    // not the place to wait on a subprocess.
    runtime.spawn_blocking(service_control::ensure_installed);
    // Before the state rather than after it, because whether there is a tray
    // is part of that state: the window-close handler has to know whether
    // hiding a window leaves anything to bring it back.
    let tray = install_tray(app)?;
    // Not the host: attach to the one that is, for as long as this runs, so
    // its sessions are seen here and its endpoint knows somebody is (ADR 0169
    // §1, §7). A thread of its own: the channel blocks.
    let host_panel = (!may_host)
        .then(host_panel::HostPanel::for_this_user)
        .flatten()
        .map(std::sync::Arc::new);
    if let Some(panel) = &host_panel {
        let panel = std::sync::Arc::clone(panel);
        let app = app.handle().clone();
        let h265 = std::sync::Arc::clone(&h265);
        std::thread::spawn(move || host_panel::stay_attached(&panel, &app, &h265));
    }
    app.manage(AppState {
        network,
        update_url,
        autostart,
        host_role,
        hosting: may_host,
        host_panel,
        tray,
        h265,
        codecs_reported: tokio::sync::watch::Sender::new(false),
    });
    // Managed separately from `AppState` because it needs an `AppHandle` of
    // its own to reach the actor from the grab's drain task, and `AppState`
    // is what that handle resolves to.
    app.manage(keyboard_grab::KeyboardGrab::new(app.handle().clone()));
    app.manage(view_windows::GivenSizes::default());
    runtime.spawn(watch_for_window_raising_notifications(
        app.handle().clone(),
        notifications,
    ));
    invite_link::install(app);
    cli_server::start(app.handle());
    // The runtime owns every actor and connection task; dropping it here would
    // abort all of them.
    app.manage(runtime);

    Ok(())
}

/// Event this process emits to the webview whenever the actor reports
/// anything, so the UI's poll loop refreshes at once instead of on its next
/// tick. It carries no payload: what changed is read back through the same
/// IPC commands the loop already calls, which keeps §15 out of the event bus.
const WEBVIEW_WAKE_EVENT: &str = "lumepeer://actor-changed";

/// Puts this app's window in front of the user when something needs their
/// attention: a guest asking the host to decide (`ConsentRequested`), a
/// host asking this node, as a guest, for device credentials
/// (`UnattendedChallenge`; docs/bugs/02-connect-form.md, task 5), or a guest
/// asking this machine to go down (`RebootPending`; ADR 0084).
///
/// Without this the relevant dialog renders into a window that is hidden in
/// the tray or simply behind something else, and the far side waits until the
/// user happens to look. Nothing else is done with either notification:
/// showing the window is not deciding anything or answering anything, and
/// both stay with the person in the dialog (§8).
///
/// [`ActorNotification`](network::ActorNotification) deliberately carries no
/// peer identity (§15) and does not need to: both dialogs already poll for
/// what they need (`session_status`, `connect_status`).
async fn watch_for_window_raising_notifications(
    app: tauri::AppHandle,
    mut notifications: tokio::sync::broadcast::Receiver<network::ActorNotification>,
) {
    use tauri::{Emitter as _, Manager as _};
    use tokio::sync::broadcast::error::RecvError;

    loop {
        match notifications.recv().await {
            Ok(notification) => {
                // Every notification wakes the webview's poll loop early. The
                // loop itself still runs once a second, but a dialog the guest
                // is already waiting on must not sit invisible for up to a
                // second first: `refresh` is what puts the consent request and
                // the credentials prompt on screen, and this is what makes it
                // run the moment the actor has something to show.
                let _ = app.emit(WEBVIEW_WAKE_EVENT, ());
                if matches!(
                    notification,
                    network::ActorNotification::ConsentRequested
                        | network::ActorNotification::UnattendedChallenge
                        // The one of the three with a deadline attached: the
                        // person here has REBOOT_WARNING_SECS to stop somebody
                        // else's restart of their machine, and a banner behind
                        // another window spends that window (ADR 0084).
                        | network::ActorNotification::RebootPending
                ) {
                    focus_main_window(&app);
                    // Raising the window can still lose to the foreground-lock
                    // rules of the platform when the user is busy elsewhere.
                    // The taskbar button flashing is the fallback that gets
                    // noticed anyway.
                    if let Some(window) = app.get_webview_window("main") {
                        let _ =
                            window.request_user_attention(Some(tauri::UserAttentionType::Critical));
                    }
                }
            }
            // A burst of notifications outran this listener. The ones that
            // were dropped are gone, but the next one that matters must still
            // raise the window, so keep reading.
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "window-raising listener fell behind");
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// Every IPC command this app answers, as Tauri's dispatch table.
///
/// Kept as a function of its own rather than inline in `main`: the list only
/// grows, and it was already what was pushing `main` over clippy's
/// `too_many_lines` threshold — extracting it fixes that at the source
/// instead of suppressing the lint.
///
/// The list itself has since passed the threshold (ADR 0167 added the
/// hundredth line). It is one command per line and nothing else, and one
/// `generate_handler!` is the only way to build it: two tables cannot be
/// chained, since each rejects a command it does not know.
#[allow(
    clippy::too_many_lines,
    reason = "a flat dispatch table, one IPC command per line"
)]
fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool {
    tauri::generate_handler![
        commands::session_grant,
        commands::session_revoke,
        commands::session_status,
        commands::session_set_grant,
        commands::session_ask_host,
        commands::address_book_list,
        commands::address_book_upsert,
        commands::address_book_remove,
        commands::address_book_set_trusted,
        commands::unattended_status,
        commands::unattended_set_password,
        commands::unattended_disable,
        commands::unattended_set_totp,
        commands::unattended_set_role,
        commands::unattended_set_logon_screen,
        commands::unattended_set_accept_after_sign_in,
        commands::unattended_submit,
        commands::connection_history,
        commands::history_connect,
        commands::history_remove,
        commands::history_forget_password,
        commands::guest_key_hint,
        commands::history_set_trusted,
        commands::history_probe,
        commands::history_check,
        commands::history_wake,
        commands::connect_status,
        commands::connect_cancel,
        commands::report_decoder_codecs,
        commands::network_status,
        commands::connection_stats,
        commands::donate_open,
        commands::invite_create,
        commands::invite_current,
        commands::invite_connect,
        commands::invite_qr,
        commands::invite_link_take,
        commands::view_next_frame,
        commands::view_next_chunk,
        commands::view_cursor,
        commands::view_media_stats,
        commands::view_host_os,
        commands::view_window_fit,
        commands::input_pointer_move,
        commands::input_press,
        commands::input_wheel,
        commands::chat_send,
        commands::chat_transcript,
        commands::chat_mark_read,
        commands::clipboard_pull,
        commands::file_accept,
        commands::file_abort,
        commands::file_transfers,
        commands::local_dir_list,
        commands::remote_dir_list,
        commands::remote_dir_status,
        commands::remote_download,
        commands::remote_upload,
        commands::files_window_open,
        commands::remote_file_op,
        commands::local_file_op,
        commands::local_roots,
        commands::tunnel_open,
        commands::tunnel_close_all,
        commands::tunnel_set_target,
        commands::tunnel_status,
        commands::terminal_open,
        commands::terminal_input,
        commands::terminal_resize,
        commands::terminal_close,
        commands::terminal_poll,
        commands::reboot_request,
        commands::reboot_pending,
        commands::reboot_cancel,
        commands::audio_toggle,
        commands::recording_toggle,
        commands::record_request,
        commands::mic_toggle,
        commands::view_audio_mute,
        commands::sas_request,
        commands::monitor_select,
        commands::monitors_list,
        commands::view_set_scale,
        commands::view_set_size,
        commands::view_keyboard_grab,
        commands::host_display_modes,
        commands::host_display_set_mode,
        commands::host_virtual_display,
        commands::host_virtual_display_request,
        commands::host_virtual_display_remove,
        commands::recordings_list,
        commands::recording_export,
        commands::audit_list,
        commands::audit_kinds,
        commands::audit_status,
        commands::audit_export,
        commands::audit_clear,
        commands::update_check,
        commands::update_install,
        commands::autostart_status,
        commands::autostart_set,
        commands::wake_readiness,
        commands::h265_status,
        commands::h265_set,
        commands::network_mode_set,
        commands::view_h265_failed,
        commands::mac_permissions,
        commands::mac_permission_request,
        commands::host_bar_expand,
        commands::host_bar_focus_main,
        commands::host_bar_open_chat,
        commands::access_settings_open,
        commands::service_start,
    ]
}

/// The application's context — config, assets, capabilities — generated once
/// and shared by the client and the access-settings window, which only
/// changes what its one window loads (ADR 0169 §5).
fn context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Reads `--enable-autostart` / `--disable-autostart` off the command line.
///
/// The deb/rpm packaging scripts under `apps/desktop/src-tauri/packaging`
/// call these two flags from `postinst`/`postInstallScript`'s and
/// `prerm`/`preRemoveScript`'s hooks (docs/bugs/12-service-lifecycle.md task
/// 4; D6) — a real install/removal hook exists on Linux, unlike macOS's
/// `.dmg`, so the same per-user mechanism the settings panel's toggle uses
/// (`autostart.rs`, ADR 0042) can be invoked headlessly instead of teaching
/// the packaging scripts a second way to write the same file. A plain
/// function rather than inline matching in `main` so a typo in either flag
/// silently doing nothing is a test failure rather than a packaging script
/// that quietly never enables anything.
fn autostart_cli_flag(args: &[String]) -> Option<bool> {
    if args.iter().any(|arg| arg == "--enable-autostart") {
        Some(true)
    } else if args.iter().any(|arg| arg == "--disable-autostart") {
        Some(false)
    } else {
        None
    }
}

/// Whether this process may run beside another copy of itself (test stands).
///
/// False in every shipped binary: a release build has neither
/// `debug_assertions` nor the `pilot` feature, so this is a compile-time
/// `false` and the single-instance plugin is always registered.
fn second_instance_allowed() -> bool {
    #[cfg(all(debug_assertions, feature = "pilot"))]
    {
        std::env::var_os("LUMEPEER_ALLOW_SECOND_INSTANCE").is_some()
    }
    #[cfg(not(all(debug_assertions, feature = "pilot")))]
    {
        false
    }
}

/// Becomes the process the service, or a platform's system keeper, launched
/// this binary as, if `args` names one; returns only when it names none.
///
/// Its own function, like [`invoke_handler`], because the list of such roles
/// only grows and was what pushed `main` over clippy's `too_many_lines`.
fn run_as_a_launched_role(args: &[String]) {
    // Before everything: this process is a session agent, not a client
    // (ADR 0085 §1). Checked first so it can never be confused with a normal
    // run — an agent that got as far as the single-instance check, the tray or
    // the actor would be a second host on a machine whose host launched it.
    #[cfg(target_os = "windows")]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::SESSION_AGENT_ARG)
    {
        session_agent::run();
    }
    // Before everything, for the same reason the agent is (ADR 0114): this
    // process is a `LocalSystem` injector, not a client. An injector that got as
    // far as the single-instance check, the tray or the actor would be a second
    // host on a machine whose service launched it only to press keys.
    #[cfg(target_os = "windows")]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::SYSTEM_INPUT_WORKER_ARG)
    {
        system_input_worker::run();
    }
    // Before everything, for the same reason again (ADR 0126): this process is
    // the logon screen's host, launched by the service while nobody is signed
    // in, and owns no tray, no window and no single-instance lock.
    #[cfg(target_os = "windows")]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::LOGON_HOST_ARG)
    {
        logon_host::run();
    }
    // And again (ADR 0169): this process is the signed-in desktop's host,
    // launched by the service as `LocalSystem`, with no tray, no window and no
    // single-instance lock — the client beside it owns those.
    #[cfg(target_os = "windows")]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::SESSION_HOST_ARG)
    {
        session_host::run();
    }
    // The same flag on the other platforms (ADR 0151): this process is the
    // sign-in screen's host, started as `root` by the system keeper while
    // nobody is signed in. Before everything, for the reason the Windows
    // branch is — it owns no tray, no window and no single-instance lock.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::LOGON_HOST_ARG)
    {
        logon_host_unix::run();
    }
}

/// Names the TLS provider of the whole process. This binary holds two,
/// `knocknock`'s `aws-lc-rs` and the `ring` that `tauri-plugin-updater` turns
/// on, and a `rustls` configuration built without naming one panics when both
/// are there (ADR 0221). The plugin installs `ring` only where nothing is
/// installed yet, so it takes this one too.
fn install_tls_provider() {
    // Refused only if one is installed already, and this runs first.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn main() {
    // Before every role this binary is launched as: the session host updates
    // itself over HTTPS.
    install_tls_provider();
    // `--enable-autostart` / `--disable-autostart`: a headless call into the
    // same autostart mechanism the settings panel's toggle uses, for
    // packaging scripts that have an install/remove hook but no window to
    // click through (see `autostart_cli_flag`). Checked before anything else
    // starts — no config loaded, no log file opened, no webview built —
    // mirroring the equivalent `--install`/`--uninstall` short-circuit at the
    // top of `crates/service`'s own `main.rs`.
    let args: Vec<String> = std::env::args().collect();
    // Before everything else: one of the processes the service launches this
    // binary as, never a client. Each of them returns only by exiting.
    run_as_a_launched_role(&args);
    // Before the single-instance check: the client that asked for it is
    // still running, and this process is not a second client but its
    // elevated settings window (ADR 0169 §5). It returns only by exiting.
    #[cfg(target_os = "windows")]
    if args
        .iter()
        .any(|arg| arg == lumepeer_service::ACCESS_SETTINGS_ARG)
    {
        access_settings::run(&args, context());
    }
    if let Some(enabled) = autostart_cli_flag(&args) {
        match autostart::Autostart::for_this_app().set(enabled) {
            Ok(()) => return,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
    // Before the log file is opened, so a restarted run writes one log, not two.
    #[cfg(target_os = "linux")]
    restart_on_software_gl();

    // Configuration first: it decides where the log file goes, and tracing has
    // to be installed before anything worth logging happens (§5.1, §16.1).
    let (settings, notes) = config::Settings::load();
    let log_file = logging::init(&settings);
    for note in notes {
        tracing::info!("{note}");
    }
    if let Some(path) = log_file {
        tracing::info!(path = %path.display(), "logging to file");
    }
    // Before Tauri starts GTK, which is when the choice is made.
    #[cfg(target_os = "linux")]
    prefer_x11_windows();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error| {
            eprintln!("fatal: failed to start the async runtime: {error}");
            std::process::exit(1);
        });

    #[allow(
        unused_mut,
        reason = "only reassigned when built with --features pilot (debug-only tauri-pilot wiring below)"
    )]
    // The dialog plugin is registered so the *Rust* side can open the OS
    // file and directory pickers for §9.2. No `dialog:` permission appears in
    // any capability file, so the webview cannot invoke it: registering a
    // plugin makes it available to this process, not to the untrusted
    // presentation layer (§2.3; ADR 0032).
    let mut builder = tauri::Builder::default();
    // First in the chain on purpose: a second launch has to be turned away
    // before any other plugin or the setup hook gets to claim a resource the
    // running process already owns — above all the iroh endpoint, whose
    // NodeId is what the invite code already in someone's hands points at
    // (docs/bugs/01). The callback hands the first process's window back
    // instead, which is what the second launch was for.
    //
    // A two-node test stand is the one case where that is wrong, and on Linux
    // it is already handled without anyone asking: the plugin's socket lives
    // under `XDG_RUNTIME_DIR`, so `e2e/ci-stand.sh` gives each node its own
    // and the two never see each other. The Windows implementation is a named
    // mutex with no such namespace, so there the same stand has to say so.
    // Gated on a pilot debug build — the binary that already carries the
    // automation bridge and is never shipped — *and* on an environment
    // variable, so even that binary is single-instance unless a stand asked
    // otherwise. Each node still needs its own data directory and keystore
    // (`LOCALAPPDATA`, `LUMEPEER_KEYSTORE`): this permits a second process,
    // never a second process wearing the first one's identity.
    if !second_instance_allowed() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            focus_main_window(app);
        }));
    }
    builder = builder
        // The plugin carries the public key from `tauri.conf.json`; the
        // endpoint is chosen per check instead, because it depends on the
        // configured channel (§21; ADR 0042) and a channel that could only be
        // changed by rebuilding would not be a channel.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_deep_link::init());

    // Local cross-platform debugging aid, never in a release binary: gated
    // on both the non-default `pilot` Cargo feature and debug_assertions.
    // Its capability grant lives in capabilities-pilot/, which build.rs only
    // reads when this feature is enabled (see build.rs) — the default
    // capabilities/ directory never mentions the `pilot:default` permission,
    // so a plain build never has to know the plugin exists.
    #[cfg(all(debug_assertions, feature = "pilot"))]
    {
        builder = builder.plugin(tauri_plugin_pilot::init());
    }

    // The webviews keep WebKit's default acceleration policy: on WebKitGTK
    // 2.54 turning it to `Never` as a page starts leaves the window white, and
    // the software renderer the restart above chose is what draws them
    // (ADR 0165).
    #[cfg(target_os = "linux")]
    if let Some(driver) = virtual_gpu() {
        tracing::info!(
            %driver,
            software_gl = %std::env::var(SOFTWARE_GL).unwrap_or_default(),
            "a virtual GPU: the windows are drawn in software (ADR 0129, ADR 0165)"
        );
    }

    builder
        // The actor is built here rather than before the builder because it now
        // owns the remote-view windows, and an `AppHandle` only exists once
        // Tauri has set the application up.
        .setup(move |app| setup_app(app, runtime, &settings))
        .on_window_event(|window, event| {
            // Closing the window hides it instead of quitting: lumepeer keeps
            // serving remote sessions from the tray until "Quit" is chosen.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // The session bar is the exception: it is the host's "somebody
                // is connected, and here is the stop button" surface, and it
                // goes away when the last session ends and not before
                // (ADR 0055). Hiding it on an Alt+F4 would leave a live but
                // invisible window and no indicator at all, which is the gap
                // it exists to close.
                if window.label() == crate::view_windows::HOST_BAR_LABEL {
                    api.prevent_close();
                    return;
                }
                // A view window closes for real. Hidden, it would keep its
                // session running at both ends with nothing on screen to end
                // it by, which is what the host saw as a guest that never
                // left (ADR 0119).
                if window.label().starts_with("view-") {
                    return;
                }
                // So does a file manager beside one (ADR 0124): it is that
                // session's files, and hidden it would keep polling a session
                // with nothing on screen to show for it.
                if window.label().starts_with(commands::FILES_WINDOW_PREFIX) {
                    return;
                }
                // And a terminal window beside one (ADR 0131): hidden, its
                // shell would keep running on the host with nobody to see it.
                if window.label().starts_with(commands::TERMINAL_WINDOW_PREFIX) {
                    return;
                }
                // Without a tray there is no icon to click and nothing to
                // restore a hidden window from, so hiding it would leave a
                // running process the user cannot reach. The close is allowed
                // through instead, and with the last window gone the app ends
                // (docs/bugs/19-startup-autostart-and-linux-tray.md #2).
                if !has_tray(window) {
                    return;
                }
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(invoke_handler())
        .build(context())
        .unwrap_or_else(|error| {
            eprintln!("fatal: failed to start the application: {error}");
            std::process::exit(1);
        })
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                take_virtual_display_away(app);
            }
        });
}

/// The process ends without unwinding, and an X server keeps the display it
/// was told to light (ADR 0197).
fn take_virtual_display_away(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let network = state.network.clone();
    let _ = tauri::async_runtime::block_on(async move {
        tokio::time::timeout(EXIT_WAIT, network.virtual_display_remove()).await
    });
}

/// How long quitting may wait for that.
const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(test)]
mod tests {
    use super::*;

    fn args(rest: &[&str]) -> Vec<String> {
        std::iter::once("lumepeer-desktop".to_owned())
            .chain(rest.iter().map(|arg| (*arg).to_owned()))
            .collect()
    }

    #[test]
    fn recognizes_enable_and_disable() {
        assert_eq!(
            autostart_cli_flag(&args(&["--enable-autostart"])),
            Some(true)
        );
        assert_eq!(
            autostart_cli_flag(&args(&["--disable-autostart"])),
            Some(false)
        );
    }

    #[test]
    fn ignores_everything_else() {
        assert_eq!(autostart_cli_flag(&args(&[])), None);
        assert_eq!(autostart_cli_flag(&args(&["--enable-autostar"])), None);
        assert_eq!(autostart_cli_flag(&args(&["enable-autostart"])), None);
    }
}

#[cfg(test)]
mod tls_provider {
    /// Both providers are compiled into this binary, so a configuration that
    /// names neither panics unless one was named for the process (ADR 0221).
    #[test]
    fn a_configuration_that_names_no_provider_can_be_built() {
        super::install_tls_provider();
        let _ = rustls::ClientConfig::builder();
        let _ = rustls::ServerConfig::builder();
    }
}
