//! The requests, the replies, and how one of each is framed (ADR 0194).
//!
//! One connection carries one request and one reply, each a length (`u32`,
//! little-endian) and that many bytes of JSON. JSON rather than `postcard`
//! because the two ends may be of different versions for as long as an update
//! takes: a field that is not known is skipped, one that is missing has a
//! default, and a command that is not known gets [`UNSUPPORTED`].

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The most a request may be: a command and an invite link.
pub const MAX_REQUEST_BYTES: u32 = 64 * 1024;
/// The most a reply may be: fifty saved computers with their names.
pub const MAX_REPLY_BYTES: u32 = 1024 * 1024;

/// Code of a reply to a command this version of the application lacks.
pub const UNSUPPORTED: &str = "UNSUPPORTED";

/// What the command line may ask of the application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Request {
    /// How this computer is doing and who it is connected to.
    Status,
    /// The current invite, or a new one that ends the old.
    Invite {
        /// Issue a new invite; the code given out before stops working.
        #[serde(default)]
        renew: bool,
    },
    /// Start connecting to another computer. Answered at once;
    /// [`Request::ConnectStatus`] tells how it went.
    Connect {
        /// An invite code or link.
        invite: String,
    },
    /// Where the connect that was started last is.
    ConnectStatus,
    /// Give up on the connect that is under way.
    ConnectCancel,
    /// The saved computers.
    Peers,
    /// Send a wake-up packet to a saved computer.
    Wake {
        /// Its id, as [`Peer::id`] has it.
        id: String,
    },
    /// Whether a saved computer answers right now.
    Check {
        /// Its id, as [`Peer::id`] has it.
        id: String,
    },
    /// Make a virtual display on this computer, or change the size of the one
    /// made this way. Answered at once; [`Request::DisplayStatus`] tells how
    /// it went.
    DisplayAdd {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Two pixels per point, where the system has points.
        #[serde(default)]
        hidpi: bool,
    },
    /// How the virtual display asked for last stands.
    DisplayStatus,
    /// Take this computer's virtual display away.
    DisplayRemove,
    /// End every session, both ways.
    Stop {
        /// Close the application as well.
        #[serde(default)]
        quit: bool,
    },
}

/// What the application answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    /// To [`Request::Status`].
    Status(Status),
    /// To [`Request::Invite`].
    Invite(Invite),
    /// To [`Request::Connect`] and [`Request::ConnectCancel`]: taken.
    Done,
    /// To [`Request::ConnectStatus`].
    Connect(ConnectState),
    /// To [`Request::Peers`].
    Peers(Peers),
    /// To [`Request::Wake`].
    Wake(Wake),
    /// To [`Request::Check`].
    Check(Check),
    /// To [`Request::DisplayAdd`] and [`Request::DisplayStatus`].
    Display(Display),
    /// To [`Request::DisplayRemove`].
    DisplayRemoved(DisplayRemoved),
    /// To [`Request::Stop`].
    Stopped(Stopped),
    /// The command was not carried out.
    Failed(Failure),
}

/// This computer, and the sessions it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Version of the running application.
    pub version: String,
    /// The name other computers see this one under; `None` when the system
    /// gives none.
    pub device: Option<String>,
    /// Whether this computer can be reached: over the internet, or on the
    /// local network and VPNs when `lan_only` is set.
    pub online: bool,
    /// Whether it keeps to the local network and VPNs.
    pub lan_only: bool,
    /// Whether the system service hosts this computer, so that it stays
    /// reachable with the application closed.
    pub hosted_by_service: bool,
    /// The sessions, incoming first.
    pub sessions: Vec<Session>,
}

/// Which way a session goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Somebody is connected to this computer.
    Incoming,
    /// This computer is connected to another one.
    Outgoing,
}

/// One session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Id of the other computer; the same one [`Peer::id`] has.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Which way the session goes.
    pub direction: Direction,
    /// `pending` while the host's side, this computer or the other one, has
    /// not let the guest in yet; `active` after.
    pub state: String,
    /// How the packets travel: `direct`, `lan`, `relay`, `mixed` or
    /// `unknown`. `None` where only the system service knows.
    pub path: Option<String>,
    /// Round trip in milliseconds.
    pub rtt_ms: Option<u32>,
}

/// An invite to this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    /// The code to paste into another Lumepeer.
    pub code: String,
    /// The same invite as a link; what the QR code holds.
    pub link: String,
    /// Unix seconds after which it no longer works.
    pub expires_at: u64,
}

/// Where a connect is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectState {
    /// `idle`, `dialing`, `awaiting_consent`, `awaiting_credentials`,
    /// `resuming`, `connected`, `denied` or `failed`.
    pub phase: String,
    /// Why it failed, as an error code.
    pub code: Option<String>,
}

/// The saved computers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peers {
    /// One row each, the one used last first.
    pub peers: Vec<Peer>,
}

