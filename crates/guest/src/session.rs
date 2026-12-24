//! One guest's session with one host, for a front end that is not the desktop
//! application (design doc §4.1, §9, §10; ADR 0201).
//!
//! [`join`] takes an invite and hands back three ends: a [`Session`] to act
//! through, the [`Event`]s the host causes, and the [`Media`] it sends. A
//! dropped link is dialed again and the session resumed while the host still
//! keeps it, without the front end doing anything.
//!
//! The desktop application drives its sessions from the actor in
//! `lumepeer-runtime`, which also hosts, and shares the modules around this
//! one.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use iroh::EndpointAddr;
use lumepeer_core::clipboard::ClipboardSync;
use lumepeer_core::clock::{Duration, Instant};
use lumepeer_core::consent::Role;
use lumepeer_core::constants::{
    CONNECT_ATTEMPT_TIMEOUT_SECS, DIAL_ATTEMPTS, DIAL_RETRY_BACKOFF_JITTER_MS,
    DIAL_RETRY_BACKOFF_MS, MEDIA_REDIAL_BACKOFF_MS, PING_INTERVAL_SECS, RECONNECT_WINDOW_SECS,
    RESTART_CLOSE_FLUSH_MS, RESUME_ATTEMPT_TIMEOUT_SECS, RESUME_RETRY_SECS,
};
use lumepeer_core::media::{AudioChunk, EncodedFrame};
use lumepeer_core::protocol::{
    Direction, FEATURE_CLIPBOARD_FILES, FEATURE_FILE_TRANSFER, FEATURE_MEDIA_UNAVAILABLE,
    FEATURE_RECEIVER_REPORT, FEATURE_SESSION_GRANTS, FEATURE_UNATTENDED, FEATURE_UNATTENDED_PROOF,
    InputEventPayload, MessageKind, ProofKdf, UnattendedRejection,
};
use lumepeer_core::unattended::answer_proof;
use lumepeer_core::{NodeId, chat, clipboard};
use lumepeer_net::connection::{
    CLOSE_BACKLOG, CLOSE_NORMAL, CLOSE_RESTARTING, CLOSE_RESUME_REFUSED,
};
use lumepeer_net::error::close_code;
use lumepeer_net::file_transfer::safe_file_name;
use lumepeer_net::media::{MEDIA_PAYLOAD_HEADER_BYTES, decode_media_payload};
use lumepeer_net::{
    ALPN_MEDIA, ControlConnection, ControlReader, ControlWriter, InviteTicket, NetError,
    PeerConnection, PeerEndpoint, accept_audio_media_stream, accept_media_stream,
    decode_audio_payload, guest_resume_handshake,
};
use n0_future::task::AbortOnDropHandle;
use rand::RngExt as _;
use tokio::sync::{mpsc, watch};

use crate::files::{FileSink, FileSource, Files, Moved, Outcome, Transfer};
use crate::picture::{Arrival, PictureCadence, PictureSource, spawn_frame_acks};
use crate::reception::{MediaReport, ReceptionWindow, RttTracker};
#[cfg(not(target_family = "wasm"))]
use crate::route::Direct;
use crate::route::{Route, first_answer};

/// First protocol minor whose host reads a `ReceiverReport` (ADR 0037).
const RECEIVER_REPORT_MINOR: u16 = 6;
/// First protocol minor whose host honours a resume claim (ADR 0089).
const SESSION_RESUME_MINOR: u16 = 18;

/// Messages waiting for the control stream before the link is given up as
/// stalled, as on the desktop (ADR 0180).
const CONTROL_QUEUE_MESSAGES: usize = 1024;
/// Events and commands waiting for the side that reads them.
const EVENT_QUEUE: usize = 256;
/// Frames waiting for the front end's decoder. Short: while it is full no
/// frame is acknowledged, and the host slows down to what the front end
/// decodes (ADR 0139).
const PICTURE_QUEUE: usize = 4;
/// Opus packets waiting for the front end's decoder; at 20 ms each, more is
/// delay nobody wants to hear.
const AUDIO_QUEUE: usize = 16;

/// What this guest calls its host in the logs, which name no peer (§15).
const HOST_TAG: &str = "host";

/// What a session starts from.
#[derive(Debug)]
pub struct Join {
    /// This guest's own endpoint, bound with its key.
    pub endpoint: PeerEndpoint,
    /// The direct transport, dialed beside the endpoint where the invite
    /// offers it: the only way to a host whose network lets no relay
    /// through (ADR 0208).
    #[cfg(not(target_family = "wasm"))]
    pub direct: Option<Direct>,
    /// The invite, as a code or as either link that carries one.
    pub invite: String,
    /// `FEATURE_*` strings for what the front end handles itself: the codecs
    /// it decodes, a cursor it draws, folders it browses. What is needed for
    /// everything in this module is added here.
    pub features: Vec<String>,
    /// Whether to take the picture as datagrams where the host offers it
    /// (ADR 0189).
    pub datagrams: bool,
    /// Whether this guest had a session with this very host before. Only then
    /// may a host built before ADR 0123 be sent the device password itself.
    pub known_host: bool,
}

