//! The other end of the browser spike (plan batch 10, ADR 0200).
//!
//! `host [--busy | --film | --phone | --screen] [--talk] [--direct] [secs]` is the product's session runtime with an
//! identity of its own and nothing on disk. Its screen is synthetic: moving
//! bars at 60 pictures a second, 1280x720, or with `--busy` a scrolling
//! 1920x1080 texture that costs an encoder all the bits it is given, or with
//! `--film` one about as hard as a film. With `--phone` it is a phone's,
//! upright and then on its side, a turn every ten seconds (ADR 0214). Its
//! pointer is synthetic too, so nobody's desktop is touched. It lets every
//! guest in: run it only for a measurement. `--screen` shows the real screen
//! instead, to view only. With `--talk` it also writes to its guest, copies
//! text and a file, takes every file it is offered, and says on stderr what
//! came: the other half of a check of the whole page (ADR 0203). With
//! `--direct` its invite names no relay and no address of iroh's, only the
//! direct transport: a host on a network that lets no relay through (ADR 0208).
//! With `--password` it lets a guest in by hand once and trusts it from then on:
//! the next time it wants the device password, `correct horse`, and lets the
//! guest only watch, as a computer does until its owner says more (ADR 0217).
//!
//! `guest <code> [secs] [--saver]` is the same runtime as the guest, for the
//! numbers the browser is compared with; `--saver` asks for the data saver
//! preset (ADR 0196).
//!
//! How the time from input to picture is measured without decoding anything:
//! the guest sends pointer moves whose `scancode` counts up (the host maps `x`
//! and `y` onto a monitor, so those do not arrive as sent), and the synthetic
//! screen writes the last count it saw into the low digits of each picture's
//! timestamp, which travels unchanged. Both guests read it the same way.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lumepeer_core::consent::{HostAttendance, Role};
use lumepeer_core::protocol::{InputDetail, InputEventPayload};
use lumepeer_media::capture::{
    CaptureController, CaptureTarget, Frame, InputCapability, InputInjector, PixelFormat,
    ScreenCapturer,
};
use lumepeer_net::InviteTicket;
use lumepeer_net::keystore::MemoryKeystore;
use lumepeer_runtime::clipboard_os::{ClipboardError, OsClipboard};
use lumepeer_runtime::network::{
    ActorHandle, ActorPolicy, ActorStores, ConnectPhase, SessionStateDto, default_capture,
    spawn_actor_with,
};
use lumepeer_runtime::view::{HostMedia, MediaHealth, ViewSurface, ViewWindows};

const FPS: u64 = 60;
/// Timestamps are whole milliseconds plus the last pointer move's count in
/// microseconds, so the encoder still sees the true frame rate.
const STAMP: u64 = 1_000;

/// What `--password` wants of a guest it has met.
const PASSWORD: &str = "correct horse";

type Outcome<T> = Result<T, Failure>;

/// Whatever went wrong, as text: the runtime's errors are data for a window
/// and no `std::error::Error`.
struct Failure(String);

impl<E: std::fmt::Debug> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(format!("{error:?}"))
    }
}

/// How far the texture scrolls before it starts over, in pixels.
const TRAVEL: usize = 1200;

/// A phone's screen as ADR 0212 sends it, and how long it is held one way.
const PHONE: (usize, usize) = (862, 1920);
const TURN: Duration = Duration::from_secs(10);

/// What a 1920x1080 picture is made of.
#[derive(Debug, Clone, Copy)]
enum Texture {
    /// Costs an encoder more than any real screen does.
    Noise,
    /// About as hard as a film.
    Film,
}

/// A texture scrolling sideways.
#[derive(Debug)]
struct Scroll {
    width: usize,
    height: usize,
    /// BGRA, `width + TRAVEL` pixels to a row.
    texture: Vec<u8>,
    seen: Arc<AtomicU16>,
    started: Instant,
    due: Instant,
    index: u64,
}

