//! The module's exports: one [`Guest`] a page holds for one session.

use std::io;

use js_sys::{Array, Function, Uint8Array};
use lumepeer_core::media::AudioChunk;
use lumepeer_core::protocol::MessageKind;
use lumepeer_guest::Pending;
use lumepeer_guest::files::{FileSink, FileSource, Transfer, hash_source};
use lumepeer_guest::session::{Event, Join, Media, Picture, Session, join};
use lumepeer_net::{InviteTicket, NetError, PeerEndpoint};
use tokio::sync::{Mutex, mpsc};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::wire;

/// The first number of a picture: drop the decoder's state.
const RESTARTED: u8 = 0;
/// The first number of a picture: a frame that needs no other.
const KEYFRAME: u8 = 1;
/// The first number of a picture: any other frame.
const DELTA: u8 = 2;

/// A session, from the moment it is asked for.
#[wasm_bindgen]
#[allow(
    missing_debug_implementations,
    reason = "nothing in a page prints one, and what it holds is a person's input"
)]
pub struct Guest {
    session: Session,
    events: Mutex<mpsc::Receiver<Event>>,
    pictures: Mutex<mpsc::Receiver<Picture>>,
    sound: Mutex<mpsc::Receiver<AudioChunk>>,
}

/// Starts a session with the host `code` names, as the guest whose 32-byte
/// key is `key`. `features` are the `FEATURE_*` strings for what the page
/// does itself.
///
/// # Errors
/// A word for why there is none: `ticket`, `relay` for an invite no browser
/// can use because it names no relay, `refused` for anything else.
#[wasm_bindgen]
pub async fn connect(code: String, key: Vec<u8>, features: Vec<String>) -> Result<Guest, JsValue> {
    console_error_panic_hook::set_once();
    let refused = |error| JsValue::from_str(wire::refusal(&error));
    let addr = InviteTicket::from_code(&code)
        .and_then(|ticket| ticket.verify_issuer())
        .map_err(refused)?;
    // The host's own relays, so a private one works without the page knowing
    // about it.
    let relays: Vec<_> = addr.relay_urls().cloned().collect();
    if relays.is_empty() {
        return Err("relay".into());
    }
    let key: [u8; 32] = key.try_into().map_err(|_| "refused")?;
    let endpoint = PeerEndpoint::bind_through(
        &lumepeer_net::LUMEPEER,
        iroh::SecretKey::from_bytes(&key),
        relays,
    )
    .await
    .map_err(NetError::from)
    .map_err(refused)?;
    let (session, events, Media { picture, audio }) = join(Join {
        endpoint,
        invite: code,
        features,
        datagrams: true,
        // A host too old to take a proof is not sent the password from here:
        // a page does not know which hosts it has met (ADR 0123).
        known_host: false,
    })
    .map_err(refused)?;
    Ok(Guest {
        session,
        events: Mutex::new(events),
        pictures: Mutex::new(picture),
        sound: Mutex::new(audio),
    })
}

#[wasm_bindgen]
impl Guest {
    /// The next thing the host caused, `[json, bytes or undefined]`.
    /// `undefined` once the session is over.
    ///
    /// # Errors
    /// An event that has no JSON form.
    pub async fn next_event(&self) -> Result<Option<Array>, JsValue> {
        let Some(event) = self.events.lock().await.recv().await else {
            return Ok(None);
        };
        let (json, bytes) = wire::say(event).map_err(text)?;
        let bytes = bytes.map_or(JsValue::UNDEFINED, |b| Uint8Array::from(&b[..]).into());
        Ok(Some(Array::of2(&json.into(), &bytes)))
    }

    /// Every picture that is waiting, and at least one: `[kind, timestamp,
    /// bytes]` each. `undefined` once the session is over.
    pub async fn next_pictures(&self) -> Option<Array> {
        let mut waiting = self.pictures.lock().await;
        let pictures = Array::of1(&picture(waiting.recv().await?));
        while let Ok(more) = waiting.try_recv() {
            pictures.push(&picture(more));
        }
        Some(pictures)
    }

    /// The next Opus packet, `[timestamp, bytes]`; empty bytes stand for a
    /// lost one. `undefined` once the session is over.
    pub async fn next_sound(&self) -> Option<Array> {
        let chunk = self.sound.lock().await.recv().await?;
        Some(Array::of2(
            &whole(chunk.timestamp_us).into(),
            &Uint8Array::from(&chunk.data[..]),
        ))
    }

    /// Sends one control message, given as the JSON of the protocol's type.
    ///
    /// # Errors
    /// JSON that is no control message, one a guest does not send, or a session
    /// that is over.
    pub async fn send(&self, json: String) -> Result<(), JsValue> {
        let kind: MessageKind = wire::message(&json).ok_or("not a message")?;
        self.session.send(kind).await.map_err(text)
    }

