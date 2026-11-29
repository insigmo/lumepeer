//! What the client and the session host may say to each other (ADR 0169 §4).
//!
//! The session host is `LocalSystem`; the client is whatever the signed-in
//! person runs, and so is every other program of theirs, all of which may open
//! this channel (`host_channel.rs`). So the rule is about what the channel can
//! say, not who says it: the client **reads** the host's state and **narrows**
//! it — ends a session, turns a grant off, refuses a request, turns hosting
//! off, turns unattended access off, stops accepting connections after
//! sign-in, chats — and nothing on this wire admits a guest, raises a grant, turns
//! `secure_desktop_input` on, trusts a device or changes the device password.
//! Those are not refused here; they cannot be written down (ADR 0043).
//! One read is of the person's own data rather than the host's state: the
//! guest stores still in the admin tree, handed to their client once and then
//! let go (ADR 0169 §3, [`Request::GuestStores`]).
//! [`Request::effect`] is where that is kept true: every request is one of
//! [`Effect`]'s kinds, and none of them is a widening one. The one request
//! that is neither a read, a narrowing nor a chat line is "install the update
//! you found" (ADR 0169 §8), which names no package and admits nobody.
//!
//! [`Request::Invite`] hands out the code a guest dials this host with
//! (ADR 0170), which is [`Effect::Invites`]: it admits nobody either. Whoever
//! arrives with the code meets the session host's own consent dialog like any
//! other guest (ADR 0169 §5), and the code is for view only — the request has
//! no field that could name another role.
//!
//! [`Request::License`] shows the host the client's paid license, delegated to
//! the host's own identity, which is [`Effect::Licenses`]: the host honours it
//! only after checking it itself with no network (ADR 0173), and all an
//! honoured one changes is that the free plan's day stops counting. It admits
//! nobody and raises no grant.
//!
//! The one request that names a widening, [`Request::AskToWiden`], is
//! [`Effect::Asks`]: it puts the session host's own dialog in front of the
//! person at the machine, which a program of theirs cannot press (ADR 0169
//! §5), and does nothing else. It carries no "yes" to forge; the yes is
//! somebody's mouse on a System-integrity window (pack 04).
//!
//! The framing follows `agent_protocol.rs`'s rules where its fixed size cannot
//! carry what this one must (a session list, a chat line):
//!
//! - **The length is checked before anything is allocated.** A frame is
//!   `magic:u8 | kind:u8 | len:u32 LE | payload`, and a `len` over the
//!   direction's bound ([`MAX_REQUEST_PAYLOAD`], [`MAX_REPLY_PAYLOAD`]) ends
//!   the connection without a byte of it being read.
//! - **Direction is in the kind byte.** Requests are below `0x80`, replies at
//!   or above it, so neither side can be handed the other's message.
//! - **A kind nobody knows ends the connection.** There is no "skip it": a
//!   peer that says something this side does not understand is not a peer to
//!   keep listening to.
//!
//! Nothing here panics on any input.

use std::io::{Read, Write};

/// First byte of every frame in both directions; garbage from something that
/// connected by accident is told apart from a request by it, nothing more.
pub const HOST_CHANNEL_MAGIC: u8 = b'S';

/// Bytes before a frame's payload: magic, kind and the payload's length.
const HEADER_LEN: usize = 6;

/// The largest request payload, in bytes: one label and one chat line.
pub const MAX_REQUEST_PAYLOAD: usize = 1 + MAX_LABEL_BYTES + MAX_CHAT_BYTES;

/// The largest reply payload, in bytes: one snapshot of the host's sessions
/// or one chat transcript, as JSON.
///
/// A mebibyte is far more than either: a session row is a few hundred bytes
/// and the host admits a handful of guests; a transcript is bounded by the
/// actor's own history. A reply over it is a reply not sent, never one sent
/// truncated.
pub const MAX_REPLY_PAYLOAD: usize = 1024 * 1024;

/// The longest peer label, in bytes. Labels are the actor's own short
/// pseudonyms; anything longer is not one.
pub const MAX_LABEL_BYTES: usize = 64;

/// The longest chat line, in bytes.
///
/// The same bound as `lumepeer_core::constants::CHAT_MAX_BYTES`, kept as a
/// literal for the reason `agent_protocol.rs` keeps its own: this crate does
/// not depend on `lumepeer-core`. The desktop crate, which links both, checks
/// the two agree.
pub const MAX_CHAT_BYTES: usize = 4_096;

/// The longest grant name, in bytes (`secure_desktop_input` is the longest).
const MAX_GRANT_BYTES: usize = 32;

