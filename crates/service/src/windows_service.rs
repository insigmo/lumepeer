//! The Windows half of the helper service (ADR 0043).
//!
//! Every `unsafe` block here is a raw Win32 entry point with no safe binding,
//! and each carries the justification ADR 0012 set for `SendInput`. There is
//! no safe way to become a Windows service — `StartServiceCtrlDispatcherW` is
//! the mechanism — and no safe way to create a named pipe with a DACL.
//!
//! The listener is deliberately dull: one connection at a time, a fixed-size
//! read, one match, a fixed-size write, disconnect. Nothing here allocates on
//! behalf of the caller and nothing here parses anything.

#![allow(
    unsafe_code,
    reason = "a Windows service and a DACL'd named pipe have no safe bindings; \
              same justification standard as SendInput (ADR 0012)"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authentication::Identity::SendSAS;
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerW, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows::core::{PCWSTR, PWSTR};

use lumepeer_service::SERVICE_NAME;
use lumepeer_service::agent_launch::console_session;
use lumepeer_service::desktop_input_channel::InjectorHost;
use lumepeer_service::protocol::{
    DESKTOP_INJECT_PAYLOAD_LEN, ENDPOINT, FRAME_LEN, INJECT_PAYLOAD_LEN, OP_CAPTURE_SECURE_DESKTOP,
    OP_DELIVER_SAS, OP_INJECT_DESKTOP, OP_INJECT_SECURE_DESKTOP, STATUS_OK, STATUS_REFUSED,
    parse_desktop_inject, parse_inject, parse_request, response,
};

use crate::system_injector_launch::SystemInjector;

/// Who may open the pipe, in SDDL.
///
/// - `SY` — `LocalSystem`, which is what the service itself runs as.
/// - `BA` — the built-in administrators group, which only an **elevated**
///   token carries as an enabled group: a filtered (unelevated) administrator
///   token holds it deny-only, so this entry admits nothing below high
///   integrity.
///
/// Nobody else (ADR 0122). This used to admit `IU`, every interactive user,
/// on the reasoning that the only thing to ask for here was a Ctrl+Alt+Del.
/// That stopped being true when the pipe learned to inject into the secure
/// desktop (ADR 0057) and into the interactive one from a `LocalSystem` worker
/// (ADR 0114): with `IU` on the list, any unelevated process in the console
/// session could ask this service to click "Yes" on a UAC prompt it had just
/// raised itself, or to type into an elevated window, which is a UAC bypass
/// with this service as the tool. The one legitimate caller is the Lumepeer
/// client, which always runs elevated (ADR 0057), so it loses nothing.
const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)";

/// Buffer sizes of the pipe. Two bytes is the whole protocol; the rest is the
/// kernel's minimum granularity, not headroom anyone asked for.
const PIPE_BUFFER_BYTES: u32 = 64;

/// How long a client may leave a connection half-finished before the service
/// gives up on it and goes back to waiting, in milliseconds.
///
/// Nothing legitimate takes this long: the client writes two bytes as soon as
/// it connects. It exists so one stuck client cannot hold the single-instance
/// pipe forever.
const PIPE_TIMEOUT_MS: u32 = 5_000;

/// Set by the SCM control handler; read by the accept loop between clients.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Handle the control handler reports status through, as a raw pointer-sized
/// value because `SERVICE_STATUS_HANDLE` is not `Sync`.
static STATUS_HANDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Hands this process to the service control manager.
///
/// Returns only when the service has stopped, or immediately when the process
/// was not started by the SCM at all — which is what happens if somebody runs
/// the binary by hand without `--console`.
pub fn dispatch() {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table is a null-terminated array of entries that outlives
    // the call — `StartServiceCtrlDispatcherW` blocks until the service ends.
    // Failure means this process was not started as a service, which is
    // reported rather than treated as an error worth retrying.
    let started = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if started.is_err() {
        eprintln!(
            "lumepeer-service was not started by the service control manager. \
             Install it with the client's own settings panel, or run it with \
             --console to exercise the endpoint without registering anything."
        );
        std::process::exit(1);
    }
}

