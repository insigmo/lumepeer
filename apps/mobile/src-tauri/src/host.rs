//! This phone as a host: its screen for somebody at a computer, and their
//! mouse and keyboard on it (ADR 0212).
//!
//! The host is the computer's own, `lumepeer_runtime`. What is Android's is
//! handed to it here: `ScreenService.kt` has the system draw the screen for it,
//! and `Touch.kt` performs the guest's input, as [`Orders`] spells it out.
//! Kotlin asks for those one by one ([`next_order`]), so nothing here has to
//! call into Java.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong, jobject, jstring};
use lumepeer_core::consent::{HostAttendance, Role, SessionKind};
use lumepeer_core::constants::RESTART_CLOSE_FLUSH_MS;
use lumepeer_core::protocol::InputEventPayload;
use lumepeer_media::capture::{
    CaptureController, CaptureTarget, InputCapability, InputInjector, android,
};
use lumepeer_media::encode::{EncoderConfig, probe_hardware};
use lumepeer_net::endpoint::PeerEndpoint;
use lumepeer_net::keystore::MemoryKeystore;
use lumepeer_net::ticket::{invite_code_in, invite_link};
use lumepeer_runtime::clipboard_os::{ClipboardError, OsClipboard};
use lumepeer_runtime::network::{
    ActorHandle, ActorPolicy, ActorStores, SessionSnapshot, SessionStateDto, spawn_actor_with,
};
use lumepeer_runtime::network_mode::EndpointPlan;
use lumepeer_runtime::view::{HostMedia, MediaHealth, ViewSurface, ViewWindows};
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use serde::Serialize;
use tauri::{AppHandle, Manager as _, State};
use tokio::sync::{Notify, OnceCell};

use crate::device;
use crate::door::{Answer, Door, Visitor};
use crate::orders::{Orders, drawn_size};

/// The longer side of the picture a guest gets. A phone has more pixels than
/// the window it is shown in on a computer.
const LONGEST_SIDE: u32 = 1_920;
/// How often the sessions are looked at.
const LOOK: Duration = Duration::from_millis(250);
/// Every how many looks the invite is checked against this phone's addresses.
const LOOKS_AN_INVITE: u32 = 20;
/// How long Kotlin waits for one order before it looks around.
const ORDER_WAIT: Duration = Duration::from_millis(500);
/// How long the end of the application may wait for [`goodbye`].
const GOODBYE: Duration = Duration::from_secs(1);
/// Orders nobody has performed. More than this is a service that is stuck.
const ORDERS_MAX: usize = 256;
/// Where the relay measurements of ADR 0098 are kept, in the cache directory.
const RELAY_CACHE_FILE: &str = "relays-host.json";
/// What [`share`] says of a phone without a hardware encoder; `share.ts` reads
/// it.
const NO_ENCODER: &str = "no encoder";

/// Whether the system draws this phone's screen for a guest right now.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Whether the accessibility service is on: without it a guest only looks.
static TOUCH: AtomicBool = AtomicBool::new(false);
/// Whether there is such a service in this application at all.
static HANDS: AtomicBool = AtomicBool::new(false);
/// The phone went from one network to another.
static MOVED: Notify = Notify::const_new();
static DOOR: Mutex<Door> = Mutex::new(Door::new());
static ORDERS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static ORDERED: Condvar = Condvar::new();
/// The guest's pointer and keyboard. One, as there is one guest at a time.
static INPUT: Mutex<Option<Orders>> = Mutex::new(None);
/// What the person answered in the notification: the guest and [`Answer`].
static ANSWERS: Mutex<Vec<(String, Answer)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host, from the first time this phone is shown until the application
/// ends.
#[derive(Debug, Default)]
pub(crate) struct Host {
    actor: OnceCell<ActorHandle>,
    seen: Arc<Mutex<Seen>>,
}

/// What the page shows.
#[derive(Debug, Clone, Default, Serialize)]
struct Seen {
    /// The invite, once there is one.
    code: Option<String>,
    guest: Option<Guest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Guest {
    label: String,
    /// What it calls its computer, or nothing.
    name: String,
    /// Whether the person here still has to answer.
    waiting: bool,
    /// Whether the person let it use the phone, and not only look.
    control: bool,
}

/// The state of [`share_state`].
#[derive(Debug, Serialize)]
pub(crate) struct Sharing {
    shown: bool,
    hands: bool,
    touch: bool,
    #[serde(flatten)]
    seen: Seen,
}

fn order(what: String) {
    let mut orders = lock(&ORDERS);
    if orders.len() >= ORDERS_MAX {
        tracing::warn!("nobody performs the guest's orders; dropping them");
        orders.clear();
    }
    orders.push_back(what);
    ORDERED.notify_one();
}

/// The next order, or `None` if there was none for a while.
fn next_order() -> Option<String> {
    let orders = lock(&ORDERS);
    let (mut orders, _) = ORDERED
        .wait_timeout_while(orders, ORDER_WAIT, |orders| orders.is_empty())
        .unwrap_or_else(PoisonError::into_inner);
    orders.pop_front()
}

/// A guest's input, on its way to `Touch.kt`.
#[derive(Debug)]
struct Hands;

impl InputInjector for Hands {
    fn inject(&mut self, event: &InputEventPayload) -> lumepeer_media::Result<()> {
        let said = lock(&INPUT).get_or_insert_default().of(event);
        if let Some(said) = said {
            order(said);
        }
        Ok(())
    }

