//! Files between a guest and its host (design doc §9.2; ADR 0032).
//!
//! The control channel carries the offer, the answer and the running
//! acknowledgements; the bytes go over `rd/file/1`, which the guest dials
//! once a file has been agreed to. Nothing here knows what a file is: bytes
//! come from a [`FileSource`] and go to a [`FileSink`] the front end brings,
//! so a page can hand over a `File` and a phone a document handle.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::Arc;

use iroh::EndpointAddr;
use lumepeer_core::clock::Duration;
use lumepeer_core::constants::{
    DIAL_RETRY_BACKOFF_MS, FILE_CHUNK_MAX_BYTES, FILE_OFFER_LEGACY_MAX_BYTES, FILE_OFFER_MAX_BYTES,
    FILE_RESUME_ATTEMPTS, FILE_TRANSFER_START_TIMEOUT_SECS, MAX_CONCURRENT_FILE_TRANSFERS,
    MAX_PENDING_FILE_OFFERS,
};
use lumepeer_core::protocol::{ClipboardFileEntry, MessageKind};
use lumepeer_net::connection::CLOSE_NORMAL;
use lumepeer_net::error::close_code;
use lumepeer_net::file_transfer::{
    ReceiveTracker, TransferId, read_chunk, safe_file_name, write_chunk,
};
use lumepeer_net::{ALPN_FILE, PeerConnection, PeerEndpoint};
use n0_future::task::AbortOnDropHandle;
use tokio::sync::{Mutex, mpsc, watch};

use crate::{MaybeSend, Pending};

/// A file this guest sends.
pub trait FileSource: MaybeSend {
    /// Up to `max` bytes from `offset`; none only at the end of the file.
    fn read(&mut self, offset: u64, max: usize) -> Pending<'_, io::Result<Vec<u8>>>;
}

/// Where a file this guest receives goes.
///
/// Dropping it before [`Self::finish`] means the file did not arrive whole:
/// whatever was written so far has to go (§9.2).
pub trait FileSink: MaybeSend {
    /// The next bytes of the file.
    fn write(&mut self, bytes: Vec<u8>) -> Pending<'_, io::Result<()>>;
    /// Every byte arrived and the hash matched the offer: the file is real.
    fn finish(self: Box<Self>) -> Pending<'static, io::Result<()>>;
}

impl FileSource for Vec<u8> {
    fn read(&mut self, offset: u64, max: usize) -> Pending<'_, io::Result<Vec<u8>>> {
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(self.len());
        let end = start.saturating_add(max).min(self.len());
        let bytes = self[start..end].to_vec();
        Box::pin(std::future::ready(Ok(bytes)))
    }
}

/// The hash a [`FileSource`] has to be offered with.
///
/// # Errors
/// What the source failed with, or that it is not `size` bytes long.
pub async fn hash_source(source: &mut dyn FileSource, size: u64) -> io::Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    let mut offset = 0u64;
    loop {
        let bytes = source.read(offset, FILE_CHUNK_MAX_BYTES).await?;
        if bytes.is_empty() {
            break;
        }
        hasher.update(&bytes);
        offset += bytes.len() as u64;
    }
    if offset != size {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(*hasher.finalize().as_bytes())
}

/// One file on the move. The id alone does not name it: each side numbers the
/// files it sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transfer {
    /// The id its sender gave it.
    pub id: TransferId,
    /// Whether this guest receives it.
    pub incoming: bool,
}

/// What the tasks moving bytes tell the session.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Moved {
    /// Bytes of an incoming file are at its sink.
    Progress { id: TransferId, moved: u64 },
    /// An incoming file is whole, checked and kept.
    Kept { id: TransferId, size: u64 },
    /// A file will not get any further.
    Failed(Transfer),
}

/// What a control message about files comes to.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// Answers for the host.
    pub(crate) send: Vec<MessageKind>,
    /// The host offered these files and waits for an answer to each.
    pub(crate) offered: Vec<(String, u64)>,
    /// This much of an outgoing file is with the host.
    pub(crate) progress: Option<(Transfer, u64)>,
    /// A file is over, whole or not.
    pub(crate) ended: Option<(Transfer, bool)>,
}

impl Outcome {
    fn answer(kind: MessageKind) -> Self {
        Self {
            send: vec![kind],
            ..Self::default()
        }
    }
}

