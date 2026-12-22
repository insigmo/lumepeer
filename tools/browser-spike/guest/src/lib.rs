//! A Lumepeer guest in a browser tab (plan batch 10, ADR 0200).
//!
//! The smallest guest the product's own host accepts: the control handshake,
//! consent, the media connection with the picture on datagrams, the
//! acknowledgements the host's congestion control needs, and pointer moves.
//! Everything travels through iroh's relay, because a browser has no UDP.
//!
//! A spike, not a client: no reconnect, no audio, no resume, no error text.

use std::cell::RefCell;
use std::rc::Rc;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode};
use lumepeer_core::consent::Role;
use lumepeer_core::protocol::{
    Direction, FEATURE_CODEC_AV1, FEATURE_CODEC_H265, FEATURE_MEDIA_UNAVAILABLE,
    FEATURE_STREAM_SCALE, InputDetail, InputEventPayload, MessageEnvelope, MessageKind,
    PROTOCOL_MAJOR, PROTOCOL_MINOR,
};
use serde::Deserialize;
use tokio::sync::mpsc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_time::{Duration, Instant};

mod fec {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/fec.rs"));
}
mod video_datagram {
    #![allow(dead_code)]
    include!(concat!(env!("OUT_DIR"), "/video_datagram.rs"));
}
use video_datagram::{Delivery, Reassembler};

const ALPN_CONTROL: &[u8] = b"rd/control/1";
const ALPN_MEDIA: &[u8] = b"rd/media/1";
const MAX_FRAME: usize = 8 * 1024 * 1024;

type Outcome<T> = Result<T, String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The first two fields of `InviteTicket`: all a guest reads before it hands
/// the whole ticket back to the host as its proof.
#[derive(Deserialize)]
struct TicketHead {
    _protocol_major: u16,
    node_addr: Vec<u8>,
}

fn parse_code(code: &str) -> Outcome<(EndpointAddr, Vec<u8>)> {
    let body = code
        .trim()
        .strip_prefix("lumepeer1:")
        .ok_or("not an invite code")?;
    let ticket = data_encoding::BASE32_NOPAD
        .decode(body.as_bytes())
        .map_err(text)?;
    let (head, _) = postcard::take_from_bytes::<TicketHead>(&ticket).map_err(text)?;
    let addr = postcard::from_bytes(&head.node_addr).map_err(text)?;
    Ok((addr, ticket))
}

async fn read_block(stream: &mut RecvStream) -> Outcome<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length).await.map_err(text)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME {
        return Err(format!("a frame of {length} bytes"));
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await.map_err(text)?;
    Ok(payload)
}

async fn write_block(stream: &mut SendStream, payload: &[u8]) -> Outcome<()> {
    let length = u32::try_from(payload.len()).map_err(text)?;
    stream
        .write_all(&length.to_be_bytes())
        .await
        .map_err(text)?;
    stream.write_all(payload).await.map_err(text)
}

struct Writer {
    stream: SendStream,
    session: [u8; 16],
    seq: u64,
}

impl Writer {
    async fn send(&mut self, kind: MessageKind) -> Outcome<()> {
        let envelope = MessageEnvelope {
            session_id: self.session,
            direction: Direction::GuestToHost,
            seq: self.seq,
            kind,
            body: Vec::new(),
        };
        self.seq += 1;
        let bytes = envelope.encode().map_err(text)?;
        write_block(&mut self.stream, &bytes).await
    }
}

/// What the page reads once a second.
#[derive(Default, Clone, Copy)]
struct Counters {
    frames: u32,
    bytes: u32,
    lost: u32,
    recovered: u32,
    datagrams: bool,
}

/// A session, held by the page.
#[wasm_bindgen]
pub struct Guest {
    endpoint: Endpoint,
    control: Connection,
    media: Rc<RefCell<Option<Connection>>>,
    out: mpsc::UnboundedSender<MessageKind>,
    counters: Rc<RefCell<Counters>>,
}

fn rtt_ms(connection: &Connection) -> Option<f64> {
    connection
        .paths()
        .iter()
        .find(iroh::endpoint::Path::is_selected)
        .map(|path| path.stats().rtt.as_secs_f64() * 1000.0)
}

#[wasm_bindgen]
impl Guest {
    /// Moves the host's pointer, 0..=65535 across the picture. `count` rides
    /// along for the rig's measurement; a real host ignores it.
    pub fn pointer(&self, x: u16, y: u16, count: u16) {
        let _ = self.out.send(MessageKind::InputEvent(InputEventPayload {
            logical: 0,
            scancode: count.into(),
            modifiers: 0,
            detail: InputDetail::PointerMove { x, y },
        }));
    }

    /// Asks for a key frame, after the page's decoder failed.
    pub fn keyframe(&self) {
        let _ = self.out.send(MessageKind::KeyframeRequest);
    }

