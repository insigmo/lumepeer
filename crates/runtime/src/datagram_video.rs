//! The picture on QUIC datagrams, as the runtime runs it (ADR 0189).
//!
//! `lumepeer_net::video_datagram` cuts frames into datagrams and puts them
//! back together; this module is the rest of the path. On the host: the
//! writer's datagram half, which switches the picture off its stream once the
//! guest offered and sizes the parity from the loss QUIC counts on the host's
//! own path, and the reader of the guest's requests. The guest's half is
//! `lumepeer_guest::picture`, which a browser and a phone run too (ADR 0201).
//!
//! Nothing here authorizes anything. The media connection exists only for a
//! guest holding a live `view` grant (§2.3), and every request a guest can
//! make here costs the host at most a keyframe.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use iroh::endpoint::{RecvStream, SendStream};
use lumepeer_media::encode::EncodedFrame;
use lumepeer_net::video_datagram::{
    DATAGRAM_HEADER_BYTES, DATAGRAM_VIDEO_VERSION, MIN_SHARD_BYTES, PARITY_START_PERMILLE,
    frame_parity_permille, packetise, parity_permille,
};
use lumepeer_net::{
    DATAGRAM_SWITCH, DatagramRequest, MediaFrameReader, MediaFrameWriter, PathSnapshot,
    PeerConnection,
};

/// Set on the guest to keep the picture on its stream: no offer is made
/// (ADR 0189 decision 6). For an A/B on one build.
pub const STREAM_ONLY_ENV: &str = "LUMEPEER_MEDIA_STREAM_ONLY";

/// How often the host re-reads its path's loss for the parity.
const PARITY_WINDOW: Duration = Duration::from_secs(1);
/// Fewest packets a window must hold before its loss is believed.
const PARITY_WINDOW_PACKETS: u64 = 100;
/// How often either side logs what this path did.
const LOG_PERIOD: Duration = Duration::from_secs(5);
/// How often one frame is cut again after the connection refused its
/// datagrams as too large, before it is given up like a lost one.
const MAX_RECUTS: u32 = 3;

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
                .write_frame(&lumepeer_net::media::encode_media_payload(frame))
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

    /// ADR 0189 decision 3: what a guest writes on its datagram stream reaches
    /// the encode loop — the offer, and a lost frame as a keyframe request.
    /// The guest's half of the same decision is tested in
    /// `lumepeer_guest::picture`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guests_requests_reach_the_encode_loop() {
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

        let flag = Arc::new(AtomicBool::new(false));
        let video = Arc::new(DatagramVideo::new(Arc::clone(&flag)));
        let served = Arc::clone(&video);
        let _requests = crate::view::AbortOnDrop(tokio::spawn(async move {
            let reader = lumepeer_net::accept_tagged_media_stream(
                &host_side,
                lumepeer_net::STREAM_DATAGRAMS,
            )
            .await
            .unwrap()
            .unwrap();
            serve_datagram_requests(reader, &served, "test-peer").await;
        }));

        let mut writer =
            lumepeer_net::open_tagged_media_stream(&guest_side, lumepeer_net::STREAM_DATAGRAMS)
                .await
                .unwrap();
        for request in [
            DatagramRequest::Offer {
                version: DATAGRAM_VIDEO_VERSION,
            },
            DatagramRequest::Recover { lost: 3 },
        ] {
            writer.write_frame(&request.encode()).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            while !flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the host was never asked for a keyframe");
        assert!(video.offered(), "the guest offered before it asked");
    }
}