struct Offer {
    name: String,
    size: u64,
    hash: [u8; 32],
}

impl Offer {
    /// The offer again, as the start of its transfer (ADR 0032).
    fn into_start(self, transfer_id: TransferId) -> MessageKind {
        MessageKind::FileTransferStart {
            transfer_id,
            name: self.name,
            size: self.size,
            hash: self.hash,
        }
    }
}

/// A file the host would send.
struct Offered {
    name: String,
    size: u64,
    /// `None` for one that was copied there: the host reads such a file only
    /// once it is wanted (ADR 0047).
    hash: Option<[u8; 32]>,
    /// Files offered right behind this one and not shown to anybody. The host
    /// takes its answers in order, so their no waits for this one's answer.
    unshown: usize,
}

struct Accepted {
    offer: Offered,
    sink: Box<dyn FileSink>,
}

struct Outgoing {
    id: TransferId,
    offer: Offer,
    /// `None` once the person here took the offer back.
    source: Option<Box<dyn FileSource>>,
}

struct Sending {
    size: u64,
    acked: watch::Sender<u64>,
    _task: AbortOnDropHandle<()>,
}

struct Receiving {
    size: u64,
    hash: [u8; 32],
    sink: Box<dyn FileSink>,
}

/// Incoming files the host has started, shared with the readers of its
/// streams.
#[derive(Default)]
struct Inbox {
    tracker: ReceiveTracker,
    files: BTreeMap<TransferId, Receiving>,
}

/// The files of one control connection. They end with it, as they do on the
/// host (§9.2).
pub(crate) struct Files {
    link: Link,
    host_minor: u16,
    offers_out: VecDeque<Outgoing>,
    offers_in: VecDeque<Offered>,
    accepted: VecDeque<Accepted>,
    sending: BTreeMap<TransferId, Sending>,
    waiting: VecDeque<Outgoing>,
    /// Dials started for incoming files, one each.
    dials: BTreeMap<TransferId, AbortOnDropHandle<()>>,
}

impl Files {
    pub(crate) fn new(
        endpoint: PeerEndpoint,
        host: EndpointAddr,
        host_minor: u16,
        moved: mpsc::Sender<Moved>,
    ) -> Self {
        Self {
            link: Link {
                endpoint,
                host,
                connection: Arc::default(),
                inbox: Arc::default(),
                started: Arc::new(watch::channel(()).0),
                moved,
            },
            host_minor,
            offers_out: VecDeque::new(),
            offers_in: VecDeque::new(),
            accepted: VecDeque::new(),
            sending: BTreeMap::new(),
            waiting: VecDeque::new(),
            dials: BTreeMap::new(),
        }
    }

    /// Offers a file to the host. One it could not take is over at once.
    pub(crate) fn offer(
        &mut self,
        id: TransferId,
        name: String,
        size: u64,
        hash: [u8; 32],
        source: Box<dyn FileSource>,
    ) -> Outcome {
        let largest = if self.host_minor >= LARGE_OFFER_MINOR {
            FILE_OFFER_MAX_BYTES
        } else {
            FILE_OFFER_LEGACY_MAX_BYTES
        };
        if self.host_minor < FILE_TRANSFER_MINOR || size > largest {
            tracing::warn!("this host does not take the file");
            return Outcome {
                ended: Some((outgoing(id), false)),
                ..Outcome::default()
            };
        }
        self.offers_out.push_back(Outgoing {
            id,
            offer: Offer {
                name: name.clone(),
                size,
                hash,
            },
            source: Some(source),
        });
        Outcome::answer(MessageKind::FileOffer { name, size, hash })
    }

    /// Answers the host's oldest offer: with where it goes, or with no.
    pub(crate) fn answer(&mut self, sink: Option<Box<dyn FileSink>>) -> Vec<MessageKind> {
        let Some(offer) = self.offers_in.pop_front() else {
            return Vec::new();
        };
        let mut answers = vec![match offer.hash {
            Some(_) => MessageKind::FileAccept(sink.is_some()),
            None => MessageKind::ClipboardFileAccept(sink.is_some()),
        }];
        answers.extend((0..offer.unshown).map(|_| MessageKind::ClipboardFileAccept(false)));
        if let Some(sink) = sink {
            self.accepted.push_back(Accepted { offer, sink });
        }
        answers
    }