/// What the host caused. The front end reads these as they come: a session
/// waits for a reader that stopped.
#[derive(Debug)]
pub enum Event {
    /// The host answered and is deciding; messages newer than this minor are
    /// ones it cannot read. Again after every reconnect.
    Reached {
        /// The host's protocol minor.
        minor: u16,
    },
    /// The host let this guest in, or changed what it may do. Again after a
    /// session resumed.
    Granted(Role),
    /// Nobody is at the host: it wants its device password.
    PasswordAsked {
        /// Whether a one-time code goes with it.
        code_required: bool,
    },
    /// The host refused what was typed. Unless it said it cannot decide at
    /// all, [`Session::password`] tries again.
    PasswordRefused(UnattendedRejection),
    /// The password was not sent: this host can only take it in the clear,
    /// and this guest has never met it (ADR 0123).
    PasswordWithheld,
    /// The host wrote something.
    Chat(String),
    /// The host's clipboard changed.
    Clipboard(String),
    /// The host offers a file; [`Session::answer_file`] answers the oldest.
    FileOffered {
        /// A plain file name, checked.
        name: String,
        /// Its size in bytes.
        size: u64,
    },
    /// A file moved on.
    FileProgress {
        /// Which file.
        transfer: Transfer,
        /// Bytes that are with their receiver.
        moved: u64,
    },
    /// A file is over.
    FileEnded {
        /// Which file.
        transfer: Transfer,
        /// Whether it arrived whole and checked.
        completed: bool,
    },
    /// The link is gone and is being dialed again.
    Reconnecting,
    /// Anything else the host says, for the front end that asked for it.
    Message(MessageKind),
    /// The session is over; nothing follows.
    Ended(End),
}

/// Why a session is over.
#[derive(Debug)]
pub enum End {
    /// [`Session::leave`], or every [`Session`] was dropped.
    Left,
    /// The host said no.
    Denied,
    /// The host ended a session it had granted.
    Revoked,
    /// The host turned the connection itself away.
    Refused(NetError),
    /// The host could not be reached, or not again.
    Lost(NetError),
}

/// The host's picture and sound, still encoded.
#[derive(Debug)]
pub struct Media {
    /// The picture.
    pub picture: mpsc::Receiver<Picture>,
    /// The sound: Opus packets. An empty one stands for a packet that was
    /// lost.
    pub audio: mpsc::Receiver<AudioChunk>,
}

/// What a front end's decoder is handed next.
#[derive(Debug)]
pub enum Picture {
    /// A stream begins that refers to nothing before it: drop the decoder's
    /// state and wait for an intra frame.
    Restarted,
    /// One frame.
    Frame(EncodedFrame),
}

/// Why a session did not take something.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The session is over.
    #[error("the session is over")]
    Over,
    /// The content is outside what the protocol carries, or a message this
    /// session keeps to itself.
    #[error("the session does not carry this")]
    NotCarried,
}

enum Command {
    Send(MessageKind),
    Clipboard(String),
    Password {
        password: String,
        code: Option<String>,
    },
    OfferFile {
        id: u64,
        name: String,
        size: u64,
        hash: [u8; 32],
        source: Box<dyn FileSource>,
    },
    AnswerFile(Option<Box<dyn FileSink>>),
    CancelFile(Transfer),
    Leave,
}

impl std::fmt::Debug for Command {
    /// Without the content: it is a password, a clipboard or keystrokes (§15).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Command")
    }
}

/// The guest's hands in a session. Clones act on the same one.
#[derive(Debug, Clone)]
pub struct Session {
    commands: mpsc::Sender<Command>,
    host: NodeId,
    next_file: Arc<AtomicU64>,
}

impl Session {
    /// The host this session is with.
    #[must_use]
    pub const fn host(&self) -> NodeId {
        self.host
    }

    /// Moves the pointer, presses a key.
    ///
    /// # Errors
    /// [`SessionError::Over`].
    pub async fn input(&self, event: InputEventPayload) -> Result<(), SessionError> {
        self.command(Command::Send(MessageKind::InputEvent(event)))
            .await
    }

    /// Writes to the person at the host.
    ///
    /// # Errors
    /// [`SessionError::NotCarried`] for a text the protocol does not allow,
    /// [`SessionError::Over`].
    pub async fn chat(&self, text: String) -> Result<(), SessionError> {
        chat::validate_text(&text).map_err(|_| SessionError::NotCarried)?;
        self.command(Command::Send(MessageKind::Chat { text }))
            .await
    }

