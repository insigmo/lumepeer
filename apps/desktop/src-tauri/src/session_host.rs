//! This application, hosting the signed-in console session (ADR 0169 §1).
//!
//! Launched by the helper service with one argument
//! ([`lumepeer_service::SESSION_HOST_ARG`]) into the console session's
//! `WinSta0\Default` desktop, as `LocalSystem`, while somebody is signed in
//! there. It is the logon host's other half: the same headless runtime
//! ([`crate::system_host`]), with the stores of the person signed in — the
//! directory under `%ProgramData%\Lumepeer\users\<SID>` their elevated client
//! fills (ADR 0123) — so the identity every guest saved is the one it serves,
//! and none of the host's stores moves.
//!
//! The guest's stores in that directory — the hosts the person remembered and
//! the passwords remembered for them — are not this host's: it never dials
//! out. It hosts without them ([`crate::placement::for_session_host`]) and
//! hands them to the person's client once, over the channel, deleting its
//! copy when the client says it has kept them (ADR 0169 §3).
//!
//! What its position buys, measured before any of this was written
//! (`docs/research/session-host-probe.md`): DXGI capture of the desktop and
//! WASAPI loopback work from here, and its own `SendInput` reaches elevated
//! windows and a `VMware` guest the way the ADR 0114 injector's does — so it
//! injects in-process ([`SignedInDesktop::injects_as_system`]). The secure
//! desktop is still the helper's: its pipe admits `SY`, and the actor already
//! asks it when its capture finds a UAC prompt.
//!
//! Its life has two halves (ADR 0169 §1):
//!
//! - **Closed.** It holds the host role and the person's channel
//!   ([`crate::host_panel`]) and binds no endpoint: nothing can dial it.
//! - **Open**, once a client of the person's is attached to the channel or
//!   "accept connections after sign-in" is on in their store. It stays open
//!   while either holds or a session runs; when none does it leaves with
//!   [`SESSION_HOST_EXIT_CLOSED`], and the service starts the next one closed.
//!
//! While open, a session nobody here can see does not go on: with no client
//! attached, it starts the person's client, and if none attaches within
//! [`SESSION_INDICATOR_DEADLINE_SECS`] it ends every session (§7).
//!
//! The person at the machine is asked in this process's own dialog
//! ([`crate::session_host_consent`], ADR 0169 §5): a guest without the device
//! password, and every widening of a running session, wait for their answer
//! in a window no program of theirs can press.
//!
//! That password, the rest of the access policy and the trusted devices are
//! written only by the elevated `--access-settings` window
//! ([`crate::access_settings`]); when it raises the person's policy-changed
//! event, this host reads them again without restarting, and the next
//! admission is decided by what was written (ADR 0169 §5).
//!
//! What it does for a guest as a person it does as **the person signed in**,
//! never as itself (ADR 0169 §6, [`ThePerson`]): the shell starts with their
//! own token, a guest's file work runs impersonating the elevated half of it
//! where there is one, and a recording export is written into their profile
//! with their own token. Tunnels stay this process's: a TCP connection
//! carries no Windows identity.
//!
//! It also installs this machine's updates ([`crate::host_update`], §8): when
//! nobody is at the machine or a client asks, it tells every guest it is
//! restarting, starts the installer and leaves with
//! [`SESSION_HOST_EXIT_UPDATING`].
//!
//! A person who never opened Lumepeer has no identity in their store, and it
//! is minted only when their client first attaches (ADR 0169 §1): until then
//! this host stays closed, and a machine nobody set up answers as nothing.
//! The first identity comes with "accept connections after sign-in" on, the
//! default "start with Windows" had for the elevated client (ADR 0103). It
//! refuses — [`SESSION_HOST_EXIT_NO_STORE`] — only for a person whose store
//! it cannot open or read.
//!
//! At start it also retires the person's ADR 0140 logon task, which would
//! start the client elevated, into their `Run` entry
//! ([`crate::autostart::retire_logon_task`], ADR 0169 §9).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumepeer_core::consent::HostAttendance;
use lumepeer_core::constants::SESSION_INDICATOR_DEADLINE_SECS;
use lumepeer_net::keystore::IDENTITY_ENTRY;
use lumepeer_net::run_as::RunAs;
use lumepeer_runtime::network::{ActorHandle, SessionStateDto};
use lumepeer_runtime::person::{Person, SignedIn};
use lumepeer_runtime::view::{ViewSurface, ViewWindows};
use lumepeer_service::access_settings::PolicyChanges;
use lumepeer_service::host_role::ReleaseRequests;
use lumepeer_service::person_token::SignedInPerson;
use lumepeer_service::{
    SESSION_HOST_EXIT_CLOSED, SESSION_HOST_EXIT_NO_STORE, SESSION_HOST_EXIT_ROLE_TAKEN,
    SESSION_HOST_EXIT_UPDATING,
};
use lumepeer_terminal::{Shell, ShellError, ShellSize};

