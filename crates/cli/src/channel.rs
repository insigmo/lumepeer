//! The channel between the two: a pipe on Windows, a socket elsewhere, open to
//! the user the application runs as and to nobody else (ADR 0194).

use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use crate::protocol::{
    Failure, FrameError, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, Reply, Request, UNSUPPORTED,
    read_frame, write_frame,
};

/// How long the command line waits for one answer. Issuing an invite may bind
/// a socket and ask a server where it is first, which is bounded well below
/// this; past it the application hangs, and saying so beats waiting with it.
const ANSWER_TIMEOUT: Duration = Duration::from_mins(1);

/// How often a channel that is there but busy is tried, and how long apart:
/// the moment between one client and the next lasts microseconds.
const CONNECT_TRIES: u32 = 10;
const CONNECT_PAUSE: Duration = Duration::from_millis(100);

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskError {
    /// No application of this user is running.
    NotRunning,
    /// One is, and this process may not talk to it.
    Refused,
    /// It took the request and did not answer it.
    NoAnswer,
}

/// Asks the running application one thing.
///
/// # Errors
/// [`AskError`] when there is no answer; an answer that says no is a
/// [`Reply::Failed`].
pub fn ask(request: &Request) -> Result<Reply, AskError> {
    exchange(connect_patiently()?, request, ANSWER_TIMEOUT)
}

fn connect_patiently() -> Result<platform::Stream, AskError> {
    let mut tries = 1;
    loop {
        let error = match platform::connect() {
            Ok(stream) => return Ok(stream),
            Err(error) => error,
        };
        let passing = match error.kind() {
            io::ErrorKind::PermissionDenied => return Err(AskError::Refused),
            io::ErrorKind::WouldBlock => true,
            // On Windows also the instant between two instances of the pipe.
            _ => cfg!(windows) && tries < 3,
        };
        if tries == CONNECT_TRIES {
            return Err(AskError::NoAnswer);
        }
        if !passing {
            return Err(AskError::NotRunning);
        }
        tries += 1;
        std::thread::sleep(CONNECT_PAUSE);
    }
}

/// On a thread of its own, since a pipe has no read timeout.
fn exchange(
    mut stream: impl io::Read + io::Write + Send + 'static,
    request: &Request,
    timeout: Duration,
) -> Result<Reply, AskError> {
    let request = request.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let reply = write_frame(&mut stream, &request)
            .map_err(FrameError::from)
            .and_then(|()| read_frame(&mut stream, MAX_REPLY_BYTES));
        let _ = tx.send(reply);
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(FrameError::Unknown)) => Ok(Reply::Failed(Failure::new(
            UNSUPPORTED,
            "the running Lumepeer is of another version; update both",
        ))),
        Ok(Err(_)) | Err(_) => Err(AskError::NoAnswer),
    }
}

/// Serves this user's command lines until the channel breaks, each on a thread
/// of its own. Returns only with an error.
///
/// # Errors
/// When the channel cannot be opened, above all because another instance of
/// the application serves it already.
pub fn serve(answer: impl Fn(Request) -> Reply + Send + Sync + 'static) -> io::Error {
    let mut listener = match platform::Listener::new() {
        Ok(listener) => listener,
        Err(error) => return error,
    };
    let answer = Arc::new(answer);
    loop {
        match listener.accept() {
            Ok(stream) => {
                let answer = Arc::clone(&answer);
                std::thread::spawn(move || answer_one(stream, answer.as_ref()));
            }
            Err(error) => return error,
        }
    }
}

fn answer_one(mut stream: impl io::Read + io::Write, answer: &impl Fn(Request) -> Reply) {
    let reply = match read_frame(&mut stream, MAX_REQUEST_BYTES) {
        Ok(request) => answer(request),
        Err(FrameError::Unknown) => Reply::Failed(Failure::new(
            UNSUPPORTED,
            "this version of Lumepeer does not know that command",
        )),
        Err(_) => return,
    };
    if write_frame(&mut stream, &reply).is_ok() {
        // The client closes once it has read the reply. Closing first would
        // throw away what is still in a pipe's buffer.
        let _ = stream.read(&mut [0]);
    }
}