impl Scroll {
    fn new((width, height): (usize, usize), busy: Option<Texture>, seen: Arc<AtomicU16>) -> Self {
        let mut noise = 0x2545_f491_u32;
        let mut texture = Vec::with_capacity((width + TRAVEL) * height * 4);
        let mut blocks = vec![0u8; (width + TRAVEL) / 4 + 1];
        for y in 0..height {
            if y % 4 == 0 {
                for block in &mut blocks {
                    noise ^= noise << 13;
                    noise ^= noise >> 17;
                    noise ^= noise << 5;
                    *block = (noise >> 24) as u8;
                }
            }
            for x in 0..width + TRAVEL {
                let value = match busy {
                    Some(Texture::Noise) => blocks[x / 4],
                    // Shapes tens of pixels wide with a faint grain on them.
                    Some(Texture::Film) => {
                        let wave = |at: usize, period: f32| (at as f32 / period).sin();
                        let shape = wave(x, 23.0) * wave(y, 31.0) + wave(x + y, 57.0);
                        (118.0 + shape * 50.0) as u8 + blocks[x / 4] / 24
                    }
                    None => (((x + y / 4) / 48) % 5 * 50) as u8,
                };
                texture.extend([value, value / 2 + 40, 200 - value / 2, 255]);
            }
        }
        let now = Instant::now();
        Self {
            width,
            height,
            texture,
            seen,
            started: now,
            due: now,
            index: 0,
        }
    }
}

impl ScreenCapturer for Scroll {
    fn start(&mut self, _target: CaptureTarget) -> lumepeer_media::Result<()> {
        Ok(())
    }

    fn next_frame(&mut self) -> lumepeer_media::Result<Option<Frame>> {
        let now = Instant::now();
        if now < self.due {
            std::thread::sleep(self.due - now);
        }
        self.due = (self.due + Duration::from_micros(1_000_000 / FPS)).max(Instant::now());
        self.index += 1;
        let seen = u64::from(self.seen.load(Ordering::Relaxed));
        let from = (self.index as usize * 6 % TRAVEL) * 4;
        let mut data = Vec::with_capacity(self.width * self.height * 4);
        for row in self.texture.chunks_exact((self.width + TRAVEL) * 4) {
            data.extend_from_slice(&row[from..from + self.width * 4]);
        }
        let millis = self.started.elapsed().as_millis() as u64;
        Ok(Some(Frame::cpu(
            self.width as u32,
            self.height as u32,
            PixelFormat::Bgra8,
            millis * STAMP + seen % STAMP,
            data,
        )))
    }

    fn waits_for_change(&self) -> bool {
        true
    }

    fn stop(&mut self) {}

    fn input_capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

/// A phone that somebody keeps turning.
#[derive(Debug)]
struct Phone {
    upright: Scroll,
    lying: Scroll,
}

impl ScreenCapturer for Phone {
    fn start(&mut self, _target: CaptureTarget) -> lumepeer_media::Result<()> {
        Ok(())
    }

    fn next_frame(&mut self) -> lumepeer_media::Result<Option<Frame>> {
        let turns = self.upright.started.elapsed().as_secs() / TURN.as_secs();
        if turns.is_multiple_of(2) {
            self.upright.next_frame()
        } else {
            self.lying.next_frame()
        }
    }

    fn waits_for_change(&self) -> bool {
        true
    }

    fn stop(&mut self) {}

    fn input_capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

/// Remembers where the pointer would be, and moves nothing. A guest that
/// counts its moves says the count; those of one that does not are counted here.
#[derive(Debug)]
struct Remember {
    moves: Arc<AtomicU16>,
    talk: bool,
}

impl InputInjector for Remember {
    fn inject(&mut self, event: &InputEventPayload) -> lumepeer_media::Result<()> {
        if let InputDetail::PointerMove { .. } = event.detail {
            match u16::try_from(event.scancode).unwrap_or(0) {
                0 => self.moves.fetch_add(1, Ordering::Relaxed),
                count => self.moves.swap(count, Ordering::Relaxed),
            };
        } else if self.talk {
            eprintln!("talk: input {event:?}");
        }
        Ok(())
    }

