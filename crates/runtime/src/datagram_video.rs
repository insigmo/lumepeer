//! The picture on QUIC datagrams, as the runtime runs it (ADR 0189).
//!
//! `lumepeer_net::video_datagram` cuts frames into datagrams and puts them
//! back together; this module is the rest of the path. On the host: the
//! writer's datagram half, which switches the picture off its stream once the
//! guest offered and sizes the parity from the loss QUIC counts on the host's
//! own path, and the reader of the guest's requests. On the guest: the source
//! the decode loop reads frames from, which offers, follows the switch, and
//! turns a frame lost for good into a request for a keyframe and silence
//! until one arrives. And on the guest again, for whoever compares the two
//! paths: one log line every few seconds on how evenly pictures arrived.
//!
//! Nothing here authorizes anything. The media connection exists only for a
//! guest holding a live `view` grant (§2.3), and every request a guest can
//! make here costs the host at most a keyframe.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use iroh::endpoint::{RecvStream, SendStream};
use lumepeer_core::constants::KEYFRAME_MIN_INTERVAL_MS;
use lumepeer_media::encode::EncodedFrame;
use lumepeer_net::video_datagram::{
    DATAGRAM_HEADER_BYTES, DATAGRAM_VIDEO_VERSION, Delivery, MIN_SHARD_BYTES,
    PARITY_START_PERMILLE, Reassembler, ReassemblyStats, frame_parity_permille, packetise,
    parity_permille,
};
use lumepeer_net::{
    DATAGRAM_SWITCH, DatagramRequest, MediaFrameReader, MediaFrameWriter, PathSnapshot,
    PeerConnection, STREAM_DATAGRAMS,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Set on the guest to keep the picture on its stream: no offer is made
/// (ADR 0189 decision 6). For an A/B on one build.
pub const STREAM_ONLY_ENV: &str = "LUMEPEER_MEDIA_STREAM_ONLY";

/// How often the host re-reads its path's loss for the parity.
const PARITY_WINDOW: Duration = Duration::from_secs(1);
/// Fewest packets a window must hold before its loss is believed.
const PARITY_WINDOW_PACKETS: u64 = 100;
/// How often either side logs what this path did.
const LOG_PERIOD: Duration = Duration::from_secs(5);
/// A gap between two pictures this long is a freeze a person sees.
const FREEZE_GAP: Duration = Duration::from_millis(100);
/// How often one frame is cut again after the connection refused its
/// datagrams as too large, before it is given up like a lost one.
const MAX_RECUTS: u32 = 3;

/// Aborts the task it holds when dropped, so a helper task ends with the
/// pass that started it.
#[derive(Debug)]
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a guest's datagram stream has told the host's encode loop
/// (ADR 0189). Shared by the reader of that stream and the writer task.
#[derive(Debug)]
pub struct DatagramVideo {
    /// The guest offered to take the picture as datagrams.
    offered: AtomicBool,
    /// The frame id of the newest keyframe sent as datagrams; `0` for none.
    last_keyframe: AtomicU64,
    /// The encode loop's own keyframe request flag.
    keyframe: Arc<AtomicBool>,
    /// Keyframes forced by the guest's recovery requests, for the log.
    recoveries: AtomicU64,
}

impl DatagramVideo {
    /// State for one session, raising `keyframe` — the encode loop's request
    /// flag — when a lost frame needs one.
    #[must_use]
    pub const fn new(keyframe: Arc<AtomicBool>) -> Self {
        Self {
            offered: AtomicBool::new(false),
            last_keyframe: AtomicU64::new(0),
            keyframe,
            recoveries: AtomicU64::new(0),
        }
    }

    fn offered(&self) -> bool {
        self.offered.load(Ordering::Relaxed)
    }

    /// The guest gave frame `lost` up. A keyframe sent after it already
    /// repairs that, so only a loss at or after the newest keyframe forces
    /// one (ADR 0189 decision 3).
    fn recover(&self, lost: u64) -> bool {
        if lost < self.last_keyframe.load(Ordering::Relaxed) {
            return false;
        }
        self.keyframe.store(true, Ordering::Relaxed);
        self.recoveries.fetch_add(1, Ordering::Relaxed);
        true
    }
}

/// Host side: reads the guest's datagram stream until it ends (ADR 0189).
pub(crate) async fn serve_datagram_requests(
    mut reader: MediaFrameReader<RecvStream>,
    video: &DatagramVideo,
    tag: &str,
) {
    loop {
        let frame = match reader.read_frame().await {
            Ok(frame) => frame,
            Err(error) => {
                tracing::debug!(peer = %tag, %error, "the guest's datagram requests ended");
                return;
            }
        };
        match DatagramRequest::decode(&frame) {
            Some(DatagramRequest::Offer { version }) if version == DATAGRAM_VIDEO_VERSION => {
                tracing::info!(peer = %tag, "the guest offered to take the picture as datagrams");
                video.offered.store(true, Ordering::Relaxed);
            }
            Some(DatagramRequest::Offer { version }) => {
                tracing::info!(peer = %tag, version, "the guest offered a datagram layout this host does not write");
            }
            Some(DatagramRequest::Recover { lost }) => {
                let forced = video.recover(lost);
                tracing::debug!(peer = %tag, lost, forced, "the guest gave a frame up");
            }
            None => {
                tracing::warn!(peer = %tag, "a malformed datagram request: ignoring the rest");
                return;
            }
        }
    }
}

/// The parity a host sends, from the loss QUIC counts on its own path.
#[derive(Debug)]
struct ParityGauge {
    /// Where the current window started: when, and the path's counters then.
    since: Option<(Instant, u64, u64)>,
    loss_permille: u32,
    permille: u32,
}

impl Default for ParityGauge {
    fn default() -> Self {
        Self {
            since: None,
            loss_permille: 0,
            permille: PARITY_START_PERMILLE,
        }
    }
}

impl ParityGauge {
    /// Reads the path, and moves the parity once a window has run its course
    /// with enough packets in it to say anything.
    fn update(&mut self, now: Instant, path: Option<PathSnapshot>) -> u32 {
        let Some(path) = path else {
            return self.permille;
        };
        let Some((at, sent, lost)) = self.since else {
            self.since = Some((now, path.sent_packets, path.lost_packets));
            return self.permille;
        };
        if now.saturating_duration_since(at) < PARITY_WINDOW {
            return self.permille;
        }
        let (Some(sent), Some(lost)) = (
            path.sent_packets.checked_sub(sent),
            path.lost_packets.checked_sub(lost),
        ) else {
            // A different path, with counters of its own: start over.
            self.since = Some((now, path.sent_packets, path.lost_packets));
            return self.permille;
        };
        if sent < PARITY_WINDOW_PACKETS {
            return self.permille;
        }
        self.loss_permille = u32::try_from(lost.saturating_mul(1000) / sent).unwrap_or(u32::MAX);
        self.permille = parity_permille(self.loss_permille);
        self.since = Some((now, path.sent_packets, path.lost_packets));
        self.permille
    }
}

/// Host side: the writer task's half that knows about datagrams (ADR 0189).
///
/// Every frame the writer is handed goes through [`Self::write`], which counts
/// it — the count is the frame id, and the same number ADR 0139's
/// acknowledgements are kept in — and sends it on the stream until the guest
/// has offered, then as datagrams.
#[derive(Debug)]
pub(crate) struct DatagramSender {
    connection: PeerConnection,
    video: Arc<DatagramVideo>,
    tag: String,
    frames: u64,
    on: bool,
    parity: ParityGauge,
    logged: Instant,
    window_frames: u64,
    window_datagrams: u64,
}

impl DatagramSender {
    pub(crate) fn new(connection: PeerConnection, video: Arc<DatagramVideo>, tag: String) -> Self {
        Self {
            connection,
            video,
            tag,
            frames: 0,
            on: false,
            parity: ParityGauge::default(),
            logged: Instant::now(),
            window_frames: 0,
            window_datagrams: 0,
        }
    }

    /// Writes one frame, on whichever path the picture is on now.
    ///
    /// # Errors
    /// The reason the picture cannot go on: the stream or the connection is
    /// gone, or the peer stopped taking datagrams.
    pub(crate) async fn write(
        &mut self,
        stream: &mut MediaFrameWriter<SendStream>,
        frame: &EncodedFrame,
    ) -> Result<(), String> {
        self.frames += 1;
        if !self.on && self.video.offered() && self.datagrams_fit() {
            // Everything before this went on the stream, in order; the guest
            // reads up to here and then turns to the datagrams.
            stream
                .write_frame(&[DATAGRAM_SWITCH])
                .await
                .map_err(|e| e.to_string())?;
            self.on = true;
            tracing::info!(
                peer = %self.tag,
                first = self.frames,
                max_datagram = ?self.connection.max_datagram_size(),
                "the picture moves to datagrams"
            );
        }
        if !self.on {
            return stream
                .write_frame(&crate::view::encode_media_payload(frame))
                .await
                .map_err(|e| e.to_string());
        }

        let permille = self
            .parity
            .update(Instant::now(), self.connection.path_snapshot());
        let Some(mut max) = self.connection.max_datagram_size() else {
            return Err("the peer stopped taking datagrams".to_owned());
        };
        let mut recuts = 0;
        'cut: loop {
            let Some(datagrams) = packetise(
                self.frames,
                frame.keyframe,
                frame.timestamp_us,
                &frame.data,
                max,
                frame_parity_permille(permille, frame.keyframe),
            ) else {
                // The guest gives it up and asks for a keyframe; nothing else
                // can be done with a frame that does not fit.
                tracing::warn!(
                    peer = %self.tag,
                    bytes = frame.data.len(),
                    max,
                    "a frame could not be cut into datagrams"
                );
                break;
            };
            for datagram in datagrams {
                match self.connection.send_datagram_wait(datagram).await {
                    Ok(()) => self.window_datagrams += 1,
                    // The connection's datagrams shrank under this frame: a
                    // path opened under it — `noq` sizes datagrams for the
                    // smallest MTU of all paths, and a new path starts at the
                    // protocol's minimum — or the path moved to the relay.
                    // The whole frame is cut again for the size it takes now,
                    // and the guest puts the smaller cut together in place of
                    // the first.
                    Err(iroh::endpoint::SendDatagramError::TooLarge) => {
                        let now = self.connection.max_datagram_size();
                        tracing::info!(
                            peer = %self.tag,
                            max_datagram = ?now,
                            "the path's datagrams shrank under a frame"
                        );
                        recuts += 1;
                        match now {
                            Some(now) if recuts <= MAX_RECUTS => {
                                max = now;
                                continue 'cut;
                            }
                            // Given up like a lost frame; the next one is cut
                            // for the new size.
                            _ => break 'cut,
                        }
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            break;
        }
        if frame.keyframe {
            self.video
                .last_keyframe
                .store(self.frames, Ordering::Relaxed);
        }
        self.window_frames += 1;
        self.log_due(permille);
        Ok(())
    }

    /// Whether the connection takes datagrams with room for a shard.
    fn datagrams_fit(&self) -> bool {
        self.connection
            .max_datagram_size()
            .is_some_and(|max| max >= DATAGRAM_HEADER_BYTES + MIN_SHARD_BYTES)
    }

    fn log_due(&mut self, permille: u32) {
        if self.logged.elapsed() < LOG_PERIOD {
            return;
        }
        tracing::info!(
            peer = %self.tag,
            frames = self.window_frames,
            datagrams = self.window_datagrams,
            parity_permille = permille,
            loss_permille = self.parity.loss_permille,
            recoveries = self.video.recoveries.load(Ordering::Relaxed),
            "datagram picture"
        );
        self.logged = Instant::now();
        self.window_frames = 0;
        self.window_datagrams = 0;
    }
}

/// What the guest's decode loop is handed next.
#[derive(Debug)]
pub(crate) enum Arrival {
    /// A payload off the picture's stream, exactly as the stream path always
    /// read them.
    Payload(Vec<u8>),
    /// A whole frame off the datagrams, which can be decoded.
    Frame(EncodedFrame),
    /// Frames that will not be shown: lost for good, or whole but behind a
    /// loss and waiting for a keyframe.
    Unshown(u64),
}

/// Guest side: where the decode loop reads the picture from, on either path
/// (ADR 0189).
#[derive(Debug)]
pub(crate) struct PictureSource {
    connection: PeerConnection,
    tag: String,
    /// The picture's stream, until the switch.
    reader: Option<MediaFrameReader<RecvStream>>,
    /// After the switch: resolves when the stream ends, which still means
    /// the media session did.
    stream_end: Option<oneshot::Receiver<()>>,
    stream_watch: Option<AbortOnDrop>,
    /// Where requests to the host go; `None` when this guest did not offer.
    requests: Option<mpsc::Sender<DatagramRequest>>,
    _requests_task: Option<AbortOnDrop>,
    reassembler: Option<Reassembler>,
    /// A frame was lost: nothing is shown until an intra frame.
    awaiting_keyframe: bool,
    last_lost: u64,
    asked_at: Option<Instant>,
    /// Frames settled so far, the acknowledgement count of ADR 0139.
    settled: u64,
    pending: VecDeque<Arrival>,
}

impl PictureSource {
    /// Starts reading the picture off `reader`, and offers to take it as
    /// datagrams unless [`STREAM_ONLY_ENV`] says not to or the connection
    /// takes none.
    pub(crate) fn new(
        connection: PeerConnection,
        reader: MediaFrameReader<RecvStream>,
        tag: String,
    ) -> Self {
        let offer =
            std::env::var_os(STREAM_ONLY_ENV).is_none() && connection.max_datagram_size().is_some();
        let (requests, requests_task) = if offer {
            let (tx, rx) = mpsc::channel(16);
            let task = spawn_requests(connection.clone(), rx, tag.clone());
            (Some(tx), Some(AbortOnDrop(task)))
        } else {
            tracing::info!(peer = %tag, "the picture stays on its stream");
            (None, None)
        };
        Self {
            connection,
            tag,
            reader: Some(reader),
            stream_end: None,
            stream_watch: None,
            requests,
            _requests_task: requests_task,
            reassembler: None,
            awaiting_keyframe: false,
            last_lost: 0,
            asked_at: None,
            settled: 0,
            pending: VecDeque::new(),
        }
    }

    /// Frames settled so far: what the guest acknowledges (ADR 0139,
    /// ADR 0189 decision 5).
    pub(crate) const fn settled(&self) -> u64 {
        self.settled
    }

    /// Whether the picture is on datagrams now.
    pub(crate) const fn on_datagrams(&self) -> bool {
        self.reassembler.is_some()
    }

    /// The reassembly's counters, once the picture is on datagrams.
    pub(crate) fn stats(&self) -> Option<ReassemblyStats> {
        self.reassembler.as_ref().map(Reassembler::stats)
    }

    /// The next thing for the decode loop.
    ///
    /// # Errors
    /// Why the picture ended: the stream or the connection closed.
    pub(crate) async fn next(&mut self) -> Result<Arrival, String> {
        loop {
            if let Some(arrival) = self.pending.pop_front() {
                return Ok(arrival);
            }
            let Some(reassembler) = self.reassembler.as_mut() else {
                let reader = self
                    .reader
                    .as_mut()
                    .ok_or_else(|| "the picture's stream is gone".to_owned())?;
                let payload = reader.read_frame().await.map_err(|e| e.to_string())?;
                if self.requests.is_some() && payload == [DATAGRAM_SWITCH] {
                    self.switch();
                    continue;
                }
                self.settled += 1;
                return Ok(Arrival::Payload(payload));
            };
            let deadline = reassembler.deadline();
            let stream_end = stream_ended(self.stream_end.as_mut());
            tokio::select! {
                datagram = self.connection.read_datagram() => {
                    let datagram = datagram.map_err(|e| e.to_string())?;
                    reassembler.push(&datagram, Instant::now());
                }
                () = stream_end => {
                    return Err("the picture's stream ended".to_owned());
                }
                () = sleep_until(deadline) => {}
            }
            let deliveries = reassembler.poll(Instant::now());
            self.settled = reassembler.settled();
            for delivery in deliveries {
                self.take(delivery);
            }
        }
    }

    /// The host wrote the switch frame: the stream carries nothing more but
    /// its end, and frames come as datagrams from the next one on.
    fn switch(&mut self) {
        let first = self.settled + 1;
        tracing::info!(peer = %self.tag, first, "the picture moved to datagrams");
        self.reassembler = Some(Reassembler::new(first));
        if let Some(mut reader) = self.reader.take() {
            let (tx, rx) = oneshot::channel();
            self.stream_end = Some(rx);
            self.stream_watch = Some(AbortOnDrop(tokio::spawn(async move {
                while reader.read_frame().await.is_ok() {}
                let _ = tx.send(());
            })));
        }
    }

    fn take(&mut self, delivery: Delivery) {
        match delivery {
            Delivery::Frame {
                keyframe,
                timestamp_us,
                data,
                ..
            } => {
                if self.awaiting_keyframe && !keyframe {
                    self.pending.push_back(Arrival::Unshown(1));
                    if self.asked_at.is_none_or(|at| {
                        at.elapsed() >= Duration::from_millis(KEYFRAME_MIN_INTERVAL_MS)
                    }) {
                        // The keyframe asked for has not come: ask again.
                        self.ask(self.last_lost);
                    }
                    return;
                }
                self.awaiting_keyframe = false;
                self.pending.push_back(Arrival::Frame(EncodedFrame {
                    keyframe,
                    timestamp_us,
                    data,
                }));
            }
            Delivery::Lost { first, last } => {
                tracing::debug!(peer = %self.tag, first, last, "frames lost for good");
                self.awaiting_keyframe = true;
                self.last_lost = last;
                self.ask(last);
                self.pending
                    .push_back(Arrival::Unshown(last.saturating_sub(first) + 1));
            }
        }
    }

    fn ask(&mut self, lost: u64) {
        self.asked_at = Some(Instant::now());
        if let Some(requests) = &self.requests
            && requests
                .try_send(DatagramRequest::Recover { lost })
                .is_err()
        {
            tracing::debug!(peer = %self.tag, "dropping a recovery request: the stream is backed up");
        }
    }
}

/// Resolves when the watched stream has ended, or never when none is
/// watched.
async fn stream_ended(end: Option<&mut oneshot::Receiver<()>>) {
    match end {
        Some(end) => {
            let _ = end.await;
        }
        None => std::future::pending().await,
    }
}

/// Sleeps until `due`, or forever when there is nothing to wait for.
async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}

/// Guest side: opens the datagram stream, offers, and writes every request
/// after it (ADR 0189 decision 6). A host that predates it skips the stream,
/// and the first write that finds it gone ends this task.
fn spawn_requests(
    connection: PeerConnection,
    mut requests: mpsc::Receiver<DatagramRequest>,
    tag: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut writer =
            match lumepeer_net::open_tagged_media_stream(&connection, STREAM_DATAGRAMS).await {
                Ok(writer) => writer,
                Err(error) => {
                    tracing::debug!(peer = %tag, %error, "cannot open the datagram requests");
                    return;
                }
            };
        let offer = DatagramRequest::Offer {
            version: DATAGRAM_VIDEO_VERSION,
        };
        if let Err(error) = writer.write_frame(&offer.encode()).await {
            tracing::debug!(peer = %tag, %error, "cannot offer datagrams");
            return;
        }
        while let Some(request) = requests.recv().await {
            if let Err(error) = writer.write_frame(&request.encode()).await {
                tracing::debug!(peer = %tag, %error, "the host takes no datagram requests");
                return;
            }
        }
    })
}

