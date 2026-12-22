//! Lumepeer's privileged helper service (design doc §11, §19; ADR 0043).
//!
//! One job: deliver the Secure Attention Sequence on behalf of the client
//! running in the interactive session. `crates/media/src/sas.rs` explains why
//! that needs privileges the session does not have — `SendSAS` is honoured
//! from a service in session 0, or from a process the user launched elevated,
//! and nothing else.
//!
//! The design rule here is that a privileged process reachable from an
//! unprivileged one is a local privilege escalation waiting to be written. So:
//!
//! - **One operation.** [`protocol`] can express `deliver the SAS` and nothing
//!   else. No paths, no strings, no lengths, no peer-driven allocation.
//! - **No network, no disk, no configuration.** This binary opens one endpoint
//!   and calls one Win32 function. It never reads a config file, so nothing a
//!   user can write changes what it does.
//! - **A DACL, not an honour system.** The pipe admits `LocalSystem` and
//!   elevated administrators, and nobody else (ADR 0122): an unelevated
//!   process, a network logon or a service account cannot connect at all.
//! - **Fixed frames.** Two bytes in, two bytes out, so a short read is an
//!   error rather than a state to reassemble.
//!
//! Off Windows there is no SAS mechanism, so a root daemon there would hold
//! privileges in order to do nothing, which is worse than not shipping one
//! (ADR 0043). The one exception is the Linux sign-in screen's supervisor
//! (`--logon-supervisor`, ADR 0151), which systemd runs to decide when the
//! logon host stands in front of the sign-in screen; without that flag this
//! binary still exits with an explanation.

#![cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]
#![allow(
    unreachable_pub,
    reason = "binary crate: `pub` marks the service's own surface, not an API"
)]

#[cfg(target_os = "windows")]
mod host_process;
#[cfg(target_os = "windows")]
mod install;
#[cfg(target_os = "windows")]
mod logon_host_launch;
#[cfg(target_os = "windows")]
mod logon_screen_worker;
#[cfg(target_os = "linux")]
mod logon_supervisor;
#[cfg(target_os = "windows")]
mod path_entry;
#[cfg(target_os = "windows")]
mod secure_desktop;
#[cfg(target_os = "windows")]
mod secure_desktop_input;
#[cfg(target_os = "windows")]
mod secure_desktop_launch;
#[cfg(target_os = "windows")]
mod session_host_launch;
#[cfg(target_os = "windows")]
mod system_injector_launch;
#[cfg(target_os = "windows")]
mod virtual_display_driver;
#[cfg(target_os = "windows")]
mod windows_service;

