//! The guest every other front end runs (`lumepeer_guest::session`; ADR
//! 0201), against the host this crate ships.

use std::io;

use lumepeer_core::consent::HostAttendance;
use lumepeer_guest::Pending;
use lumepeer_guest::files::{FileSink, Transfer, hash_source};
use lumepeer_guest::session::{End, Event, Join, Media, Session, SessionError, join};

use super::*;

struct Guest {
    session: Session,
    events: mpsc::Receiver<Event>,
    #[cfg_attr(
        not(feature = "encode-aom"),
        allow(
            dead_code,
            reason = "held so that the session has somewhere to send it"
        )
    )]
    media: Media,
}

impl Guest {
    async fn joining(host: &ActorHandle, role: Role, features: &[&str]) -> Self {
        let invite = host.invite_create(role, false).await.unwrap();
        let (session, events, media) = join(Join {
            endpoint: PeerEndpoint::bind_local(
                &lumepeer_net::LUMEPEER,
                iroh::SecretKey::generate(),
            )
            .await
            .unwrap(),
            direct: None,
            invite: invite.code,
            features: features.iter().map(|&f| f.to_owned()).collect(),
            datagrams: true,
            known_host: false,
        })
        .unwrap();
        Self {
            session,
            events,
            media,
        }
    }

    /// The next event `pick` accepts.
    async fn until<T>(&mut self, what: &str, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let event = self.events.recv().await.expect("the session is over");
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
    }

    async fn until_granted(&mut self) -> Role {
        self.until("the grant", |event| match event {
            Event::Granted(role) => Some(role),
            _ => None,
        })
        .await
    }

    async fn until_ended(&mut self) -> End {
        self.until("the end", |event| match event {
            Event::Ended(end) => Some(end),
            _ => None,
        })
        .await
    }

    async fn until_file(&mut self) -> (Transfer, bool) {
        self.until("the end of the file", |event| match event {
            Event::FileEnded {
                transfer,
                completed,
            } => Some((transfer, completed)),
            _ => None,
        })
        .await
    }
}

/// A guest let in, and the label its host knows it by.
async fn let_in(host: &ActorHandle, role: Role, features: &[&str]) -> (Guest, String) {
    let mut guest = Guest::joining(host, role, features).await;
    let label = wait_for_pending(host).await;
    host.grant(label.clone(), role).await.unwrap();
    assert_eq!(guest.until_granted().await, role);
    (guest, label)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_talks_and_shares_a_clipboard_with_the_host() {
    let (host, host_clipboard) = actor_with_clipboard(Arc::new(DetachedViewWindows)).await;
    let mut guest = Guest::joining(&host, Role::FullControl, &[]).await;
    let label = wait_for_pending(&host).await;
    host.grant(label.clone(), Role::FullControl).await.unwrap();
    guest.until_granted().await;

    guest.session.chat("hello".to_owned()).await.unwrap();
    wait_until_async("the host never read the chat", || async {
        host.chat_transcript(label.clone())
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.text == "hello")
    })
    .await;
    host.chat_send(label, "and hello".to_owned()).await.unwrap();
    let said = guest
        .until("the host's words", |event| match event {
            Event::Chat(text) => Some(text),
            _ => None,
        })
        .await;
    assert_eq!(said, "and hello");

    guest
        .session
        .clipboard("from here".to_owned())
        .await
        .unwrap();
    wait_until("the host's clipboard never changed", || {
        clipboard_writes(&host_clipboard) == ["from here"]
    })
    .await;
    a_few_poll_rounds().await;
    set_clipboard(&host_clipboard, "from there");
    let copied = guest
        .until("the host's clipboard", |event| match event {
            Event::Clipboard(text) => Some(text),
            _ => None,
        })
        .await;
    assert_eq!(copied, "from there");

    // What only a host says is not this guest's to say.
    assert!(matches!(
        guest.session.send(MessageKind::ConsentRevoke).await,
        Err(SessionError::NotCarried)
    ));

    guest.session.leave().await;
    assert!(matches!(guest.until_ended().await, End::Left));
    wait_until_async("the host still waits for a guest that left", || async {
        host.status()
            .await
            .unwrap()
            .iter()
            .all(|row| row.state != SessionStateDto::Active)
    })
    .await;
}

