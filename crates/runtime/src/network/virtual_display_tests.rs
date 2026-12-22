#![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

use std::sync::{Arc, Mutex, PoisonError};

use lumepeer_core::consent::{IndependentGrant, Role};
use lumepeer_media::capture::{
    CaptureController, CaptureTarget, Frame, HostMonitor, InputCapability, ScreenCapturer,
};
use lumepeer_media::error::{MediaError, Result as MediaResult};

use super::super::tests::{
    RecordingWindows, TIMEOUT, actor_with_media, actor_with_windows, test_media, wait_for_pending,
    wait_until,
};
use super::*;
use crate::view::{DetachedViewWindows, ViewWindows};

/// What the desktop of a [`VirtualCapturer`] was asked for: a display's width,
/// or `None` for taking it away.
type Asked = Arc<Mutex<Vec<Option<u32>>>>;

/// A desktop that makes a display at the second look, and refuses one
/// [`REFUSED_WIDTH`] wide.
#[derive(Debug)]
struct VirtualCapturer {
    supported: bool,
    /// Whether the desktop has a monitor of its own.
    monitor: bool,
    spec: Option<VirtualDisplaySpec>,
    looks: u32,
    asked: Asked,
}

const REFUSED_WIDTH: u32 = 800;

impl VirtualCapturer {
    fn note(&self, width: Option<u32>) {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(width);
    }
}

impl ScreenCapturer for VirtualCapturer {
    fn start(&mut self, _target: CaptureTarget) -> MediaResult<()> {
        if self.monitor || self.spec.is_some() {
            Ok(())
        } else {
            Err(MediaError::CaptureUnavailable("no monitor".to_owned()))
        }
    }
    fn next_frame(&mut self) -> MediaResult<Option<Frame>> {
        Ok(None)
    }
    fn stop(&mut self) {}
    fn input_capability(&self) -> InputCapability {
        InputCapability::None
    }
    fn virtual_display_supported(&self) -> bool {
        self.supported
    }
    fn add_virtual_display(&mut self, spec: VirtualDisplaySpec) -> MediaResult<()> {
        self.note(Some(spec.width));
        if spec.width == REFUSED_WIDTH {
            return Err(MediaError::CaptureUnavailable("no".to_owned()));
        }
        self.spec = Some(spec);
        self.looks = 0;
        Ok(())
    }
    fn virtual_display(&mut self) -> VirtualDisplayState {
        self.looks += 1;
        match self.spec {
            None => VirtualDisplayState::None,
            Some(_) if self.looks < 2 => VirtualDisplayState::Starting,
            Some(spec) => VirtualDisplayState::Ready(HostMonitor {
                id: 1,
                width: spec.width,
                height: spec.height,
                primary: false,
            }),
        }
    }
    fn remove_virtual_display(&mut self) {
        if self.spec.take().is_some() {
            self.note(None);
        }
    }
}

const SPEC: VirtualDisplaySpec = VirtualDisplaySpec {
    width: 1_600,
    height: 900,
    scale_percent: 100,
    refresh_hz: 60,
};

const READY: Status = Status::Ready {
    monitor_id: 1,
    width: 1_600,
    height: 900,
};

fn capture_of(supported: bool, monitor: bool) -> (Arc<Mutex<CaptureController>>, Asked) {
    let asked = Asked::default();
    let capture = CaptureController::new(
        Box::new(VirtualCapturer {
            supported,
            monitor,
            spec: None,
            looks: 0,
            asked: Arc::clone(&asked),
        }),
        CaptureTarget::PrimaryDisplay,
    );
    (Arc::new(Mutex::new(capture)), asked)
}

async fn host_with(supported: bool) -> (ActorHandle, Asked) {
    let (capture, asked) = capture_of(supported, true);
    let (host, _endpoint) =
        actor_with_media(Arc::new(DetachedViewWindows), test_media(&capture)).await;
    (host, asked)
}

/// A guest of `host` with a window open: itself, and the label each has for
/// the other (the guest's at the host first).
async fn guest_of(host: &ActorHandle, role: Role) -> (ActorHandle, String, String) {
    let windows = Arc::new(RecordingWindows::default());
    let (guest, ..) = actor_with_windows(Arc::clone(&windows) as Arc<dyn ViewWindows>).await;
    let invite = host.invite_create(Role::ViewOnly, false).await.unwrap();
    guest.invite_connect(invite.code).await.unwrap();
    let guest_label = tokio::time::timeout(TIMEOUT, wait_for_pending(host))
        .await
        .unwrap();
    host.grant(guest_label.clone(), role).await.unwrap();
    wait_until("the guest never opened a view", || {
        !windows.opened().is_empty()
    })
    .await;
    let host_label = windows.opened().remove(0).1;
    (guest, guest_label, host_label)
}