use crate::host_panel::Served;
use crate::placement::Placement;
use crate::session_host_consent::Consents;
use crate::system_host::{self, EXIT_FAILED, Hosting};

/// Where the relay measurement of ADR 0098 is kept, in the person's directory
/// beside the stores it hosts with — a file of its own, so the logon host's
/// and this one's do not overwrite each other at every sign-in.
const RELAY_CACHE_FILE: &str = "relays-session-host.json";

/// How often the host looks at its sessions, its channel and the service's
/// request to leave.
const TICK: Duration = Duration::from_millis(250);

/// Runs this process as the session host and never returns.
pub fn run() -> ! {
    system_host::run(
        lumepeer_service::log::SESSION_HOST_LOG_FILE,
        "starting as this machine's host on the signed-in desktop (ADR 0169)",
        host,
    )
}

/// Hosts until the service asks for the role back or the endpoint closes;
/// returns the exit code.
fn host() -> u32 {
    if !system_host::is_local_system() {
        return EXIT_FAILED;
    }
    let Some(session) = lumepeer_service::agent_launch::current_session() else {
        tracing::warn!("cannot tell which session this is; not hosting");
        return EXIT_FAILED;
    };
    let Some(sid) = lumepeer_service::agent_launch::user_sid(session) else {
        tracing::warn!("cannot tell who is signed in to this session; not hosting");
        return EXIT_FAILED;
    };
    let (Some(directory), Some((placement, guest_stores))) = (
        lumepeer_service::program_data::user_directory(&sid),
        crate::placement::for_session_host(&sid),
    ) else {
        tracing::warn!("the signed-in person has no store this host can open");
        return SESSION_HOST_EXIT_NO_STORE;
    };
    let minting = match placement.keystore.load_secret(IDENTITY_ENTRY) {
        Ok(Some(_)) => false,
        Ok(None) => {
            tracing::info!(
                "the signed-in person has never opened Lumepeer: their identity is minted when \
                 their client first attaches"
            );
            true
        }
        // Unreadable is not absent: minting over it would make this a host no
        // guest has saved.
        Err(error) => {
            tracing::warn!(%error, "cannot read the signed-in person's identity; not hosting");
            return SESSION_HOST_EXIT_NO_STORE;
        }
    };
    if let Some(user) = lumepeer_service::agent_launch::user_name(session) {
        let sid = sid.clone();
        std::thread::spawn(move || crate::autostart::retire_logon_task(&user, &sid));
    }

    // The request event first, so a sign-out that lands while this is still
    // starting is not missed; then the role (ADR 0085 §4).
    let releases = ReleaseRequests::create();
    let role = match system_host::claim_role(SESSION_HOST_EXIT_ROLE_TAKEN) {
        Ok(role) => role,
        Err(code) => return code,
    };
    let Some(runtime) = system_host::runtime() else {
        return EXIT_FAILED;
    };
    let served = Served::new(runtime.handle().clone());
    let person = SignedInPerson::new(session, sid.clone());
    served.act_for(person.clone());
    served.keeps_guest_stores(guest_stores);
    served.keeps_settings_in(directory.clone());
    if let Some(channel) = lumepeer_service::host_channel::HostChannel::new(&sid) {
        crate::host_panel::serve(channel, &served);
    } else {
        tracing::error!("no channel for the client: it cannot attach");
    }
    // The access-settings window raises it after writing the policy
    // (ADR 0169 §5); without it the policy is read only at start.
    let policy_changes = lumepeer_service::access_settings::PolicyChanges::create(&sid);
    if policy_changes.is_none() {
        tracing::warn!(
            "no policy-changed event: a changed device password takes effect at the next start"
        );
    }
    // Updates are this host's to install (ADR 0169 §8), open or closed; the
    // client the last update closed is started again first.
    runtime.spawn({
        let served = Arc::clone(&served);
        async move {
            crate::host_update::relaunch_client_if_asked(session).await;
            crate::host_update::keep_up_to_date(served).await;
        }
    });
    let code = runtime.block_on(serve(
        placement,
        Store {
            directory: &directory,
            minting,
        },
        &served,
        releases.as_ref(),
        session,
        policy_changes.as_ref(),
        person,
    ));
    system_host::give_back(role, releases.as_ref());
    code
}