#[cfg(windows)]
mod platform {
    pub(super) use lumepeer_service::cli_channel::{CliListener as Listener, connect};

    pub(super) type Stream = std::fs::File;
}

#[cfg(unix)]
pub use platform::socket_path;

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    pub(super) type Stream = UnixStream;

    /// How long a client may take over its request, and over closing.
    const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

    /// Where the socket is: in this user's own data directory of the
    /// application, inside a directory only they may enter.
    ///
    /// `None` without a home directory.
    #[must_use]
    pub fn socket_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let base = if cfg!(target_os = "macos") {
            home?.join("Library").join("Application Support")
        } else {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(home?.join(".local").join("share")))?
        };
        Some(
            base.join("io.insigmo.lumepeer")
                .join("run")
                .join("cli.sock"),
        )
    }

    fn no_home() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "no home directory")
    }

    pub(super) fn connect() -> io::Result<Stream> {
        UnixStream::connect(socket_path().ok_or_else(no_home)?)
    }

    #[derive(Debug)]
    pub(super) struct Listener(UnixListener);

    impl Listener {
        pub(super) fn new() -> io::Result<Self> {
            Self::at(&socket_path().ok_or_else(no_home)?)
        }

        /// The directory is closed to others before the socket exists in it,
        /// so there is no moment at which a stranger could connect.
        pub(super) fn at(path: &Path) -> io::Result<Self> {
            let directory = path.parent().ok_or_else(no_home)?;
            if let Some(parent) = directory.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(directory) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another instance serves the command line",
                ));
            }
            // Left behind by an instance that is gone: nobody answered.
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self(listener))
        }

        pub(super) fn accept(&mut self) -> io::Result<Stream> {
            let (stream, _) = self.0.accept()?;
            // Refused only when the client is gone already, which its thread
            // finds out by itself; it is no reason to stop serving.
            let _ = stream.set_read_timeout(Some(CLIENT_TIMEOUT));
            let _ = stream.set_write_timeout(Some(CLIENT_TIMEOUT));
            Ok(stream)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    /// Two joined ends that work the same everywhere: a loopback connection.
    fn joined() -> (std::net::TcpStream, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let near = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (near, listener.accept().unwrap().0)
    }

    #[test]
    fn a_question_gets_its_answer() {
        let (near, far) = joined();
        let server = std::thread::spawn(move || {
            answer_one(far, &|request| match request {
                Request::Connect { .. } => Reply::Done,
                _ => Reply::Failed(Failure::new("WRONG", "")),
            });
        });
        let request = Request::Connect {
            invite: "x".to_owned(),
        };
        assert_eq!(exchange(near, &request, ANSWER_TIMEOUT), Ok(Reply::Done));
        server.join().unwrap();
    }

    #[test]
    fn a_command_this_version_lacks_is_answered_not_dropped() {
        let (mut near, far) = joined();
        let server =
            std::thread::spawn(move || answer_one(far, &|_| panic!("nothing to carry out")));
        write_frame(&mut near, &serde_json::json!({ "command": "dance" })).unwrap();
        let reply: Reply = read_frame(&mut near, MAX_REPLY_BYTES).unwrap();
        assert!(matches!(reply, Reply::Failed(failure) if failure.code == UNSUPPORTED));
        drop(near);
        server.join().unwrap();
    }

    #[test]
    fn an_application_that_hangs_is_given_up_on() {
        let (near, _far) = joined();
        assert_eq!(
            exchange(near, &Request::Status, Duration::from_millis(100)),
            Err(AskError::NoAnswer)
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_is_its_owners_alone_and_survives_a_crash() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = std::env::temp_dir().join(format!("lumepeer-cli-{}", std::process::id()));
        let path = root.join("run").join("cli.sock");
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let first = platform::Listener::at(&path).unwrap();
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);

        let taken = platform::Listener::at(&path).unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AddrInUse);

        // A crash leaves the file and nobody behind it.
        drop(first);
        assert!(path.exists());
        platform::Listener::at(&path).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
