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
use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong, jobject, jstring};
use lumepeer_core::consent::{HostAttendance, Role, SessionKind};
use lumepeer_core::protocol::InputEventPayload;
use lumepeer_media::capture::{
    CaptureController, CaptureTarget, InputCapability, InputInjector, android,
};
use lumepeer_media::encode::{EncoderConfig, probe_hardware};
use lumepeer_net::keystore::MemoryKeystore;
use lumepeer_runtime::clipboard_os::{ClipboardError, OsClipboard};
use lumepeer_runtime::network::{
    ActorHandle, ActorPolicy, ActorStores, SessionSnapshot, SessionStateDto, spawn_actor_with,
};
use lumepeer_runtime::network_mode::EndpointPlan;
use lumepeer_runtime::view::{HostMedia, MediaHealth, ViewSurface, ViewWindows};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _, State};
use tokio::sync::OnceCell;

use crate::device;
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
/// Orders nobody has performed. More than this is a service that is stuck.
const ORDERS_MAX: usize = 256;
/// Where the relay measurements of ADR 0098 are kept, in the cache directory.
const RELAY_CACHE_FILE: &str = "relays-host.json";

/// Whether the system draws this phone's screen for a guest right now.
static SHOWN: AtomicBool = AtomicBool::new(false);
static ORDERS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static ORDERED: Condvar = Condvar::new();
/// The guest's pointer and keyboard. One, as there is one guest at a time.
static INPUT: Mutex<Option<Orders>> = Mutex::new(None);
/// What the person answered in the notification: the guest and [`Answer`].
static ANSWERS: Mutex<Vec<(String, Answer)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a person says to a guest.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Answer {
    /// See the screen and use the phone.
    Control,
    /// See the screen.
    View,
    /// Neither. Ends a session that is on.
    No,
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
    control: bool,
}

/// The state of [`share_state`].
#[derive(Debug, Serialize)]
pub(crate) struct Sharing {
    shown: bool,
    /// Whether the accessibility service is on: without it a guest only looks.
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
                let actor = start(app).await.map_err(|error| error.to_string())?;
                tauri::async_runtime::spawn(watch(actor.clone(), Arc::clone(&self.seen)));
                Ok(actor)
            })
            .await
    }
}

/// A host under a key of its own: with the guest's, the two endpoints of this
/// application would push each other off the relay.
async fn start(app: &AppHandle) -> Result<ActorHandle, lumepeer_net::NetError> {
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
    Ok(spawn_actor_with(
        endpoint,
        identity,
        Arc::new(NoWindows),
        HostMedia {
            capture: Arc::new(Mutex::new(CaptureController::new(
                Box::new(android::AndroidCapturer::default()),
                CaptureTarget::PrimaryDisplay,
            ))),
            health: Arc::new(MediaHealth::healthy()),
            injector: Some(Box::new(Hands)),
            hardware_h264: || probe_hardware(EncoderConfig::default()).is_some(),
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
    ))
}

/// Looks after the sessions for as long as the application runs: nobody is
/// here while the screen is not shown, and one guest at a time while it is. A
/// second one could be let in by the first, who has the phone in hand.
async fn watch(actor: ActorHandle, seen: Arc<Mutex<Seen>>) {
    let mut looks = 0u32;
    loop {
        tokio::time::sleep(LOOK).await;
        let answers = std::mem::take(&mut *lock(&ANSWERS));
        for (label, answer) in answers {
            say(&actor, label, answer).await;
        }
        let Ok(sessions) = actor.status().await else {
            return;
        };
        let shown = SHOWN.load(Ordering::Relaxed);
        let mut guest = None;
        // Whoever is in already comes first, then whoever asked first.
        let (here, waiting): (Vec<_>, Vec<_>) = sessions
            .into_iter()
            .partition(|session| session.state == SessionStateDto::Active);
        for session in here.into_iter().chain(waiting) {
            if shown && session.kind == SessionKind::Screen && guest.is_none() {
                guest = Some(as_guest(&session));
            } else {
                let _ = actor.revoke(session.label).await;
            }
        }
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
        if seen.guest != guest {
            if !guest.as_ref().is_some_and(|guest| guest.control)
                && let Some(lift) = lock(&INPUT).take().and_then(|mut input| input.let_go())
            {
                order(lift);
            }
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

fn as_guest(session: &SessionSnapshot) -> Guest {
    Guest {
        label: session.label.clone(),
        name: session
            .device
            .as_ref()
            .map(|device| device.name.clone())
            .unwrap_or_default(),
        waiting: session.state == SessionStateDto::Pending,
        control: session.input,
    }
}

async fn say(actor: &ActorHandle, label: String, answer: Answer) {
    let said = match answer {
        Answer::Control => actor.grant(label, Role::FullControl).await,
        Answer::View => actor.grant(label, Role::ViewOnly).await,
        Answer::No => actor.revoke(label).await,
    };
    if let Err(error) = said {
        // The guest gave up in the meantime.
        tracing::info!(?error, "the answer came to nobody");
    }
}

/// Asks the system for the screen, which asks the person, and begins to take
/// guests. `texts` is what the notification says, in the page's language.
/// `false` if the person said no.
#[tauri::command]
pub(crate) async fn share(
    app: AppHandle,
    host: State<'_, Host>,
    texts: serde_json::Value,
) -> Result<bool, String> {
    let device = app.state::<device::Device>();
    device.local_network().await;
    // Before the screen: a host that cannot start has nothing to ask it for.
    host.actor(&app).await?;
    lock(&host.seen).code = None;
    device.share(texts).await.map_err(|error| error.to_string())
}

/// How it stands.
#[tauri::command]
pub(crate) async fn share_state(app: AppHandle, host: State<'_, Host>) -> Result<Sharing, String> {
    Ok(Sharing {
        shown: SHOWN.load(Ordering::Relaxed),
        touch: app.state::<device::Device>().touch().await,
        seen: lock(&host.seen).clone(),
    })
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
) {
    SHOWN.store(on != 0, Ordering::Relaxed);
    if on == 0 {
        android::close();
    }
}

/// The next order, or null if there was none for a while.
#[unsafe(no_mangle)]
extern "system" fn Java_io_insigmo_lumepeer_Phone_next(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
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