/// Kind byte of [`Request::Snapshot`].
const KIND_SNAPSHOT: u8 = 0x01;
/// Kind byte of [`Request::Transcript`].
const KIND_TRANSCRIPT: u8 = 0x02;
/// Kind byte of [`Request::MarkChatRead`].
const KIND_MARK_CHAT_READ: u8 = 0x03;
/// Kind byte of [`Request::EndSession`].
const KIND_END_SESSION: u8 = 0x10;
/// Kind byte of [`Request::LowerGrant`].
const KIND_LOWER_GRANT: u8 = 0x11;
/// Kind byte of [`Request::RefusePending`].
const KIND_REFUSE_PENDING: u8 = 0x12;
/// Kind byte of [`Request::HostingOff`].
const KIND_HOSTING_OFF: u8 = 0x13;
/// Kind byte of [`Request::SendChat`].
const KIND_SEND_CHAT: u8 = 0x14;
/// Kind byte of [`Request::AskToWiden`].
const KIND_ASK_TO_WIDEN: u8 = 0x30;
/// Kind byte of [`Request::UnattendedOff`].
const KIND_UNATTENDED_OFF: u8 = 0x15;

/// Kind byte of [`Request::Recordings`] (pack 06; numbered apart from the
/// other blocks so packs that add requests in parallel do not collide).
const KIND_RECORDINGS: u8 = 0x20;
/// Kind byte of [`Request::ExportRecording`].
const KIND_EXPORT_RECORDING: u8 = 0x21;

/// The longest recording name, in bytes: `session-<unix secs>-<label>.lmrc`
/// with room to spare. The session host checks the name itself; this only
/// bounds what is read.
pub const MAX_RECORDING_NAME_BYTES: usize = 128;
/// Kind byte of [`Request::GuestStores`].
const KIND_GUEST_STORES: u8 = 0x04;
/// Kind byte of [`Request::GuestStoresTaken`].
const KIND_GUEST_STORES_TAKEN: u8 = 0x16;
/// Kind byte of [`Request::AcceptAfterSignInOff`] (pack 09).
const KIND_ACCEPT_AFTER_SIGN_IN_OFF: u8 = 0x17;

/// Kind byte of [`Request::InstallUpdate`].
const KIND_INSTALL_UPDATE: u8 = 0x40;

/// Kind byte of [`Request::CurrentInvite`] (ADR 0170).
const KIND_CURRENT_INVITE: u8 = 0x05;
/// Kind byte of [`Request::Invite`] (ADR 0170).
const KIND_INVITE: u8 = 0x50;
/// Kind byte of [`Request::License`] (ADR 0173).
const KIND_LICENSE: u8 = 0x60;
/// Longest license proof [`Request::License`] carries: a token and a
/// delegation (`lumepeer_core::license::MAX_PROOF_LEN`, which this crate
/// cannot import; a test in the desktop app holds the two equal).
pub const MAX_LICENSE_PROOF_BYTES: usize = 254;

/// Kind byte of [`Reply::Snapshot`].
const KIND_REPLY_SNAPSHOT: u8 = 0x81;
/// Kind byte of [`Reply::Transcript`].
const KIND_REPLY_TRANSCRIPT: u8 = 0x82;
/// Kind byte of [`Reply::Done`].
const KIND_REPLY_DONE: u8 = 0x83;
/// Kind byte of [`Reply::Refused`].
const KIND_REPLY_REFUSED: u8 = 0x84;
/// Kind byte of [`Reply::GuestStores`].
const KIND_REPLY_GUEST_STORES: u8 = 0x85;

/// Kind byte of [`Reply::Recordings`].
const KIND_REPLY_RECORDINGS: u8 = 0xA0;
/// Kind byte of [`Reply::Exported`].
const KIND_REPLY_EXPORTED: u8 = 0xA1;

/// Kind byte of [`Reply::Invite`].
const KIND_REPLY_INVITE: u8 = 0xB0;

/// The bit that separates the two directions.
const REPLY_KIND_FLOOR: u8 = 0x80;