/// One saved computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    /// Its id on this computer. Made here and meaningless elsewhere: it says
    /// nothing about the other computer's address or key (§15).
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its system: `windows`, `macos`, `linux`.
    pub os: Option<String>,
    /// Whether it answered the last time it was looked for; `None` when it has
    /// not been yet.
    pub online: Option<bool>,
    /// Unix seconds of the last session.
    pub last_seen_at: u64,
    /// Whether its network card is known, so that `wake` can work.
    pub can_wake: bool,
}

/// What came of a wake-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wake {
    /// Whether a packet went out, from here or from another saved computer.
    pub sent: bool,
}

/// Whether a saved computer answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// It answered.
    pub online: bool,
    /// Round trip in milliseconds.
    pub rtt_ms: Option<u32>,
}

/// How a virtual display stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    /// `starting`, `ready` or `none`.
    pub state: String,
    /// Its number, as a guest's list of screens counts them, from one.
    pub monitor: Option<u32>,
    /// Width in pixels, as made: not always as asked.
    pub width: Option<u32>,
    /// Height in pixels.
    pub height: Option<u32>,
}

/// What `display remove` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayRemoved {
    /// Whether there was one.
    pub removed: bool,
}

/// What `stop` ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    /// How many sessions.
    pub sessions: u32,
    /// Whether the application is closing too.
    pub quitting: bool,
}

/// Why a command was not carried out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// Stable, for programs.
    pub code: String,
    /// For people, in English.
    pub message: String,
}

impl Failure {
    /// A failure with this code and message.
    #[must_use]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

/// Why a frame could not be read.
#[derive(Debug)]
pub enum FrameError {
    /// The other side went away, or was too slow.
    Io(io::Error),
    /// It is longer than it may be.
    TooLong,
    /// It is not a message this version knows.
    Unknown,
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Writes one message.
///
/// # Errors
/// Whatever the channel said, or `InvalidData` for a message past `u32`.
pub fn write_frame<T: Serialize>(to: &mut impl Write, message: &T) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    let length = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "message too long"))?;
    // In one write: a reader that is gone after the length is noticed once.
    let mut frame = length.to_le_bytes().to_vec();
    frame.extend_from_slice(&body);
    to.write_all(&frame)?;
    to.flush()
}

/// Reads one message of at most `limit` bytes. The length is checked before
/// anything is allocated for it.
///
/// # Errors
/// [`FrameError`]; never panics, whatever the other side sends.
pub fn read_frame<T: DeserializeOwned>(from: &mut impl Read, limit: u32) -> Result<T, FrameError> {
    let mut length = [0_u8; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    if length > limit {
        return Err(FrameError::TooLong);
    }
    let mut body = Vec::new();
    from.take(u64::from(length)).read_to_end(&mut body)?;
    if body.len() != length as usize {
        return Err(FrameError::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    serde_json::from_slice(&body).map_err(|_| FrameError::Unknown)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut frame = u32::try_from(body.len()).unwrap().to_le_bytes().to_vec();
        frame.extend_from_slice(body);
        frame
    }

    #[test]
    fn a_message_survives_the_channel() {
        let request = Request::Connect {
            invite: "lumepeer1:ABC".to_owned(),
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request).unwrap();
        let read: Request = read_frame(&mut wire.as_slice(), MAX_REQUEST_BYTES).unwrap();
        assert_eq!(read, request);
    }

    /// An application one version older or newer still understands what both
    /// know, and says so about what it does not.
    #[test]
    fn versions_apart_still_talk() {
        let newer = frame(br#"{"command":"invite","style":"round"}"#);
        assert_eq!(
            read_frame::<Request>(&mut newer.as_slice(), MAX_REQUEST_BYTES).unwrap(),
            Request::Invite { renew: false }
        );
        let unknown = frame(br#"{"command":"dance"}"#);
        assert!(matches!(
            read_frame::<Request>(&mut unknown.as_slice(), MAX_REQUEST_BYTES),
            Err(FrameError::Unknown)
        ));
    }

    #[test]
    fn a_hostile_frame_is_an_error_and_nothing_more() {
        let too_long = (MAX_REQUEST_BYTES + 1).to_le_bytes();
        assert!(matches!(
            read_frame::<Request>(&mut too_long.as_slice(), MAX_REQUEST_BYTES),
            Err(FrameError::TooLong)
        ));
        let mut cut_short = frame(br#"{"command":"status"}"#);
        cut_short.pop();
        for bytes in [&cut_short[..], &[1, 0], &[]] {
            assert!(matches!(
                read_frame::<Request>(&mut &*bytes, MAX_REQUEST_BYTES),
                Err(FrameError::Io(_))
            ));
        }
        assert!(matches!(
            read_frame::<Request>(&mut frame(b"\xff\xfe{").as_slice(), MAX_REQUEST_BYTES),
            Err(FrameError::Unknown)
        ));
    }
}
