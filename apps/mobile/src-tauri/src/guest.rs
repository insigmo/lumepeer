//! The guest's commands, under the names `crates/webguest` exports them by.
//!
//! One session at a time, as in a tab. Pictures, sound and cursors cross as
//! bytes, everything else as the JSON both sides already share.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use lumepeer_core::media::AudioChunk;
use lumepeer_guest::files::{FileSink, Transfer, hash_source};
use lumepeer_guest::route::Direct;
use lumepeer_guest::session::{Event, Join, Media, Picture, Session, join};
use lumepeer_net::rendezvous::Rendezvous;
use lumepeer_net::{InviteTicket, NetError, PeerEndpoint};
use lumepeer_web_guest::wire;
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Manager as _, State};
use tokio::sync::{Mutex, OnceCell, mpsc};

use crate::device;
use crate::files::{PageFile, Parts, Wanted};
use crate::passwords::{self, Given, Then};

/// The first byte of a picture: drop the decoder's state.
const RESTARTED: u8 = 0;
/// The first byte of a picture that stands on its own.
const KEYFRAME: u8 = 1;
/// The first byte of any other picture.
const DELTA: u8 = 2;

/// Where the relay measurements of ADR 0098 are kept, in the cache directory.
const RELAY_CACHE_FILE: &str = "relays.json";

/// What a command answers when there is no session to act on.
const NO_SESSION: &str = "no session";

/// The endpoint this device has for as long as the application runs, what it
/// dials a host with that no relay reaches, and the session it is in.
#[derive(Debug, Default)]
pub(crate) struct Guests {
    endpoint: OnceCell<(PeerEndpoint, Direct)>,
    current: StdMutex<Option<Arc<Current>>>,
    parts: Parts,
}

#[derive(Debug)]
struct Current {
    session: Session,
    /// The host, as [`host_id`] names it.
    host: String,
    /// The password the host is deciding about.
    given: StdMutex<Given>,
    events: Mutex<mpsc::Receiver<Event>>,
    pictures: Mutex<mpsc::Receiver<Picture>>,
    sound: Mutex<mpsc::Receiver<AudioChunk>>,
    /// Names of the files offered and not answered, oldest first.
    offered: StdMutex<VecDeque<String>>,
}

impl Guests {
    fn current(&self) -> Result<Arc<Current>, &'static str> {
        lock(&self.current).clone().ok_or(NO_SESSION)
    }

    /// Bound on the first connection and kept: hosts know this device by its
    /// key, and a second endpoint with one key would push the first one out.
    async fn endpoint(&self, app: &AppHandle) -> Result<(PeerEndpoint, Direct), NetError> {
        self.endpoint
            .get_or_try_init(|| async {
                let key = device::identity(app).await?;
                let cache = app.path().app_cache_dir().ok();
                let cache = cache.map(|dir| dir.join(RELAY_CACHE_FILE));
                let endpoint = lumepeer_net::app::bind(key.clone(), None, cache).await?;
                // Without it the direct transport knows only the address the
                // invite was written with, which is still worth a try.
                let rendezvous = Rendezvous::start(&lumepeer_net::LUMEPEER)
                    .inspect_err(|error| tracing::warn!(%error, "no rendezvous"))
                    .ok();
                Ok((endpoint, Direct { key, rendezvous }))
            })
            .await
            .cloned()
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "what `map_err` hands an error to"
)]
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Bytes of a host's key it is told apart by on this phone.
const HOST_ID_BYTES: usize = 8;

/// What this phone calls a host: the same for every invite of one computer.
fn host_id(key: iroh::PublicKey) -> String {
    data_encoding::HEXLOWER.encode(&key.as_bytes()[..HOST_ID_BYTES])
}

/// Starts a session with the host `code` names, ending the one before it.
/// Returns what the host is called here.
///
/// # Errors
/// The word the page has a sentence for: [`wire::refusal`].
#[tauri::command]
pub(crate) async fn connect(
    app: AppHandle,
    guests: State<'_, Guests>,
    code: String,
    features: Vec<String>,
) -> Result<String, &'static str> {
    let refused = |error: NetError| {
        tracing::warn!(%error, "no session");
        wire::refusal(&error)
    };
    let before = lock(&guests.current).take();
    if let Some(before) = before {
        before.session.leave().await;
    }
    // Before the endpoint, which takes a while to bind: a mistyped code is
    // said at once.
    let host = InviteTicket::from_code(&code)
        .and_then(|ticket| ticket.verify_issuer())
        .map_err(refused)?;
    let host = host_id(host.id);
    // iOS asks by itself, at the first packet (`Info.ios.plist`).
    #[cfg(target_os = "android")]
    app.state::<device::Device>().local_network().await;
    let (endpoint, direct) = guests.endpoint(&app).await.map_err(refused)?;
    let (session, events, Media { picture, audio }) = join(Join {
        endpoint,
        direct: Some(direct),
        invite: code,
        features,
        datagrams: true,
        // This device keeps no list of the hosts it has met (ADR 0123).
        known_host: false,
    })
    .map_err(refused)?;
    *lock(&guests.current) = Some(Arc::new(Current {
        session,
        host: host.clone(),
        given: StdMutex::default(),
        events: Mutex::new(events),
        pictures: Mutex::new(picture),
        sound: Mutex::new(audio),
        offered: StdMutex::default(),
    }));
    Ok(host)
}