/// Everything the client may ask of the session host.
///
/// The whole list. Each is read, narrowing or a chat line — see
/// [`Request::effect`]. Peers are named by the label the host's own snapshot
/// gave them, never by a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The host's sessions as they stand, as JSON the desktop crate defines.
    Snapshot,
    /// The chat with `peer`, as JSON.
    Transcript {
        /// The session's label.
        peer: String,
    },
    /// The chat with `peer` has been read here.
    MarkChatRead {
        /// The session's label.
        peer: String,
    },
    /// End `peer`'s session.
    EndSession {
        /// The session's label.
        peer: String,
    },
    /// Turn `grant` off for `peer`'s session. There is no "on": the field
    /// that would say so does not exist.
    LowerGrant {
        /// The session's label.
        peer: String,
        /// The grant's name, as `lumepeer_core::consent::IndependentGrant`
        /// spells it; the session host parses it into that closed enum and
        /// refuses a name it does not know.
        grant: String,
    },
    /// Say no to `peer`'s pending request.
    RefusePending {
        /// The request's label.
        peer: String,
    },
    /// End every session, and stop counting this connection as a reason to
    /// listen (ADR 0169 §1).
    HostingOff,
    /// Send `text` to `peer` in the session's chat.
    SendChat {
        /// The session's label.
        peer: String,
        /// The line.
        text: String,
    },
    /// Install the update the host found, now (ADR 0169 §8). It carries
    /// nothing: no path, no URL, no version — the host checks the channel
    /// itself and installs only what verifies against the key it was built
    /// with.
    InstallUpdate,
    /// The person's own guest stores still in the admin tree — the hosts
    /// they remembered and the passwords remembered for those hosts — as
    /// JSON, so their client can keep them in the profile (ADR 0169 §3).
    ///
    /// A read of the person's own data about other machines: nothing in it
    /// lets anybody into this one.
    GuestStores,
    /// The client has kept what [`Request::GuestStores`] gave it on this
    /// connection: take it out of the admin tree. The host's own stores —
    /// identity, device password, trusted devices, invite, audit — are not
    /// touched (ADR 0169 §3).
    GuestStoresTaken,
    /// The recordings the host has written, as JSON (ADR 0169 §6).
    Recordings,
    /// Export the host's recording `name` into the person's own profile, as
    /// them (ADR 0169 §6). It reads the host's own file and hands the person
    /// a copy; the caller names a recording, never a path, and where the copy
    /// is written is the host's choice.
    ExportRecording {
        /// The recording's file name, as [`Self::Recordings`] reported it.
        name: String,
    },
    /// Turn unattended access off: forget the device password and its second
    /// factor (ADR 0169 §4, §5). The way back on is the elevated
    /// `--access-settings` window; there is no request here that turns it on
    /// or sets a password.
    UnattendedOff,
    /// Stop accepting connections from sign-in on: from now the host listens
    /// only while a client of the person's is attached (ADR 0169 §9). There
    /// is no "on" here; that is the elevated `--access-settings` window's.
    AcceptAfterSignInOff,
    /// Put the session host's own dialog in front of the person at this
    /// machine, asking whether `peer`'s session may have `widening`
    /// (pack 04, ADR 0169 §5).
    ///
    /// Grants nothing. The answer is the person's, given in a window this
    /// channel's callers cannot press, and an answer that is not a yes —
    /// a no, a closed window, nobody there — leaves the session as it was.
    AskToWiden {
        /// The session's label.
        peer: String,
        /// What the person is asked about.
        widening: Widening,
    },
    /// The invite code the host is living with, as JSON, or `null` when it
    /// has none (ADR 0170). Never issues one (ADR 0062).
    CurrentInvite,
    /// The code a guest dials this host with, as JSON (ADR 0170): the live
    /// one, issued first if there is none — or, with `renew`, a new one that
    /// retires every code handed out before it.
    ///
    /// Admits nobody: a guest who arrives with it meets the session host's
    /// own consent dialog (ADR 0169 §5). The code is always for view only;
    /// there is no field here that names a role.
    Invite {
        /// Retire every earlier code and issue a new one.
        renew: bool,
    },
    /// The client's paid license, delegated by the client to this host's own
    /// identity, or nothing when the client holds none any more (ADR 0173).
    ///
    /// The host honours it only after checking it itself with no network —
    /// the broker's signature, its plan, its age, and that the client's own
    /// key handed it to this host — and keeps it for the logon screen. An
    /// honoured one stops the free plan's day counting; nothing else.
    License {
        /// A token and its delegation; empty for none.
        proof: Vec<u8>,
    },
}

/// What a running session's host can be asked to give it, in the session
/// host's own dialog (ADR 0169 §5). The whole list, closed: one byte each on
/// the wire, and a byte that is not one of them ends the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widening {
    /// The keyboard and mouse: view only becomes full control.
    Control,
    /// Answering administrator prompts and the lock screen (ADR 0057 §4).
    SecureDesktopInput,
    /// Saving the guest's device as a trusted one (ADR 0120).
    TrustDevice,
}

/// Wire byte of [`Widening::Control`].
const WIDENING_CONTROL: u8 = 1;
/// Wire byte of [`Widening::SecureDesktopInput`].
const WIDENING_SECURE_DESKTOP_INPUT: u8 = 2;
/// Wire byte of [`Widening::TrustDevice`].
const WIDENING_TRUST_DEVICE: u8 = 3;

impl Widening {
    const fn to_byte(self) -> u8 {
        match self {
            Self::Control => WIDENING_CONTROL,
            Self::SecureDesktopInput => WIDENING_SECURE_DESKTOP_INPUT,
            Self::TrustDevice => WIDENING_TRUST_DEVICE,
        }
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            WIDENING_CONTROL => Some(Self::Control),
            WIDENING_SECURE_DESKTOP_INPUT => Some(Self::SecureDesktopInput),
            WIDENING_TRUST_DEVICE => Some(Self::TrustDevice),
            _ => None,
        }
    }
}

/// What a request does to the host — and the whole list of what one may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Reads the host's state, or marks what was read.
    Reads,
    /// Takes something away from a guest, or from the host's reach.
    Narrows,
    /// Puts a line of chat in front of a guest already admitted.
    Says,
    /// Puts a question in front of the person at this machine, in a window
    /// only they can answer; changes nothing until they do (pack 04).
    Asks,
    /// Has the host install the update it found and verified itself
    /// (ADR 0169 §8). Admits nobody and raises nothing: the caller chooses
    /// no package, and what it costs a guest is the restart every update is.
    Updates,
    /// Hands out the code a guest dials this host with (ADR 0170). Admits
    /// nobody and raises nothing: whoever arrives with it meets the session
    /// host's own consent dialog, and the code is for view only.
    Invites,
    /// Shows the host a license it checks itself (ADR 0173). Admits nobody
    /// and raises no grant: an honoured one only stops the free plan's day.
    Licenses,
}

