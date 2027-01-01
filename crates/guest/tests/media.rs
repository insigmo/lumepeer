//! The picture and the sound of a [`lumepeer_guest::session`], from a host
//! that is only the wire: whatever encodes them is not what is tested here.
//!
//! The session against the real host is tested in `lumepeer-runtime`, where
//! that host lives.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a failed assumption must fail the test"
)]

use std::time::Duration;

use lumepeer_core::consent::Role;
use lumepeer_core::media::{AudioChunk, EncodedFrame};
use lumepeer_core::protocol::MessageKind;
use lumepeer_guest::route::Direct;
use lumepeer_guest::session::{Event, Join, Media, Picture, Session, join};
use lumepeer_net::media::encode_media_payload;
use lumepeer_net::obfuscated_endpoint::bind_host;
use lumepeer_net::ticket::INVITE_ID_BYTES;
use lumepeer_net::{
    ALPN_MEDIA, ControlConnection, InviteTicket, PeerConnection, PeerEndpoint, STREAM_ACKS,
    STREAM_AUDIO, accept_tagged_media_stream, decode_frame_ack, encode_audio_payload,
    host_handshake, open_media_stream, open_tagged_media_stream,
};
use tokio::sync::mpsc;

/// Longer than anything here takes on a loaded machine.
const TIMEOUT: Duration = Duration::from_secs(20);

struct Pair {
    session: Session,
    events: mpsc::Receiver<Event>,
    media: Media,
    control: ControlConnection,
    host_media: PeerConnection,
    host: PeerEndpoint,
}

/// A guest let in by a wire-only host, with its media connection up.
async fn pair() -> Pair {
    let secret = iroh::SecretKey::generate();
    let identity = ed25519_dalek::SigningKey::from_bytes(&secret.to_bytes());
    let host = PeerEndpoint::bind_local(&lumepeer_net::LUMEPEER, secret)
        .await
        .unwrap();
    let invite = InviteTicket::issue(&identity, &host.addr(), Role::ViewOnly, 0, None, None)
        .unwrap()
        .to_code()
        .unwrap();
    let (session, events, media) = join(Join {
        endpoint: PeerEndpoint::bind_local(&lumepeer_net::LUMEPEER, iroh::SecretKey::generate())
            .await
            .unwrap(),
        direct: None,
        invite,
        features: Vec::new(),
        datagrams: false,
        known_host: false,
    })
    .unwrap();
    let (mut control, _hello) = host_handshake(host.accept().await.unwrap().unwrap())
        .await
        .unwrap();
    control
        .send(MessageKind::ConsentGrant(Role::ViewOnly))
        .await
        .unwrap();
    let host_media = host.accept().await.unwrap().unwrap();
    assert_eq!(host_media.alpn(), ALPN_MEDIA);
    Pair {
        session,
        events,
        media,
        control,
        host_media,
        host,
    }
}

fn frame(id: u8) -> EncodedFrame {
    EncodedFrame {
        keyframe: id == 0,
        timestamp_us: u64::from(id),
        data: vec![id; 3],
    }
}

/// The picture arrives in order and announced, the sound beside it, and the
/// host hears how far the front end got rather than how far the link did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_picture_waits_for_its_reader_and_the_sound_does_not() {
    tokio::time::timeout(TIMEOUT, async {
        let mut pair = pair().await;
        let mut video = open_media_stream(&pair.host_media).await.unwrap();
        for id in 0..20 {
            video
                .write_frame(&encode_media_payload(&frame(id)))
                .await
                .unwrap();
        }
        let mut acks = accept_tagged_media_stream(&pair.host_media, STREAM_ACKS)
            .await
            .unwrap()
            .unwrap();

        // Nobody reads the picture yet: the sound arrives all the same.
        let mut audio = open_tagged_media_stream(&pair.host_media, STREAM_AUDIO)
            .await
            .unwrap();
        audio
            .write_frame(&encode_audio_payload(&AudioChunk {
                data: vec![9, 9],
                timestamp_us: 5,
            }))
            .await
            .unwrap();
        let heard = pair.media.audio.recv().await.unwrap();
        assert_eq!((heard.data, heard.timestamp_us), (vec![9, 9], 5));

        let mut acked = 0;
        while let Ok(Ok(bytes)) =
            tokio::time::timeout(Duration::from_millis(500), acks.read_frame()).await
        {
            acked = decode_frame_ack(&bytes).unwrap();
        }
        assert!(
            acked < 20,
            "a front end that shows nothing told the host it had everything"
        );

        assert!(matches!(
            pair.media.picture.recv().await,
            Some(Picture::Restarted)
        ));
        for id in 0..20 {
            let Some(Picture::Frame(shown)) = pair.media.picture.recv().await else {
                panic!("the stream ended at frame {id}");
            };
            assert_eq!(shown.data, frame(id).data);
        }
        while acked < 20 {
            acked = decode_frame_ack(&acks.read_frame().await.unwrap()).unwrap();
        }
    })
    .await
    .expect("the media never got through");
}