/// Guest side: how evenly pictures arrived, logged every [`LOG_PERIOD`] — the
/// measure the two paths are compared by (ADR 0189).
#[derive(Debug)]
pub(crate) struct PictureCadence {
    started: Instant,
    frames: u32,
    last: Option<Instant>,
    longest: Duration,
    freezes: u32,
    unshown: u64,
    stats: ReassemblyStats,
}

impl PictureCadence {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            started: now,
            frames: 0,
            last: None,
            longest: Duration::ZERO,
            freezes: 0,
            unshown: 0,
            stats: ReassemblyStats::default(),
        }
    }

    /// A picture went to the decoder at `now`.
    pub(crate) fn shown(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let gap = now.saturating_duration_since(last);
            self.longest = self.longest.max(gap);
            if gap >= FREEZE_GAP {
                self.freezes += 1;
            }
        }
        self.last = Some(now);
        self.frames += 1;
    }

    /// `count` frames will not be shown.
    pub(crate) fn unshown(&mut self, count: u64) {
        self.unshown = self.unshown.saturating_add(count);
    }

    /// Logs the window once it has run its course, and starts the next.
    pub(crate) fn log_due(&mut self, now: Instant, tag: &str, source: &PictureSource) {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < LOG_PERIOD {
            return;
        }
        let fps = f64::from(self.frames) / elapsed.as_secs_f64();
        let stats = source.stats().unwrap_or_default();
        tracing::info!(
            peer = %tag,
            transport = if source.on_datagrams() { "datagrams" } else { "stream" },
            fps = format_args!("{fps:.1}"),
            longest_gap_ms = self.longest.as_millis(),
            gaps_over_100ms = self.freezes,
            unshown = self.unshown,
            packets = stats.packets - self.stats.packets,
            recovered = stats.recovered - self.stats.recovered,
            lost = stats.lost - self.stats.lost,
            late = stats.late - self.stats.late,
            rejected = stats.rejected - self.stats.rejected,
            "picture cadence"
        );
        *self = Self {
            last: self.last,
            stats,
            ..Self::new(now)
        };
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the gauge reads an Option, as the connection hands it one"
    )]
    fn path(sent: u64, lost: u64) -> Option<PathSnapshot> {
        Some(PathSnapshot {
            rtt: Duration::from_millis(120),
            cwnd: 100_000,
            lost_packets: lost,
            sent_packets: sent,
            congestion_events: 0,
            current_mtu: 1_400,
            relay: false,
        })
    }

    #[test]
    fn parity_starts_at_the_default_and_follows_the_path_loss() {
        let start = Instant::now();
        let mut gauge = ParityGauge::default();
        assert_eq!(gauge.update(start, path(1_000, 10)), PARITY_START_PERMILLE);
        // Inside the window: unchanged.
        let half = start + Duration::from_millis(500);
        assert_eq!(gauge.update(half, path(2_000, 10)), PARITY_START_PERMILLE);
        // A second of 1 500 packets with 15 lost: 1 % loss, 14 % parity.
        let second = start + PARITY_WINDOW;
        assert_eq!(gauge.update(second, path(2_500, 25)), 140);
        // A clean second brings it to the floor.
        let third = second + PARITY_WINDOW;
        assert_eq!(gauge.update(third, path(4_000, 25)), 100);
        // Too few packets to say anything: kept.
        let fourth = third + PARITY_WINDOW;
        assert_eq!(gauge.update(fourth, path(4_050, 40)), 100);
        // A new path's counters start over rather than underflow.
        let fifth = fourth + PARITY_WINDOW;
        assert_eq!(gauge.update(fifth, path(10, 0)), 100);
        assert_eq!(gauge.update(fifth + PARITY_WINDOW, path(1_010, 100)), 500);
    }

    #[test]
    fn only_a_loss_after_the_newest_keyframe_forces_one() {
        let flag = Arc::new(AtomicBool::new(false));
        let video = DatagramVideo::new(Arc::clone(&flag));
        video.last_keyframe.store(50, Ordering::Relaxed);
        assert!(!video.recover(49), "keyframe 50 already repairs frame 49");
        assert!(!flag.load(Ordering::Relaxed));
        assert!(video.recover(50), "the keyframe itself was lost");
        assert!(flag.swap(false, Ordering::Relaxed));
        assert!(video.recover(70));
        assert_eq!(video.recoveries.load(Ordering::Relaxed), 2);
    }

    /// ADR 0189 decision 3: a frame lost for good holds the picture — frames
    /// behind it are not shown — until an intra frame, and the guest's
    /// request reaches the host's encode loop as a keyframe request.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_frame_holds_the_picture_until_a_keyframe_the_host_is_asked_for() {
        let host = lumepeer_net::PeerEndpoint::bind_local(iroh::SecretKey::generate())
            .await
            .unwrap();
        let guest = lumepeer_net::PeerEndpoint::bind_local(iroh::SecretKey::generate())
            .await
            .unwrap();
        let (dialed, accepted) = tokio::join!(
            guest.connect(host.addr(), lumepeer_net::ALPN_MEDIA),
            host.accept()
        );
        let guest_side = dialed.unwrap();
        let host_side = accepted.unwrap().unwrap();

        // The host: a picture stream with one frame on it, and the guest's
        // datagram stream served into the encode loop's keyframe flag.
        let flag = Arc::new(AtomicBool::new(false));
        let video = Arc::new(DatagramVideo::new(Arc::clone(&flag)));
        let mut picture = lumepeer_net::open_media_stream(&host_side).await.unwrap();
        picture.write_frame(&[0; 12]).await.unwrap();
        let served = Arc::clone(&video);
        let requests = AbortOnDrop(tokio::spawn(async move {
            let reader = lumepeer_net::accept_tagged_media_stream(&host_side, STREAM_DATAGRAMS)
                .await
                .unwrap()
                .unwrap();
            serve_datagram_requests(reader, &served, "test-peer").await;
        }));

        let reader = lumepeer_net::accept_media_stream(&guest_side)
            .await
            .unwrap();
        let mut source = PictureSource::new(guest_side, reader, "test-peer".to_owned());
        assert!(matches!(source.next().await, Ok(Arrival::Payload(_))));
        source.switch();
        source.take(Delivery::Lost { first: 2, last: 3 });
        let p_frame = |id| Delivery::Frame {
            id,
            keyframe: false,
            timestamp_us: 0,
            data: vec![1],
        };
        source.take(p_frame(4));
        source.take(Delivery::Frame {
            id: 5,
            keyframe: true,
            timestamp_us: 0,
            data: vec![2],
        });
        source.take(p_frame(6));
        let shown: Vec<String> = source
            .pending
            .drain(..)
            .map(|arrival| match arrival {
                Arrival::Unshown(count) => format!("unshown {count}"),
                Arrival::Frame(frame) => format!("frame {:?}", frame.data),
                Arrival::Payload(_) => "payload".to_owned(),
            })
            .collect();
        assert_eq!(
            shown,
            ["unshown 2", "unshown 1", "frame [2]", "frame [1]"],
            "nothing is shown between the loss and the keyframe"
        );

        tokio::time::timeout(Duration::from_secs(10), async {
            while !flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the host was never asked for a keyframe");
        assert!(video.offered(), "the guest offered before it asked");
        drop(requests);
    }

    #[test]
    fn cadence_counts_gaps_a_person_sees() {
        let start = Instant::now();
        let mut cadence = PictureCadence::new(start);
        let ms = Duration::from_millis;
        for at in [0, 17, 33, 50, 180, 197] {
            cadence.shown(start + ms(at));
        }
        assert_eq!(cadence.frames, 6);
        assert_eq!(cadence.longest, ms(130));
        assert_eq!(cadence.freezes, 1);
    }
}