    /// Says what this guest's clipboard holds now. The echo of a clipboard
    /// the host just sent is not sent back.
    ///
    /// # Errors
    /// [`SessionError::NotCarried`] for a text the protocol does not allow,
    /// [`SessionError::Over`].
    pub async fn clipboard(&self, text: String) -> Result<(), SessionError> {
        clipboard::validate_payload(text.as_bytes()).map_err(|_| SessionError::NotCarried)?;
        self.command(Command::Clipboard(text)).await
    }

    /// Answers [`Event::PasswordAsked`]. The password is proved to the host
    /// rather than sent to it (ADR 0123).
    ///
    /// # Errors
    /// [`SessionError::Over`].
    pub async fn password(
        &self,
        password: String,
        code: Option<String>,
    ) -> Result<(), SessionError> {
        self.command(Command::Password { password, code }).await
    }

    /// Asks for an intra frame: the decoder has nothing to decode against.
    ///
    /// # Errors
    /// [`SessionError::Over`].
    pub async fn keyframe(&self) -> Result<(), SessionError> {
        self.command(Command::Send(MessageKind::KeyframeRequest))
            .await
    }

    /// Offers the host a file whose BLAKE3 hash is `hash`
    /// ([`crate::files::hash_source`]), and returns what its events will name
    /// it by.
    ///
    /// # Errors
    /// [`SessionError::NotCarried`] for a name that is not a plain file name,
    /// [`SessionError::Over`].
    pub async fn offer_file(
        &self,
        name: String,
        size: u64,
        hash: [u8; 32],
        source: Box<dyn FileSource>,
    ) -> Result<Transfer, SessionError> {
        if safe_file_name(&name).as_deref() != Some(name.as_str()) {
            return Err(SessionError::NotCarried);
        }
        let id = self.next_file.fetch_add(1, Ordering::Relaxed);
        self.command(Command::OfferFile {
            id,
            name,
            size,
            hash,
            source,
        })
        .await?;
        Ok(Transfer {
            id,
            incoming: false,
        })
    }

    /// Answers the oldest [`Event::FileOffered`]: with where the file goes,
    /// or with `None` to decline it.
    ///
    /// # Errors
    /// [`SessionError::Over`].
    pub async fn answer_file(&self, sink: Option<Box<dyn FileSink>>) -> Result<(), SessionError> {
        self.command(Command::AnswerFile(sink)).await
    }

    /// Stops a file on its way.
    ///
    /// # Errors
    /// [`SessionError::Over`].
    pub async fn cancel_file(&self, transfer: Transfer) -> Result<(), SessionError> {
        self.command(Command::CancelFile(transfer)).await
    }

    /// Asks the host for anything else. The caller checks the minor of
    /// [`Event::Reached`] first: a host closes on a message it cannot read.
    ///
    /// # Errors
    /// [`SessionError::NotCarried`] for a message a host sends, or one this
    /// session sends itself; [`SessionError::Over`].
    pub async fn send(&self, kind: MessageKind) -> Result<(), SessionError> {
        let ours = matches!(
            kind,
            MessageKind::Hello { .. }
                | MessageKind::ResumeHello { .. }
                | MessageKind::Ping(_)
                | MessageKind::Pong(_)
                | MessageKind::Chat { .. }
                | MessageKind::ClipboardSync { .. }
                | MessageKind::UnattendedAuth { .. }
                | MessageKind::UnattendedProof { .. }
                | MessageKind::FileOffer { .. }
                | MessageKind::FileAccept(_)
                | MessageKind::ClipboardFileOffer { .. }
                | MessageKind::ClipboardFileAccept(_)
                | MessageKind::FileTransferStart { .. }
                | MessageKind::FileChunkAck { .. }
                | MessageKind::FileAbort { .. }
        );
        if ours || kind.direction() == Some(Direction::HostToGuest) {
            return Err(SessionError::NotCarried);
        }
        self.command(Command::Send(kind)).await
    }

    /// Ends the session: the host forgets it instead of waiting for this
    /// guest to come back.
    pub async fn leave(&self) {
        let _ = self.command(Command::Leave).await;
    }

    async fn command(&self, command: Command) -> Result<(), SessionError> {
        self.commands
            .send(command)
            .await
            .map_err(|_| SessionError::Over)
    }
}