/// §10, ADR 0089: the link goes and the session does not, and nobody at the
/// host is asked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_resumes_a_session_whose_link_dropped() {
    let (host, _endpoint, _capture) = actor().await;
    let (mut guest, label) = let_in(&host, Role::ViewOnly, &[]).await;

    host.sever_links().await;
    guest
        .until("the reconnect", |event| {
            matches!(event, Event::Reconnecting).then_some(())
        })
        .await;
    assert_eq!(guest.until_granted().await, Role::ViewOnly);
    let rows = host.status().await.unwrap();
    assert!(
        rows.iter()
            .any(|row| row.label == label && row.state == SessionStateDto::Active),
        "the resumed session is the same one"
    );
    assert!(rows.iter().all(|row| row.state != SessionStateDto::Pending));

    host.revoke(label).await.unwrap();
    assert!(matches!(guest.until_ended().await, End::Revoked));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_hears_that_the_host_said_no() {
    let (host, _endpoint, _capture) = actor().await;
    let mut guest = Guest::joining(&host, Role::ViewOnly, &[]).await;
    let label = wait_for_pending(&host).await;
    host.revoke(label).await.unwrap();
    assert!(matches!(guest.until_ended().await, End::Denied));
    assert!(matches!(
        guest.session.chat("anyone?".to_owned()).await,
        Err(SessionError::Over)
    ));
}

/// ADR 0123: the device password is proved, a wrong one can be corrected, and
/// the retry typed before the host's next question is not lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_proves_the_device_password() {
    let (host, _endpoint, _capture) = actor().await;
    host.unattended_set_password(DEVICE_PASSWORD.to_owned())
        .await
        .unwrap();
    let secret = iroh::SecretKey::generate();
    let invite = host.invite_create(Role::ViewOnly, false).await.unwrap();
    let coming = |secret: iroh::SecretKey| {
        let invite = invite.code.clone();
        async move {
            let (session, events, media) = join(Join {
                endpoint: PeerEndpoint::bind_local(&lumepeer_net::LUMEPEER, secret)
                    .await
                    .unwrap(),
                direct: None,
                invite,
                features: Vec::new(),
                datagrams: true,
                known_host: false,
            })
            .unwrap();
            Guest {
                session,
                events,
                media,
            }
        }
    };
    // Only a device the host was told to trust is asked for a password.
    let mut guest = coming(secret.clone()).await;
    let label = wait_for_pending(&host).await;
    host.grant(label.clone(), Role::ViewOnly).await.unwrap();
    guest.until_granted().await;
    host.address_book_upsert(label.clone(), "own".to_owned(), Vec::new(), String::new())
        .await
        .unwrap();
    host.address_book_set_trusted(label.clone(), true)
        .await
        .unwrap();
    host.revoke(label).await.unwrap();
    guest.until_ended().await;

    let mut guest = coming(secret).await;
    let code_required = guest
        .until("the password question", |event| match event {
            Event::PasswordAsked { code_required } => Some(code_required),
            _ => None,
        })
        .await;
    assert!(!code_required);
    guest
        .session
        .password("wrong".to_owned(), None)
        .await
        .unwrap();
    let reason = guest
        .until("the refusal", |event| match event {
            Event::PasswordRefused(reason) => Some(reason),
            _ => None,
        })
        .await;
    assert_eq!(reason, UnattendedRejection::BadPassword);
    guest
        .session
        .password(DEVICE_PASSWORD.to_owned(), None)
        .await
        .unwrap();
    assert_eq!(guest.until_granted().await, Role::FullControl);
}

/// A sink that says what it was given, and only once it is whole.
struct Whole {
    bytes: Vec<u8>,
    done: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
}

impl FileSink for Whole {
    fn write(&mut self, bytes: Vec<u8>) -> Pending<'_, io::Result<()>> {
        self.bytes.extend(bytes);
        Box::pin(std::future::ready(Ok(())))
    }

    fn finish(self: Box<Self>) -> Pending<'static, io::Result<()>> {
        *self.done.lock().unwrap() = Some(self.bytes);
        Box::pin(std::future::ready(Ok(())))
    }
}