    fn capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

/// This phone's clipboard. Android lets nobody but the application in front
/// read it, so it only takes what the guest copied.
#[derive(Debug)]
struct PhoneClipboard;

impl OsClipboard for PhoneClipboard {
    fn read_text(&mut self) -> Option<String> {
        None
    }

    fn write_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        order(format!("clip {text}"));
        Ok(())
    }

    fn read_file_paths(&mut self) -> Option<Vec<std::path::PathBuf>> {
        None
    }

    fn write_file_paths(&mut self, _: &[std::path::PathBuf]) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unavailable)
    }
}

/// The windows of a host that has none: the page asks [`share_state`].
#[derive(Debug)]
struct NoWindows;

impl ViewWindows for NoWindows {
    fn open(&self, _: &str, _: &str, _: &str, _: bool, _: ViewSurface) {}
    fn close(&self, _: &str) {}
    fn set_host_bar(&self, _: bool) {}
    fn attendance(&self) -> HostAttendance {
        HostAttendance::Attended
    }
    fn on_secure_desktop(&self) -> bool {
        false
    }
    fn nobody_signed_in(&self) -> bool {
        false
    }
}

impl Host {
    async fn actor(&self, app: &AppHandle) -> Result<&ActorHandle, String> {
        self.actor
            .get_or_try_init(|| async {
                let (actor, endpoint) = start(app).await.map_err(|error| error.to_string())?;
                tauri::async_runtime::spawn(watch(actor.clone(), endpoint, Arc::clone(&self.seen)));
                Ok(actor)
            })
            .await
    }
}

/// A host under a key of its own: with the guest's, the two endpoints of this
/// application would push each other off the relay.
async fn start(app: &AppHandle) -> Result<(ActorHandle, PeerEndpoint), lumepeer_net::NetError> {
    let key = device::host_identity(app).await?;
    let identity = ed25519_dalek::SigningKey::from_bytes(&key.to_bytes());
    let endpoint_plan = EndpointPlan {
        relay_url: None,
        relay_cache: app
            .path()
            .app_cache_dir()
            .ok()
            .map(|dir| dir.join(RELAY_CACHE_FILE)),
        relay_only: false,
        hosting: true,
    };
    let endpoint = endpoint_plan.bind(key, false).await?;
    let invite_path = app.path().app_data_dir().ok().map(|dir| {
        dir.join(lumepeer_runtime::invite_store::file_name(
            &identity.verifying_key(),
        ))
    });
    let actor = spawn_actor_with(
        endpoint.clone(),
        identity,
        Arc::new(NoWindows),
        HostMedia {
            capture: Arc::new(Mutex::new(CaptureController::new(
                Box::new(android::AndroidCapturer::default()),
                CaptureTarget::PrimaryDisplay,
            ))),
            health: Arc::new(MediaHealth::healthy()),
            injector: Some(Box::new(Hands)),
            hardware_h264: encodes_in_hardware,
        },
        Box::new(|| Box::new(PhoneClipboard)),
        ActorStores {
            history_path: None,
            wake_path: None,
            address_book_path: None,
            invite_path,
            keystore: Box::new(MemoryKeystore::new()),
            remembered_password_keystore: Box::new(MemoryKeystore::new()),
            audit: None,
            h265: Arc::default(),
            network_mode: Arc::default(),
            endpoint_plan,
        },
        ActorPolicy::hosting(true),
    );
    Ok((actor, endpoint))
}