/// Does what `event` asks of the kept passwords. `true` if the host has its
/// answer by that, and the page need not hear of the question.
async fn settle_password(app: &AppHandle, current: &Current, event: &Event) -> bool {
    let host = &current.host;
    let then = passwords::after(event, &mut lock(&current.given));
    let done = match then {
        Then::Pass => return false,
        Then::Keep(password) => device::keep_password(app, host, &password).await,
        Then::Forget => device::forget_password(app, host).await,
        Then::Answer => match device::kept_password(app, host).await {
            Ok(Some(password)) => {
                *lock(&current.given) = Given::Kept;
                return current.session.password(password, None).await.is_ok();
            }
            Ok(None) => return false,
            Err(error) => Err(error),
        },
    };
    if let Err(error) = done {
        // The person types it again: nothing else is lost by it.
        tracing::warn!(%error, "the kept password was not to be had");
    }
    false
}

/// The next thing the host caused: the length of its JSON as four bytes, the
/// JSON, and what does not belong in JSON. Nothing once the session is over.
#[tauri::command]
pub(crate) async fn next_event(
    app: AppHandle,
    guests: State<'_, Guests>,
) -> Result<Response, String> {
    let current = guests.current()?;
    let event = loop {
        let Some(event) = current.events.lock().await.recv().await else {
            return Ok(Response::new(Vec::new()));
        };
        if !settle_password(&app, &current, &event).await {
            break event;
        }
    };
    if let Event::FileOffered { name, .. } = &event {
        lock(&current.offered).push_back(name.clone());
    }
    let (json, bytes) = wire::say(event).map_err(text)?;
    let length = u32::try_from(json.len()).map_err(text)?;
    Ok(Response::new(
        [
            &length.to_le_bytes(),
            json.as_bytes(),
            bytes.as_deref().unwrap_or_default(),
        ]
        .concat(),
    ))
}

/// Every picture that is waiting, and at least one: its kind as a byte, then
/// but for [`RESTARTED`] its time as eight bytes, its length as four and
/// itself. Nothing once the session is over.
#[tauri::command]
pub(crate) async fn next_pictures(guests: State<'_, Guests>) -> Result<Response, String> {
    let current = guests.current()?;
    let mut waiting = current.pictures.lock().await;
    let mut answer = Vec::new();
    let mut next = waiting.recv().await;
    while let Some(picture) = next {
        write_picture(&mut answer, &picture)?;
        next = waiting.try_recv().ok();
    }
    Ok(Response::new(answer))
}

fn write_picture(answer: &mut Vec<u8>, picture: &Picture) -> Result<(), String> {
    match picture {
        Picture::Restarted => answer.push(RESTARTED),
        Picture::Frame(frame) => {
            let length = u32::try_from(frame.data.len()).map_err(text)?;
            answer.push(if frame.keyframe { KEYFRAME } else { DELTA });
            answer.extend_from_slice(&frame.timestamp_us.to_le_bytes());
            answer.extend_from_slice(&length.to_le_bytes());
            answer.extend_from_slice(&frame.data);
        }
    }
    Ok(())
}

/// The next Opus packet: its time as eight bytes, then itself, empty for a
/// lost one. Nothing once the session is over.
#[tauri::command]
pub(crate) async fn next_sound(guests: State<'_, Guests>) -> Result<Response, String> {
    let current = guests.current()?;
    let chunk = current.sound.lock().await.recv().await;
    Ok(Response::new(chunk.map_or_else(Vec::new, |chunk| {
        [&chunk.timestamp_us.to_le_bytes()[..], &chunk.data[..]].concat()
    })))
}