impl Request {
    /// What this request does to the host.
    ///
    /// Matched without a catch-all on purpose: a new request does not compile
    /// until somebody has said which of the three it is, and none of the three
    /// widens anything.
    #[must_use]
    pub const fn effect(&self) -> Effect {
        match self {
            // The guest stores are the person's own data, read out once
            // (ADR 0169 §3)...
            Self::Snapshot
            | Self::Transcript { .. }
            | Self::MarkChatRead { .. }
            | Self::Recordings
            | Self::ExportRecording { .. }
            | Self::CurrentInvite
            | Self::GuestStores => Effect::Reads,
            // ...then taken out of the host's tree: out of its reach, never
            // into it.
            Self::EndSession { .. }
            | Self::LowerGrant { .. }
            | Self::RefusePending { .. }
            | Self::HostingOff
            | Self::UnattendedOff
            | Self::AcceptAfterSignInOff
            | Self::GuestStoresTaken => Effect::Narrows,
            Self::SendChat { .. } => Effect::Says,
            Self::AskToWiden { .. } => Effect::Asks,
            Self::InstallUpdate => Effect::Updates,
            Self::Invite { .. } => Effect::Invites,
            Self::License { .. } => Effect::Licenses,
        }
    }
}

/// Everything the session host may answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// [`Request::Snapshot`]'s answer.
    Snapshot(Vec<u8>),
    /// [`Request::Transcript`]'s answer.
    Transcript(Vec<u8>),
    /// The request was carried out.
    Done,
    /// The request was understood and not carried out: no such session, a
    /// grant that is not one, an actor that said no.
    Refused,
    /// [`Request::Recordings`]'s answer.
    Recordings(Vec<u8>),
    /// [`Request::ExportRecording`]'s answer: what was written, as JSON.
    Exported(Vec<u8>),
    /// [`Request::GuestStores`]'s answer.
    GuestStores(Vec<u8>),
    /// [`Request::CurrentInvite`]'s and [`Request::Invite`]'s answer: the
    /// code and its expiry as JSON, or `null`.
    Invite(Vec<u8>),
}

/// Writes `request` as one frame; whether it went out whole.
pub fn write_request(writer: &mut impl Write, request: &Request) -> bool {
    let (kind, payload) = encode_request(request);
    write_frame(writer, kind, &payload)
}

/// Reads one request; `None` ends the connection — it closed, sent a reply's
/// kind, a kind nobody knows, a length over the bound or a payload that does
/// not parse.
pub fn read_request(reader: &mut impl Read) -> Option<Request> {
    let (kind, payload) = read_frame(reader, MAX_REQUEST_PAYLOAD)?;
    if kind >= REPLY_KIND_FLOOR {
        return None;
    }
    decode_request(kind, &payload)
}

/// Writes `reply` as one frame; whether it went out whole. A reply over
/// [`MAX_REPLY_PAYLOAD`] is not written at all.
pub fn write_reply(writer: &mut impl Write, reply: &Reply) -> bool {
    let (kind, payload): (u8, &[u8]) = match reply {
        Reply::Snapshot(json) => (KIND_REPLY_SNAPSHOT, json),
        Reply::Transcript(json) => (KIND_REPLY_TRANSCRIPT, json),
        Reply::Done => (KIND_REPLY_DONE, &[]),
        Reply::Refused => (KIND_REPLY_REFUSED, &[]),
        Reply::Recordings(json) => (KIND_REPLY_RECORDINGS, json),
        Reply::Exported(json) => (KIND_REPLY_EXPORTED, json),
        Reply::GuestStores(json) => (KIND_REPLY_GUEST_STORES, json),
        Reply::Invite(json) => (KIND_REPLY_INVITE, json),
    };
    payload.len() <= MAX_REPLY_PAYLOAD && write_frame(writer, kind, payload)
}

/// Reads one reply; `None` as [`read_request`]'s.
pub fn read_reply(reader: &mut impl Read) -> Option<Reply> {
    let (kind, payload) = read_frame(reader, MAX_REPLY_PAYLOAD)?;
    match kind {
        KIND_REPLY_SNAPSHOT => Some(Reply::Snapshot(payload)),
        KIND_REPLY_TRANSCRIPT => Some(Reply::Transcript(payload)),
        KIND_REPLY_DONE if payload.is_empty() => Some(Reply::Done),
        KIND_REPLY_REFUSED if payload.is_empty() => Some(Reply::Refused),
        KIND_REPLY_RECORDINGS => Some(Reply::Recordings(payload)),
        KIND_REPLY_EXPORTED => Some(Reply::Exported(payload)),
        KIND_REPLY_GUEST_STORES => Some(Reply::GuestStores(payload)),
        KIND_REPLY_INVITE => Some(Reply::Invite(payload)),
        _ => None,
    }
}

