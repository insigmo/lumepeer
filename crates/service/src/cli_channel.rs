//! The pipe between `lumepeer-cli` and the running application (ADR 0194).
//!
//! Only the pipe: what is said over it is `crates/cli`'s. It lives here
//! because the access list has no safe binding, and this crate is where the
//! project keeps those.
//!
//! - **The access list** admits one account, the one this process runs as,
//!   and nobody else: not administrators, not `LocalSystem`. Every program of
//!   that person's may connect, which is what a command line is.
//! - **The owner is that account too**, and the client checks it before it
//!   sends a word ([`connect`]): on a machine two people share, the other one
//!   could create a pipe of this name first and be handed an invite code.
//! - **`PIPE_REJECT_REMOTE_CLIENTS`**, as every pipe in this crate.

#![allow(
    unsafe_code,
    reason = "reading a handle's owner has no safe binding; same \
              justification standard as the rest of this crate's Win32 \
              surface (ADR 0043)"
)]

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle as _;

use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};

use crate::pipe_listener::PipeListener;

/// Prefix of the pipe's name; the account's SID follows it.
const ENDPOINT_PREFIX: &str = r"\\.\pipe\lumepeer-cli-";

/// How many command lines may be served at once.
const MAX_CLIENTS: u32 = 8;

/// Read, write and "create another instance": the last is what this process
/// itself needs for the second client, and gives a program of the same person
/// nothing it could not do by running the application.
const ACCESS: &str = "0x0012019f";

/// The access list: `owner` owns the pipe, `admitted` alone may open it.
fn sddl_for(owner: &str, admitted: &str) -> String {
    format!("O:{owner}D:P(A;;{ACCESS};;;{admitted})")
}

fn endpoint_for(sid: &str) -> String {
    format!("{ENDPOINT_PREFIX}{sid}")
}

/// The account this process runs as.
fn own_sid() -> io::Result<String> {
    crate::program_data::this_process()
        .map(|(sid, _)| sid)
        .filter(|sid| crate::frame::is_sid_string(sid))
        .ok_or_else(|| io::Error::other("cannot tell which account this process runs as"))
}

/// The application's end.
#[derive(Debug)]
pub struct CliListener(PipeListener);

impl CliListener {
    /// The channel of the account this process runs as.
    ///
    /// # Errors
    /// When that account cannot be told.
    pub fn new() -> io::Result<Self> {
        let sid = own_sid()?;
        Ok(Self::at(&endpoint_for(&sid), &sid, &sid))
    }

    fn at(endpoint: &str, owner: &str, admitted: &str) -> Self {
        Self(PipeListener::new(
            "command line",
            endpoint,
            sddl_for(owner, admitted),
            MAX_CLIENTS,
        ))
    }

    /// Waits for the next command line.
    ///
    /// # Errors
    /// When the pipe cannot be created, above all because another process of
    /// this account serves it already.
    pub fn accept(&mut self) -> io::Result<File> {
        self.0
            .accept()
            .map(|(pipe, _pid)| pipe)
            .ok_or_else(|| io::Error::other("the command line's channel is not available"))
    }
}

/// The command line's end: opens the channel of the account this process runs
/// as.
///
/// # Errors
/// `NotFound` when nobody listens, `WouldBlock` when every instance is taken,
/// `PermissionDenied` when this process is not admitted or the pipe belongs
/// to somebody else.
pub fn connect() -> io::Result<File> {
    let sid = own_sid()?;
    open(&endpoint_for(&sid), &sid)
}

fn open(endpoint: &str, owner: &str) -> io::Result<File> {
    let pipe = File::options()
        .read(true)
        .write(true)
        .open(endpoint)
        .map_err(|error| {
            let busy = error.raw_os_error() == i32::try_from(ERROR_PIPE_BUSY.0).ok();
            if busy {
                io::ErrorKind::WouldBlock.into()
            } else {
                error
            }
        })?;
    if owned_by(&pipe, owner) {
        Ok(pipe)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the channel belongs to another account",
        ))
    }
}