/// §9.2 with the bytes in memory on the guest's side, as a page has them:
/// one file each way, an empty one, and one the host declines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_moves_files_both_ways() {
    let scratch = Scratch::new("guest-files");
    let (host, _endpoint, _capture) = actor().await;
    let (mut guest, label) = let_in(
        &host,
        Role::ViewOnly,
        &[FEATURE_FILE_BROWSE, FEATURE_FILE_MANAGE],
    )
    .await;
    for grant in [IndependentGrant::FileTransfer, IndependentGrant::FileBrowse] {
        host.set_grant(label.clone(), grant, true).await.unwrap();
    }

    // Over one chunk, so that the acknowledgements in between are used.
    let mut bytes: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    let size = bytes.len() as u64;
    let hash = hash_source(&mut bytes, size).await.unwrap();
    for accepted in [false, true] {
        let offered = guest
            .session
            .offer_file("out.bin".to_owned(), size, hash, Box::new(bytes.clone()))
            .await
            .unwrap();
        wait_for_files(&host, "the offer never reached the host", |files| {
            !files.offers.is_empty()
        })
        .await;
        let into = accepted.then(|| scratch.0.to_string_lossy().into_owned());
        host.file_accept(label.clone(), accepted, into)
            .await
            .unwrap();
        assert_eq!(guest.until_file().await, (offered, accepted));
    }
    assert_eq!(std::fs::read(scratch.join("out.bin")).unwrap(), bytes);

    std::fs::write(scratch.join("empty.bin"), b"").unwrap();
    for name in ["out.bin", "empty.bin"] {
        let path = scratch.join(name).to_string_lossy().into_owned();
        guest
            .session
            .send(MessageKind::FileFetchRequest { path })
            .await
            .unwrap();
        let (offered, size) = guest
            .until("the host's offer", |event| match event {
                Event::FileOffered { name, size } => Some((name, size)),
                _ => None,
            })
            .await;
        let whole = std::fs::read(scratch.join(name)).unwrap();
        assert_eq!((offered.as_str(), size), (name, whole.len() as u64));
        let done = Arc::default();
        guest
            .session
            .answer_file(Some(Box::new(Whole {
                bytes: Vec::new(),
                done: Arc::clone(&done),
            })))
            .await
            .unwrap();
        let (transfer, completed) = guest.until_file().await;
        assert!(transfer.incoming && completed);
        assert_eq!(done.lock().unwrap().take(), Some(whole));
        wait_for_files(&host, "the host never heard that it arrived", |files| {
            files.transfers.iter().any(|row| {
                row.name == name && !row.incoming && row.state == TransferState::Completed
            })
        })
        .await;
    }
}

/// ADR 0047: copying is how a person at the host offers a file. More than a
/// guest keeps waiting are not shown, and every answer still means the file it
/// was given for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_front_ends_guest_takes_files_copied_on_the_host() {
    let scratch = Scratch::new("guest-copied");
    let (host, host_clipboard) = actor_with_clipboard(Arc::new(DetachedViewWindows)).await;
    let (mut guest, _label) = let_in(&host, Role::FullControl, &[]).await;
    let write = |name: &str| {
        let path = scratch.join(name);
        std::fs::write(&path, format!("what {name} holds")).unwrap();
        path
    };
    let offered = |event| match event {
        Event::FileOffered { name, .. } => Some(name),
        _ => None,
    };

    copy_files(&host_clipboard, &["a", "b"].map(write)).await;
    copy_files(&host_clipboard, &["c", "unshown"].map(write)).await;
    for name in ["a", "b", "c"] {
        assert_eq!(guest.until("the host's offer", offered).await, name);
    }
    guest.session.answer_file(None).await.unwrap();
    copy_files(&host_clipboard, &[write("d")]).await;
    assert_eq!(guest.until("the last offer", offered).await, "d");

    for name in ["b", "c", "d"] {
        let done = Arc::default();
        guest
            .session
            .answer_file(Some(Box::new(Whole {
                bytes: Vec::new(),
                done: Arc::clone(&done),
            })))
            .await
            .unwrap();
        let (transfer, completed) = guest.until_file().await;
        assert!(transfer.incoming && completed, "{name} did not arrive");
        let expected = format!("what {name} holds");
        assert_eq!(done.lock().unwrap().take(), Some(expected.into_bytes()));
    }
}

/// ADR 0141, ADR 0189: a real picture off the host's own encode loop, over
/// whichever path the two agreed on, starting with an intra frame.
#[cfg(feature = "encode-aom")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_front_ends_guest_receives_a_software_encoded_picture() {
    use lumepeer_guest::session::Picture;

    if !software_av1_runs_here() {
        return;
    }
    let capture: SharedCapture = Arc::new(std::sync::Mutex::new(CaptureController::new(
        Box::new(MovingCapturer::default()),
        CaptureTarget::PrimaryDisplay,
    )));
    let mut media = test_media(&capture);
    media.hardware_h264 = || false;
    let (host, _endpoint) = actor_with_media(Arc::new(DetachedViewWindows), media).await;
    let (mut guest, _label) = let_in(&host, Role::ViewOnly, &[FEATURE_CODEC_AV1]).await;
    let codec = guest
        .until("the codec", |event| match event {
            Event::Message(MessageKind::MediaCodec { codec }) => Some(codec),
            _ => None,
        })
        .await;
    assert_eq!(codec, MediaCodec::Av1.to_wire());

    let mut frames = 0;
    let mut restarted = false;
    tokio::time::timeout(TIMEOUT, async {
        while frames < 30 {
            match guest.media.picture.recv().await.unwrap() {
                Picture::Restarted => restarted = true,
                Picture::Frame(frame) => {
                    if std::mem::take(&mut restarted) {
                        assert!(frame.keyframe, "a stream opens with an intra frame");
                    }
                    frames += 1;
                }
            }
        }
    })
    .await
    .expect("the picture never came");
}