    /// Stops a file, on this side and on the host's.
    pub(crate) async fn cancel(&mut self, transfer: Transfer) -> Outcome {
        if !transfer.incoming
            && let Some(offered) = self.offers_out.iter_mut().find(|o| o.id == transfer.id)
        {
            // The host answers offers in order, so this one keeps its place
            // until it does.
            let withdrawn = offered.source.take().is_some();
            return Outcome {
                ended: withdrawn.then_some((transfer, false)),
                ..Outcome::default()
            };
        }
        if !self.forget(transfer).await {
            return Outcome::default();
        }
        let mut outcome = self.start_waiting();
        outcome.send.push(MessageKind::FileAbort {
            transfer_id: transfer.id,
        });
        outcome.ended = Some((transfer, false));
        outcome
    }

    /// Drops everything held for one agreed file. Whether there was anything.
    async fn forget(&mut self, transfer: Transfer) -> bool {
        if transfer.incoming {
            self.dials.remove(&transfer.id);
            let mut inbox = self.link.inbox.lock().await;
            let held = inbox.files.remove(&transfer.id).is_some();
            if held {
                inbox.tracker.cancel(transfer.id);
            }
            return held;
        }
        let waiting = self.waiting.len();
        self.waiting.retain(|file| file.id != transfer.id);
        self.sending.remove(&transfer.id).is_some() || self.waiting.len() != waiting
    }

    /// One control message about files.
    pub(crate) async fn on_message(&mut self, kind: MessageKind) -> Outcome {
        match kind {
            MessageKind::FileOffer { name, size, hash } => self.on_offer(&name, size, hash),
            MessageKind::ClipboardFileOffer { files } => self.on_copied(files),
            MessageKind::FileAccept(accepted) => self.on_accept(accepted),
            MessageKind::FileTransferStart {
                transfer_id,
                name,
                size,
                hash,
            } => self.on_start(transfer_id, &name, size, hash).await,
            MessageKind::FileChunkAck {
                transfer_id,
                offset,
            } => self.on_ack(transfer_id, offset),
            MessageKind::FileAbort { transfer_id } => {
                for incoming in [true, false] {
                    let transfer = Transfer {
                        id: transfer_id,
                        incoming,
                    };
                    if self.forget(transfer).await {
                        let mut outcome = self.start_waiting();
                        outcome.ended = Some((transfer, false));
                        return outcome;
                    }
                }
                Outcome::default()
            }
            _ => Outcome::default(),
        }
    }

    fn on_offer(&mut self, name: &str, size: u64, hash: [u8; 32]) -> Outcome {
        // The name is the host's, and refused rather than repaired: a
        // rewritten one is a file nobody agreed to (§18).
        let Some(name) = safe_file_name(name) else {
            tracing::warn!("a file offer whose name is not a plain basename; declined");
            return Outcome::answer(MessageKind::FileAccept(false));
        };
        if size > FILE_OFFER_MAX_BYTES || self.offers_in.len() >= MAX_PENDING_FILE_OFFERS {
            return Outcome::answer(MessageKind::FileAccept(false));
        }
        self.offers_in.push_back(Offered {
            name: name.clone(),
            size,
            hash: Some(hash),
            unshown: 0,
        });
        Outcome {
            offered: vec![(name, size)],
            ..Outcome::default()
        }
    }

    /// Files were copied on the host, which is how a person there offers them
    /// (ADR 0047).
    fn on_copied(&mut self, files: Vec<ClipboardFileEntry>) -> Outcome {
        let mut outcome = Outcome::default();
        for ClipboardFileEntry { name, size } in files {
            let room =
                self.offers_in.len() < MAX_PENDING_FILE_OFFERS && size <= FILE_OFFER_MAX_BYTES;
            if let Some(name) = safe_file_name(&name).filter(|_| room) {
                outcome.offered.push((name.clone(), size));
                self.offers_in.push_back(Offered {
                    name,
                    size,
                    hash: None,
                    unshown: 0,
                });
            } else if let Some(last) = self.offers_in.back_mut() {
                last.unshown += 1;
            } else {
                outcome.send.push(MessageKind::ClipboardFileAccept(false));
            }
        }
        outcome
    }