fn main() {
    #[cfg(not(target_os = "windows"))]
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    #[cfg(target_os = "windows")]
    {
        // A file, not stdout: a process the service control manager starts has
        // no stdout, so until this existed every line this crate logged about
        // why an operation was refused went nowhere at all (`log.rs`).
        let log_path = lumepeer_service::log::init(lumepeer_service::log::HELPER_LOG_FILE);
        // `--console` runs the same listener in the foreground, as an ordinary
        // process. It is how the endpoint and the protocol are exercised
        // without registering anything with the SCM; it is *not* a way to get
        // the privileges, because an unelevated console run has exactly the
        // rights of the user who started it.
        // Registering and removing the service are the only things here that
        // need administrator rights, which is why they are flags on this
        // binary rather than a shell command line the client builds: the
        // client elevates *this*, and the elevated code is ours.
        let args: Vec<String> = std::env::args().collect();
        // The secure-desktop capture worker (ADR 0056): the service
        // re-executes this binary with this one argument into the console
        // session on `Winsta0\Winlogon`. It captures one frame and exits with
        // its outcome as the exit code, touching neither the SCM nor the
        // pipe. Checked first so it can never be confused with a normal run.
        if args
            .iter()
            .any(|arg| arg == lumepeer_service::SECURE_DESKTOP_WORKER_ARG)
        {
            std::process::exit(i32::try_from(secure_desktop_launch::run_worker()).unwrap_or(1));
        }
        // The logon-screen worker (ADR 0088 §1): launched by the session-0
        // host onto `Winsta0\Winlogon`, it lives for as long as that screen is
        // served and exits when the host's channel ends. No arguments beyond
        // the flag — everything it does arrives over that channel.
        if args
            .iter()
            .any(|arg| arg == lumepeer_service::LOGON_SCREEN_WORKER_ARG)
        {
            std::process::exit(i32::try_from(logon_screen_worker::run_worker()).unwrap_or(1));
        }
        // The secure-desktop *input* worker (ADR 0057): this binary,
        // re-executed onto `Winsta0\Winlogon` with the input arg followed by
        // four integers `kind logical x y`. It performs one event and exits
        // with the outcome. The integers were built by
        // `secure_desktop_launch::inject_via_worker` from a descriptor the
        // service already validated; `inject_from_args` validates them once
        // more here — the last gate before a `SendInput` — and a set that does
        // not parse exits non-zero, which the service reads as refusal.
        if let Some(position) = args
            .iter()
            .position(|arg| arg == lumepeer_service::SECURE_DESKTOP_INPUT_WORKER_ARG)
        {
            let action = args.get(position + 1..position + 5).and_then(|tail| {
                let parsed: Vec<u32> = tail.iter().filter_map(|a| a.parse().ok()).collect();
                match parsed.as_slice() {
                    &[kind, logical, x, y] => {
                        lumepeer_service::protocol::inject_from_args(kind, logical, x, y)
                    }
                    _ => None,
                }
            });
            let code = if let Some(action) = action {
                secure_desktop_launch::run_input_worker(action)
            } else {
                eprintln!("secure-desktop input worker: malformed arguments");
                1
            };
            std::process::exit(i32::try_from(code).unwrap_or(1));
        }
        // Only the long-lived runs say this, and only after the worker
        // branches above have returned: a worker is spawned per click, and a
        // line each would be the loudest thing in the file.
        if let Some(path) = &log_path {
            tracing::info!(path = %path.display(), "lumepeer-service is logging here");
        }
        if args.iter().any(|arg| arg == "--install") {
            // The service matters more: without this only the short name of
            // the command line is missing (ADR 0194).
            if let Err(error) = path_entry::add() {
                tracing::warn!(error, "lumepeer-cli is not on the PATH");
            }
            match install::install() {
                Ok(()) => return,
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        // The uninstaller's alone: "Remove" in the settings takes the service
        // away and leaves the command line in place.
        if args.iter().any(|arg| arg == "--off-path") {
            if let Err(error) = path_entry::remove() {
                eprintln!("{error}");
                std::process::exit(1);
            }
            return;
        }
        if args.iter().any(|arg| arg == "--uninstall") {
            // The host that may have installed one goes with the service
            // (ADR 0198). A driver left behind drives nothing.
            if let Err(error) = virtual_display_driver::remove() {
                tracing::warn!(error, "the virtual display's driver stays");
            }
            match install::uninstall() {
                Ok(()) => return,
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        if args.iter().any(|arg| arg == "--console") {
            tracing::info!("running in the foreground; SAS delivery has this process's rights");
            windows_service::serve_until_stopped(&std::sync::atomic::AtomicBool::new(false));
            return;
        }
        windows_service::dispatch();
    }

    // The sign-in screen's supervisor (ADR 0151), run by systemd as
    // `lumepeer-logon.service`.
    #[cfg(target_os = "linux")]
    if std::env::args().any(|arg| arg == "--logon-supervisor") {
        logon_supervisor::run();
        return;
    }

    #[cfg(not(target_os = "windows"))]
    {
        eprintln!(
            "lumepeer-service exists to deliver the Secure Attention Sequence, which only \
             Windows has. There is nothing for it to do on this platform."
        );
        std::process::exit(1);
    }
}