/// The SCM's entry point for this service.
extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let mut name = wide(SERVICE_NAME);
    // SAFETY: `name` is a null-terminated wide string that outlives the call;
    // the handler is a plain `extern "system"` function with no state of its
    // own beyond the two statics above.
    let handle = unsafe { RegisterServiceCtrlHandlerW(PCWSTR(name.as_mut_ptr()), Some(handler)) };
    let Ok(handle) = handle else {
        return;
    };
    STATUS_HANDLE.store(handle.0 as usize, Ordering::SeqCst);

    report(handle, SERVICE_START_PENDING, 0);
    report(handle, SERVICE_RUNNING, SERVICE_ACCEPT_STOP);
    tracing::info!("lumepeer helper service running");

    // The logon screen's host (ADR 0126), supervised for the service's whole
    // run on a thread of its own. Here rather than in `serve_until_stopped`:
    // `--console` shares that function, and an unelevated console run can
    // launch nothing onto `Winlogon`.
    let logon_host = std::thread::spawn(|| crate::logon_host_launch::supervise(&STOPPING));
    // The signed-in console's host (ADR 0169), the same way and for the same
    // reason.
    let session_host = std::thread::spawn(|| crate::session_host_launch::supervise(&STOPPING));

    serve_until_stopped(&STOPPING);

    // Joined, so no host outlives the service that started it. The flag is
    // set here too because the accept loop can also give up on its own.
    STOPPING.store(true, Ordering::SeqCst);
    if logon_host.join().is_err() {
        tracing::warn!("the logon host supervisor panicked on its way out");
    }
    if session_host.join().is_err() {
        tracing::warn!("the session host supervisor panicked on its way out");
    }

    report(handle, SERVICE_STOPPED, 0);
    tracing::info!("lumepeer helper service stopped");
}

/// The SCM's control callback. Stop and shutdown are the only controls
/// accepted, and both mean the same thing.
extern "system" fn handler(control: u32) {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        STOPPING.store(true, Ordering::SeqCst);
        let raw = STATUS_HANDLE.load(Ordering::SeqCst);
        if raw != 0 {
            report(
                SERVICE_STATUS_HANDLE(raw as *mut core::ffi::c_void),
                SERVICE_STOP_PENDING,
                0,
            );
        }
        // The accept loop is blocked inside `ConnectNamedPipe`, which no flag
        // can interrupt. Connecting to our own pipe wakes it; it then sees the
        // flag and returns instead of serving the connection. This is an
        // ordinary `CreateFileW` through the standard library, so it needs no
        // `unsafe` of its own.
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(ENDPOINT);
    }
}

/// Tells the SCM where the service is in its lifecycle.
fn report(
    handle: SERVICE_STATUS_HANDLE,
    state: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE,
    accepted: u32,
) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: `handle` came from `RegisterServiceCtrlHandlerW` and `status` is
    // a fully initialized owned struct that outlives the call.
    unsafe {
        let _ = SetServiceStatus(handle, &raw const status);
    }
}

/// Serves one client at a time until `stopping` is set.
///
/// Shared by the service path and `--console`, so the two cannot drift: the
/// only difference between them is which privileges `SendSAS` runs with.
pub fn serve_until_stopped(stopping: &AtomicBool) {
    // The secure-desktop frame mapping, held for the service's whole run so a
    // frame a worker writes survives past the pipe reply the client reads
    // after it (ADR 0049's ordering, ADR 0056's worker). Created lazily on
    // the first capture request, then kept — this is the only long-lived
    // state the accept loop carries.
    let mut secure_desktop_writer: Option<lumepeer_service::frame::Writer> = None;
    // The persistent `LocalSystem` desktop injector (ADR 0114), started lazily on
    // the first ordinary-desktop inject and then supervised on its own thread for
    // the rest of the service's run. `None` until something asks for it, so a
    // machine that never drives the desktop through the service never launches
    // one. Torn down before this function returns, so the injector does not
    // outlive the service that vouches for it.
    let mut desktop_injector: Option<DesktopInjector> = None;
    loop {
        let Some(pipe) = create_pipe() else {
            tracing::error!("cannot create the service endpoint; giving up");
            stop_desktop_injector(&mut desktop_injector);
            return;
        };
        let served = accept_and_serve(
            pipe,
            stopping,
            &mut secure_desktop_writer,
            &mut desktop_injector,
        );
        // SAFETY: `pipe` came from `CreateNamedPipeW` above and is not used
        // again after this call.
        unsafe {
            let _ = CloseHandle(pipe);
        }
        if !served || stopping.load(Ordering::SeqCst) {
            stop_desktop_injector(&mut desktop_injector);
            return;
        }
    }
}