/// A media connection that ends is dialed again under the same session, and
/// the decoder is told that what comes next starts over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_picture_comes_back_as_a_new_stream() {
    tokio::time::timeout(TIMEOUT, async {
        let mut pair = pair().await;
        for id in 0..2 {
            let mut video = open_media_stream(&pair.host_media).await.unwrap();
            video
                .write_frame(&encode_media_payload(&frame(id)))
                .await
                .unwrap();
            assert!(matches!(
                pair.media.picture.recv().await,
                Some(Picture::Restarted)
            ));
            assert!(matches!(
                pair.media.picture.recv().await,
                Some(Picture::Frame(shown)) if shown.data == frame(id).data
            ));
            pair.host_media.close(0u32.into(), b"");
            pair.host_media = pair.host.accept().await.unwrap().unwrap();
        }
        assert!(matches!(
            pair.events.recv().await,
            Some(Event::Reached { .. })
        ));
        assert!(matches!(pair.events.recv().await, Some(Event::Granted(_))));
        assert!(
            pair.events.try_recv().is_err(),
            "a lost picture is not a lost session"
        );
        // The session is still the one that was granted.
        pair.session.keyframe().await.unwrap();
        while pair.control.recv().await.unwrap().kind != MessageKind::KeyframeRequest {}
    })
    .await
    .expect("the picture never came back");
}

/// A host no relay leads to is reached over the direct transport, and so is
/// everything after the first connection (ADR 0208).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_without_a_relay_answers_over_the_direct_transport() {
    let secret = iroh::SecretKey::generate();
    let identity = ed25519_dalek::SigningKey::from_bytes(&secret.to_bytes());
    let invite_id = [7; INVITE_ID_BYTES];
    let host = bind_host(&lumepeer_net::LUMEPEER, &invite_id, &identity, None)
        .await
        .unwrap();
    let invite = InviteTicket::issue_with_id(
        &identity,
        // Nowhere iroh could go.
        &iroh::EndpointAddr::from(secret.public()),
        Role::ViewOnly,
        0,
        invite_id,
        Some(([127, 0, 0, 1], host.local_addr().unwrap().port()).into()),
        Some(host.cert_fingerprint),
    )
    .unwrap()
    .to_code()
    .unwrap();
    let key = iroh::SecretKey::generate();
    let endpoint = PeerEndpoint::bind_local(&lumepeer_net::LUMEPEER, key.clone())
        .await
        .unwrap();
    let guest = endpoint.node_id();
    let (_session, mut events, _media) = join(Join {
        endpoint,
        direct: Some(Direct {
            key,
            rendezvous: None,
        }),
        invite,
        features: Vec::new(),
        datagrams: false,
        known_host: false,
    })
    .unwrap();
    tokio::time::timeout(TIMEOUT, async {
        let (mut control, _hello) = host_handshake(host.accept().await.unwrap().unwrap())
            .await
            .unwrap();
        assert_eq!(control.peer(), guest, "one guest is one identity");
        control
            .send(MessageKind::ConsentGrant(Role::ViewOnly))
            .await
            .unwrap();
        let media = host.accept().await.unwrap().unwrap();
        assert_eq!(media.alpn(), ALPN_MEDIA);
        assert!(matches!(events.recv().await, Some(Event::Reached { .. })));
        assert!(matches!(events.recv().await, Some(Event::Granted(_))));
    })
    .await
    .expect("the host was never reached");
}