/// The person's directory, and whether their identity is minted by this run.
struct Store<'a> {
    directory: &'a Path,
    minting: bool,
}

/// Waits closed until somebody wants this host listening, then hosts until
/// asked to leave or nobody does any more.
async fn serve(
    placement: Placement,
    store: Store<'_>,
    served: &Arc<Served>,
    releases: Option<&ReleaseRequests>,
    session: u32,
    policy_changes: Option<&PolicyChanges>,
    person: SignedInPerson,
) -> u32 {
    let directory = store.directory;
    let wanted = || {
        lumepeer_service::program_data::accept_after_sign_in(directory)
            || served.somebody_wants_hosting()
    };
    tracing::info!("closed: waiting for a client to attach, or for connections after sign-in");
    loop {
        if system_host::released(releases) {
            return 0;
        }
        // Closed, nothing holds the policy: the endpoint reads it when it
        // opens. Taken down here so it is not read twice then.
        let _ = policy_changes.is_some_and(PolicyChanges::changed);
        if served.updates().leaving() {
            return SESSION_HOST_EXIT_UPDATING;
        }
        if wanted() {
            break;
        }
        tokio::time::sleep(TICK).await;
    }
    tracing::info!(
        client = served.somebody_wants_hosting(),
        "opening the endpoint"
    );
    // The machine's count, adding in the person's client, which is their
    // guest on other machines (ADR 0172).
    let free_usage = system_host::free_usage(client_free_usage(&person));
    let Some(handle) = system_host::open(Hosting {
        placement,
        free_usage,
        screen: Arc::new(SignedInDesktop {
            person: Arc::new(ThePerson(person)),
        }),
        relay_cache_file: RELAY_CACHE_FILE,
        serving: "the signed-in desktop",
        role_taken: SESSION_HOST_EXIT_ROLE_TAKEN,
        // The logon host comes next, and the guests' redial reaches it.
        leaving: |_| 0,
    })
    .await
    else {
        return EXIT_FAILED;
    };
    // Opening minted the identity. On by default, as "start with Windows"
    // was for the elevated client (ADR 0103, ADR 0169 §9); turning it off is
    // the person's, from their client.
    if store.minting {
        let on = lumepeer_service::program_data::set_accept_after_sign_in(directory, true);
        tracing::info!(
            on,
            "a first identity for this person; accepting connections after sign-in"
        );
    }
    served.opened(handle.clone());
    let consents = Arc::new(Consents::new(
        handle.clone(),
        tokio::runtime::Handle::current(),
    ));
    served.asks_with(Arc::clone(&consents));

    let mut unseen = Unseen::default();
    loop {
        tokio::time::sleep(TICK).await;
        if system_host::released(releases) {
            return system_host::hand_over(&handle, |_| 0).await;
        }
        if policy_changes.is_some_and(PolicyChanges::changed) {
            tracing::info!("the access settings were changed; reading the policy again");
            if let Err(error) = handle.reload_policy().await {
                tracing::warn!(?error, "cannot read the access policy again");
            }
        }
        // Every guest has been told already (ADR 0148), by the update itself.
        if served.updates().leaving() {
            return SESSION_HOST_EXIT_UPDATING;
        }
        let rows = handle.status().await.unwrap_or_default();
        consents.follow(&rows);
        let sessions = rows.len();
        // A guest still waiting on the dialog is not a session anybody needs
        // to see yet (§7); it is the dialog's to answer.
        let running = rows.iter().any(|row| row.state == SessionStateDto::Active);
        match unseen.next(running, served.anybody_attached(), Instant::now()) {
            Step::Nothing => {}
            Step::StartClient => {
                tracing::info!("a session started with no client to show it; starting the client");
                let started = tokio::task::spawn_blocking(move || {
                    lumepeer_service::client_launch::start_client(session)
                })
                .await
                .unwrap_or(false);
                if !started {
                    tracing::warn!(
                        "the client did not start; the session ends unless one attaches"
                    );
                }
            }
            Step::EndSessions => end_unseen_sessions(&handle).await,
        }
        if sessions == 0 && !wanted() {
            tracing::info!(
                "closing the endpoint: no client attached, no connections after sign-in, nobody on"
            );
            return SESSION_HOST_EXIT_CLOSED;
        }
    }
}