/// Starts a session with the host an invite names.
///
/// Returns at once: whether the host answers, and what it decides, comes as
/// [`Event`]s.
///
/// # Errors
/// [`NetError::MalformedTicket`] or [`NetError::InvalidTicket`] for an invite
/// that does not decode or was not written by the host it names.
pub fn join(join: Join) -> Result<(Session, mpsc::Receiver<Event>, Media), NetError> {
    let ticket = InviteTicket::from_code(&join.invite)?;
    let addr = ticket.verify_issuer()?;
    let proof = ticket.to_proof()?;
    let mut features: Vec<String> = [
        FEATURE_MEDIA_UNAVAILABLE,
        FEATURE_FILE_TRANSFER,
        FEATURE_CLIPBOARD_FILES,
        FEATURE_UNATTENDED,
        FEATURE_UNATTENDED_PROOF,
        FEATURE_RECEIVER_REPORT,
        FEATURE_SESSION_GRANTS,
    ]
    .map(str::to_owned)
    .to_vec();
    features.extend(join.features);

    let (commands, command_rx) = mpsc::channel(EVENT_QUEUE);
    let (events, event_rx) = mpsc::channel(EVENT_QUEUE);
    let (picture_tx, picture) = mpsc::channel(PICTURE_QUEUE);
    let (audio_tx, audio) = mpsc::channel(AUDIO_QUEUE);
    let session = Session {
        commands,
        host: addr.id,
        next_file: Arc::default(),
    };
    let link = Link {
        dial: Dial {
            endpoint: join.endpoint,
            #[cfg(not(target_family = "wasm"))]
            direct: join.direct,
            addr,
            role: ticket.allowed_request,
            #[cfg(not(target_family = "wasm"))]
            ticket,
            proof,
            features,
        },
        media: MediaSink {
            picture: picture_tx,
            audio: audio_tx,
            datagrams: join.datagrams,
        },
        known_host: join.known_host,
        events,
        commands: command_rx,
        clipboard: ClipboardSync::new(),
        granted: None,
    };
    n0_future::task::spawn(link.run());
    Ok((session, event_rx, Media { picture, audio }))
}

/// How to reach the host, and what to say to it.
#[derive(Clone)]
struct Dial {
    endpoint: PeerEndpoint,
    #[cfg(not(target_family = "wasm"))]
    direct: Option<Direct>,
    addr: EndpointAddr,
    role: Role,
    #[cfg(not(target_family = "wasm"))]
    ticket: InviteTicket,
    proof: Vec<u8>,
    features: Vec<String>,
}

impl Dial {
    /// The ways to the host. The direct one gets a socket of its own here, so
    /// a dial that starts over does not go on with one the system closed.
    fn routes(&self) -> Vec<Route> {
        let iroh = Route::Iroh {
            endpoint: self.endpoint.clone(),
            host: self.addr.clone(),
        };
        #[cfg(not(target_family = "wasm"))]
        let direct = self
            .direct
            .as_ref()
            .and_then(|direct| Route::direct(direct, &self.ticket, self.addr.id));
        #[cfg(target_family = "wasm")]
        let direct = None;
        std::iter::once(iroh).chain(direct).collect()
    }

    /// One attempt: the control ALPN and the guest's half of the handshake.
    async fn once(
        &self,
        routes: &[Route],
        resume: Option<[u8; 16]>,
        patience: Duration,
    ) -> Result<Reached, NetError> {
        let attempt = async {
            let (connection, route) = first_answer(routes).await?;
            let control = guest_resume_handshake(
                connection,
                self.role,
                self.proof.clone(),
                self.features.clone(),
                resume,
            )
            .await?;
            Ok(Reached { control, route })
        };
        n0_future::time::timeout(patience, attempt)
            .await
            .unwrap_or_else(|_| {
                Err(NetError::Dial(format!(
                    "no answer within {}s",
                    patience.as_secs()
                )))
            })
    }

    /// A first connection: several attempts, because the addresses in an
    /// invite age (ADR 0027), swept across a flapping link (ADR 0050).
    async fn first(&self) -> Result<Reached, NetError> {
        let patience = Duration::from_secs(CONNECT_ATTEMPT_TIMEOUT_SECS);
        let routes = self.routes();
        let mut attempt = 1;
        loop {
            let error = match self.once(&routes, None, patience).await {
                Ok(reached) => return Ok(reached),
                Err(error) => error,
            };
            tracing::warn!(%error, attempt, "connect attempt failed");
            if error.is_verdict() || attempt >= DIAL_ATTEMPTS {
                return Err(error);
            }
            attempt += 1;
            let jitter = rand::rng().random_range(0..=DIAL_RETRY_BACKOFF_JITTER_MS);
            n0_future::time::sleep(Duration::from_millis(DIAL_RETRY_BACKOFF_MS + jitter)).await;
        }
    }

    /// Back to a host that was there a moment ago, for as long as it would
    /// keep the session (§10; ADR 0089).
    async fn again(&self, mut resume: Option<[u8; 16]>) -> Result<Reached, NetError> {
        let patience = Duration::from_secs(RESUME_ATTEMPT_TIMEOUT_SECS);
        let routes = self.routes();
        let deadline = Instant::now() + Duration::from_secs(RECONNECT_WINDOW_SECS);
        loop {
            let error = match self.once(&routes, resume, patience).await {
                Ok(reached) => return Ok(reached),
                Err(error) => error,
            };
            tracing::info!(%error, resuming = resume.is_some(), "the host is not back yet");
            if matches!(error, NetError::ReconnectRejected) && resume.take().is_some() {
                // The host is there and has forgotten the session: asked for
                // a new one, it asks whoever it asks (ADR 0106).
                continue;
            }
            if error.is_verdict() || Instant::now() >= deadline {
                return Err(error);
            }
            n0_future::time::sleep(Duration::from_secs(RESUME_RETRY_SECS)).await;
        }
    }
}