    /// Writes to the person at the host.
    ///
    /// # Errors
    /// The session is over.
    pub async fn chat(&self, message: String) -> Result<(), JsValue> {
        self.session.chat(message).await.map_err(text)
    }

    /// Says what the clipboard here holds.
    ///
    /// # Errors
    /// The session is over.
    pub async fn clipboard(&self, content: String) -> Result<(), JsValue> {
        self.session.clipboard(content).await.map_err(text)
    }

    /// Answers the host's question about its password.
    ///
    /// # Errors
    /// The session is over.
    pub async fn password(&self, password: String, code: Option<String>) -> Result<(), JsValue> {
        self.session.password(password, code).await.map_err(text)
    }

    /// Offers the host a file, read twice: once for its hash and once to send
    /// it. Returns the id its events carry.
    ///
    /// # Errors
    /// What the browser says of a file it cannot read, or a session that is over.
    pub async fn offer_file(&self, file: web_sys::File) -> Result<f64, JsValue> {
        let name = file.name();
        // A size in a page is a whole number held in a float.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let size = file.size() as u64;
        let mut source = PageFile(file);
        let hash = hash_source(&mut source, size).await.map_err(text)?;
        let transfer = self
            .session
            .offer_file(name, size, hash, Box::new(source))
            .await
            .map_err(text)?;
        Ok(whole(transfer.id))
    }

    /// Answers the oldest file offered: with a function that is handed the
    /// whole, checked file as a `Blob`, or with nothing to decline it.
    ///
    /// # Errors
    /// The session is over.
    pub async fn answer_file(&self, kept: Option<Function>) -> Result<(), JsValue> {
        let sink = kept.map(|kept| -> Box<dyn FileSink> {
            Box::new(PageSink {
                parts: Array::new(),
                kept,
            })
        });
        self.session.answer_file(sink).await.map_err(text)
    }

    /// Stops a file on its way.
    ///
    /// # Errors
    /// The session is over.
    pub async fn cancel_file(&self, id: u32, incoming: bool) -> Result<(), JsValue> {
        self.session
            .cancel_file(Transfer {
                id: id.into(),
                incoming,
            })
            .await
            .map_err(text)
    }

    /// Ends the session.
    pub async fn leave(&self) {
        self.session.leave().await;
    }
}

fn text(error: impl std::fmt::Display) -> JsValue {
    error.to_string().into()
}

/// A number a float holds whole: microseconds since a host started, a place
/// in a file, a count of files.
#[allow(clippy::cast_precision_loss)]
const fn whole(number: u64) -> f64 {
    number as f64
}

fn picture(picture: Picture) -> Array {
    match picture {
        Picture::Restarted => Array::of1(&RESTARTED.into()),
        Picture::Frame(frame) => Array::of3(
            &(if frame.keyframe { KEYFRAME } else { DELTA }).into(),
            &whole(frame.timestamp_us).into(),
            &Uint8Array::from(&frame.data[..]),
        ),
    }
}

/// A file somebody picked or dropped on the page.
struct PageFile(web_sys::File);

impl FileSource for PageFile {
    fn read(&mut self, offset: u64, max: usize) -> Pending<'_, io::Result<Vec<u8>>> {
        Box::pin(async move {
            let end = offset.saturating_add(max as u64);
            let part = self
                .0
                .slice_with_f64_and_f64(whole(offset), whole(end))
                .map_err(unreadable)?;
            let bytes = JsFuture::from(part.array_buffer())
                .await
                .map_err(unreadable)?;
            Ok(Uint8Array::new(&bytes).to_vec())
        })
    }
}

/// A file on its way into a `Blob`. Each part is a `Blob` of its own from the
/// start, which a browser may keep on disk; bytes in the module could only
/// stay in memory.
struct PageSink {
    parts: Array,
    kept: Function,
}

impl FileSink for PageSink {
    fn write(&mut self, bytes: Vec<u8>) -> Pending<'_, io::Result<()>> {
        let part = Array::of1(&Uint8Array::from(&bytes[..]));
        let written = web_sys::Blob::new_with_u8_array_sequence(&part)
            .map(|part| {
                self.parts.push(&part);
            })
            .map_err(unreadable);
        Box::pin(std::future::ready(written))
    }

    fn finish(self: Box<Self>) -> Pending<'static, io::Result<()>> {
        let kept = web_sys::Blob::new_with_blob_sequence(&self.parts)
            .and_then(|whole| self.kept.call1(&JsValue::NULL, &whole))
            .map(drop)
            .map_err(unreadable);
        Box::pin(std::future::ready(kept))
    }
}

/// What a browser refuses, without its text: that names the person's file.
fn unreadable(_: JsValue) -> io::Error {
    io::Error::other("the browser refused the file")
}
