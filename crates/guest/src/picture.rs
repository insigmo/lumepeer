//! Where a guest reads the picture from, and what it tells the host about it
//! (ADR 0139, ADR 0189).
//!
//! `lumepeer_net::video_datagram` puts frames back together; this is the rest
//! of the guest's half: the source a decode loop reads, which offers to take
//! the picture as datagrams, follows the switch, and turns a frame lost for
//! good into a request for a keyframe and silence until one arrives; the
//! acknowledgements the host paces itself by; and one log line every few
//! seconds on how evenly pictures arrived.

use std::collections::VecDeque;

use iroh::endpoint::RecvStream;
use lumepeer_core::clock::{Duration, Instant};
use lumepeer_core::constants::KEYFRAME_MIN_INTERVAL_MS;
use lumepeer_core::media::EncodedFrame;
use lumepeer_net::video_datagram::{
    DATAGRAM_VIDEO_VERSION, Delivery, Reassembler, ReassemblyStats,
};
use lumepeer_net::{
    DATAGRAM_SWITCH, DatagramRequest, MediaFrameReader, PeerConnection, STREAM_ACKS,
    STREAM_DATAGRAMS, encode_frame_ack,
};
use n0_future::task::{AbortOnDropHandle, JoinHandle};
use tokio::sync::{mpsc, oneshot, watch};

/// How often a guest logs how evenly pictures arrived.
const LOG_PERIOD: Duration = Duration::from_secs(5);
/// A gap between two pictures this long is a freeze a person sees.
const FREEZE_GAP: Duration = Duration::from_millis(100);