/// One frame's header and payload, with the length checked against `max`
/// before the payload is allocated.
fn read_frame(reader: &mut impl Read, max: usize) -> Option<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header).ok()?;
    let [magic, kind, a, b, c, d] = header;
    if magic != HOST_CHANNEL_MAGIC {
        return None;
    }
    let len = usize::try_from(u32::from_le_bytes([a, b, c, d])).ok()?;
    if len > max {
        return None;
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).ok()?;
    Some((kind, payload))
}

/// Writes one frame and flushes it.
fn write_frame(writer: &mut impl Write, kind: u8, payload: &[u8]) -> bool {
    let Ok(len) = u32::try_from(payload.len()) else {
        return false;
    };
    let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
    frame.push(HOST_CHANNEL_MAGIC);
    frame.push(kind);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(payload);
    writer.write_all(&frame).is_ok() && writer.flush().is_ok()
}

/// A request's kind byte and payload.
fn encode_request(request: &Request) -> (u8, Vec<u8>) {
    match request {
        Request::Snapshot => (KIND_SNAPSHOT, Vec::new()),
        Request::Transcript { peer } => (KIND_TRANSCRIPT, peer.as_bytes().to_vec()),
        Request::MarkChatRead { peer } => (KIND_MARK_CHAT_READ, peer.as_bytes().to_vec()),
        Request::EndSession { peer } => (KIND_END_SESSION, peer.as_bytes().to_vec()),
        Request::LowerGrant { peer, grant } => (KIND_LOWER_GRANT, with_label(peer, grant)),
        Request::RefusePending { peer } => (KIND_REFUSE_PENDING, peer.as_bytes().to_vec()),
        Request::HostingOff => (KIND_HOSTING_OFF, Vec::new()),
        Request::SendChat { peer, text } => (KIND_SEND_CHAT, with_label(peer, text)),
        Request::AskToWiden { peer, widening } => {
            let mut payload = vec![widening.to_byte()];
            payload.extend_from_slice(peer.as_bytes());
            (KIND_ASK_TO_WIDEN, payload)
        }
        Request::UnattendedOff => (KIND_UNATTENDED_OFF, Vec::new()),
        Request::AcceptAfterSignInOff => (KIND_ACCEPT_AFTER_SIGN_IN_OFF, Vec::new()),
        Request::Recordings => (KIND_RECORDINGS, Vec::new()),
        Request::ExportRecording { name } => (KIND_EXPORT_RECORDING, name.as_bytes().to_vec()),
        Request::GuestStores => (KIND_GUEST_STORES, Vec::new()),
        Request::GuestStoresTaken => (KIND_GUEST_STORES_TAKEN, Vec::new()),
        Request::InstallUpdate => (KIND_INSTALL_UPDATE, Vec::new()),
        Request::CurrentInvite => (KIND_CURRENT_INVITE, Vec::new()),
        Request::Invite { renew } => (KIND_INVITE, vec![u8::from(*renew)]),
        Request::License { proof } => (KIND_LICENSE, proof.clone()),
    }
}

/// `label_len:u8 | label | rest`: a label followed by one more string.
fn with_label(peer: &str, rest: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + peer.len() + rest.len());
    payload.push(u8::try_from(peer.len()).unwrap_or(u8::MAX));
    payload.extend_from_slice(peer.as_bytes());
    payload.extend_from_slice(rest.as_bytes());
    payload
}

/// The request a kind byte and payload spell, if they spell one.
fn decode_request(kind: u8, payload: &[u8]) -> Option<Request> {
    match kind {
        KIND_SNAPSHOT => payload.is_empty().then_some(Request::Snapshot),
        KIND_TRANSCRIPT => label(payload).map(|peer| Request::Transcript { peer }),
        KIND_MARK_CHAT_READ => label(payload).map(|peer| Request::MarkChatRead { peer }),
        KIND_END_SESSION => label(payload).map(|peer| Request::EndSession { peer }),
        KIND_LOWER_GRANT => {
            let (peer, grant) = label_and_rest(payload)?;
            let grant_ok = !grant.is_empty()
                && grant.len() <= MAX_GRANT_BYTES
                && grant.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            grant_ok.then_some(Request::LowerGrant { peer, grant })
        }
        KIND_REFUSE_PENDING => label(payload).map(|peer| Request::RefusePending { peer }),
        KIND_HOSTING_OFF => payload.is_empty().then_some(Request::HostingOff),
        KIND_SEND_CHAT => {
            let (peer, text) = label_and_rest(payload)?;
            (!text.is_empty() && text.len() <= MAX_CHAT_BYTES)
                .then_some(Request::SendChat { peer, text })
        }
        KIND_ASK_TO_WIDEN => {
            // `widening:u8 | label`: one closed byte, then the label.
            let (&byte, peer) = payload.split_first()?;
            let widening = Widening::from_byte(byte)?;
            label(peer).map(|peer| Request::AskToWiden { peer, widening })
        }
        KIND_UNATTENDED_OFF => payload.is_empty().then_some(Request::UnattendedOff),
        KIND_ACCEPT_AFTER_SIGN_IN_OFF => {
            payload.is_empty().then_some(Request::AcceptAfterSignInOff)
        }
        KIND_RECORDINGS => payload.is_empty().then_some(Request::Recordings),
        KIND_EXPORT_RECORDING => {
            recording_name(payload).map(|name| Request::ExportRecording { name })
        }
        KIND_GUEST_STORES => payload.is_empty().then_some(Request::GuestStores),
        KIND_GUEST_STORES_TAKEN => payload.is_empty().then_some(Request::GuestStoresTaken),
        KIND_INSTALL_UPDATE => payload.is_empty().then_some(Request::InstallUpdate),
        KIND_CURRENT_INVITE => payload.is_empty().then_some(Request::CurrentInvite),
        // One byte, 0 or 1, and nothing after it: there is no role to send.
        KIND_INVITE => match payload {
            [0] => Some(Request::Invite { renew: false }),
            [1] => Some(Request::Invite { renew: true }),
            _ => None,
        },
        KIND_LICENSE => (payload.len() <= MAX_LICENSE_PROOF_BYTES).then(|| Request::License {
            proof: payload.to_vec(),
        }),
        _ => None,
    }
}