    fn on_accept(&mut self, accepted: bool) -> Outcome {
        let Some(file) = self.offers_out.pop_front() else {
            tracing::warn!("a file answer with no offer outstanding");
            return Outcome::default();
        };
        if !accepted {
            return Outcome {
                // One taken back was reported when it was.
                ended: file.source.map(|_| (outgoing(file.id), false)),
                ..Outcome::default()
            };
        }
        if file.source.is_none() {
            // The host now waits for the file it agreed to, so it is told of
            // the start and of the end.
            let id = file.id;
            return Outcome {
                send: vec![
                    file.offer.into_start(id),
                    MessageKind::FileAbort { transfer_id: id },
                ],
                ..Outcome::default()
            };
        }
        self.waiting.push_back(file);
        self.start_waiting()
    }

    /// Starts sends up to the number the host takes at once.
    fn start_waiting(&mut self) -> Outcome {
        let mut outcome = Outcome::default();
        while self.sending.len() < MAX_CONCURRENT_FILE_TRANSFERS {
            let Some(Outgoing { id, offer, source }) = self.waiting.pop_front() else {
                break;
            };
            let Some(source) = source else {
                continue;
            };
            let (acked, reached) = watch::channel(0u64);
            let task =
                n0_future::task::spawn(send(self.link.clone(), id, offer.size, source, reached));
            self.sending.insert(
                id,
                Sending {
                    size: offer.size,
                    acked,
                    _task: AbortOnDropHandle::new(task),
                },
            );
            outcome.send.push(offer.into_start(id));
        }
        outcome
    }

    async fn on_start(&mut self, id: TransferId, name: &str, size: u64, hash: [u8; 32]) -> Outcome {
        let refusal = MessageKind::FileAbort { transfer_id: id };
        // The start restates the offer so that the answer given for one file
        // cannot be spent on another (ADR 0032). Copied files start in the
        // order the host finishes reading them, not in the order of the answers.
        let agreed = self.accepted.iter().position(|Accepted { offer, .. }| {
            offer.name == name
                && offer.size == size
                && offer.hash.is_none_or(|expected| expected == hash)
        });
        let Some(Accepted { sink, .. }) = agreed.and_then(|at| self.accepted.remove(at)) else {
            tracing::warn!("a transfer start with no accepted offer behind it");
            return Outcome::answer(refusal);
        };
        let mut inbox = self.link.inbox.lock().await;
        if let Err(error) = inbox.tracker.begin_with(id, size) {
            tracing::warn!(%error, "refusing a transfer");
            return Outcome::answer(refusal);
        }
        inbox.files.insert(id, Receiving { size, hash, sink });
        if size == 0 {
            // No chunk will ever come for it.
            let kept = keep(&mut inbox, id).await;
            drop(inbox);
            return self.on_moved(match kept {
                Ok(()) => Moved::Kept { id, size },
                Err(error) => {
                    tracing::warn!(%error, "an empty file could not be kept");
                    Moved::Failed(incoming(id))
                }
            });
        }
        drop(inbox);
        self.link.started.send_replace(());
        // The host cannot dial this side: the bytes wait for the connection
        // only a guest opens (§4.1).
        let link = self.link.clone();
        let dial = n0_future::task::spawn(async move {
            if link.connected().await.is_none() {
                link.say(Moved::Failed(incoming(id))).await;
            }
        });
        self.dials.insert(id, AbortOnDropHandle::new(dial));
        Outcome::default()
    }

    fn on_ack(&mut self, id: TransferId, offset: u64) -> Outcome {
        let Some(sending) = self.sending.get(&id) else {
            return Outcome::default();
        };
        let transfer = outgoing(id);
        let offset = offset.min(sending.size);
        if offset < sending.size {
            sending.acked.send_replace(offset);
            return Outcome {
                progress: Some((transfer, offset)),
                ..Outcome::default()
            };
        }
        // The full size is acknowledged only once the host has checked the
        // hash and kept the file, so this is the one honest "done".
        self.sending.remove(&id);
        let mut outcome = self.start_waiting();
        outcome.ended = Some((transfer, true));
        outcome
    }