    fn capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

/// The windows of a process that has none.
#[derive(Debug, Default)]
struct Rig {
    watching: Mutex<Option<String>>,
}

impl Rig {
    /// The session this process watches as a guest, if there is one.
    fn watched(&self) -> Option<String> {
        self.watching.lock().ok()?.clone()
    }
}

impl ViewWindows for Rig {
    fn open(&self, _: &str, peer_label: &str, _: &str, _: bool, _: ViewSurface) {
        if let Ok(mut watching) = self.watching.lock() {
            *watching = Some(peer_label.to_owned());
        }
    }
    fn close(&self, _: &str) {
        if let Ok(mut watching) = self.watching.lock() {
            *watching = None;
        }
    }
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
    /// Keeps the input away from the installed service's injector, which
    /// would move this machine's real pointer.
    fn injects_as_system(&self) -> bool {
        true
    }
}

/// This machine's clipboard is nobody's business here.
struct NoClipboard;

impl OsClipboard for NoClipboard {
    fn read_text(&mut self) -> Option<String> {
        None
    }
    fn write_text(&mut self, _: &str) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unavailable)
    }
    fn read_file_paths(&mut self) -> Option<Vec<PathBuf>> {
        None
    }
    fn write_file_paths(&mut self, _: &[PathBuf]) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unavailable)
    }
}

/// What `--talk` copied and what its guest did.
#[derive(Debug, Default)]
struct Copied {
    text: Option<String>,
    files: Option<Vec<PathBuf>>,
}

/// A clipboard of the rig's own.
struct RigClipboard(Arc<Mutex<Copied>>);

impl OsClipboard for RigClipboard {
    fn read_text(&mut self) -> Option<String> {
        self.0.lock().ok()?.text.clone()
    }
    fn write_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        eprintln!("talk: clipboard {text:?}");
        if let Ok(mut copied) = self.0.lock() {
            copied.text = Some(text.to_owned());
        }
        Ok(())
    }
    fn read_file_paths(&mut self) -> Option<Vec<PathBuf>> {
        self.0.lock().ok()?.files.clone()
    }
    fn write_file_paths(&mut self, _: &[PathBuf]) -> Result<(), ClipboardError> {
        Err(ClipboardError::Unavailable)
    }
}

/// `--talk`: the person at the host, who writes, copies and takes files.
struct Talk {
    copied: Arc<Mutex<Copied>>,
    dir: PathBuf,
    heard: usize,
    turns: u32,
}