/// Ends every session, because nobody at this machine could see them
/// (ADR 0169 §7, §2.2).
async fn end_unseen_sessions(handle: &ActorHandle) {
    let sessions = handle.status().await.unwrap_or_default();
    // Running sessions only: a guest still asking is the dialog's to answer.
    for session in sessions
        .into_iter()
        .filter(|session| session.state == SessionStateDto::Active)
    {
        tracing::warn!(
            peer = %session.label,
            deadline_secs = SESSION_INDICATOR_DEADLINE_SECS,
            "ending a session nobody at this machine can see: no client attached in time (ADR 0169 §7)"
        );
        let _ = handle.revoke(session.label).await;
    }
}

/// What to do next about sessions nobody here can see (ADR 0169 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Nothing,
    /// A session runs and no client is attached: start one.
    StartClient,
    /// The client started for it did not attach in time.
    EndSessions,
}

/// Since when sessions have run with no client attached.
#[derive(Debug, Default)]
struct Unseen {
    since: Option<Instant>,
}

impl Unseen {
    /// The step for this tick: whether anybody is on, whether a client is
    /// attached, and the time.
    fn next(&mut self, somebody_on: bool, attached: bool, now: Instant) -> Step {
        if !somebody_on || attached {
            self.since = None;
            return Step::Nothing;
        }
        match self.since {
            None => {
                self.since = Some(now);
                Step::StartClient
            }
            Some(since)
                if now.duration_since(since)
                    >= Duration::from_secs(SESSION_INDICATOR_DEADLINE_SECS) =>
            {
                self.since = None;
                Step::EndSessions
            }
            Some(_) => Step::Nothing,
        }
    }
}

/// The session host's screen seam: no windows of its own, input from where
/// the ADR 0114 injector stands, and a guest's files and shells as the person
/// signed in.
#[derive(Debug)]
struct SignedInDesktop {
    person: Arc<ThePerson>,
}

/// The person's client's own free-plan count, in their profile (ADR 0172);
/// none when their profile cannot be found.
fn client_free_usage(person: &SignedInPerson) -> Vec<std::path::PathBuf> {
    match person.local_app_data() {
        Ok(local) => vec![
            local
                .join(lumepeer_runtime::config::APP_IDENTIFIER)
                .join(lumepeer_runtime::free_usage::FREE_USAGE_FILE),
        ],
        Err(error) => {
            tracing::warn!(%error, "cannot find the person's free-plan count; counting this host's own");
            Vec::new()
        }
    }
}

/// The person signed in, as the actor acts for them (ADR 0169 §6).
#[derive(Debug)]
struct ThePerson(SignedInPerson);

impl RunAs for ThePerson {
    /// A guest's file work, impersonating the elevated half of the person's
    /// token where there is one — exactly what their elevated client acted
    /// with — and their own token otherwise. Never `LocalSystem`.
    fn run(&self, work: &mut (dyn FnMut() + Send)) -> std::io::Result<()> {
        let token = self.0.files_token()?;
        lumepeer_service::person_token::run_impersonating(
            std::os::windows::io::AsHandle::as_handle(&token),
            work,
        )
    }
}

impl SignedIn for ThePerson {
    /// The shell, with the person's own token: their limited half, medium
    /// integrity (ADR 0079, ADR 0102).
    fn spawn_shell(&self, size: ShellSize) -> Result<Shell, ShellError> {
        let token = self.0.own_token().map_err(|error| {
            tracing::warn!(%error, "refusing a remote shell: no token of the person's to start it with");
            ShellError::CannotDropPrivileges
        })?;
        Shell::spawn_as_user(size, std::os::windows::io::AsHandle::as_handle(&token))
    }
}