/// Sends control messages in their order, each given as the JSON of the
/// protocol's type.
#[tauri::command]
pub(crate) async fn send(guests: State<'_, Guests>, messages: Vec<String>) -> Result<(), String> {
    let current = guests.current()?;
    for json in messages {
        let kind = wire::message(&json).ok_or("not a message")?;
        current.session.send(kind).await.map_err(text)?;
    }
    Ok(())
}

/// Writes to the person at the host.
#[tauri::command]
pub(crate) async fn chat(guests: State<'_, Guests>, message: String) -> Result<(), String> {
    guests.current()?.session.chat(message).await.map_err(text)
}

/// Says what the clipboard here holds.
#[tauri::command]
pub(crate) async fn clipboard(guests: State<'_, Guests>, content: String) -> Result<(), String> {
    let current = guests.current()?;
    current.session.clipboard(content).await.map_err(text)
}

/// Answers the host's question about its password, and with `remember` has it
/// kept for the next time once the host has taken it.
#[tauri::command]
pub(crate) async fn password(
    guests: State<'_, Guests>,
    password: String,
    code: Option<String>,
    remember: bool,
) -> Result<(), String> {
    let current = guests.current()?;
    *lock(&current.given) = if remember {
        Given::Typed(password.clone())
    } else {
        Given::Nothing
    };
    current.session.password(password, code).await.map_err(text)
}

/// Forgets the password kept for `host`, if there is one.
#[tauri::command]
pub(crate) async fn forget_password(app: AppHandle, host: String) -> Result<(), String> {
    device::forget_password(&app, &host).await.map_err(text)
}

/// Offers the host a file the page holds and hands over in parts, as `parts`
/// asks for them. Returns the id its events carry.
#[tauri::command]
pub(crate) async fn offer_file(
    guests: State<'_, Guests>,
    name: String,
    size: u64,
    parts: Channel<Wanted>,
) -> Result<u64, String> {
    let current = guests.current()?;
    let mut source = PageFile::new(parts, guests.parts.clone());
    let hash = hash_source(&mut source, size).await.map_err(text)?;
    let transfer = current
        .session
        .offer_file(name, size, hash, Box::new(source))
        .await
        .map_err(text)?;
    Ok(transfer.id)
}

/// One part of a file, as [`Wanted`] asked for it, in base64: Android hands a
/// page's request over without its body. `None` if the page cannot read it.
#[tauri::command]
#[allow(
    clippy::needless_pass_by_value,
    reason = "a command owns what it is called with"
)]
pub(crate) fn file_part(guests: State<'_, Guests>, ticket: u64, part: Option<String>) {
    guests.parts.hand_over(ticket, part);
}

/// Answers the oldest file offered: takes it into the device's downloads, or
/// declines it.
#[tauri::command]
pub(crate) async fn answer_file(
    app: AppHandle,
    guests: State<'_, Guests>,
    accept: bool,
) -> Result<(), String> {
    let current = guests.current()?;
    let name = lock(&current.offered).pop_front();
    let sink = match name {
        Some(name) if accept => {
            let sink = device::download(&app, name).await.map_err(text)?;
            Some(Box::new(sink) as Box<dyn FileSink>)
        }
        _ => None,
    };
    current.session.answer_file(sink).await.map_err(text)
}

/// Stops a file on its way.
#[tauri::command]
pub(crate) async fn cancel_file(
    guests: State<'_, Guests>,
    id: u64,
    incoming: bool,
) -> Result<(), String> {
    let current = guests.current()?;
    current
        .session
        .cancel_file(Transfer { id, incoming })
        .await
        .map_err(text)
}

/// Ends the session.
#[tauri::command]
pub(crate) async fn leave(guests: State<'_, Guests>) -> Result<(), String> {
    guests.current()?.session.leave().await;
    Ok(())
}

/// The phone went from Wi-Fi to the mobile network or back. Android says so
/// to applications but not to native code, which would find out by waiting.
#[tauri::command]
pub(crate) async fn network_changed(guests: State<'_, Guests>) -> Result<(), String> {
    if let Some((endpoint, _)) = guests.endpoint.get() {
        endpoint.network_changed().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lumepeer_core::media::EncodedFrame;

    use super::*;

    /// The bytes `apps/desktop/src/mobile/guest.test.ts` reads: a change here
    /// has to fail there too.
    #[test]
    fn a_picture_is_its_kind_its_time_its_length_and_itself() {
        let frame = EncodedFrame {
            timestamp_us: 258,
            keyframe: true,
            data: vec![7, 8],
        };
        let mut answer = Vec::new();
        write_picture(&mut answer, &Picture::Restarted).unwrap();
        write_picture(&mut answer, &Picture::Frame(frame)).unwrap();
        assert_eq!(answer, [0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 7, 8]);
    }
}