/// A host that answered, and the way it did.
struct Reached {
    control: ControlConnection,
    route: Route,
}

/// What a connection ended in.
enum Over {
    /// For good.
    End(End),
    /// The link went; the session behind it may still be there.
    Dropped,
    /// The host refused to resume the session.
    Refused,
    /// The host is restarting, and its sessions are gone with it (ADR 0148).
    Restarting,
}

struct Link {
    dial: Dial,
    media: MediaSink,
    known_host: bool,
    events: mpsc::Sender<Event>,
    commands: mpsc::Receiver<Command>,
    clipboard: ClipboardSync,
    /// The session the host last granted, to claim it by. All zeroes for a
    /// host that resumes nothing, which is what a first connection says too.
    granted: Option<[u8; 16]>,
}

impl Link {
    async fn run(mut self) {
        let end = self.session().await;
        tracing::info!(?end, "the session is over");
        // Nothing is taken for a session that is over, even while the last of
        // it is still leaving.
        self.commands.close();
        self.tell(Event::Ended(end)).await;
        // The close leaves with the endpoint's next packet, and a front end
        // may drop its own copy of the endpoint the moment it hears the end.
        n0_future::time::sleep(Duration::from_millis(RESTART_CLOSE_FLUSH_MS)).await;
    }

    async fn session(&mut self) -> End {
        let dial = self.dial.clone();
        let mut dialed = self.unless_left(dial.first()).await;
        // Whether a connection already ended before the host decided.
        let mut unanswered = false;
        loop {
            let reached = match dialed {
                Some(Ok(reached)) => reached,
                Some(Err(error)) if error.is_verdict() => return End::Refused(error),
                Some(Err(error)) => return End::Lost(error),
                None => return End::Left,
            };
            let over = self.connected(reached).await;
            match over {
                Over::End(end) => return end,
                Over::Dropped if self.granted.is_none() => {
                    // Every dial puts the question in front of a person
                    // again, so it is asked twice and no more.
                    if std::mem::replace(&mut unanswered, true) {
                        return End::Lost(NetError::Io("the host never answered".to_owned()));
                    }
                }
                Over::Dropped => unanswered = false,
                Over::Refused | Over::Restarting => self.granted = None,
            }
            self.tell(Event::Reconnecting).await;
            if matches!(over, Over::Restarting) {
                // A dial right away finds the process that is on its way out.
                let pause = Duration::from_secs(RESUME_RETRY_SECS);
                if self
                    .unless_left(n0_future::time::sleep(pause))
                    .await
                    .is_none()
                {
                    return End::Left;
                }
            }
            dialed = self.unless_left(dial.again(self.granted)).await;
        }
    }

    /// Runs `waiting` unless the person leaves meanwhile. Whatever else is
    /// asked for has nobody to go to.
    async fn unless_left<T>(&mut self, waiting: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(waiting);
        loop {
            tokio::select! {
                done = &mut waiting => return Some(done),
                command = self.commands.recv() => {
                    if matches!(command, None | Some(Command::Leave)) {
                        return None;
                    }
                }
            }
        }
    }

    /// One control connection, from its handshake to its end.
    async fn connected(&mut self, reached: Reached) -> Over {
        let mut live = Live::new(self, reached);
        let mut pings = n0_future::time::interval(Duration::from_secs(PING_INTERVAL_SECS));
        self.tell(Event::Reached { minor: live.minor }).await;
        let over = loop {
            let over = tokio::select! {
                message = live.inbound.recv() => match message {
                    Some(kind) => live.on_message(self, kind).await,
                    None => Some(live.dropped()),
                },
                command = self.commands.recv() => match command {
                    None | Some(Command::Leave) => Some(live.end(End::Left)),
                    Some(command) => {
                        live.on_command(self, command).await;
                        None
                    }
                },
                Some(report) = live.reports.recv() => {
                    live.on_report(report);
                    None
                }
                Some(moved) = live.moved.recv() => {
                    let outcome = live.files.on_moved(moved);
                    live.settle(self, outcome).await;
                    None
                }
                _ = pings.tick() => {
                    let nonce = rand::rng().random();
                    live.rtt.sent(nonce);
                    live.say(MessageKind::Ping(nonce));
                    None
                }
            };
            if let Some(over) = over {
                break over;
            }
        };
        // Files end with the connection that carried their agreement, on the
        // host as well (§9.2).
        for (transfer, completed) in live.files.close().await {
            self.tell(Event::FileEnded {
                transfer,
                completed,
            })
            .await;
        }
        over
    }

    /// Hands the front end one event. One that stopped listening is noticed
    /// when it drops its [`Session`].
    async fn tell(&mut self, event: Event) {
        let _ = self.events.send(event).await;
    }
}