/// Whether the account `sid` owns the kernel object behind `pipe`.
fn owned_by(pipe: &File, sid: &str) -> bool {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the handle is live for as long as `pipe` is; `owner` and
    // `descriptor` are locals the call writes, the first pointing into the
    // second, which is freed below.
    let read = unsafe {
        GetSecurityInfo(
            HANDLE(pipe.as_raw_handle().cast()),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&raw mut owner),
            None,
            None,
            None,
            Some(&raw mut descriptor),
        )
    };
    let same = read.is_ok()
        && crate::agent_launch::sid_text(owner).is_some_and(|text| text.eq_ignore_ascii_case(sid));
    if !descriptor.0.is_null() {
        // SAFETY: allocated by `GetSecurityInfo` above and not used again.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
    }
    same
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use std::io::{Read as _, Write as _};

    use super::*;

    const STRANGER: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";

    /// A pipe of this test's own: the installed application may be serving the
    /// real name on this machine.
    fn test_endpoint(what: &str) -> String {
        format!("{ENDPOINT_PREFIX}test-{what}-{}", std::process::id())
    }

    /// Serves one client in the background, echoing four bytes.
    fn serve_one(mut listener: CliListener) -> std::thread::JoinHandle<bool> {
        let server = std::thread::spawn(move || {
            let Ok(mut pipe) = listener.accept() else {
                return false;
            };
            let mut bytes = [0; 4];
            pipe.read_exact(&mut bytes).is_ok() && pipe.write_all(&bytes).is_ok() && {
                // Until the client has read them and gone.
                let _ = pipe.read(&mut bytes);
                true
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        server
    }

    #[test]
    fn the_list_admits_one_account_and_no_group() {
        let sddl = sddl_for(STRANGER, STRANGER);
        assert!(sddl.contains("D:P("), "nothing is inherited");
        assert_eq!(sddl.matches("(A;").count(), 1);
        for alias in ["WD", "AU", "BU", "BA", "SY", "IU", "AN"] {
            assert!(!sddl.contains(&format!(";;;{alias})")), "{alias}");
        }
        assert_ne!(endpoint_for(STRANGER), endpoint_for("S-1-5-21-1-2-3-1002"));
    }

    #[test]
    fn the_same_account_is_served() {
        let sid = own_sid().unwrap();
        let endpoint = test_endpoint("same");
        let server = serve_one(CliListener::at(&endpoint, &sid, &sid));
        let mut pipe = open(&endpoint, &sid).unwrap();
        pipe.write_all(b"ping").unwrap();
        let mut answer = [0; 4];
        pipe.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"ping");
        drop(pipe);
        assert!(server.join().unwrap());
    }

    /// The refusal the access list is for. A second account cannot be had in
    /// a test, so the roles are turned round: the pipe admits a stranger, and
    /// this process, its creator and owner included, is the one kept out.
    #[test]
    fn an_account_that_is_not_on_the_list_is_refused() {
        let sid = own_sid().unwrap();
        let endpoint = test_endpoint("stranger");
        // The thread stays in its accept: nobody this test can be may end it.
        let _server = serve_one(CliListener::at(&endpoint, &sid, STRANGER));
        let refused = open(&endpoint, &sid).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }

    /// A pipe of the right name made by the wrong account is not talked to.
    #[test]
    fn a_channel_of_another_account_is_not_believed() {
        let sid = own_sid().unwrap();
        let endpoint = test_endpoint("squatter");
        let server = serve_one(CliListener::at(&endpoint, &sid, &sid));
        let refused = open(&endpoint, STRANGER).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert!(!server.join().unwrap(), "not a byte was sent to it");
    }

    #[test]
    fn nobody_listening_is_told_apart() {
        let sid = own_sid().unwrap();
        let missing = open(&test_endpoint("missing"), &sid).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
}