/// `payload` as a label: UTF-8, non-empty, at most [`MAX_LABEL_BYTES`], no
/// control characters.
fn label(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    let ok =
        !text.is_empty() && text.len() <= MAX_LABEL_BYTES && !text.chars().any(char::is_control);
    ok.then(|| text.to_owned())
}

/// `payload` as a recording name: UTF-8, non-empty, at most
/// [`MAX_RECORDING_NAME_BYTES`], no control character and no separator.
fn recording_name(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    let ok = !text.is_empty()
        && text.len() <= MAX_RECORDING_NAME_BYTES
        && !text
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\');
    ok.then(|| text.to_owned())
}

/// A [`with_label`] payload taken apart.
fn label_and_rest(payload: &[u8]) -> Option<(String, String)> {
    let (&len, rest) = payload.split_first()?;
    let len = usize::from(len);
    let peer = label(rest.get(..len)?)?;
    let tail = std::str::from_utf8(rest.get(len..)?).ok()?.to_owned();
    Some((peer, tail))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn every_request() -> Vec<Request> {
        let peer = || "peer-1a2b".to_owned();
        vec![
            Request::Snapshot,
            Request::Transcript { peer: peer() },
            Request::MarkChatRead { peer: peer() },
            Request::EndSession { peer: peer() },
            Request::LowerGrant {
                peer: peer(),
                grant: "clipboard_read".to_owned(),
            },
            Request::RefusePending { peer: peer() },
            Request::HostingOff,
            Request::SendChat {
                peer: peer(),
                text: "привет".to_owned(),
            },
            Request::AskToWiden {
                peer: peer(),
                widening: Widening::Control,
            },
            Request::AskToWiden {
                peer: peer(),
                widening: Widening::SecureDesktopInput,
            },
            Request::AskToWiden {
                peer: peer(),
                widening: Widening::TrustDevice,
            },
            Request::UnattendedOff,
            Request::AcceptAfterSignInOff,
            Request::Recordings,
            Request::ExportRecording {
                name: "session-1-ab12.lmrc".to_owned(),
            },
            Request::GuestStores,
            Request::GuestStoresTaken,
            Request::InstallUpdate,
            Request::CurrentInvite,
            Request::Invite { renew: false },
            Request::Invite { renew: true },
            Request::License { proof: Vec::new() },
            Request::License {
                proof: vec![7; MAX_LICENSE_PROOF_BYTES],
            },
        ]
    }

    /// Every request survives the wire unchanged.
    #[test]
    fn every_request_round_trips() {
        for request in every_request() {
            let mut wire = Vec::new();
            assert!(write_request(&mut wire, &request));
            assert_eq!(read_request(&mut wire.as_slice()), Some(request));
        }
    }

    /// ADR 0169 §4: no request widens anything. `effect` has no catch-all, so
    /// a new request cannot be added without being classified, and the three
    /// classes it can be put in are the only ones there are.
    #[test]
    fn no_request_widens_anything() {
        for request in every_request() {
            let effect = request.effect();
            assert!(
                matches!(
                    effect,
                    Effect::Reads
                        | Effect::Narrows
                        | Effect::Says
                        | Effect::Asks
                        | Effect::Updates
                        | Effect::Invites
                        | Effect::Licenses
                ),
                "{request:?} is {effect:?}"
            );
            // Asking is the one request about a widening, and it only asks.
            assert_eq!(
                effect == Effect::Asks,
                matches!(request, Request::AskToWiden { .. }),
                "{request:?}"
            );
        }
        // And the one request that names a grant can only turn it off: there
        // is no field on the wire that would say "on".
        let mut wire = Vec::new();
        assert!(write_request(
            &mut wire,
            &Request::LowerGrant {
                peer: "p".to_owned(),
                grant: "secure_desktop_input".to_owned()
            }
        ));
        assert_eq!(wire[1], KIND_LOWER_GRANT);
    }

    /// ADR 0169 §5: unattended access can be turned off over the channel and
    /// carries nothing — no password, no role, no "on" — and a payload on it
    /// is not understood.
    #[test]
    fn turning_unattended_access_off_carries_nothing() {
        assert_eq!(Request::UnattendedOff.effect(), Effect::Narrows);
        let mut wire = Vec::new();
        assert!(write_request(&mut wire, &Request::UnattendedOff));
        assert_eq!(wire.len(), HEADER_LEN, "no payload at all");
        assert_eq!(decode_request(KIND_UNATTENDED_OFF, b"password"), None);
    }
    /// ADR 0169 §8: "install now" carries nothing — no path, no URL, no
    /// version — so the caller cannot choose what the host installs; a payload
    /// on it is not a request at all.
    #[test]
    fn install_now_carries_no_package() {
        let mut wire = Vec::new();
        assert!(write_request(&mut wire, &Request::InstallUpdate));
        assert_eq!(wire, [HOST_CHANNEL_MAGIC, KIND_INSTALL_UPDATE, 0, 0, 0, 0]);
        assert_eq!(Request::InstallUpdate.effect(), Effect::Updates);
        for payload in [
            &b"C:\\Users\\me\\evil.exe"[..],
            b"https://example.invalid/x",
            b"0.0.1",
        ] {
            assert_eq!(decode_request(KIND_INSTALL_UPDATE, payload), None);
        }
    }

    /// Every reply survives the wire unchanged.
    #[test]
    fn every_reply_round_trips() {
        for reply in [
            Reply::Snapshot(br#"{"sessions":[]}"#.to_vec()),
            Reply::Transcript(b"[]".to_vec()),
            Reply::Done,
            Reply::Refused,
            Reply::Recordings(b"[]".to_vec()),
            Reply::Exported(br#"{"dir":"x"}"#.to_vec()),
            Reply::GuestStores(br#"{"hosts":[],"passwords":[]}"#.to_vec()),
            Reply::Invite(br#"{"code":"x","expires_at":1}"#.to_vec()),
            Reply::Invite(b"null".to_vec()),
        ] {
            let mut wire = Vec::new();
            assert!(write_reply(&mut wire, &reply));
            assert_eq!(read_reply(&mut wire.as_slice()), Some(reply));
        }
    }

    /// A length over the bound ends the read before anything is allocated
    /// for it, and the payload is never looked at.
    #[test]
    fn a_length_over_the_bound_is_refused_before_it_is_read() {
        let too_long = u32::try_from(MAX_REQUEST_PAYLOAD + 1).unwrap();
        let mut wire = vec![HOST_CHANNEL_MAGIC, KIND_SEND_CHAT];
        wire.extend_from_slice(&too_long.to_le_bytes());
        assert_eq!(read_request(&mut wire.as_slice()), None);

        let mut wire = vec![HOST_CHANNEL_MAGIC, KIND_REPLY_SNAPSHOT];
        wire.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read_reply(&mut wire.as_slice()), None);
    }

    /// A kind nobody knows, a reply sent as a request, a request sent as a
    /// reply, the wrong magic, a truncated frame: each ends the connection.
    #[test]
    fn anything_not_understood_ends_the_connection() {
        let frame = |magic: u8, kind: u8, payload: &[u8]| {
            let mut wire = vec![magic, kind];
            wire.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
            wire.extend_from_slice(payload);
            wire
        };
        assert_eq!(read_request(&mut frame(b'S', 0x7f, &[]).as_slice()), None);
        assert_eq!(
            read_request(&mut frame(b'S', KIND_REPLY_DONE, &[]).as_slice()),
            None
        );
        assert_eq!(
            read_reply(&mut frame(b'S', KIND_SNAPSHOT, &[]).as_slice()),
            None
        );
        assert_eq!(
            read_request(&mut frame(b'A', KIND_SNAPSHOT, &[]).as_slice()),
            None
        );
        assert_eq!(
            read_request(&mut [HOST_CHANNEL_MAGIC, KIND_SNAPSHOT, 0].as_slice()),
            None
        );
        assert_eq!(
            read_request(&mut frame(b'S', KIND_SNAPSHOT, b"x").as_slice()),
            None,
            "a request with no payload carries none"
        );
    }

    /// Labels, grant names and chat lines are bounded and plain.
    #[test]
    fn fields_are_bounded_and_plain() {
        let long = "p".repeat(MAX_LABEL_BYTES + 1);
        assert_eq!(decode_request(KIND_END_SESSION, long.as_bytes()), None);
        assert_eq!(decode_request(KIND_END_SESSION, b""), None);
        assert_eq!(decode_request(KIND_END_SESSION, b"peer\n"), None);
        assert_eq!(decode_request(KIND_END_SESSION, &[0xff, 0xfe]), None);
        assert_eq!(
            decode_request(KIND_LOWER_GRANT, &with_label("p", "Clipboard-Read")),
            None,
            "a grant name is a snake_case word"
        );
        assert_eq!(decode_request(KIND_LOWER_GRANT, &with_label("p", "")), None);
        assert_eq!(decode_request(KIND_SEND_CHAT, &with_label("p", "")), None);
        let chat = "x".repeat(MAX_CHAT_BYTES + 1);
        assert_eq!(
            decode_request(KIND_SEND_CHAT, &with_label("p", &chat)),
            None
        );
        assert_eq!(
            decode_request(KIND_SEND_CHAT, &[9, b'p']),
            None,
            "a label longer than the payload"
        );
    }

    /// Pack 04: asking to widen carries what to ask about and whose session —
    /// one closed byte and a label — and nothing that could say "yes". A
    /// widening nobody knows, or a label that is not one, ends the connection.
    #[test]
    fn an_ask_to_widen_carries_no_answer() {
        let mut wire = Vec::new();
        assert!(write_request(
            &mut wire,
            &Request::AskToWiden {
                peer: "p".to_owned(),
                widening: Widening::SecureDesktopInput
            }
        ));
        assert_eq!(
            wire[HEADER_LEN..],
            [WIDENING_SECURE_DESKTOP_INPUT, b'p'],
            "the byte that names it, then the label — the whole payload"
        );
        assert_eq!(decode_request(KIND_ASK_TO_WIDEN, &[0, b'p']), None);
        assert_eq!(decode_request(KIND_ASK_TO_WIDEN, &[4, b'p']), None);
        assert_eq!(
            decode_request(KIND_ASK_TO_WIDEN, &[WIDENING_CONTROL]),
            None,
            "no label"
        );
        assert_eq!(
            decode_request(KIND_ASK_TO_WIDEN, &[WIDENING_CONTROL, b'p', b'\n']),
            None
        );
    }
    /// A recording is named, never pathed: a separator, a control character,
    /// nothing, or too long a name ends the connection.
    #[test]
    fn a_recording_is_named_and_never_pathed() {
        for bad in [
            &br"..\..\x.lmrc"[..],
            b"a/b.lmrc",
            b"",
            b"x\n.lmrc",
            &[0xff, 0xfe],
        ] {
            assert_eq!(decode_request(KIND_EXPORT_RECORDING, bad), None, "{bad:?}");
        }
        let long = "x".repeat(MAX_RECORDING_NAME_BYTES + 1);
        assert_eq!(decode_request(KIND_EXPORT_RECORDING, long.as_bytes()), None);
    }

    /// The largest legitimate request fits under the request bound.
    #[test]
    fn the_largest_chat_line_fits() {
        let request = Request::SendChat {
            peer: "p".repeat(MAX_LABEL_BYTES),
            text: "x".repeat(MAX_CHAT_BYTES),
        };
        let mut wire = Vec::new();
        assert!(write_request(&mut wire, &request));
        assert_eq!(read_request(&mut wire.as_slice()), Some(request));
    }

    /// Pack 07: the guest-store requests carry nothing a caller could steer
    /// them with — no host, no entry, no path — and are a read and a
    /// letting-go, never anything that widens.
    #[test]
    fn the_guest_store_requests_carry_nothing() {
        assert_eq!(decode_request(KIND_GUEST_STORES, b"x"), None);
        assert_eq!(decode_request(KIND_GUEST_STORES_TAKEN, b"x"), None);
        assert_eq!(Request::GuestStores.effect(), Effect::Reads);
        assert_eq!(Request::GuestStoresTaken.effect(), Effect::Narrows);
    }

    /// ADR 0170: an invite request carries one byte — renew or not — and no
    /// role, so a caller cannot ask for a code that lets a guest ask for more
    /// than view only. Reading the live code carries nothing at all.
    #[test]
    fn an_invite_names_no_role() {
        let mut wire = Vec::new();
        assert!(write_request(&mut wire, &Request::Invite { renew: true }));
        assert_eq!(wire, [HOST_CHANNEL_MAGIC, KIND_INVITE, 1, 0, 0, 0, 1]);
        for payload in [&b""[..], &[2], &[0, 0], b"full_control"] {
            assert_eq!(decode_request(KIND_INVITE, payload), None, "{payload:?}");
        }
        assert_eq!(decode_request(KIND_CURRENT_INVITE, b"x"), None);
        assert_eq!(Request::Invite { renew: false }.effect(), Effect::Invites);
        assert_eq!(Request::CurrentInvite.effect(), Effect::Reads);
    }

    /// ADR 0173: a license proof rides the channel up to its bound, and one
    /// byte past it is not a request at all.
    #[test]
    fn a_license_proof_is_bounded() {
        assert_eq!(
            Request::License { proof: Vec::new() }.effect(),
            Effect::Licenses
        );
        assert!(decode_request(KIND_LICENSE, &[1; MAX_LICENSE_PROOF_BYTES]).is_some());
        assert_eq!(
            decode_request(KIND_LICENSE, &[1; MAX_LICENSE_PROOF_BYTES + 1]),
            None
        );
    }
}