/// Creates the single-instance pipe with [`PIPE_SDDL`] on it.
fn create_pipe() -> Option<HANDLE> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let sddl = wide(PIPE_SDDL);
    // SAFETY: `sddl` is a null-terminated wide string that outlives the call;
    // the descriptor it allocates is released with `LocalFree` below, on every
    // path out of this function.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &raw mut descriptor,
            None,
        )
    };
    if converted.is_err() {
        tracing::error!("cannot build the endpoint's access list");
        return None;
    }

    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    let name = wide(ENDPOINT);
    // SAFETY: `name` and `attributes` outlive the call. `PIPE_REJECT_REMOTE
    // _CLIENTS` is what keeps this endpoint off the network entirely; one
    // instance means a second listener cannot be squatted alongside it.
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0),
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            PIPE_TIMEOUT_MS,
            Some(&raw const attributes),
        )
    };
    // SAFETY: `descriptor.0` came from the conversion above and is not used
    // again; the pipe holds its own copy of the descriptor by this point.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }

    if pipe.is_invalid() {
        tracing::error!("cannot create the service endpoint");
        return None;
    }
    Some(pipe)
}

/// Waits for one client, answers it, and disconnects.
///
/// Returns `false` when the endpoint itself failed, which ends the loop; a
/// client that misbehaves only ends its own connection.
fn accept_and_serve(
    pipe: HANDLE,
    stopping: &AtomicBool,
    secure_desktop_writer: &mut Option<lumepeer_service::frame::Writer>,
    desktop_injector: &mut Option<DesktopInjector>,
) -> bool {
    // SAFETY: `pipe` is a live named-pipe handle from `create_pipe`.
    let connected = unsafe { ConnectNamedPipe(pipe, None) };
    if connected.is_err() {
        // `ERROR_PIPE_CONNECTED` means a client arrived before the wait
        // started, which is a connection, not a failure. Every other error
        // ends the loop.
        let error = windows::core::Error::from_thread();
        if error.code() != windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
            tracing::warn!(?error, "the service endpoint stopped accepting");
            return false;
        }
    }
    if stopping.load(Ordering::SeqCst) {
        // The wake-up connection from `handler`. Nothing to serve.
        // SAFETY: `pipe` is still live and connected.
        unsafe {
            let _ = DisconnectNamedPipe(pipe);
        }
        return true;
    }

    let mut frame = [0u8; FRAME_LEN];
    let mut read = 0u32;
    // SAFETY: `frame` is a live buffer of exactly the length passed, and
    // `read` outlives the call.
    let ok = unsafe { ReadFile(pipe, Some(&mut frame), Some(&raw mut read), None) };
    let status = if ok.is_ok() && read as usize == FRAME_LEN {
        serve(pipe, frame, secure_desktop_writer, desktop_injector)
    } else {
        // A short or failed read is not an operation. Answering `refused`
        // rather than staying silent keeps the client from waiting out its
        // own timeout on a question that was never understood.
        STATUS_REFUSED
    };

    let reply = response(status);
    let mut written = 0u32;
    // SAFETY: `reply` and `written` are live and owned for the call.
    unsafe {
        let _ = WriteFile(pipe, Some(&reply), Some(&raw mut written), None);
        // Disconnecting throws away whatever the client has not read yet, so
        // without this wait a client the scheduler held up for a moment got
        // ERROR_PIPE_NOT_CONNECTED in place of its answer. A client that never
        // reads holds the endpoint no longer than one that never writes could
        // already hold the read above: until it closes its end.
        let _ = FlushFileBuffers(pipe);
        let _ = DisconnectNamedPipe(pipe);
    }
    true
}