impl Talk {
    fn new() -> Outcome<Self> {
        let dir = std::env::temp_dir().join(format!("browser-spike-talk-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("from-the-host.bin"), vec![7u8; 3 * 1024 * 1024])?;
        eprintln!("talk: files go to {}", dir.display());
        Ok(Self {
            copied: Arc::default(),
            dir,
            heard: 0,
            turns: 0,
        })
    }

    async fn turn(&mut self, host: &ActorHandle, label: &str) -> Outcome<()> {
        // Ten turns a second. What is on the clipboard at the start of a
        // session is not news, and a copied file hides the text beside it.
        self.turns += 1;
        if self.turns == 20 {
            host.chat_send(label.to_owned(), "Hello from the host".to_owned())
                .await?;
        }
        if let Ok(mut copied) = self.copied.lock() {
            match self.turns {
                20 => copied.text = Some("copied on the host".to_owned()),
                50 => copied.files = Some(vec![self.dir.join("from-the-host.bin")]),
                80 => copied.files = None,
                _ => {}
            }
        }
        let said = host.chat_transcript(label.to_owned()).await?;
        for entry in said.iter().skip(self.heard).filter(|e| !e.outgoing) {
            eprintln!("talk: chat {:?}", entry.text);
        }
        self.heard = said.len();
        let files = host.file_transfers().await?;
        for offer in files.offers {
            eprintln!("talk: offered {:?}, {} bytes", offer.name, offer.size);
            host.file_accept(label.to_owned(), true, Some(self.dir.display().to_string()))
                .await?;
        }
        Ok(())
    }
}

fn stores() -> ActorStores {
    ActorStores {
        history_path: None,
        address_book_path: None,
        invite_path: None,
        keystore: Box::new(MemoryKeystore::new()),
        remembered_password_keystore: Box::new(MemoryKeystore::new()),
        audit: None,
        h265: Arc::default(),
        wake_path: None,
        network_mode: Arc::default(),
        endpoint_plan: Default::default(),
    }
}

async fn actor(
    windows: Arc<dyn ViewWindows>,
    media: HostMedia,
    policy: ActorPolicy,
    copied: Option<Arc<Mutex<Copied>>>,
    secret: iroh::SecretKey,
) -> Outcome<ActorHandle> {
    let relayed = !policy.obfuscated;
    let identity = ed25519_dalek::SigningKey::from_bytes(&secret.to_bytes());
    let endpoint = lumepeer_net::app::bind(secret, None, None).await?;
    if relayed {
        tokio::time::timeout(Duration::from_secs(20), endpoint.online()).await?;
    }
    Ok(spawn_actor_with(
        endpoint,
        identity,
        windows,
        media,
        Box::new(move || match copied {
            Some(copied) => Box::new(RigClipboard(copied)),
            None => Box::new(NoClipboard),
        }),
        stores(),
        policy,
    ))
}

fn nothing_to_show() -> HostMedia {
    HostMedia {
        capture: Arc::new(Mutex::new(CaptureController::new(
            Box::new(lumepeer_media::capture::StubCapturer::default()),
            CaptureTarget::PrimaryDisplay,
        ))),
        health: Arc::new(MediaHealth::without_capture()),
        injector: None,
        hardware_h264: || false,
    }
}

/// `code` with nothing left in it but the direct transport.
fn only_direct(code: &str, secret: &iroh::SecretKey) -> Outcome<String> {
    let ticket = InviteTicket::from_code(code)?;
    if ticket.obfuscated_addr.is_none() {
        return Err("no reflector answered: there is no direct transport from here".into());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    Ok(InviteTicket::issue_with_id(
        &ed25519_dalek::SigningKey::from_bytes(&secret.to_bytes()),
        &iroh::EndpointAddr::from(secret.public()),
        ticket.allowed_request,
        now,
        ticket.invite_id,
        ticket.obfuscated_addr,
        ticket.host_cert_fingerprint,
    )?
    .to_code()?)
}

async fn host(
    screen: bool,
    phone: bool,
    busy: Option<Texture>,
    talk: bool,
    direct: bool,
    password: bool,
    secs: u64,
) -> Outcome<()> {
    let mut talk = talk.then(Talk::new).transpose()?;
    let (media, role) = if screen {
        (default_capture(None), Role::ViewOnly)
    } else {
        let seen = Arc::new(AtomicU16::new(0));
        let real = default_capture(None);
        let scroll = |size| Scroll::new(size, busy, Arc::clone(&seen));
        let capturer: Box<dyn ScreenCapturer> = if phone {
            Box::new(Phone {
                upright: scroll(PHONE),
                lying: scroll((PHONE.1, PHONE.0)),
            })
        } else if busy.is_some() {
            Box::new(scroll((1920, 1080)))
        } else {
            Box::new(scroll((1280, 720)))
        };
        (
            HostMedia {
                capture: Arc::new(Mutex::new(CaptureController::new(
                    capturer,
                    CaptureTarget::PrimaryDisplay,
                ))),
                health: Arc::new(MediaHealth::healthy()),
                injector: Some(Box::new(Remember {
                    moves: seen,
                    talk: talk.is_some(),
                })),
                hardware_h264: real.hardware_h264,
            },
            Role::FullControl,
        )
    };
    let secret = iroh::SecretKey::generate();
    let host = actor(
        Arc::new(Rig::default()),
        media,
        ActorPolicy::hosting(direct),
        talk.as_ref().map(|talk| Arc::clone(&talk.copied)),
        secret.clone(),
    )
    .await?;
    let code = host.invite_create(role, true).await?.code;
    println!(
        "{}",
        if direct {
            only_direct(&code, &secret)?
        } else {
            code
        }
    );
    if password {
        // The phone's checks are of a guest who may only watch (ADR 0217); a
        // new password would grant full control (ADR 0219).
        host.unattended_set_role(Role::ViewOnly).await?;
        host.unattended_set_password(PASSWORD.to_owned()).await?;
    }
    let mut trusted = Vec::new();
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        for session in host.status().await? {
            if password && trusted.contains(&session.label) {
                continue;
            }
            if session.state == SessionStateDto::Pending {
                eprintln!("letting {} in as {role:?}", session.label);
                host.grant(session.label, role).await?;
            } else if password {
                let label = session.label.clone();
                host.address_book_upsert(label, "guest".to_owned(), Vec::new(), String::new())
                    .await?;
                host.address_book_set_trusted(session.label.clone(), true)
                    .await?;
                eprintln!("{} needs the password from now on", session.label);
                trusted.push(session.label);
            } else if let Some(talk) = &mut talk {
                talk.turn(&host, &session.label).await?;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

fn percentile(sorted: &[f64], share: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    sorted
        .get((last as f64 * share).round() as usize)
        .copied()
        .unwrap_or(f64::NAN)
}

async fn guest(code: String, secs: u64, saver: bool) -> Outcome<()> {
    let windows = Arc::new(Rig::default());
    let guest = actor(
        Arc::clone(&windows) as Arc<dyn ViewWindows>,
        nothing_to_show(),
        ActorPolicy::not_hosting(false),
        None,
        iroh::SecretKey::generate(),
    )
    .await?;
    let started = Instant::now();
    guest.invite_connect(code).await?;
    let label = loop {
        if let Some(label) = windows.watched() {
            break label;
        }
        if started.elapsed() > Duration::from_secs(30) {
            return Err(format!("no session: {:?}", guest.connect_state().await?.phase).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let (scale, fps, ceiling) = if saver {
        (50, 20, Some(1500))
    } else {
        (100, FPS as u8, None)
    };
    guest
        .set_stream_scale(label.clone(), scale, fps, false, ceiling)
        .await?;

    let pings = tokio::spawn({
        let (guest, label) = (guest.clone(), label.clone());
        async move {
            let mut sent = Vec::new();
            for count in 1..STAMP as u16 {
                let event = InputEventPayload {
                    logical: 0,
                    scancode: count.into(),
                    modifiers: 0,
                    detail: InputDetail::PointerMove { x: count, y: 0 },
                };
                sent.push((count, Instant::now()));
                if guest.input(label.clone(), event).await.is_err()
                    || started.elapsed() > Duration::from_secs(secs)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            sent
        }
    });

    // Every chunk the window would decode, as it arrives.
    let mut seen: Vec<(u16, Instant)> = Vec::new();
    let mut rows = Vec::new();
    let mut second = Instant::now();
    while started.elapsed() < Duration::from_secs(secs) {
        let chunk = guest.view_chunk(&label, false).await?;
        let at = Instant::now();
        for stamp in stamps(&chunk) {
            let count = (stamp % STAMP) as u16;
            if seen.last().is_none_or(|(last, _)| *last != count) {
                seen.push((count, at));
            }
        }
        if second.elapsed() >= Duration::from_secs(1) {
            second = at;
            rows.push(guest.view_media_stats(&label)?);
        }
    }
    let sent = pings.await?;
    // The host gives control to one guest at a time: leave, so the next one
    // can have it.
    guest.leave_view(label).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    // The picture may still carry a count of the guest before this one, so
    // only an arrival after the sending counts.
    let mut delays: Vec<f64> = sent
        .iter()
        .filter_map(|(count, sent)| {
            let (_, at) = seen.iter().find(|(x, at)| x == count && at >= sent)?;
            Some(at.duration_since(*sent).as_secs_f64() * 1000.0)
        })
        .collect();
    delays.sort_by(f64::total_cmp);
    // The first five seconds are the controller finding the link.
    let steady = rows.get(5..).unwrap_or_default();
    let mean = |pick: fn(&lumepeer_runtime::media_stats::MediaStatsSnapshot) -> u32| {
        steady.iter().map(|r| f64::from(pick(r))).sum::<f64>() / steady.len().max(1) as f64
    };
    println!(
        "native: fps {:.1}, kbit/s {:.0}, input to picture ms p50 {:.0} p90 {:.0} (n {}), rtt {:?}, relay {:?}, packets lost {:?}",
        mean(|r| r.fps),
        mean(|r| r.kbps),
        percentile(&delays, 0.5),
        percentile(&delays, 0.9),
        delays.len(),
        rows.last().and_then(|r| r.rtt_ms),
        rows.last().and_then(|r| r.relay),
        rows.last().and_then(|r| r.lost_packets),
    );
    Ok(())
}

/// A guest that does what standard input says, a line at a time, and writes the
/// host's picture to `out` as it comes: for trying a phone as a host (ADR
/// 0212), which has no other guest that can be told what to do. Places are in
/// thousandths of the screen.
///
/// `move x y` | `down` | `up` | `right` | `middle` | `wheel dy` | `type text` |
/// `key logical scancode modifiers`, the numbers in hexadecimal | `wait ms` |
/// `pinch dy` | `probe`: a click, and how long until the picture changed after
/// it, which on a still screen is what a person waits
///
/// Says when the session's state, the input grant or the picture's status
/// changes, with the milliseconds since the start. Ends with `over` when the
/// session does without this side ending it: one whose link dropped is given the
/// time to come back first.
async fn drive(code: String, out: PathBuf) -> Outcome<()> {
    use std::io::{BufRead as _, Write as _};

    let windows = Arc::new(Rig::default());
    let guest = actor(
        Arc::clone(&windows) as Arc<dyn ViewWindows>,
        nothing_to_show(),
        // The direct transport too: a phone often stands on this very network,
        // which may let no relay through (ADR 0208).
        ActorPolicy::not_hosting(true),
        None,
        iroh::SecretKey::generate(),
    )
    .await?;
    let asked = Instant::now();
    let at = move || asked.elapsed().as_millis();
    guest.invite_connect(code).await?;
    let states = tokio::spawn({
        let guest = guest.clone();
        async move {
            let mut before = String::new();
            while let Ok(state) = guest.connect_state().await {
                let now = format!("{:?}", state.phase);
                if now != before {
                    eprintln!("{} ms: {now}", at());
                    before = now;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    });
    let label = loop {
        if let Some(label) = windows.watched() {
            break label;
        }
        let phase = guest.connect_state().await?.phase;
        // Longer than a phone waits for its person.
        if matches!(phase, ConnectPhase::Denied | ConnectPhase::Failed)
            || asked.elapsed() > Duration::from_secs(120)
        {
            return Err(format!("{} ms: no session: {phase:?}", at()).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let probed = Arc::new(Mutex::new(None::<Instant>));
    guest
        .set_stream_scale(label.clone(), 100, FPS as u8, false, None)
        .await?;
    let picture = tokio::spawn({
        let (guest, label, probed) = (guest.clone(), label.clone(), Arc::clone(&probed));
        async move {
            let Ok(mut file) = std::fs::File::create(out) else {
                return;
            };
            let mut second = Instant::now();
            let mut before = None;
            loop {
                let Ok(chunk) = guest.view_chunk(&label, false).await else {
                    if before.take().is_some() {
                        eprintln!("{} ms: no picture any more", at());
                    }
                    // It comes back with a session that is resumed.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let now = chunk.first().zip(chunk.get(1)).map(|(status, flags)| {
                    (
                        *status,
                        flags & lumepeer_runtime::view::VIEW_FLAG_INPUT != 0,
                    )
                });
                if now != before
                    && let Some((status, input)) = now
                {
                    eprintln!("{} ms: status {status}, input {input}", at());
                    before = now;
                }
                for frame in frames(&chunk) {
                    let _ = file.write_all(frame);
                    if let Some(since) = probed.lock().ok().and_then(|mut probed| probed.take()) {
                        eprintln!("changed after {} ms", since.elapsed().as_millis());
                    }
                }
                if second.elapsed() >= Duration::from_secs(1) {
                    second = Instant::now();
                    if let Ok(stats) = guest.view_media_stats(&label) {
                        eprintln!("{:.0} fps, {} kbit/s", stats.fps, stats.kbps);
                    }
                }
            }
        }
    });
    // Read off the runtime: the picture has to go on meanwhile.
    let (lines, mut orders) = tokio::sync::mpsc::channel(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let button = lumepeer_core::protocol::POINTER_BUTTON_LOGICAL_BASE;
    loop {
        let line = tokio::select! {
            line = orders.recv() => line,
            () = left(&windows) => {
                eprintln!("{} ms: over", at());
                return Ok(());
            }
        };
        let Some(line) = line else { break };
        let (verb, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let numbers = |radix| -> Vec<u32> {
            rest.split(' ')
                .filter_map(|word| u32::from_str_radix(word, radix).ok())
                .collect()
        };
        let press = |logical, scancode, modifiers, detail| InputEventPayload {
            logical,
            scancode,
            modifiers,
            detail,
        };
        let click = |logical, scancode, modifiers| {
            [InputDetail::Press, InputDetail::Release]
                .map(|detail| press(logical, scancode, modifiers, detail))
        };
        let events: Vec<InputEventPayload> = match (verb, numbers(10).as_slice()) {
            ("move", &[x, y]) => {
                let of = |part: u32| u16::try_from(part * 65_535 / 1_000).unwrap_or(u16::MAX);
                let (x, y) = (of(x), of(y));
                vec![press(0, 0, 0, InputDetail::PointerMove { x, y })]
            }
            ("down", _) => vec![press(button, 0, 0, InputDetail::Press)],
            ("up", _) => vec![press(button, 0, 0, InputDetail::Release)],
            ("middle", _) => click(button + 1, 0, 0).to_vec(),
            ("right", _) => click(button + 2, 0, 0).to_vec(),
            ("wheel", _) => {
                let dy = rest.parse().unwrap_or(0);
                vec![press(0, 0, 0, InputDetail::Wheel { dx: 0, dy })]
            }
            ("pinch", _) => {
                let dy = rest.parse().unwrap_or(0);
                let alt = lumepeer_core::protocol::MODIFIER_ALT;
                vec![press(0, 0, alt, InputDetail::Wheel { dx: 0, dy })]
            }
            ("probe", _) => {
                if let Ok(mut probed) = probed.lock() {
                    *probed = Some(Instant::now());
                }
                click(button, 0, 0).to_vec()
            }
            ("type", _) => rest
                .chars()
                .flat_map(|typed| click(u32::from(typed), 0, 0))
                .collect(),
            ("key", _) => match numbers(16).as_slice() {
                &[logical, scancode, modifiers] => click(logical, scancode, modifiers).to_vec(),
                _ => Vec::new(),
            },
            ("wait", &[ms]) => {
                tokio::time::sleep(Duration::from_millis(ms.into())).await;
                Vec::new()
            }
            _ => {
                eprintln!("not an order: {line}");
                Vec::new()
            }
        };
        for event in events {
            if let Err(error) = guest.input(label.clone(), event).await {
                eprintln!("{} ms: not sent: {error:?}", at());
            }
        }
    }
    picture.abort();
    states.abort();
    // Nothing to leave if the host ended it.
    let _ = guest.leave_view(label).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
}

/// Returns when `windows` has no session open any more.
async fn left(windows: &Rig) {
    while windows.watched().is_some() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The timestamps in one `view_chunk` answer.
fn stamps(chunk: &[u8]) -> Vec<u64> {
    parts(chunk).map(|(stamp, _)| stamp).collect()
}

/// The pictures in one `view_chunk` answer.
fn frames(chunk: &[u8]) -> impl Iterator<Item = &[u8]> {
    parts(chunk).map(|(_, frame)| frame)
}

/// The timestamps and pictures in one `view_chunk` answer, laid out as
/// `encode_chunk_response` documents: nine bytes of header, then frames of
/// `flags u8 | timestamp u64 | length u32 | bitstream`.
fn parts(chunk: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    let mut rest = chunk.get(9..).unwrap_or_default();
    std::iter::from_fn(move || {
        let (head, tail) = rest.split_at_checked(13)?;
        let stamp = u64::from_le_bytes(head[1..9].try_into().ok()?);
        let length = u32::from_le_bytes(head[9..13].try_into().ok()?);
        let (frame, after) = tail.split_at_checked(length as usize)?;
        rest = after;
        Some((stamp, frame))
    })
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(Failure(why)) => {
            eprintln!("{why}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Outcome<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("host") => {
            let rest: Vec<String> = args.collect();
            let has = |flag: &str| rest.iter().any(|a| a == flag);
            let secs = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(120);
            let busy = if has("--busy") {
                Some(Texture::Noise)
            } else {
                has("--film").then_some(Texture::Film)
            };
            host(
                has("--screen"),
                has("--phone"),
                busy,
                has("--talk"),
                has("--direct"),
                has("--password"),
                secs,
            )
            .await
        }
        Some("guest") => {
            let code = args.next().ok_or("which invite code?")?;
            let rest: Vec<String> = args.collect();
            let secs = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(40);
            guest(code, secs, rest.iter().any(|a| a == "--saver")).await
        }
        Some("drive") => {
            let code = args.next().ok_or("which invite code?")?;
            let out = args.next().ok_or("where does the picture go?")?;
            drive(code, out.into()).await
        }
        _ => Err(
            "drive <code> <picture.h264> < orders | host [--busy | --film | --phone | --screen] [--talk] [--direct] [secs] | guest <code> [secs] [--saver]"
                .into(),
        ),
    }
}