/// Everything that lives as long as one control connection.
struct Live {
    connection: PeerConnection,
    route: Route,
    host: NodeId,
    guest: NodeId,
    session_id: [u8; 16],
    minor: u16,
    outbound: mpsc::Sender<MessageKind>,
    inbound: mpsc::Receiver<MessageKind>,
    report_tx: mpsc::Sender<MediaReport>,
    reports: mpsc::Receiver<MediaReport>,
    moved: mpsc::Receiver<Moved>,
    files: Files,
    rtt: RttTracker,
    granted: bool,
    /// The host's open question about its password, answered once.
    challenge: Option<(ProofKdf, Vec<u8>)>,
    /// This host proves passwords, so the clear one is never sent to it.
    proves: bool,
    /// Typed while the next question was still on its way.
    queued: Option<(String, Option<String>)>,
    media: Option<AbortOnDropHandle<()>>,
    _reader: AbortOnDropHandle<()>,
}

impl Live {
    fn new(link: &Link, Reached { control, route }: Reached) -> Self {
        let minor = control.peer_minor();
        let host = control.peer();
        let session_id = control.session_id();
        let connection = control.connection().clone();
        let (reader, writer) = control.split();
        let (inbound_tx, inbound) = mpsc::channel(EVENT_QUEUE);
        let (outbound, outbound_rx) = mpsc::channel(CONTROL_QUEUE_MESSAGES);
        let (report_tx, reports) = mpsc::channel(EVENT_QUEUE);
        let (moved_tx, moved) = mpsc::channel(EVENT_QUEUE);
        // Not kept: it ends with the queue, once what was queued is written.
        n0_future::task::spawn(write(writer, outbound_rx));
        Self {
            guest: link.dial.endpoint.node_id(),
            files: Files::new(route.clone(), minor, moved_tx),
            _reader: AbortOnDropHandle::new(n0_future::task::spawn(read(reader, inbound_tx))),
            connection,
            route,
            host,
            session_id,
            minor,
            outbound,
            inbound,
            report_tx,
            reports,
            moved,
            rtt: RttTracker::default(),
            granted: false,
            challenge: None,
            proves: false,
            queued: None,
            media: None,
        }
    }