    /// What a task moving bytes said: what the host is told of it, and the
    /// end of the file if this was it.
    pub(crate) fn on_moved(&mut self, moved: Moved) -> Outcome {
        let ack = |id, offset| MessageKind::FileChunkAck {
            transfer_id: id,
            offset,
        };
        match moved {
            Moved::Progress { id, moved } => Outcome {
                send: vec![ack(id, moved)],
                progress: Some((incoming(id), moved)),
                ..Outcome::default()
            },
            Moved::Kept { id, size } => {
                self.dials.remove(&id);
                Outcome {
                    // The full size is said only now, so that it means the
                    // file is kept (§9.2).
                    send: vec![ack(id, size)],
                    ended: Some((incoming(id), true)),
                    ..Outcome::default()
                }
            }
            Moved::Failed(transfer) => {
                let mut outcome = if transfer.incoming {
                    self.dials.remove(&transfer.id);
                    Outcome::default()
                } else {
                    self.sending.remove(&transfer.id);
                    self.start_waiting()
                };
                outcome.send.push(MessageKind::FileAbort {
                    transfer_id: transfer.id,
                });
                outcome.ended = Some((transfer, false));
                outcome
            }
        }
    }

    /// Ends every file with the session that was allowed to move them, and
    /// says which there were.
    pub(crate) async fn close(self) -> Vec<(Transfer, bool)> {
        let out = self.offers_out.iter().chain(&self.waiting);
        let mut ended: Vec<Transfer> = out
            .filter(|file| file.source.is_some())
            .map(|file| outgoing(file.id))
            .chain(self.sending.keys().map(|id| outgoing(*id)))
            .collect();
        // Aborted first: a dial still going holds the connection's lock.
        drop(self.dials);
        drop(self.sending);
        if let Some(connection) = self.link.connection.lock().await.take() {
            connection.close(CLOSE_NORMAL.into(), close_code::NORMAL.as_bytes());
        }
        let files = std::mem::take(&mut self.link.inbox.lock().await.files);
        ended.extend(files.keys().map(|id| incoming(*id)));
        ended
            .into_iter()
            .map(|transfer| (transfer, false))
            .collect()
    }
}

const fn incoming(id: TransferId) -> Transfer {
    Transfer { id, incoming: true }
}

const fn outgoing(id: TransferId) -> Transfer {
    Transfer {
        id,
        incoming: false,
    }
}

/// First protocol minor whose host takes a file at all (ADR 0032).
const FILE_TRANSFER_MINOR: u16 = 5;
/// First protocol minor whose host takes a file above the old ceiling
/// (ADR 0077).
const LARGE_OFFER_MINOR: u16 = 14;

/// The `rd/file/1` connection, dialed on first need and again after it drops.
#[derive(Clone)]
struct Link {
    endpoint: PeerEndpoint,
    host: EndpointAddr,
    connection: Arc<Mutex<Option<PeerConnection>>>,
    inbox: Arc<Mutex<Inbox>>,
    /// Bumped on every start, for chunks that got here ahead of theirs.
    started: Arc<watch::Sender<()>>,
    moved: mpsc::Sender<Moved>,
}

impl Link {
    async fn connected(&self) -> Option<PeerConnection> {
        let mut held = self.connection.lock().await;
        if let Some(live) = held.as_ref().filter(|c| c.close_reason().is_none()) {
            return Some(live.clone());
        }
        match self.endpoint.connect(self.host.clone(), ALPN_FILE).await {
            Ok(connection) => {
                n0_future::task::spawn(accept_streams(self.clone(), connection.clone()));
                *held = Some(connection.clone());
                Some(connection)
            }
            Err(error) => {
                tracing::warn!(%error, "could not open the file connection");
                None
            }
        }
    }

    async fn say(&self, moved: Moved) {
        // Nobody listens once the session is over.
        let _ = self.moved.send(moved).await;
    }
}

/// Sends one file from the offset the host has, again after the connection
/// dropped under it (§10; ADR 0077), until the host has it all.
async fn send(
    link: Link,
    id: TransferId,
    size: u64,
    mut source: Box<dyn FileSource>,
    mut acked: watch::Receiver<u64>,
) {
    for attempt in 0..=FILE_RESUME_ATTEMPTS {
        if attempt > 0 {
            // Also lets the last acknowledgements arrive, which are where
            // the file is picked up from.
            n0_future::time::sleep(Duration::from_millis(DIAL_RETRY_BACKOFF_MS)).await;
        }
        let Some(connection) = link.connected().await else {
            continue;
        };
        let from = *acked.borrow_and_update();
        match push(&connection, id, size, source.as_mut(), from).await {
            Ok(()) => {
                // All of it is on the way. The last acknowledgement ends this
                // task by dropping it; a connection that closes first is a
                // reason to pick the file up again.
                connection.closed().await;
            }
            Err(error) => tracing::warn!(%error, "a file send ended early"),
        }
    }
    link.say(Moved::Failed(outgoing(id))).await;
}