/// What the guest's decode loop is handed next.
#[derive(Debug)]
pub enum Arrival {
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
pub struct PictureSource {
    connection: PeerConnection,
    tag: String,
    /// The picture's stream, until the switch.
    reader: Option<MediaFrameReader<RecvStream>>,
    /// After the switch: resolves when the stream ends, which still means
    /// the media session did.
    stream_end: Option<oneshot::Receiver<()>>,
    stream_watch: Option<AbortOnDropHandle<()>>,
    /// Where requests to the host go; `None` when this guest did not offer.
    requests: Option<mpsc::Sender<DatagramRequest>>,
    _requests_task: Option<AbortOnDropHandle<()>>,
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
    /// Starts reading the picture off `reader`. With `datagrams`, offers to
    /// take it as datagrams, unless the connection takes none.
    #[must_use]
    pub fn new(
        connection: PeerConnection,
        reader: MediaFrameReader<RecvStream>,
        tag: String,
        datagrams: bool,
    ) -> Self {
        let offer = datagrams && connection.max_datagram_size().is_some();
        let (requests, requests_task) = if offer {
            let (tx, rx) = mpsc::channel(16);
            let task = spawn_requests(connection.clone(), rx, tag.clone());
            (Some(tx), Some(AbortOnDropHandle::new(task)))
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
    #[must_use]
    pub const fn settled(&self) -> u64 {
        self.settled
    }

    /// Whether the picture is on datagrams now.
    #[must_use]
    pub const fn on_datagrams(&self) -> bool {
        self.reassembler.is_some()
    }

    /// The reassembly's counters, once the picture is on datagrams.
    #[must_use]
    pub fn stats(&self) -> Option<ReassemblyStats> {
        self.reassembler.as_ref().map(Reassembler::stats)
    }

    /// The next thing for the decode loop.
    ///
    /// # Errors
    /// Why the picture ended: the stream or the connection closed.
    pub async fn next(&mut self) -> Result<Arrival, String> {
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
            self.stream_watch = Some(AbortOnDropHandle::new(n0_future::task::spawn(async move {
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
        Some(due) => n0_future::time::sleep(due.saturating_duration_since(Instant::now())).await,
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
    n0_future::task::spawn(async move {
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
pub struct PictureCadence {
    started: Instant,
    frames: u32,
    last: Option<Instant>,
    longest: Duration,
    freezes: u32,
    unshown: u64,
    stats: ReassemblyStats,
}

impl PictureCadence {
    /// A window that starts at `now`.
    #[must_use]
    pub fn new(now: Instant) -> Self {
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
    pub fn shown(&mut self, now: Instant) {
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
    pub fn unshown(&mut self, count: u64) {
        self.unshown = self.unshown.saturating_add(count);
    }

    /// Logs the window once it has run its course, and starts the next.
    pub fn log_due(&mut self, now: Instant, tag: &str, source: &PictureSource) {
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

/// Guest side: tells the host, as frames arrive, how many have (§11;
/// ADR 0139), on a stream of its own on the media connection.
///
/// Opened without asking whether the host understands it: a host that does
/// not skips the stream, and the first write that finds it gone ends this
/// task without touching the picture.
#[must_use]
pub fn spawn_frame_acks(
    connection: PeerConnection,
    mut received: watch::Receiver<u64>,
    tag: String,
) -> JoinHandle<()> {
    n0_future::task::spawn(async move {
        let mut writer =
            match lumepeer_net::open_tagged_media_stream(&connection, STREAM_ACKS).await {
                Ok(writer) => writer,
                Err(error) => {
                    tracing::debug!(peer = %tag, %error, "cannot open the frame acknowledgements");
                    return;
                }
            };
        // Only the newest count matters: one write that covers several
        // frames says the same as one per frame.
        while received.changed().await.is_ok() {
            let count = *received.borrow_and_update();
            if let Err(error) = writer.write_frame(&encode_frame_ack(count)).await {
                tracing::debug!(peer = %tag, %error, "the host takes no frame acknowledgements");
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// ADR 0189 decision 3: a frame lost for good holds the picture — frames
    /// behind it are not shown — until an intra frame, and the host is asked
    /// for one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_frame_holds_the_picture_until_a_keyframe_the_host_is_asked_for() {
        let host = lumepeer_net::PeerEndpoint::bind_local(
            &lumepeer_net::LUMEPEER,
            iroh::SecretKey::generate(),
        )
        .await
        .unwrap();
        let guest = lumepeer_net::PeerEndpoint::bind_local(
            &lumepeer_net::LUMEPEER,
            iroh::SecretKey::generate(),
        )
        .await
        .unwrap();
        let (dialed, accepted) = tokio::join!(
            guest.connect(host.addr(), lumepeer_net::ALPN_MEDIA),
            host.accept()
        );
        let guest_side = dialed.unwrap();
        let host_side = accepted.unwrap().unwrap();

        // The host: a picture stream with one frame on it, and the guest's
        // datagram stream read request by request.
        let mut picture = lumepeer_net::open_media_stream(&host_side).await.unwrap();
        picture.write_frame(&[0; 12]).await.unwrap();
        let asked = tokio::spawn(async move {
            let mut reader = lumepeer_net::accept_tagged_media_stream(&host_side, STREAM_DATAGRAMS)
                .await
                .unwrap()
                .unwrap();
            let mut asked = Vec::new();
            while asked.len() < 2 {
                asked.push(DatagramRequest::decode(&reader.read_frame().await.unwrap()).unwrap());
            }
            asked
        });

        let reader = lumepeer_net::accept_media_stream(&guest_side)
            .await
            .unwrap();
        let mut source = PictureSource::new(guest_side, reader, "test-peer".to_owned(), true);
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

        let asked = tokio::time::timeout(Duration::from_secs(10), asked)
            .await
            .expect("the host was never asked for a keyframe")
            .unwrap();
        assert!(
            matches!(
                asked[..],
                [
                    DatagramRequest::Offer {
                        version: DATAGRAM_VIDEO_VERSION
                    },
                    DatagramRequest::Recover { lost: 3 }
                ]
            ),
            "the guest offered before it asked: {asked:?}"
        );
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