/// Carries out one request. The whole authorization story for
/// [`OP_DELIVER_SAS`] is the pipe's DACL: anything that got this far is
/// `LocalSystem` or an elevated administrator (ADR 0122), and delivering a
/// Ctrl+Alt+Del to whichever session receives it discloses nothing to a caller
/// who cannot see that session.
///
/// [`OP_CAPTURE_SECURE_DESKTOP`] hands back a picture instead, which is a
/// disclosure the DACL alone does not bound the way it bounds
/// `OP_DELIVER_SAS` — a caller in *any* interactive session could otherwise
/// ask for a screenshot of whichever secure desktop the physical console is
/// showing. So this operation additionally requires the caller's session to
/// be the one attached to the console (`caller_is_in_active_console_session`,
/// ADR 0049) before anything is captured. This is a mechanical property of
/// which desktop object a caller may even ask about, not a policy decision
/// about who is allowed to run a session — `lumepeer-core`, in the main
/// process, already decided this call was worth making before the pipe was
/// ever touched.
fn serve(
    pipe: HANDLE,
    frame: [u8; FRAME_LEN],
    secure_desktop_writer: &mut Option<lumepeer_service::frame::Writer>,
    desktop_injector: &mut Option<DesktopInjector>,
) -> u8 {
    match parse_request(&frame) {
        Some(OP_DELIVER_SAS) => {
            tracing::info!("delivering the secure attention sequence");
            // SAFETY: documented Win32 entry point of `sas.dll` with no
            // invariants beyond its argument. `FALSE` names the caller's own
            // session, which for a service is session 0 — the case the
            // `SoftwareSASGeneration` policy grants services.
            unsafe {
                SendSAS(false);
            }
            STATUS_OK
        }
        Some(OP_CAPTURE_SECURE_DESKTOP) => {
            serve_secure_desktop_capture(pipe, secure_desktop_writer)
        }
        Some(OP_INJECT_SECURE_DESKTOP) => serve_secure_desktop_inject(pipe),
        Some(OP_INJECT_DESKTOP) => serve_desktop_inject(pipe, desktop_injector),
        _ => {
            tracing::warn!("refusing an unknown request");
            STATUS_REFUSED
        }
    }
}

/// [`OP_INJECT_DESKTOP`]'s half of [`serve`] (ADR 0114).
///
/// Reads the fixed descriptor that follows the opcode, applies the same
/// console-session binding [`serve_secure_desktop_inject`] does — a caller in
/// another interactive session must not be able to drive the physical console's
/// desktop — and, if it parses, forwards the event to the persistent
/// `LocalSystem` injector, starting one on the first call.
///
/// The whole authorization question of "may *this guest* inject here" was
/// already answered in `lumepeer-core`, in the host, before this pipe was
/// touched (ADR 0114 §4). What is left here is mechanical: whose desktop this is,
/// and whether the bytes name an event this protocol knows. A `false` from the
/// injector — not up yet, or its channel gone — is [`STATUS_REFUSED`], which the
/// host reads as "perform this one in-process" (ADR 0114 §3).
fn serve_desktop_inject(pipe: HANDLE, desktop_injector: &mut Option<DesktopInjector>) -> u8 {
    if !caller_is_in_active_console_session(pipe) {
        tracing::warn!("refusing a desktop inject from outside the active console session");
        return STATUS_REFUSED;
    }
    let mut payload = [0u8; DESKTOP_INJECT_PAYLOAD_LEN];
    let mut read = 0u32;
    // SAFETY: `payload` is a live buffer of exactly the length passed, and `read`
    // outlives the call. The size is the protocol's own constant, not a value the
    // caller named.
    let ok = unsafe { ReadFile(pipe, Some(&mut payload), Some(&raw mut read), None) };
    if ok.is_err() || read as usize != DESKTOP_INJECT_PAYLOAD_LEN {
        tracing::warn!("desktop inject: short or failed descriptor read");
        return STATUS_REFUSED;
    }
    let Some(event) = parse_desktop_inject(&payload) else {
        tracing::warn!("desktop inject: descriptor names no known event");
        return STATUS_REFUSED;
    };
    let injector = desktop_injector.get_or_insert_with(DesktopInjector::start);
    if injector.send(event) {
        STATUS_OK
    } else {
        // Not up yet (the supervisor is still launching or accepting), or its
        // channel just went. Either way the host performs this event with its own
        // in-process injector; the next event will find the injector connected,
        // or start a fresh supervisor if this one has wound down.
        STATUS_REFUSED
    }
}