async fn push(
    connection: &PeerConnection,
    id: TransferId,
    size: u64,
    source: &mut dyn FileSource,
    from: u64,
) -> Result<(), String> {
    let mut stream = connection.open_uni().await.map_err(|e| e.to_string())?;
    let mut offset = from;
    while offset < size {
        let bytes = source
            .read(offset, FILE_CHUNK_MAX_BYTES)
            .await
            .map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            return Err("the file is shorter than it was offered".to_owned());
        }
        write_chunk(&mut stream, id, offset, &bytes)
            .await
            .map_err(|e| e.to_string())?;
        offset += bytes.len() as u64;
    }
    stream.finish().map_err(|e| e.to_string())
}

async fn accept_streams(link: Link, connection: PeerConnection) {
    while let Ok(mut stream) = connection.accept_uni().await {
        let link = link.clone();
        n0_future::task::spawn(async move {
            while let Ok((id, offset, bytes)) = read_chunk(&mut stream).await {
                if !receive(&link, id, offset, bytes).await {
                    return;
                }
            }
        });
    }
}

/// Takes one chunk. Whether the stream it came on is worth reading further.
async fn receive(link: &Link, id: TransferId, offset: u64, bytes: Vec<u8>) -> bool {
    if !wait_for_start(link, id).await {
        tracing::warn!("chunks arrived for a transfer that was never announced");
        return false;
    }
    let mut inbox = link.inbox.lock().await;
    let moved = match store(&mut inbox, id, offset, bytes).await {
        Ok(moved) => moved,
        Err(error) => {
            tracing::warn!(%error, "a file did not arrive whole");
            inbox.tracker.cancel(id);
            // Dropping the sink is what discards what it holds. One that is
            // gone already was reported when it went.
            if inbox.files.remove(&id).is_none() {
                return false;
            }
            Moved::Failed(incoming(id))
        }
    };
    drop(inbox);
    let more = matches!(moved, Moved::Progress { .. });
    link.say(moved).await;
    more
}

/// Accounts for one chunk, then stores it, and keeps the file it completes.
async fn store(
    inbox: &mut Inbox,
    id: TransferId,
    offset: u64,
    bytes: Vec<u8>,
) -> Result<Moved, String> {
    // Refused before anything is stored: a gap, an overrun, or a transfer
    // that already ended (§3.2, §9.2).
    inbox
        .tracker
        .apply_chunk(id, offset, bytes.len())
        .map_err(|e| e.to_string())?;
    inbox.tracker.hash_chunk(id, &bytes);
    let moved = offset + bytes.len() as u64;
    let file = inbox
        .files
        .get_mut(&id)
        .ok_or_else(|| "the transfer was cancelled".to_owned())?;
    file.sink.write(bytes).await.map_err(|e| e.to_string())?;
    let size = file.size;
    if moved < size {
        return Ok(Moved::Progress { id, moved });
    }
    keep(inbox, id).await?;
    Ok(Moved::Kept { id, size })
}

/// Checks a whole file against its offer and hands it to its sink for good.
async fn keep(inbox: &mut Inbox, id: TransferId) -> Result<(), String> {
    let hash = inbox
        .files
        .get(&id)
        .map(|file| file.hash)
        .ok_or_else(|| "the transfer was cancelled".to_owned())?;
    if !inbox.tracker.finish(id, hash) {
        return Err("the hash does not match the offer".to_owned());
    }
    match inbox.files.remove(&id) {
        Some(file) => file.sink.finish().await.map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Waits until `id` has been announced: the control stream and `rd/file/1`
/// are separate connections, so nothing orders the start against the first
/// chunk (§4).
async fn wait_for_start(link: &Link, id: TransferId) -> bool {
    let mut started = link.started.subscribe();
    let announced = async {
        while !link.inbox.lock().await.files.contains_key(&id) {
            if started.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let patience = Duration::from_secs(FILE_TRANSFER_START_TIMEOUT_SECS);
    n0_future::time::timeout(patience, announced).await.is_ok()
}