/// Looks after the sessions for as long as the application runs, and lets
/// [`Door`] decide who stays: a second guest could be let in by the first, who
/// has the phone in hand.
async fn watch(actor: ActorHandle, endpoint: PeerEndpoint, seen: Arc<Mutex<Seen>>) {
    let mut looks = 0u32;
    let mut hands = false;
    loop {
        tokio::select! {
            () = tokio::time::sleep(LOOK) => {}
            () = MOVED.notified() => {
                tracing::info!("this phone is on another network");
                endpoint.network_changed().await;
                // The invite names the addresses of the one before.
                looks = 0;
            }
        }
        let answers = std::mem::take(&mut *lock(&ANSWERS));
        for (label, answer) in answers {
            say(&actor, label, answer).await;
        }
        let Ok(sessions) = actor.status().await else {
            return;
        };
        let shown = SHOWN.load(Ordering::Relaxed);
        let visitors: Vec<_> = sessions.iter().map(as_visitor).collect();
        let look = lock(&DOOR).look(
            &visitors,
            shown,
            TOUCH.load(Ordering::Relaxed),
            Instant::now(),
        );
        for (label, answer) in look.say {
            tell(&actor, label, answer).await;
        }
        let here = look.guest.and_then(|at| sessions.get(at));
        let guest = here.map(as_guest);
        let code = if shown && guest.is_none() && looks.is_multiple_of(LOOKS_AN_INVITE) {
            // The one there is, unless this phone has moved to another network.
            match actor.invite_create(Role::FullControl, false).await {
                Ok(invite) => Some(invite.code),
                Err(error) => {
                    tracing::info!(?error, "no invite yet");
                    None
                }
            }
        } else {
            None
        };
        let mut seen = lock(&seen);
        // Asked again at the next look until there is one.
        looks = if shown && code.is_none() && seen.code.is_none() {
            0
        } else {
            looks.wrapping_add(1)
        };
        if code.is_some() {
            seen.code = code;
        }
        let had_hands = std::mem::replace(&mut hands, here.is_some_and(|session| session.input));
        if had_hands
            && !hands
            && let Some(lift) = lock(&INPUT).take().and_then(|mut input| input.let_go())
        {
            order(lift);
        }
        if seen.guest != guest {
            order(guest.as_ref().map_or_else(
                || "guest gone".to_owned(),
                |guest| {
                    let Guest { label, name, .. } = guest;
                    let state = if guest.waiting { "waiting" } else { "here" };
                    format!("guest {state} {label} {name}")
                },
            ));
            seen.guest = guest;
        }
    }
}

fn as_visitor(session: &SessionSnapshot) -> Visitor<'_> {
    Visitor {
        label: &session.label,
        waiting: session.state == SessionStateDto::Pending,
        screen: session.kind == SessionKind::Screen,
        input: session.input,
    }
}

fn as_guest(session: &SessionSnapshot) -> Guest {
    Guest {
        label: session.label.clone(),
        name: session
            .device
            .as_ref()
            .map(|device| device.name.clone())
            .unwrap_or_default(),
        waiting: session.state == SessionStateDto::Pending,
        control: lock(&DOOR).control(&session.label),
    }
}

/// Passes on what the person said to the guest `label`.
async fn say(actor: &ActorHandle, label: String, answer: Answer) {
    let (before, answer) = {
        let mut door = lock(&DOOR);
        let before = door.replaced(&label, answer);
        (
            before,
            door.answer(&label, answer, TOUCH.load(Ordering::Relaxed)),
        )
    };
    if let Some(before) = before {
        tell(actor, before, Answer::No).await;
    }
    tell(actor, label, answer).await;
}

async fn tell(actor: &ActorHandle, label: String, answer: Answer) {
    let role = match answer {
        Answer::Control => Role::FullControl,
        Answer::View => Role::ViewOnly,
        Answer::No => {
            // An error is a guest that gave up in the meantime.
            let _ = actor.revoke(label).await;
            return;
        }
    };
    if let Err(error) = actor.grant(label.clone(), role).await {
        // It gave up in the meantime. If not, it is not left waiting for an
        // answer that was given.
        tracing::info!(?error, "a guest could not be let in");
        let _ = actor.revoke(label).await;
    }
}

/// Sends the guest away before the application ends, which it does with its
/// window: the process stops there, and a guest that is told nothing goes on
/// looking for a phone that is gone.
pub(crate) fn goodbye(app: &AppHandle) {
    let host = app.state::<Host>();
    let Some(actor) = host.actor.get() else {
        return;
    };
    let _ = tauri::async_runtime::block_on(tokio::time::timeout(GOODBYE, async {
        let sessions = actor.status().await.unwrap_or_default();
        if sessions.is_empty() {
            return;
        }
        for session in sessions {
            let _ = actor.revoke(session.label).await;
        }
        tokio::time::sleep(Duration::from_millis(RESTART_CLOSE_FLUSH_MS)).await;
    }));
}

fn encodes_in_hardware() -> bool {
    probe_hardware(EncoderConfig::default()).is_some()
}