/// [`OP_INJECT_SECURE_DESKTOP`]'s half of [`serve`] (ADR 0057).
///
/// Reads the fixed descriptor that follows the opcode, applies the same
/// console-session binding [`serve_secure_desktop_capture`] does — a caller in
/// another interactive session must not be able to drive the physical
/// console's secure desktop — and, if it parses, launches the short-lived
/// worker onto `Winlogon` to perform the one event.
///
/// The whole authorization question of "may *this guest* inject here" was
/// already answered in `lumepeer-core`, in the main process, before this pipe
/// was touched (ADR 0057 §4). What is left here is mechanical: whose desktop
/// this even is, and whether the bytes name an event this protocol knows.
fn serve_secure_desktop_inject(pipe: HANDLE) -> u8 {
    if !caller_is_in_active_console_session(pipe) {
        tracing::warn!("refusing a secure-desktop inject from outside the active console session");
        return STATUS_REFUSED;
    }
    let mut payload = [0u8; INJECT_PAYLOAD_LEN];
    let mut read = 0u32;
    // SAFETY: `payload` is a live buffer of exactly the length passed, and
    // `read` outlives the call. The size is the protocol's own constant, not a
    // value the caller named (ADR 0057 §3).
    let ok = unsafe { ReadFile(pipe, Some(&mut payload), Some(&raw mut read), None) };
    if ok.is_err() || read as usize != INJECT_PAYLOAD_LEN {
        tracing::warn!("secure-desktop inject: short or failed descriptor read");
        return STATUS_REFUSED;
    }
    let Some(action) = parse_inject(&payload) else {
        tracing::warn!("secure-desktop inject: descriptor names no known event");
        return STATUS_REFUSED;
    };
    if crate::secure_desktop_launch::inject_via_worker(action) {
        STATUS_OK
    } else {
        tracing::warn!("secure-desktop inject: the worker did not carry it out");
        STATUS_REFUSED
    }
}

/// [`OP_CAPTURE_SECURE_DESKTOP`]'s half of [`serve`], split out so the
/// session check and the capture sequence read as one thing rather than
/// another branch of an already-branching match.
///
/// The capture itself does not happen here: the service runs in session 0 and
/// cannot reach the console session's `Winsta0\Winlogon`, so it launches a
/// worker that can (`secure_desktop_launch`, ADR 0056). This function only
/// makes the authorization-adjacent decisions the worker must not — the
/// session-binding check (ADR 0049) — and keeps the frame mapping alive so
/// the worker's frame outlives this reply for the client to read.
fn serve_secure_desktop_capture(
    pipe: HANDLE,
    secure_desktop_writer: &mut Option<lumepeer_service::frame::Writer>,
) -> u8 {
    if !caller_is_in_active_console_session(pipe) {
        tracing::warn!("refusing a secure-desktop capture from outside the active console session");
        return STATUS_REFUSED;
    }
    // Create the mapping the worker will fill, once, and hold it for the rest
    // of the service's life. It has to exist before the worker runs (the
    // worker only ever *opens* it) and stay alive after the worker exits
    // (nothing else keeps it mapped), which is exactly what holding it in the
    // accept loop's own state does.
    if secure_desktop_writer.is_none() {
        *secure_desktop_writer = lumepeer_service::frame::Writer::create();
    }
    if secure_desktop_writer.is_none() {
        tracing::error!("could not open the secure-desktop frame mapping");
        return STATUS_REFUSED;
    }
    if crate::secure_desktop_launch::capture_via_worker() {
        STATUS_OK
    } else {
        tracing::warn!("could not capture the secure desktop");
        STATUS_REFUSED
    }
}

/// Whether the process at the far end of `pipe` is running in the session
/// attached to the physical console — the session a real secure desktop
/// relevant to "the local administrator is authenticating" would appear in
/// (ADR 0049).
///
/// Fails closed: any step that cannot be determined (the client's process id,
/// its session, or the active console session) refuses rather than guesses,
/// matching this crate's rule that an unintelligible answer reads as "no".
fn caller_is_in_active_console_session(pipe: HANDLE) -> bool {
    let mut client_pid = 0u32;
    // SAFETY: `pipe` is a live, connected named-pipe server handle; `client_pid`
    // is a local that outlives the call and is only written to.
    if unsafe { GetNamedPipeClientProcessId(pipe, &raw mut client_pid) }.is_err() {
        return false;
    }
    let mut client_session = 0u32;
    // SAFETY: `client_pid` was just filled in above; `client_session` is a
    // local that outlives the call and is only written to.
    if unsafe { ProcessIdToSessionId(client_pid, &raw mut client_session) }.is_err() {
        return false;
    }
    // SAFETY: a plain kernel32 export with no arguments and no invariants.
    let active_console_session = unsafe { WTSGetActiveConsoleSessionId() };
    if client_session != active_console_session {
        // Named in the log, never in the reply: the client still learns only
        // `refused` (`protocol.rs`), but somebody reading this machine's own
        // log can tell this refusal apart from the five other ways a
        // secure-desktop operation comes back `refused`. `0xffffffff` for the
        // console session means no session is attached to it at all, which is
        // a different problem from the two simply differing.
        tracing::warn!(
            client_session,
            active_console_session,
            "the caller is not in the session attached to the console"
        );
        return false;
    }
    true
}