    /// `[frames, bytes, frames lost, shards rebuilt, on datagrams, rtt ms,
    /// largest datagram]`, all since the start but the last three.
    pub fn stats(&self) -> Vec<f64> {
        let c = *self.counters.borrow();
        let media = self.media.borrow();
        let connection = media.as_ref().unwrap_or(&self.control);
        vec![
            f64::from(c.frames),
            f64::from(c.bytes),
            f64::from(c.lost),
            f64::from(c.recovered),
            f64::from(u8::from(c.datagrams)),
            rtt_ms(connection).unwrap_or(-1.0),
            connection
                .max_datagram_size()
                .and_then(|n| u32::try_from(n).ok())
                .map_or(-1.0, f64::from),
        ]
    }

    /// Ends the session.
    pub async fn close(self) {
        self.control.close(6u32.into(), b"leaving");
        self.endpoint.close().await;
    }
}

fn say(on_event: &js_sys::Function, what: &str, detail: &str) {
    let _ = on_event.call2(&JsValue::NULL, &what.into(), &detail.into());
}

/// Connects to the host `code` names. `on_frame(keyframe, timestamp_us,
/// bytes)` gets every encoded frame, `on_event(what, detail)` the rest.
///
/// # Errors
/// Why there is no session.
#[wasm_bindgen]
pub async fn connect(
    code: String,
    av1: bool,
    h265: bool,
    stream_only: bool,
    max_fps: u8,
    on_frame: js_sys::Function,
    on_event: js_sys::Function,
) -> Result<Guest, JsValue> {
    console_error_panic_hook::set_once();
    dial(code, av1, h265, stream_only, max_fps, on_frame, on_event)
        .await
        .map_err(JsValue::from)
}

async fn dial(
    code: String,
    av1: bool,
    h265: bool,
    stream_only: bool,
    max_fps: u8,
    on_frame: js_sys::Function,
    on_event: js_sys::Function,
) -> Outcome<Guest> {
    let (addr, ticket) = parse_code(&code)?;
    let started = Instant::now();
    // The host's own relay, so a private one works without configuring the
    // page. A host behind no relay cannot be reached from a browser at all.
    let relays: Vec<_> = addr.relay_urls().cloned().collect();
    if relays.is_empty() {
        return Err("the invite names no relay".to_owned());
    }
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::custom(relays))
        .bind()
        .await
        .map_err(text)?;
    say(&on_event, "bound", &format!("{:?}", started.elapsed()));
    let control = endpoint
        .connect(addr.clone(), ALPN_CONTROL)
        .await
        .map_err(text)?;
    say(&on_event, "connected", &format!("{:?}", started.elapsed()));

    let (send, mut recv) = control.open_bi().await.map_err(text)?;
    let mut writer = Writer {
        stream: send,
        session: [0; 16],
        seq: 0,
    };
    let mut features = vec![
        FEATURE_MEDIA_UNAVAILABLE.to_owned(),
        FEATURE_STREAM_SCALE.to_owned(),
    ];
    if av1 {
        features.push(FEATURE_CODEC_AV1.to_owned());
    }
    if h265 {
        features.push(FEATURE_CODEC_H265.to_owned());
    }
    writer
        .send(MessageKind::Hello {
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
            role_request: Role::FullControl,
            features,
            invite_proof: ticket,
        })
        .await?;
    let ack = MessageEnvelope::decode(&read_block(&mut recv).await?).map_err(text)?;
    let MessageKind::HelloAck { minor, .. } = ack.kind else {
        return Err("the host did not answer the hello".to_owned());
    };
    writer.session = ack.session_id;
    say(&on_event, "hello", &format!("host minor {minor}"));

    let (out, mut outbox) = mpsc::unbounded_channel::<MessageKind>();
    spawn_local(async move {
        while let Some(kind) = outbox.recv().await {
            if writer.send(kind).await.is_err() {
                return;
            }
        }
    });

    let media = Rc::new(RefCell::new(None));
    let counters = Rc::new(RefCell::new(Counters::default()));
    let session = Session {
        endpoint: endpoint.clone(),
        addr,
        out: out.clone(),
        media: Rc::clone(&media),
        counters: Rc::clone(&counters),
        stream_only,
        max_fps,
        on_frame,
        on_event,
        started,
    };
    spawn_local(session.listen(recv));
    Ok(Guest {
        endpoint,
        control,
        media,
        out,
        counters,
    })
}

struct Session {
    endpoint: Endpoint,
    addr: EndpointAddr,
    out: mpsc::UnboundedSender<MessageKind>,
    media: Rc<RefCell<Option<Connection>>>,
    counters: Rc<RefCell<Counters>>,
    stream_only: bool,
    max_fps: u8,
    on_frame: js_sys::Function,
    on_event: js_sys::Function,
    started: Instant,
}

