//! One end of a named pipe with an access list: creates it, and hands out one
//! open file for each client that connects.
//!
//! Shared by the two channels of this crate that serve several clients at a
//! time, `host_channel` (ADR 0169 §4) and `cli_channel` (ADR 0194). Who is
//! admitted is theirs to say, in SDDL.

#![allow(
    unsafe_code,
    reason = "a DACL'd named pipe has no safe bindings; same justification \
              standard as the rest of this crate's Win32 surface (ADR 0043)"
)]

use std::fs::File;
use std::os::windows::io::FromRawHandle as _;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::core::PCWSTR;

use crate::wide;

/// Bytes the pipe buffers in each direction: one snapshot's worth, so a reply
/// does not trickle through a kernel buffer sized for two-byte frames.
const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

/// How long a half-finished connection may sit, in milliseconds — the helper
/// pipe's five seconds.
const PIPE_TIMEOUT_MS: u32 = 5_000;

/// How long to wait before trying again when every instance is taken.
const ALL_INSTANCES_BUSY_RETRY: Duration = Duration::from_millis(500);

/// The listening end of one named pipe.
#[derive(Debug)]
pub(crate) struct PipeListener {
    /// What the pipe is, for the log.
    what: &'static str,
    name: Vec<u16>,
    sddl: String,
    max_instances: u32,
    /// Whether the first instance has been created; it is created with
    /// `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a name somebody else holds already
    /// is a failure rather than a pipe shared with them.
    first_created: bool,
}

impl PipeListener {
    /// A pipe called `endpoint` that admits whom `sddl` does, `max_instances`
    /// of them at a time. Nothing is created until [`Self::accept`].
    pub(crate) fn new(
        what: &'static str,
        endpoint: &str,
        sddl: String,
        max_instances: u32,
    ) -> Self {
        Self {
            what,
            name: wide(endpoint),
            sddl,
            max_instances,
            first_created: false,
        }
    }

    /// Waits for the next client to connect: this end of its connection, and
    /// the process on the other (`0` when the kernel would not say).
    ///
    /// `None` when the endpoint cannot be created — above all when another
    /// process already holds the name — which the caller treats as "nobody
    /// can attach", never as a reason to listen somewhere else.
    pub(crate) fn accept(&mut self) -> Option<(File, u32)> {
        loop {
            let pipe = match self.create_instance() {
                Created::Pipe(pipe) => pipe,
                Created::Busy => {
                    std::thread::sleep(ALL_INSTANCES_BUSY_RETRY);
                    continue;
                }
                Created::Failed => return None,
            };
            // SAFETY: `pipe` is a live named-pipe server handle just created.
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            if connected.is_err() {
                let error = windows::core::Error::from_thread();
                if error.code() != windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
                    tracing::warn!(?error, channel = self.what, "a channel stopped accepting");
                    // SAFETY: `pipe` is ours and is not used again.
                    unsafe {
                        let _ = windows::Win32::Foundation::CloseHandle(pipe);
                    }
                    return None;
                }
            }
            let mut client_pid = 0u32;
            // SAFETY: `pipe` is live and connected; `client_pid` is a local
            // the call writes.
            let _ = unsafe { GetNamedPipeClientProcessId(pipe, &raw mut client_pid) };
            // SAFETY: `pipe` is a live, connected handle nothing else owns;
            // `File` takes over closing it.
            let file = unsafe { File::from_raw_handle(pipe.0.cast()) };
            return Some((file, client_pid));
        }
    }

    /// Creates one instance of the pipe.
    fn create_instance(&mut self) -> Created {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let encoded = wide(&self.sddl);
        // SAFETY: `encoded` is a null-terminated wide string that outlives the
        // call; the descriptor it allocates is freed below on every path.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(encoded.as_ptr()),
                SDDL_REVISION_1,
                &raw mut descriptor,
                None,
            )
        };
        if converted.is_err() {
            tracing::error!(channel = self.what, "cannot build a channel's access list");
            return Created::Failed;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX.0;
        if !self.first_created {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
        }
        // SAFETY: `self.name` and `attributes` outlive the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(self.name.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(open_mode),
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                self.max_instances,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                PIPE_TIMEOUT_MS,
                Some(&raw const attributes),
            )
        };
        let error = windows::core::Error::from_thread();
        // SAFETY: `descriptor.0` came from the conversion above and is not
        // used again; the pipe holds its own copy by this point.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
        if pipe.is_invalid() {
            if self.first_created
                && error.code() == windows::core::HRESULT::from_win32(ERROR_PIPE_BUSY.0)
            {
                return Created::Busy;
            }
            tracing::error!(
                ?error,
                channel = self.what,
                "cannot create a channel; is another process holding its name?"
            );
            return Created::Failed;
        }
        self.first_created = true;
        Created::Pipe(pipe)
    }
}

/// What one try at creating an instance produced.
enum Created {
    /// A fresh instance to wait on.
    Pipe(HANDLE),
    /// Every instance is in use; wait and try again.
    Busy,
    /// The endpoint cannot be had.
    Failed,
}