async fn told(guest: &ActorHandle, host: &str, wanted: Status) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let status = guest.host_virtual_display(host.to_owned()).await.unwrap();
        if status == Some(wanted) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the guest was last told {status:?} and never {wanted:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn asked_so_far(asked: &Asked) -> Vec<Option<u32>> {
    asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// ADR 0197: the grant is its own, a display comes, changes its size and goes
/// at the guest's word, and withdrawing the grant takes it away at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_virtual_display_needs_its_grant_and_goes_with_it() {
    let (host, asked) = host_with(true).await;
    let (guest, guest_label, host_label) = guest_of(&host, Role::ViewOnly).await;
    let refused = Status::Unavailable(Reason::NotGranted);
    told(&guest, &host_label, refused).await;

    // Asked for all the same: the host is the one that decides.
    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, refused).await;
    assert!(asked_so_far(&asked).is_empty());

    host.set_grant(guest_label.clone(), IndependentGrant::VirtualDisplay, true)
        .await
        .unwrap();
    told(&guest, &host_label, Status::Offered).await;
    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, READY).await;
    guest
        .host_virtual_display_request(
            host_label.clone(),
            VirtualDisplaySpec {
                width: 1_280,
                ..SPEC
            },
        )
        .await
        .unwrap();
    told(
        &guest,
        &host_label,
        Status::Ready {
            monitor_id: 1,
            width: 1_280,
            height: 900,
        },
    )
    .await;
    guest
        .host_virtual_display_remove(host_label.clone())
        .await
        .unwrap();
    told(&guest, &host_label, Status::Offered).await;

    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, READY).await;
    host.set_grant(guest_label, IndependentGrant::VirtualDisplay, false)
        .await
        .unwrap();
    told(&guest, &host_label, refused).await;
    assert_eq!(
        asked_so_far(&asked),
        [Some(1_600), Some(1_280), None, Some(1_600), None]
    );
}

/// A guest's display ends with its session, however that ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_virtual_display_goes_with_the_session_it_was_made_for() {
    let (host, asked) = host_with(true).await;
    let (guest, _, host_label) = guest_of(&host, Role::FullControl).await;
    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, READY).await;
    guest.revoke(host_label).await.unwrap();
    wait_until("the display outlived its session", || {
        asked_so_far(&asked) == [Some(1_600), None]
    })
    .await;
}

/// A size the desktop refuses is said to be refused, a size nobody may ask
/// for never leaves this side, and a desktop that cannot make a display says
/// so before it is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_is_told_why_there_is_no_virtual_display() {
    let (host, asked) = host_with(true).await;
    let (guest, _, host_label) = guest_of(&host, Role::FullControl).await;
    told(&guest, &host_label, Status::Offered).await;
    let ask = |spec| guest.host_virtual_display_request(host_label.clone(), spec);
    assert!(matches!(
        ask(VirtualDisplaySpec { width: 100, ..SPEC }).await,
        Err(ActorError::Core(CoreError::Malformed))
    ));
    ask(VirtualDisplaySpec {
        width: REFUSED_WIDTH,
        ..SPEC
    })
    .await
    .unwrap();
    told(&guest, &host_label, Status::Unavailable(Reason::Refused)).await;
    assert_eq!(asked_so_far(&asked), [Some(REFUSED_WIDTH)]);

    let (host, _) = host_with(false).await;
    let (guest, _, host_label) = guest_of(&host, Role::FullControl).await;
    told(
        &guest,
        &host_label,
        Status::Unavailable(Reason::PlatformUnsupported),
    )
    .await;
}

/// A display made at the host itself is nobody's to change from outside, and
/// outlives every session; the host's own word ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_display_made_at_the_host_is_not_a_guests() {
    let (host, asked) = host_with(true).await;
    let (guest, _, host_label) = guest_of(&host, Role::FullControl).await;
    told(&guest, &host_label, Status::Offered).await;
    assert_eq!(
        host.virtual_display_add(SPEC).await.unwrap(),
        Status::Starting
    );
    let in_use = Status::Unavailable(Reason::InUse);
    told(&guest, &host_label, in_use).await;
    assert_eq!(host.virtual_display_status().await.unwrap(), READY);
    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, in_use).await;
    guest
        .host_virtual_display_remove(host_label.clone())
        .await
        .unwrap();
    guest.revoke(host_label).await.unwrap();
    assert_eq!(host.virtual_display_status().await.unwrap(), READY);

    assert!(host.virtual_display_remove().await.unwrap());
    assert!(!host.virtual_display_remove().await.unwrap());
    assert_eq!(asked_so_far(&asked), [Some(1_600), None]);
}

/// A guest that came to a computer without a monitor watches the display it
/// asked for: it was admitted when there was nothing to capture.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_of_a_computer_without_a_monitor_sees_the_display() {
    let (capture, _) = capture_of(true, false);
    let (host, _endpoint) =
        actor_with_media(Arc::new(DetachedViewWindows), test_media(&capture)).await;
    let (guest, _, host_label) = guest_of(&host, Role::FullControl).await;
    told(&guest, &host_label, Status::Offered).await;
    assert_eq!(lock_capture(&capture).viewer_count(), 0);
    guest
        .host_virtual_display_request(host_label.clone(), SPEC)
        .await
        .unwrap();
    told(&guest, &host_label, READY).await;
    assert_eq!(lock_capture(&capture).viewer_count(), 1);
    assert!(lock_capture(&capture).is_capturing());
}