/// Moves the pointer, clicks, and says hello in the chat; whether the host
/// spoke of a text field before it answers.
async fn told_of_a_text_field(role: Role, features: &[&str]) -> bool {
    let (host, _clipboard) = actor_with_clipboard(Arc::new(DetachedViewWindows)).await;
    let (mut guest, label) = let_in(&host, role, features).await;
    for detail in [InputDetail::Press, InputDetail::Release] {
        let _ = guest
            .session
            .input(InputEventPayload {
                logical: lumepeer_core::protocol::POINTER_BUTTON_LOGICAL_BASE,
                scancode: 0,
                modifiers: 0,
                detail,
            })
            .await;
    }
    // Longer than the host looks for.
    let looks: u64 = lumepeer_core::constants::TEXT_FIELD_LOOKS_MS.iter().sum();
    tokio::time::sleep(Duration::from_millis(looks + 400)).await;
    host.chat_send(label, "that is all".to_owned())
        .await
        .unwrap();
    guest
        .until("a text field or the chat", |event| match event {
            Event::Message(MessageKind::TextField { focused }) => Some(focused),
            Event::Chat(_) => Some(false),
            _ => None,
        })
        .await
}

/// ADR 0211. What has the focus is `Some(true)` in every test of this crate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_told_that_its_click_landed_in_a_text_field() {
    assert!(told_of_a_text_field(Role::FullControl, &[FEATURE_TEXT_FIELD]).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_that_did_not_ask_is_told_of_no_text_field() {
    assert!(!told_of_a_text_field(Role::FullControl, &[]).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_that_only_looks_is_told_of_no_text_field() {
    assert!(!told_of_a_text_field(Role::ViewOnly, &[FEATURE_TEXT_FIELD]).await);
}

/// What a guest had performed at the host.
#[derive(Debug, Default)]
struct Performed(Arc<std::sync::Mutex<Vec<InputEventPayload>>>);

impl InputInjector for Performed {
    fn inject(&mut self, event: &InputEventPayload) -> lumepeer_media::Result<()> {
        self.0.lock().unwrap().push(event.clone());
        Ok(())
    }

    fn capability(&self) -> InputCapability {
        InputCapability::Full
    }
}

/// Nobody's desktop. It says that it injects as the system does, because
/// otherwise a service installed on the machine of the test takes the input and
/// performs it there (ADR 0114).
#[derive(Debug)]
struct NoDesktop;

impl ViewWindows for NoDesktop {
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

    fn injects_as_system(&self) -> bool {
        true
    }
}

/// How much of a pointer move, a click and a key the host performs for a guest
/// that sends them whatever it was allowed. A front end asks first; this does
/// not.
async fn performed_for(role: Role) -> usize {
    let performed = Performed::default();
    let events = Arc::clone(&performed.0);
    let mut media = test_media(&test_capture());
    media.injector = Some(Box::new(performed));
    let (host, _endpoint) = actor_with_media(Arc::new(NoDesktop), media).await;
    let (guest, label) = let_in(&host, role, &[]).await;
    let press = |logical, detail| InputEventPayload {
        logical,
        scancode: 0,
        modifiers: 0,
        detail,
    };
    let button = lumepeer_core::protocol::POINTER_BUTTON_LOGICAL_BASE;
    for event in [
        pointer_event(3, 4),
        press(button, InputDetail::Press),
        press(button, InputDetail::Release),
        press(u32::from('a'), InputDetail::Press),
        press(u32::from('a'), InputDetail::Release),
    ] {
        guest.session.input(event).await.unwrap();
    }
    // Read after the input, so by then all of it has been decided about.
    guest.session.chat("that is all".to_owned()).await.unwrap();
    wait_until_async("the host never read the chat", || async {
        !host
            .chat_transcript(label.clone())
            .await
            .unwrap()
            .is_empty()
    })
    .await;
    let events = events.lock().unwrap();
    events.len()
}

/// §8.1: the host is what refuses, not the guest's own front end (ADR 0212).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_performs_nothing_for_a_guest_that_only_looks() {
    assert_eq!(performed_for(Role::ViewOnly).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_performs_what_a_guest_with_control_sends() {
    assert_eq!(performed_for(Role::FullControl).await, 5);
}