/// How often the injector supervisor checks that its process is still alive and
/// still the console session's.
const SUPERVISION_TICK: std::time::Duration = std::time::Duration::from_millis(250);

/// How long the supervisor waits before relaunching after a failure — a launch
/// that refused, or an injector that died — so a machine that cannot start one
/// does not spin.
const RELAUNCH_BACKOFF: std::time::Duration = std::time::Duration::from_secs(1);

/// The persistent `LocalSystem` desktop injector, and the thread that keeps it
/// alive (ADR 0114).
///
/// The service holds one of these from the first ordinary-desktop inject until
/// it stops. The supervisor thread launches the injector, waits for it on the
/// [`InjectorHost`] channel, and relaunches it whenever it dies or the console
/// session changes; the accept loop only ever [`send`](Self::send)s to whatever
/// the supervisor currently holds, so a single blocking accept never wedges the
/// service's one-connection-at-a-time loop (the reason this runs on a thread of
/// its own rather than inline, the same shape a real host supervises its agent
/// with).
struct DesktopInjector {
    /// The current channel to the injector, or `None` while none is connected.
    /// The supervisor fills and clears it; the accept loop only reads it.
    host: Arc<Mutex<Option<InjectorHost>>>,
    /// Set to end the supervisor and stop the injector.
    stop: Arc<AtomicBool>,
    /// The supervisor thread, taken and joined by [`stop`](Self::stop).
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopInjector {
    /// Starts the supervisor thread. It launches the injector on its own,
    /// lazily — this only spins the thread up.
    fn start() -> Self {
        let host = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let host = Arc::clone(&host);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || supervise(&host, &stop))
        };
        Self {
            host,
            stop,
            thread: Some(thread),
        }
    }

    /// Forwards one already-authorized event to the injector.
    ///
    /// `false` when no injector is connected right now, or when the write did
    /// not go out whole — both of which the caller reads the same way, as "do
    /// this one in-process" (ADR 0114 §3). Nothing here blocks on the supervisor:
    /// it takes the lock, sends or does not, and returns.
    fn send(&self, event: lumepeer_service::protocol::DesktopInjectEvent) -> bool {
        let mut guard = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_mut() {
            Some(host) => host.send(event),
            None => false,
        }
    }

    /// Ends the supervisor and stops the injector process.
    fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Break any accept the supervisor is blocked in the same way
        // `agent_channel`'s watchdog and `handler` break their own waits: connect
        // to the endpoint. This process is not the injector, so the accept turns
        // it away, then reads the stop flag and gives up.
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lumepeer_service::desktop_input_channel::DESKTOP_INPUT_ENDPOINT);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("the desktop injector supervisor panicked on its way out");
        }
    }
}

/// Stops the injector supervisor if one was started, leaving the slot empty.
fn stop_desktop_injector(slot: &mut Option<DesktopInjector>) {
    if let Some(injector) = slot.take() {
        injector.stop();
    }
}

/// The supervisor loop: keep a `LocalSystem` injector alive on the console
/// session for as long as `stop` is not set.
///
/// One launch, one accept, and a watch that ends the attachment when the process
/// dies or the console moves to another session — then round again. The
/// structure mirrors `crates/host/src/agent.rs`'s own supervision, minus the
/// screen: there is no capture here and nothing to publish, only input to
/// perform.
fn supervise(host: &Arc<Mutex<Option<InjectorHost>>>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        let Some(session) = console_session() else {
            // Nobody at the console — session 0, or a switch in flight. Nothing
            // to inject onto; wait and look again.
            std::thread::sleep(SUPERVISION_TICK);
            continue;
        };
        let Some(injector) = SystemInjector::start(session) else {
            // `SystemInjector::start` has already said why. Back off so a machine
            // that cannot launch one does not spin on it.
            std::thread::sleep(RELAUNCH_BACKOFF);
            continue;
        };
        tracing::info!(session, pid = injector.pid(), "desktop injector launched");
        serve_through(host, injector, stop);
        if !stop.load(Ordering::SeqCst) {
            std::thread::sleep(RELAUNCH_BACKOFF);
        }
    }
    tracing::info!("desktop injector supervisor stopped");
}