/// Asks the system for the screen, which asks the person, and begins to take
/// guests. `texts` is what the notification says, in the page's language.
/// `false` if the person said no.
///
/// A phone that would have to encode the picture with its processor is not
/// shown at all: it would get hot and still be slow.
#[tauri::command]
pub(crate) async fn share(
    app: AppHandle,
    host: State<'_, Host>,
    texts: serde_json::Value,
) -> Result<bool, String> {
    let encodes = tauri::async_runtime::spawn_blocking(encodes_in_hardware);
    if !encodes.await.map_err(|error| error.to_string())? {
        return Err(NO_ENCODER.to_owned());
    }
    let device = app.state::<device::Device>();
    device.local_network().await;
    // Before the screen: a host that cannot start has nothing to ask it for.
    host.actor(&app).await?;
    lock(&host.seen).code = None;
    device.share(texts).await.map_err(|error| error.to_string())
}

/// How it stands.
#[tauri::command]
#[allow(
    clippy::needless_pass_by_value,
    reason = "a command is handed its state by value"
)]
pub(crate) fn share_state(host: State<'_, Host>) -> Sharing {
    Sharing {
        shown: SHOWN.load(Ordering::Relaxed),
        hands: HANDS.load(Ordering::Relaxed),
        touch: TOUCH.load(Ordering::Relaxed),
        seen: lock(&host.seen).clone(),
    }
}

/// An invite for another device's camera, and for sending.
#[derive(Debug, Serialize)]
pub(crate) struct Drawn {
    link: String,
    /// The link as a QR code, an SVG document.
    svg: String,
}

/// Draws the invite `code`. Black on white in the dark too, and with the least
/// redundancy there is, as on a computer (ADR 0192).
#[tauri::command]
pub(crate) fn share_qr(code: &str) -> Result<Drawn, String> {
    let link = invite_link(invite_code_in(code).map_err(|error| error.to_string())?);
    let svg = QrCode::with_error_correction_level(&link, EcLevel::L)
        .map_err(|error| error.to_string())?
        .render()
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(Drawn { link, svg })
}

/// Answers the guest `label`, or ends its session.
#[tauri::command]
pub(crate) async fn share_answer(
    host: State<'_, Host>,
    label: String,
    answer: Answer,
) -> Result<(), String> {
    if let Some(actor) = host.actor.get() {
        say(actor, label, answer).await;
    }
    Ok(())
}

/// Replaces the invite: the one given out so far leads nowhere from now on.
#[tauri::command]
pub(crate) async fn share_renew(host: State<'_, Host>) -> Result<(), String> {
    if let Some(actor) = host.actor.get() {
        let invite = actor
            .invite_create(Role::FullControl, true)
            .await
            .map_err(|error| format!("{error:?}"))?;
        lock(&host.seen).code = Some(invite.code);
    }
    Ok(())
}

// --- what Phone.kt calls ---------------------------------------------------

/// The size to draw a screen of this size at: the width in the upper half.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_size(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    width: jint,
    height: jint,
) -> jlong {
    let (width, height) = drawn_size(width.unsigned_abs(), height.unsigned_abs(), LONGEST_SIDE);
    (jlong::from(width) << 32) | jlong::from(height)
}

/// A surface to draw the screen into, or null.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_surface(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    width: jint,
    height: jint,
) -> jobject {
    match android::open(width.unsigned_abs(), height.unsigned_abs()) {
        // SAFETY: `env` is the one this call came in with, on its own thread.
        Ok(window) => unsafe { window.to_surface(env.get_raw()) },
        Err(error) => {
            tracing::warn!(%error, "nothing to draw the screen into");
            std::ptr::null_mut()
        }
    }
}

/// The screen is being drawn, or not any more.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_shown(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    on: jboolean,
    hands: jboolean,
) {
    HANDS.store(hands != 0, Ordering::Relaxed);
    if on == 0 {
        SHOWN.store(false, Ordering::Relaxed);
        android::close();
    } else {
        // What the guest of the last time still wanted.
        lock(&ORDERS).clear();
        SHOWN.store(true, Ordering::Relaxed);
    }
}

/// The phone went to another network. Android says so to applications but not
/// to native code, which would find out by waiting.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_moved(_env: JNIEnv<'_>, _class: JClass<'_>) {
    MOVED.notify_one();
}

/// The next order, or null if there was none for a while. `touch` is whether
/// there is somebody to perform a guest's input.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_next(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    touch: jboolean,
) -> jstring {
    TOUCH.store(touch != 0, Ordering::Relaxed);
    next_order()
        .and_then(|order| env.new_string(order).ok())
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

/// What the person answered in the notification: 2 control, 1 view, 0 no.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_answer(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    label: JString<'_>,
    answer: jint,
) {
    let Ok(label) = env.get_string(&label).map(String::from) else {
        return;
    };
    let answer = match answer {
        2 => Answer::Control,
        1 => Answer::View,
        _ => Answer::No,
    };
    lock(&ANSWERS).push((label, answer));
}
