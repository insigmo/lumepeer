//! The pipe between the session host and the signed-in person's client
//! (ADR 0169 §4).
//!
//! `host_channel_protocol.rs` is what may be said; this is who may say it,
//! and how each side knows the other is who it claims.
//!
//! - **The access list** admits `LocalSystem` and the one signed-in user the
//!   session host serves, by SID — read and write only, never `WRITE_DAC`, so
//!   a program of that user's cannot widen the pipe from under the host (the
//!   rule `agent_channel.rs` keeps). Any program of theirs may connect: that
//!   is accepted, and it is why the protocol can only read and narrow.
//! - **The owner is `LocalSystem`.** The session host names itself the pipe's
//!   owner, and the client checks that before it believes a word
//!   ([`PanelLink::connect`]). A program of the user's could create a pipe of
//!   the same name first — it cannot make `LocalSystem` its owner — and a
//!   client that believed it would show "nobody is connected" while somebody
//!   is, which is the one lie that undoes §7.
//! - **`PIPE_REJECT_REMOTE_CLIENTS`**, as every pipe in this crate.
//!
//! Blocking, like `agent_channel.rs`, and for its reason: each side runs it on
//! a thread of its own. The client's half needs no `unsafe` beyond the owner
//! check, which is why it lives here and not in the desktop crate.

#![allow(
    unsafe_code,
    reason = "a DACL'd named pipe and reading a handle's owner have no safe \
              bindings; same justification standard as the rest of this \
              crate's Win32 surface (ADR 0043, ADR 0085)"
)]

use std::os::windows::io::AsRawHandle as _;

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, WinLocalSystemSid,
};

use crate::host_channel_protocol::{
    Reply, Request, read_reply, read_request, write_reply, write_request,
};
use crate::pipe_listener::PipeListener;

/// Prefix of the pipe's name; the user's SID follows it, so two people signed
/// in on one machine never share a channel.
const ENDPOINT_PREFIX: &str = r"\\.\pipe\lumepeer-session-host-";

/// How many clients may hold the channel at once.
///
/// More than one because "any program the user runs may open it" includes the
/// client's own second window and a test probe; a handful because each is a
/// thread in a `LocalSystem` process.
const MAX_PANELS: u32 = 4;

/// The channel's name for the user `user_sid`.
#[must_use]
pub fn endpoint_for(user_sid: &str) -> String {
    format!("{ENDPOINT_PREFIX}{user_sid}")
}

/// The access list for the user `user_sid`, in SDDL: owned by `LocalSystem`,
/// `LocalSystem` in full, the user read and write — `0x0012019b` is
/// `FILE_GENERIC_READ | FILE_GENERIC_WRITE` for a pipe — and nobody else.
///
/// `user_sid` must have passed [`crate::frame::is_sid_string`]; it is the only
/// value formatted in.
#[must_use]
fn sddl_for(user_sid: &str) -> String {
    format!("O:SYD:(A;;GA;;;SY)(A;;0x0012019b;;;{user_sid})")
}

/// The session host's end: hands out one [`PanelConnection`] per client.
#[derive(Debug)]
pub struct HostChannel {
    listener: PipeListener,
}

impl HostChannel {
    /// The channel for the user `user_sid`; `None` for anything but a SID.
    #[must_use]
    pub fn new(user_sid: &str) -> Option<Self> {
        Self::at(&endpoint_for(user_sid), user_sid)
    }

    /// The channel for the user `user_sid` under the pipe name `endpoint`:
    /// [`Self::new`] everywhere but the tests, which must not collide with
    /// the session host already serving this user on a machine where
    /// Lumepeer is installed.
    fn at(endpoint: &str, user_sid: &str) -> Option<Self> {
        if !crate::frame::is_sid_string(user_sid) {
            tracing::error!("refusing to build the session host's channel from a non-SID");
            return None;
        }
        Some(Self {
            listener: PipeListener::new("session host", endpoint, sddl_for(user_sid), MAX_PANELS),
        })
    }

    /// Waits for the next client to connect.
    ///
    /// `None` when the endpoint cannot be created — above all when another
    /// process already holds the name — which the caller treats as "nobody
    /// can attach", never as a reason to listen somewhere else.
    #[must_use]
    pub fn accept(&mut self) -> Option<PanelConnection> {
        let (pipe, client_pid) = self.listener.accept()?;
        Some(PanelConnection { pipe, client_pid })
    }
}

/// The session host's end of one client's connection: reads requests, writes
/// replies, and nothing else.
#[derive(Debug)]
pub struct PanelConnection {
    pipe: std::fs::File,
    client_pid: u32,
}

impl PanelConnection {
    /// The process on the other end, for the log; `0` when the kernel would
    /// not say.
    #[must_use]
    pub const fn client_pid(&self) -> u32 {
        self.client_pid
    }

    /// The next request; `None` ends the connection.
    #[must_use]
    pub fn recv(&mut self) -> Option<Request> {
        read_request(&mut self.pipe)
    }

    /// Answers the last request; whether the answer went out whole.
    #[must_use]
    pub fn send(&mut self, reply: &Reply) -> bool {
        write_reply(&mut self.pipe, reply)
    }
}

/// The client's end: asks, and is answered.
#[derive(Debug)]
pub struct PanelLink {
    pipe: std::fs::File,
}

impl PanelLink {
    /// Opens the channel of the session host serving the user `user_sid`.
    ///
    /// `None` when nothing is listening, when this process is not admitted, or
    /// when what answers is not owned by `LocalSystem` — a pipe of that name
    /// another program made, whose snapshot would be whatever it liked.
    #[must_use]
    pub fn connect(user_sid: &str) -> Option<Self> {
        if !crate::frame::is_sid_string(user_sid) {
            return None;
        }
        Self::open(&endpoint_for(user_sid))
    }