impl Session {
    async fn listen(self, mut recv: RecvStream) {
        let this = Rc::new(self);
        loop {
            let envelope = match read_block(&mut recv).await {
                Ok(bytes) => MessageEnvelope::decode(&bytes).map_err(text),
                Err(error) => Err(error),
            };
            let envelope = match envelope {
                Ok(envelope) => envelope,
                Err(error) => return say(&this.on_event, "ended", &error),
            };
            match envelope.kind {
                MessageKind::Ping(token) => {
                    let _ = this.out.send(MessageKind::Pong(token));
                }
                MessageKind::ConsentGrant(role) => {
                    say(&this.on_event, "granted", &format!("{role:?}"));
                    let _ = this
                        .out
                        .send(MessageKind::StreamScaleRequest { scale_percent: 100 });
                    let _ = this.out.send(MessageKind::QualityAdjust {
                        target_fps: this.max_fps,
                        target_bitrate_kbps: 0,
                    });
                    let session = Rc::clone(&this);
                    spawn_local(async move {
                        if let Err(error) = session.watch().await {
                            say(&session.on_event, "picture ended", &error);
                        }
                    });
                }
                MessageKind::MediaCodec { codec } => {
                    say(&this.on_event, "codec", &codec.to_string());
                }
                MessageKind::MediaUnavailable(reason) => {
                    say(&this.on_event, "no picture", &format!("{reason:?}"));
                }
                _ => {}
            }
        }
    }

    fn show(&self, keyframe: bool, timestamp_us: u64, data: &[u8]) {
        {
            let mut counters = self.counters.borrow_mut();
            counters.frames += 1;
            counters.bytes = counters
                .bytes
                .saturating_add(u32::try_from(data.len()).unwrap_or(u32::MAX));
        }
        #[allow(clippy::cast_precision_loss)]
        let _ = self.on_frame.call3(
            &JsValue::NULL,
            &keyframe.into(),
            &(timestamp_us as f64).into(),
            &js_sys::Uint8Array::from(data),
        );
    }

    /// The media connection: the picture in, acknowledgements out.
    async fn watch(&self) -> Outcome<()> {
        let connection = self
            .endpoint
            .connect(self.addr.clone(), ALPN_MEDIA)
            .await
            .map_err(text)?;
        *self.media.borrow_mut() = Some(connection.clone());
        let mut picture = connection.accept_uni().await.map_err(text)?;
        let mut acks = connection.open_uni().await.map_err(text)?;
        write_block(&mut acks, b"K").await?;
        let mut requests = connection.open_uni().await.map_err(text)?;
        if !self.stream_only {
            write_block(&mut requests, b"D").await?;
            write_block(
                &mut requests,
                &[b'O', video_datagram::DATAGRAM_VIDEO_VERSION],
            )
            .await?;
        }

        // On its stream, as every guest starts.
        let mut settled = 0u64;
        loop {
            let payload = read_block(&mut picture).await?;
            if payload == b"D" {
                break;
            }
            let (Some(keyframe), Some(stamp), Some(data)) =
                (payload.first(), payload.get(1..9), payload.get(9..))
            else {
                return Err("a malformed picture payload".to_owned());
            };
            if settled == 0 {
                say(
                    &self.on_event,
                    "first frame",
                    &format!("{:?}", self.started.elapsed()),
                );
            }
            let stamp = u64::from_le_bytes(stamp.try_into().map_err(text)?);
            self.show(*keyframe != 0, stamp, data);
            settled += 1;
            write_block(&mut acks, &settled.to_le_bytes()).await?;
        }

        // Then on datagrams.
        self.counters.borrow_mut().datagrams = true;
        say(
            &self.on_event,
            "datagrams",
            &format!("from frame {}", settled + 1),
        );
        let mut reassembler = Reassembler::new(settled + 1);
        let mut waiting = false;
        loop {
            let wait = reassembler
                .deadline()
                .map_or(Duration::from_secs(3600), |at| {
                    at.saturating_duration_since(Instant::now())
                });
            tokio::select! {
                datagram = connection.read_datagram() => {
                    reassembler.push(&datagram.map_err(text)?, Instant::now());
                }
                () = n0_future::time::sleep(wait) => {}
            }
            for delivery in reassembler.poll(Instant::now()) {
                match delivery {
                    Delivery::Frame {
                        keyframe,
                        timestamp_us,
                        data,
                        ..
                    } => {
                        if keyframe {
                            waiting = false;
                        }
                        if !waiting {
                            self.show(keyframe, timestamp_us, &data);
                        }
                    }
                    Delivery::Lost { last, .. } => {
                        waiting = true;
                        let mut recover = vec![b'R'];
                        recover.extend_from_slice(&last.to_le_bytes());
                        write_block(&mut requests, &recover).await?;
                    }
                }
            }
            {
                let stats = reassembler.stats();
                let mut counters = self.counters.borrow_mut();
                counters.lost = u32::try_from(stats.lost).unwrap_or(u32::MAX);
                counters.recovered = u32::try_from(stats.recovered).unwrap_or(u32::MAX);
            }
            if reassembler.settled() > settled {
                settled = reassembler.settled();
                write_block(&mut acks, &settled.to_le_bytes()).await?;
            }
        }
    }
}