/// Serves through one launched injector until the attachment ends, then stops
/// it and leaves nothing of it behind — the mirror of `agent.rs`'s `serve`.
fn serve_through(
    host: &Arc<Mutex<Option<InjectorHost>>>,
    injector: SystemInjector,
    stop: &AtomicBool,
) {
    let pid = injector.pid();
    // Set for as long as this attachment should live. The watchdog clears it, and
    // the accept reads it — which is what lets a dead process, a session change or
    // a stop end a wait no flag can interrupt.
    let attached = AtomicBool::new(true);
    // The injector owns raw process handles and is `Send` but not `Sync`; the
    // watchdog asks it questions from another thread, so it goes behind a mutex
    // exactly as `agent.rs` puts its own launched process.
    let injector = Mutex::new(injector);

    // A scope rather than `spawn`, so "this thread is joined before these borrows
    // end" is said to the compiler rather than asserted in a comment.
    std::thread::scope(|threads| {
        let watchdog = threads.spawn(|| watch_injector(&injector, &attached, stop));
        let keep_waiting = || attached.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst);
        if let Some(link) = InjectorHost::accept_from_system_while(pid, &keep_waiting) {
            {
                let mut guard = host
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = Some(link);
            }
            // Hold the attachment open until the watchdog says it is over. The
            // accept loop is doing the actual sending, into the link now in
            // `host`; there is nothing to do here but wait for the end.
            while attached.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(SUPERVISION_TICK);
            }
            // Stop sending before the process is torn down, so no event is handed
            // to a pipe that is about to close.
            let mut guard = host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = None;
        } else {
            tracing::warn!(pid, "the desktop injector never connected");
        }
        attached.store(false, Ordering::SeqCst);
        let _ = watchdog.join();
    });

    // `stop` rather than letting the handle drop: dropping stops *watching* the
    // process, which would leave it injecting onto a desktop the service no
    // longer believes in.
    match injector.into_inner() {
        Ok(injector) => injector.stop(),
        Err(poisoned) => poisoned.into_inner().stop(),
    }
}

/// Watches the injector, ending the attachment when it dies, the console moves
/// away from it, or the service stops — then breaks the accept the way this
/// codebase always breaks a pipe wait, by connecting to the endpoint.
fn watch_injector(injector: &Mutex<SystemInjector>, attached: &AtomicBool, stop: &AtomicBool) {
    fn still_serving(injector: &Mutex<SystemInjector>) -> bool {
        let injector = injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !injector.is_alive() {
            tracing::info!(
                pid = injector.pid(),
                code = ?injector.exit_code(),
                "the desktop injector exited"
            );
            return false;
        }
        if !injector.serves_the_console() {
            tracing::info!(
                pid = injector.pid(),
                "the desktop injector no longer serves the console session"
            );
            return false;
        }
        true
    }

    while attached.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
        if !still_serving(injector) {
            break;
        }
        std::thread::sleep(SUPERVISION_TICK);
    }
    attached.store(false, Ordering::SeqCst);
    // The connect at the end is the point: `ConnectNamedPipe` is a wait no flag
    // interrupts, and connecting to the pipe is how this codebase breaks one. A
    // connection from this process is not the injector, so the accept turns it
    // away and, on the next round, asks `keep_waiting` and gives up.
    let _ = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lumepeer_service::desktop_input_channel::DESKTOP_INPUT_ENDPOINT);
}

use lumepeer_service::wide;

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0122: the access list names `LocalSystem` and elevated
    /// administrators and nobody else. An unelevated process — interactive
    /// user or not — must not reach an endpoint that injects input into the
    /// secure desktop, or it can click through its own UAC prompt.
    #[test]
    fn the_endpoint_admits_only_system_and_elevated_administrators() {
        assert_eq!(PIPE_SDDL, "D:(A;;GA;;;SY)(A;;GA;;;BA)");
        for trustee in [";;;IU)", ";;;BU)", ";;;WD)", ";;;AU)", ";;;IN)"] {
            assert!(
                !PIPE_SDDL.contains(trustee),
                "{trustee} must not be admitted to a pipe that injects input"
            );
        }
    }

    /// A wide string is null-terminated, or every `W` call reads past it.
    #[test]
    fn wide_strings_are_terminated() {
        let encoded = wide("ab");
        assert_eq!(encoded, vec![u16::from(b'a'), u16::from(b'b'), 0]);
    }
}