    /// [`Self::connect`] to the pipe named `endpoint`, with the same owner
    /// check; the tests' way to reach a channel of their own rather than the
    /// installed session host's.
    fn open(endpoint: &str) -> Option<Self> {
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
            .ok()?;
        if !owned_by_local_system(&pipe) {
            tracing::warn!(
                "the session host's channel is not LocalSystem's; not believing what it says"
            );
            return None;
        }
        Some(Self { pipe })
    }

    /// Asks one thing; `None` when the channel is gone or answered nonsense,
    /// either of which ends this link.
    #[must_use]
    pub fn ask(&mut self, request: &Request) -> Option<Reply> {
        if !write_request(&mut self.pipe, request) {
            return None;
        }
        read_reply(&mut self.pipe)
    }
}

/// Whether the kernel object behind `pipe` is owned by `LocalSystem`.
fn owned_by_local_system(pipe: &std::fs::File) -> bool {
    let handle = HANDLE(pipe.as_raw_handle().cast());
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle` is a live pipe handle `pipe` owns and outlives the
    // call; `owner` and `descriptor` are locals the call writes, the first
    // pointing into the second, which is freed below.
    let read = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&raw mut owner),
            None,
            None,
            None,
            Some(&raw mut descriptor),
        )
    };
    let system = read.is_ok() && {
        // SAFETY: `owner` points into `descriptor`, which is still alive.
        unsafe { IsWellKnownSid(owner, WinLocalSystemSid) }.as_bool()
    };
    if !descriptor.0.is_null() {
        // SAFETY: allocated by `GetSecurityInfo` above and not used again.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
    }
    system
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    const USER: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

    /// ADR 0169 §4: `LocalSystem` and exactly one named user — read and
    /// write, never `WRITE_DAC` — owned by `LocalSystem`; no alias that would
    /// admit anybody else, and not administrators either.
    #[test]
    fn the_channel_admits_system_and_one_user_and_nobody_else() {
        let sddl = sddl_for(USER);
        assert!(sddl.starts_with("O:SY"), "the client checks this owner");
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains(&format!("(A;;0x0012019b;;;{USER})")));
        assert_eq!(sddl.matches("S-1-").count(), 1, "exactly one SID");
        for alias in [";;;IU)", ";;;WD)", ";;;AU)", ";;;BA)", ";;;BU)"] {
            assert!(!sddl.contains(alias), "{alias} must not be admitted");
        }
    }

    /// A string that is not a SID never becomes a pipe name or a list.
    #[test]
    fn a_non_sid_never_becomes_a_channel() {
        assert!(HostChannel::new("BA").is_none());
        assert!(HostChannel::new("S-1-5-18)(A;;GA;;;WD").is_none());
        assert!(PanelLink::connect("..\\..\\x").is_none());
    }

    /// Each user has a channel of their own, local, and not the helper's.
    #[test]
    fn the_endpoint_is_local_and_per_user() {
        let name = endpoint_for(USER);
        assert!(name.starts_with(r"\\.\pipe\"));
        assert!(name.ends_with(USER));
        assert_ne!(name, crate::protocol::ENDPOINT);
        assert_ne!(endpoint_for(USER), endpoint_for("S-1-5-21-1-2-3-1002"));
    }

    /// Nobody is listening for a user who does not exist, and asking says so
    /// rather than hanging.
    #[test]
    fn an_absent_host_is_simply_unreachable() {
        assert!(PanelLink::connect("S-1-5-21-0-0-0-4294967295").is_none());
    }

    /// End to end on this machine: a channel this test creates, a client that
    /// connects to it. Unelevated the pipe's owner cannot be `LocalSystem`, so
    /// the client must refuse to believe it — the squatting case; a run as
    /// `LocalSystem` is the only one that gets an answer.
    ///
    /// The pipe is named for this test run, not [`endpoint_for`] the user:
    /// wherever Lumepeer is installed, its session host — a `LocalSystem`
    /// process — already serves that name for the signed-in user, so this
    /// test's own pipe was refused and the client reached the real one, which
    /// it rightly believed. The owner check under test is the same either way.
    #[test]
    fn a_client_believes_only_a_channel_local_system_owns() {
        let Some((sid, _)) = crate::program_data::this_process() else {
            return;
        };
        let endpoint = format!("{ENDPOINT_PREFIX}test-{}-{sid}", std::process::id());
        let Some(mut channel) = HostChannel::at(&endpoint, &sid) else {
            return;
        };
        let server = std::thread::spawn(move || {
            let Some(mut panel) = channel.accept() else {
                return;
            };
            if panel.recv() == Some(Request::Snapshot) {
                let _ = panel.send(&Reply::Snapshot(b"{}".to_vec()));
            }
        });
        // Give the accept a moment to be waiting.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let link = PanelLink::open(&endpoint);
        if sid == "S-1-5-18" {
            let mut link = link.expect("LocalSystem's own channel");
            assert_eq!(
                link.ask(&Request::Snapshot),
                Some(Reply::Snapshot(b"{}".to_vec()))
            );
        } else {
            // `O:SY` cannot be set by anyone but LocalSystem, so this test's
            // pipe was refused at creation or carries this user as its owner.
            assert!(link.is_none(), "a channel this user made was believed");
            // Unblock the accept so the thread ends.
            let _ = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&endpoint);
        }
        let _ = server.join();
    }
}