    /// Queues one message. A queue that is full is a link that has stopped,
    /// and it is closed rather than any message dropped (ADR 0180).
    fn say(&self, kind: MessageKind) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.outbound.try_send(kind) {
            tracing::warn!("the control stream has stopped moving; closing it");
            self.connection
                .close(CLOSE_BACKLOG.into(), close_code::BACKLOG.as_bytes());
        }
    }

    /// Closes for good. The code is what tells the host not to wait for this
    /// guest (ADR 0112).
    fn end(&self, end: End) -> Over {
        self.connection
            .close(CLOSE_NORMAL.into(), close_code::NORMAL.as_bytes());
        Over::End(end)
    }

    fn dropped(&self) -> Over {
        if self.connection.closed_by_peer_with(CLOSE_RESTARTING) {
            Over::Restarting
        } else if self.connection.closed_by_peer_with(CLOSE_RESUME_REFUSED) {
            Over::Refused
        } else {
            Over::Dropped
        }
    }

    async fn on_message(&mut self, link: &mut Link, kind: MessageKind) -> Option<Over> {
        // Not what a host sends (ADR 0122): a guest that acted on it would be
        // letting the far side ask things of this machine.
        if kind.direction() == Some(Direction::GuestToHost) {
            tracing::warn!("dropping a message a guest is never sent");
            return None;
        }
        let event = match kind {
            MessageKind::ConsentGrant(role) => {
                self.on_grant(link);
                Event::Granted(role)
            }
            MessageKind::ConsentRevoke => {
                return Some(self.end(if link.granted.is_some() {
                    End::Revoked
                } else {
                    End::Denied
                }));
            }
            MessageKind::Ping(nonce) => {
                self.say(MessageKind::Pong(nonce));
                return None;
            }
            MessageKind::Pong(nonce) => {
                self.rtt.pong(nonce);
                return None;
            }
            MessageKind::UnattendedChallenge { code_required } => {
                self.challenge = None;
                self.proves = false;
                self.queued = None;
                Event::PasswordAsked { code_required }
            }
            MessageKind::UnattendedProofChallenge {
                code_required,
                kdf,
                host_message,
            } => {
                self.challenge = Some((kdf, host_message));
                // The host asks afresh behind every refusal, and the person
                // is already looking at that one.
                let asked_before = std::mem::replace(&mut self.proves, true);
                if let Some((password, code)) = self.queued.take() {
                    self.prove(link, &password, code.as_deref()).await;
                }
                if asked_before {
                    return None;
                }
                Event::PasswordAsked { code_required }
            }
            MessageKind::UnattendedReject(reason) => Event::PasswordRefused(reason),
            MessageKind::Chat { .. }
            | MessageKind::ClipboardSync { .. }
            | MessageKind::FileOffer { .. }
            | MessageKind::FileAccept(_)
            | MessageKind::ClipboardFileOffer { .. }
            | MessageKind::FileTransferStart { .. }
            | MessageKind::FileChunkAck { .. }
            | MessageKind::FileAbort { .. }
                if !self.granted =>
            {
                // Content belongs to a granted session and to nothing else
                // (ADR 0023, ADR 0122).
                tracing::warn!("content outside a granted session; dropped");
                return None;
            }
            MessageKind::Chat { text } => {
                if chat::validate_text(&text).is_err() {
                    tracing::warn!("dropping an invalid chat message");
                    return None;
                }
                Event::Chat(text)
            }
            MessageKind::ClipboardSync { data } => match link.clipboard.remote_received(&data) {
                Ok(bytes) => Event::Clipboard(String::from_utf8_lossy(bytes).into_owned()),
                Err(error) => {
                    tracing::warn!(%error, "dropping an invalid clipboard payload");
                    return None;
                }
            },
            MessageKind::FileOffer { .. }
            | MessageKind::FileAccept(_)
            | MessageKind::ClipboardFileOffer { .. }
            | MessageKind::FileTransferStart { .. }
            | MessageKind::FileChunkAck { .. }
            | MessageKind::FileAbort { .. } => {
                let outcome = self.files.on_message(kind).await;
                self.settle(link, outcome).await;
                return None;
            }
            other => Event::Message(other),
        };
        link.tell(event).await;
        None
    }

    /// The host let this guest in: the picture may be fetched from now on.
    fn on_grant(&mut self, link: &mut Link) {
        self.granted = true;
        self.challenge = None;
        self.queued = None;
        link.granted = Some(if self.minor >= SESSION_RESUME_MINOR {
            self.session_id
        } else {
            [0u8; 16]
        });
        if self.media.is_none() {
            self.media = Some(AbortOnDropHandle::new(n0_future::task::spawn(receive(
                self.route.clone(),
                link.media.clone(),
                self.report_tx.clone(),
            ))));
        }
    }

    async fn on_command(&mut self, link: &mut Link, command: Command) {
        match command {
            Command::Send(kind) => self.say(kind),
            Command::Clipboard(text) => {
                if let Ok(Some(data)) = link.clipboard.local_changed(text.as_bytes()) {
                    self.say(MessageKind::ClipboardSync { data });
                }
            }
            Command::Password { password, code } => {
                if self.challenge.is_some() {
                    self.prove(link, &password, code.as_deref()).await;
                } else if self.proves {
                    self.queued = Some((password, code));
                } else if link.known_host {
                    self.say(MessageKind::UnattendedAuth { password, code });
                } else {
                    tracing::warn!("not sending the password to a host never met before");
                    link.tell(Event::PasswordWithheld).await;
                }
            }
            Command::OfferFile {
                id,
                name,
                size,
                hash,
                source,
            } => {
                let outcome = self.files.offer(id, name, size, hash, source);
                self.settle(link, outcome).await;
            }
            Command::AnswerFile(sink) => {
                for answer in self.files.answer(sink) {
                    self.say(answer);
                }
            }
            Command::CancelFile(transfer) => {
                let outcome = self.files.cancel(transfer).await;
                self.settle(link, outcome).await;
            }
            // Taken by the loop that reads them.
            Command::Leave => {}
        }
    }

    /// Proves the password for the host's open question, which is good for
    /// one answer.
    async fn prove(&mut self, link: &mut Link, password: &str, code: Option<&str>) {
        let Some((kdf, host_message)) = self.challenge.take() else {
            return;
        };
        match answer_proof(
            password,
            code,
            &kdf,
            &host_message,
            &self.host,
            &self.guest,
            self.session_id,
        ) {
            Ok(answer) => self.say(MessageKind::UnattendedProof {
                guest_message: answer.guest_message,
                sealed_code: answer.sealed_code,
                confirm: answer.confirm,
            }),
            Err(error) => {
                tracing::warn!(%error, "cannot answer the host's proof challenge");
                link.tell(Event::PasswordRefused(UnattendedRejection::Unavailable))
                    .await;
            }
        }
    }

    fn on_report(&self, report: MediaReport) {
        match report {
            MediaReport::Feedback {
                loss_permille,
                goodput_kbps,
            } => {
                if self.minor >= RECEIVER_REPORT_MINOR {
                    self.say(MessageKind::ReceiverReport {
                        loss_permille,
                        rtt_ms: self.rtt.smoothed().unwrap_or(0),
                        goodput_kbps,
                    });
                }
            }
            MediaReport::KeyframeNeeded => self.say(MessageKind::KeyframeRequest),
        }
    }

    /// Sends and says what something about files came to.
    async fn settle(&mut self, link: &mut Link, outcome: Outcome) {
        for kind in outcome.send {
            self.say(kind);
        }
        for (name, size) in outcome.offered {
            link.tell(Event::FileOffered { name, size }).await;
        }
        if let Some((transfer, moved)) = outcome.progress {
            link.tell(Event::FileProgress { transfer, moved }).await;
        }
        if let Some((transfer, completed)) = outcome.ended {
            link.tell(Event::FileEnded {
                transfer,
                completed,
            })
            .await;
        }
    }
}