impl ViewWindows for SignedInDesktop {
    /// The session host never views another machine: that is the client's,
    /// at the person's own level (ADR 0169 §3).
    fn open(
        &self,
        label: &str,
        _peer_label: &str,
        _host_label: &str,
        _input: bool,
        _surface: ViewSurface,
    ) {
        tracing::warn!(window = %label, "the session host has no view windows");
    }

    fn close(&self, _label: &str) {}

    /// The bar is the client's, which raises it from this host's channel
    /// (ADR 0169 §7).
    fn set_host_bar(&self, _visible: bool) {}

    /// Somebody is signed in, and this process asks them in its own dialog
    /// (ADR 0169 §5): a guest without the device password waits for their
    /// answer, as it did for the elevated client's window.
    fn attendance(&self) -> HostAttendance {
        HostAttendance::Attended
    }

    fn on_secure_desktop(&self) -> bool {
        false
    }

    fn nobody_signed_in(&self) -> bool {
        false
    }

    fn injects_as_system(&self) -> bool {
        true
    }

    fn person(&self) -> Person {
        Person::SignedIn(Arc::clone(&self.person) as Arc<dyn SignedIn>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signed-in desktop is somebody's, is not the secure desktop, takes
    /// input from this process itself, and asks the person there (pack 04).
    #[test]
    fn the_signed_in_desktop_injects_itself_and_asks_the_person() {
        let screen = SignedInDesktop {
            person: Arc::new(ThePerson(SignedInPerson::new(1, "S-1-5-21-1".to_owned()))),
        };
        assert_eq!(screen.attendance(), HostAttendance::Attended);
        assert!(!screen.on_secure_desktop());
        assert!(!screen.nobody_signed_in());
        assert!(screen.injects_as_system());
        assert!(matches!(screen.person(), Person::SignedIn(_)));
    }

    /// ADR 0169 §6: a guest's file work and shell are the person's, and with
    /// no token of theirs to be had — anything but `LocalSystem`, as this
    /// test is — both are refused, never done as this process.
    #[test]
    fn without_the_persons_token_nothing_is_done_as_this_process() {
        let session = lumepeer_service::agent_launch::current_session().unwrap_or(1);
        let person = ThePerson(SignedInPerson::new(session, "S-1-5-21-1".to_owned()));
        let mut ran = false;
        assert!(person.run(&mut || ran = true).is_err());
        assert!(!ran, "file work ran without the person's token");
        assert_eq!(
            person.spawn_shell(ShellSize { cols: 80, rows: 24 }).err(),
            Some(ShellError::CannotDropPrivileges)
        );
    }

    /// ADR 0169 §7: a session with no client starts one at once, and is ended
    /// once the deadline passes with still none attached.
    #[test]
    fn an_unseen_session_starts_the_client_then_ends() {
        let start = Instant::now();
        let deadline = Duration::from_secs(SESSION_INDICATOR_DEADLINE_SECS);
        let mut unseen = Unseen::default();
        assert_eq!(unseen.next(true, false, start), Step::StartClient);
        assert_eq!(
            unseen.next(true, false, start + deadline / 2),
            Step::Nothing
        );
        assert_eq!(
            unseen.next(true, false, start + deadline),
            Step::EndSessions
        );
        assert_eq!(
            unseen.next(true, false, start + deadline * 2),
            Step::StartClient,
            "a session still on after that is a new episode"
        );
    }

    /// A client that attaches in time ends the episode; nobody on starts
    /// nothing.
    #[test]
    fn an_attached_client_or_nobody_on_is_nothing_to_do() {
        let start = Instant::now();
        let deadline = Duration::from_secs(SESSION_INDICATOR_DEADLINE_SECS);
        let mut unseen = Unseen::default();
        assert_eq!(unseen.next(false, false, start), Step::Nothing);
        assert_eq!(unseen.next(true, true, start), Step::Nothing);
        assert_eq!(unseen.next(true, false, start), Step::StartClient);
        assert_eq!(unseen.next(true, true, start + deadline / 2), Step::Nothing);
        assert_eq!(
            unseen.next(true, false, start + deadline),
            Step::StartClient,
            "the client that left later is a new episode, not a late one"
        );
    }
}