/// Reads the control stream until it ends. A task of its own, because a read
/// given up halfway would lose the frame it was in.
async fn read(mut reader: ControlReader, inbound: mpsc::Sender<MessageKind>) {
    loop {
        match reader.recv().await {
            Ok(envelope) => {
                if inbound.send(envelope.kind).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                tracing::info!(%error, "the control stream ended");
                return;
            }
        }
    }
}

async fn write(mut writer: ControlWriter, mut outbound: mpsc::Receiver<MessageKind>) {
    while let Some(kind) = outbound.recv().await {
        if let Err(error) = writer.send(kind).await {
            tracing::info!(%error, "the control stream takes no more");
            return;
        }
    }
}

/// Where the picture and the sound go.
#[derive(Clone)]
struct MediaSink {
    picture: mpsc::Sender<Picture>,
    audio: mpsc::Sender<AudioChunk>,
    datagrams: bool,
}

/// Keeps `rd/media/1` up for as long as the session it belongs to: the
/// control connection's end is what ends it.
async fn receive(route: Route, sink: MediaSink, reports: mpsc::Sender<MediaReport>) {
    while !sink.picture.is_closed() {
        match route.connect(ALPN_MEDIA).await {
            Ok(connection) => receive_once(&connection, &sink, &reports).await,
            Err(error) => tracing::debug!(%error, "media dial failed"),
        }
        n0_future::time::sleep(Duration::from_millis(MEDIA_REDIAL_BACKOFF_MS)).await;
    }
}

/// One media connection, until its picture ends.
async fn receive_once(
    connection: &PeerConnection,
    sink: &MediaSink,
    reports: &mpsc::Sender<MediaReport>,
) {
    let reader = match accept_media_stream(connection).await {
        Ok(reader) => reader,
        Err(error) => {
            tracing::debug!(%error, "the host opened no media stream");
            return;
        }
    };
    if sink.picture.send(Picture::Restarted).await.is_err() {
        return;
    }
    let mut source = PictureSource::new(
        connection.clone(),
        reader,
        HOST_TAG.to_owned(),
        sink.datagrams,
    );
    let mut cadence = PictureCadence::new(Instant::now());
    let (received, received_rx) = watch::channel(0u64);
    let _acks = AbortOnDropHandle::new(spawn_frame_acks(
        connection.clone(),
        received_rx,
        HOST_TAG.to_owned(),
    ));
    let _audio = AbortOnDropHandle::new(n0_future::task::spawn(listen(
        connection.clone(),
        sink.audio.clone(),
    )));
    let mut window = ReceptionWindow::new();
    loop {
        let arrival = match source.next().await {
            Ok(arrival) => arrival,
            Err(error) => {
                tracing::debug!(%error, "media stream ended");
                return;
            }
        };
        let now = Instant::now();
        cadence.log_due(now, HOST_TAG, &source);
        let frame = match arrival {
            Arrival::Payload(payload) => {
                window.received(payload.len());
                let frame = decode_media_payload(&payload);
                // A header with no picture is a frame an older host skipped
                // (ADR 0144): nothing was lost.
                if frame.is_none() && payload.len() != MEDIA_PAYLOAD_HEADER_BYTES {
                    tracing::warn!("dropping a malformed media payload");
                    window.lost();
                }
                frame
            }
            Arrival::Frame(frame) => {
                window.received(frame.data.len());
                Some(frame)
            }
            Arrival::Unshown(count) => {
                window.unshown(count);
                cadence.unshown(count);
                None
            }
        };
        if let Some(report) = window.due() {
            // One missed report is replaced by the next.
            let _ = reports.try_send(report);
        }
        if let Some(frame) = frame {
            cadence.shown(now);
            if sink.picture.send(Picture::Frame(frame)).await.is_err() {
                return;
            }
        }
        // Behind the queue, unlike on the desktop: there is one decoder here,
        // and the host has to hear when it falls behind.
        received.send_replace(source.settled());
    }
}

/// The host's sound on a media connection: one stream after another, as the
/// person at the host turns it off and on.
async fn listen(connection: PeerConnection, audio: mpsc::Sender<AudioChunk>) {
    while let Ok(Some(mut reader)) = accept_audio_media_stream(&connection).await {
        while let Ok(payload) = reader.read_frame().await {
            let Some(chunk) = decode_audio_payload(&payload) else {
                tracing::warn!("dropping a malformed audio payload");
                continue;
            };
            // Sound that waited is sound out of step with the picture.
            if let Err(mpsc::error::TrySendError::Closed(_)) = audio.try_send(chunk) {
                return;
            }
        }
    }
}
