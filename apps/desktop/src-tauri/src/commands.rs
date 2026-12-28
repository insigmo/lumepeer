//! Tauri IPC surface (design doc §13).
//!
//! Every command takes a typed DTO, never `serde_json::Value`, and every
//! decision is taken by the network actor: the webview is an untrusted
//! presentation layer (§2.3, §4). The only peer-identifying string that
//! ever crosses this boundary is the pseudonymized label the actor handed
//! out on a previous `session_status` poll — never a raw `NodeId`.

#![allow(
    clippy::needless_pass_by_value,
    reason = "tauri command handlers take Window and State by value"
)]

use lumepeer_core::consent::IndependentGrant;
use lumepeer_core::protocol::{MediaCodec, RebootMode};
use lumepeer_core::protocol::{VirtualDisplayStatus, VirtualDisplayUnavailableReason};
use lumepeer_media::capture::VirtualDisplaySpec;
use serde::{Deserialize, Serialize};
use tauri::Window;

use crate::AppState;
use lumepeer_runtime::net_errors::classify_net;
use lumepeer_runtime::network::{ActorError, ActorHandle, SessionStateDto, TransportKind};
use lumepeer_runtime::view::TerminalWindow;

/// Label of the window allowed to call the session and invite commands.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Prefix of a remote-view window's label (`view-{peer label}`), the only other
/// window this build ever creates.
const VIEW_WINDOW_PREFIX: &str = "view-";

/// Label prefix of a file manager opened beside a screen session (ADR 0124).
///
/// A file manager that *is* the session — "File manager" on a remembered host,
/// with no picture behind it — is a view window like a terminal one is, under
/// [`VIEW_WINDOW_PREFIX`]. This is the other kind: a second window onto a
/// session that already has its screen open, which closes without ending
/// anything.
pub const FILES_WINDOW_PREFIX: &str = "files-";

/// Label prefix of a terminal window opened beside a session that already has
/// a window of its own (ADR 0131).
///
/// The same shape as [`FILES_WINDOW_PREFIX`]: a second window onto a running
/// session instead of a second connect to the same host, which the actor
/// would refuse. It runs its own shells and nothing else, and closing it ends
/// those and not the session.
pub const TERMINAL_WINDOW_PREFIX: &str = "term-";

/// Error returned to the webview. Carries a code and a short message, never
/// secrets, tickets, tokens or raw peer identities (§15).
#[derive(Debug, Clone, Serialize)]
pub struct IpcError {
    /// Stable machine-readable code.
    pub code: &'static str,
    /// Short human-readable message, safe to display.
    pub message: String,
}

impl IpcError {
    fn denied() -> Self {
        Self {
            code: "WINDOW_NOT_ALLOWED",
            message: "command is not available from this window".to_owned(),
        }
    }

    /// The far side runs a protocol minor without the message this needs.
    ///
    /// A distinct code rather than a refusal: nothing is denied and nothing
    /// is broken — the other device is simply older, and the UI should say so
    /// rather than implying the host said no (§9.1, §18).
    fn unsupported() -> Self {
        Self {
            code: "PEER_TOO_OLD",
            message: "the other device runs a version without this feature".to_owned(),
        }
    }

    /// The volume the file was going to has no room for it (ADR 0077).
    ///
    /// Its own code because it is the one refusal here the person reading it
    /// can act on: free some space and try again. Answered before the first
    /// byte moves rather than after most of them have (§18).
    fn no_space() -> Self {
        Self {
            code: "NO_SPACE",
            message: "there is not enough free space where that file was going".to_owned(),
        }
    }

    /// Something else on this machine holds the host role (ADR 0085 §4).
    ///
    /// Says which process, in the only terms the person at the machine can
    /// act on: the service is serving this screen, and this window is not.
    fn not_the_host() -> Self {
        Self {
            code: "NOT_THE_HOST",
            message: "the Lumepeer service is hosting this machine, so this window cannot"
                .to_owned(),
        }
    }

    /// This build has no way to capture a microphone (ADR 0147): the mic
    /// button stays off and the window can say why, instead of turning on
    /// over nothing.
    fn no_microphone() -> Self {
        Self {
            code: "NO_MICROPHONE",
            message: "this device cannot send its microphone yet".to_owned(),
        }
    }

    fn poisoned() -> Self {
        Self {
            code: "STATE_POISONED",
            message: "session state is unavailable".to_owned(),
        }
    }

    fn unknown_peer() -> Self {
        Self {
            code: "UNKNOWN_PEER",
            message: "no session matches that peer".to_owned(),
        }
    }

    /// An unattended-access setting the host tried to make and could not.
    ///
    /// Detailed on purpose, unlike the wire rejection a *guest* gets: this is
    /// the host's own settings screen being told why its own change was
    /// refused, and nothing here describes a login attempt (§18; ADR 0033).
    fn unattended(error: &lumepeer_core::unattended::UnattendedError) -> Self {
        Self {
            code: "UNATTENDED",
            message: error.to_string(),
        }
    }

    fn core(error: &lumepeer_core::CoreError) -> Self {
        Self {
            code: "CORE",
            message: error.to_string(),
        }
    }

    /// Maps a transport failure onto the error matrix of §18.
    ///
    /// The message is a fixed string chosen per code, never the `Display` of
    /// the underlying error: an iroh dial failure spells out the address and
    /// `NodeId` it was trying to reach, and that must not reach the webview
    /// through the error channel any more than through the happy path (§15).
    ///
    /// Everything that is not a bad ticket, an unreachable host or a version
    /// mismatch collapses into `REJECTED` on purpose, so a stranger probing a
    /// ticket learns nothing about *why* it failed.
    fn net(error: &lumepeer_net::NetError) -> Self {
        let (code, message) = classify_net(error);
        Self {
            code,
            message: message.to_owned(),
        }
    }
}

impl From<ActorError> for IpcError {
    fn from(error: ActorError) -> Self {
        match error {
            ActorError::UnknownPeer => Self::unknown_peer(),
            ActorError::Core(e) => Self::core(&e),
            ActorError::Net(e) => Self::net(&e),
            ActorError::Unattended(e) => Self::unattended(&e),
            ActorError::ChannelClosed => Self::poisoned(),
            ActorError::Unsupported => Self::unsupported(),
            ActorError::NoSpace => Self::no_space(),
            ActorError::NotTheHost => Self::not_the_host(),
            ActorError::NoMicrophone => Self::no_microphone(),
        }
    }
}

/// Rejects calls coming from any window other than the main one (§13).
fn check_window(window: &Window) -> Result<(), IpcError> {
    if window.label() == MAIN_WINDOW_LABEL {
        Ok(())
    } else {
        Err(IpcError::denied())
    }
}

/// Rejects calls that come from neither the main window nor the host's
/// always-on-top session bar.
///
/// The bar is the same person at the same machine as the main window — it
/// exists so the host keeps its own controls while that window is minimized
/// — so the two surfaces share exactly the commands the bar needs and no
/// others. Which ones those are is enumerated in `capabilities/hostbar.json`;
/// this is the Rust half of the same rule (§2.3, §13).
fn check_host_surface(window: &Window) -> Result<(), IpcError> {
    if matches!(
        window.label(),
        MAIN_WINDOW_LABEL | crate::view_windows::HOST_BAR_LABEL
    ) {
        Ok(())
    } else {
        Err(IpcError::denied())
    }
}

/// The session host's channel, when it — not this process — hosts this
/// machine (ADR 0169 §4). The host panel's commands go there instead of to
/// this process's own actor, which has no host-side sessions.
fn session_host(state: &AppState) -> Option<std::sync::Arc<crate::host_panel::HostPanel>> {
    state.host_panel.clone()
}

/// What the webview hears when the session host did not do something.
fn panel_error(error: crate::host_panel::PanelError) -> IpcError {
    match error {
        crate::host_panel::PanelError::Unreachable => IpcError {
            code: "HOST_SERVICE_UNREACHABLE",
            message: "the Lumepeer service hosting this machine does not answer".to_owned(),
        },
        crate::host_panel::PanelError::Refused => IpcError {
            code: "HOST_SERVICE_REFUSED",
            message: "the Lumepeer service hosting this machine did not do that".to_owned(),
        },
    }
}

/// What the webview hears when it asks this window for something only the
/// session host may decide: letting a guest in, or giving one more
/// (ADR 0169 §4, §5). Nothing on the channel can say it.
fn decided_by_the_host() -> IpcError {
    IpcError {
        code: "DECIDED_BY_HOST_SERVICE",
        message: "the Lumepeer service hosting this machine decides that, not this window"
            .to_owned(),
    }
}

/// Runs one narrowing request on the session host, off the async runtime: the
/// channel blocks.
async fn panel_act(
    panel: std::sync::Arc<crate::host_panel::HostPanel>,
    request: lumepeer_service::host_channel_protocol::Request,
) -> Result<(), IpcError> {
    tauri::async_runtime::spawn_blocking(move || panel.act(&request))
        .await
        .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
        .map_err(panel_error)
}

/// Rejects calls that do not come from the host's session bar.
fn check_host_bar(window: &Window) -> Result<(), IpcError> {
    if window.label() == crate::view_windows::HOST_BAR_LABEL {
        Ok(())
    } else {
        Err(IpcError::denied())
    }
}

/// Rejects calls that do not come from the view window of `peer`.
///
/// The Tauri capability in `capabilities/view.json` already limits these four
/// commands to `view-*` windows; this narrows it one step further, to *that*
/// peer's own window, so one open view cannot poll frames from or drive input
/// into another session. Cheap, and it keeps the rule in the Rust layer where
/// the rest of the authorization lives rather than only in a JSON file (§2.3,
/// §13).
fn check_view_window(window: &Window, peer: &str) -> Result<(), IpcError> {
    let label = window.label();
    if label.strip_prefix(VIEW_WINDOW_PREFIX) == Some(peer) {
        Ok(())
    } else {
        Err(IpcError::denied())
    }
}

/// [`check_view_window`], or the file manager opened beside that view
/// (ADR 0124).
///
/// Only for the file commands: the file manager window is the same session's
/// files and nothing else, so it may do what the view may do with files and
/// none of what the view may do with the screen, the keyboard or a shell.
fn check_file_window(window: &Window, peer: &str) -> Result<(), IpcError> {
    if window.label().strip_prefix(FILES_WINDOW_PREFIX) == Some(peer) {
        Ok(())
    } else {
        check_view_window(window, peer)
    }
}

/// [`check_view_window`], or the terminal window opened beside that view
/// (ADR 0131), answering which of the two is asking.
///
/// Only for the terminal commands: that window is the same session's shells
/// and nothing else. Which window asked is what keeps each one's shells its
/// own — both poll the same host, and each must read only what it opened.
fn check_terminal_window(window: &Window, peer: &str) -> Result<TerminalWindow, IpcError> {
    if window.label().strip_prefix(TERMINAL_WINDOW_PREFIX) == Some(peer) {
        Ok(TerminalWindow::Beside)
    } else {
        check_view_window(window, peer).map(|()| TerminalWindow::Session)
    }
}

/// Role as seen by the webview.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleDto {
    /// Only `view`.
    ViewOnly,
    /// `view` plus allowlisted actions.
    ControlLimited,
    /// `view` plus keyboard and mouse.
    FullControl,
}

impl From<RoleDto> for lumepeer_core::consent::Role {
    fn from(value: RoleDto) -> Self {
        match value {
            RoleDto::ViewOnly => Self::ViewOnly,
            RoleDto::ControlLimited => Self::ControlLimited,
            RoleDto::FullControl => Self::FullControl,
        }
    }
}

impl From<lumepeer_core::consent::Role> for RoleDto {
    fn from(value: lumepeer_core::consent::Role) -> Self {
        match value {
            lumepeer_core::consent::Role::ViewOnly => Self::ViewOnly,
            lumepeer_core::consent::Role::ControlLimited => Self::ControlLimited,
            lumepeer_core::consent::Role::FullControl => Self::FullControl,
        }
    }
}

/// Session state as seen by the webview.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStateDtoWire {
    /// Queued, waiting for the host's decision.
    Pending,
    /// Consent granted, grants are live.
    Active,
}

impl From<SessionStateDto> for SessionStateDtoWire {
    fn from(value: SessionStateDto) -> Self {
        match value {
            SessionStateDto::Pending => Self::Pending,
            SessionStateDto::Active => Self::Active,
        }
    }
}

/// Argument of [`session_grant`].
#[derive(Debug, Clone, Deserialize)]
pub struct SessionGrantArgs {
    /// Pseudonymized label of the peer, as handed out by `session_status`.
    pub peer: String,
    /// Role the host chose, which may be lower than the requested one.
    pub role: RoleDto,
}

/// Argument of [`session_revoke`].
#[derive(Debug, Clone, Deserialize)]
pub struct SessionRevokeArgs {
    /// Pseudonymized label of the peer being revoked.
    pub peer: String,
}

/// Argument of [`invite_create`].
#[derive(Debug, Clone, Deserialize)]
pub struct InviteCreateArgs {
    /// Role the invite allows the guest to request.
    pub role: RoleDto,
    /// Retire every code handed out so far and issue a fresh one (ADR 0062).
    ///
    /// Absent or `false` asks for the code that is already live, which is what
    /// the sidebar wants: a code that changes every time the host looks at it
    /// is not a code anyone can save. The settings window's "reissue" control
    /// is the one that sends `true`.
    #[serde(default)]
    pub renew: bool,
}

/// What [`invite_create`] hands back to the UI to show as the invite code —
/// and what the session host sends this window for it (ADR 0170).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteDto {
    /// The invite code itself: plain text the host shows and a guest pastes.
    pub code: String,
    /// Unix seconds after which the invite is dead.
    pub expires_at: u64,
}

/// Argument of [`invite_connect`].
#[derive(Debug, Clone, Deserialize)]
pub struct InviteConnectArgs {
    /// The pasted invite code.
    pub ticket: String,
}

/// Argument of [`invite_qr`].
#[derive(Debug, Clone, Deserialize)]
pub struct InviteQrArgs {
    /// The invite code on screen.
    pub code: String,
}

/// An invite as a link and a QR code (ADR 0192).
#[derive(Debug, Clone, Serialize)]
pub struct InviteQrDto {
    /// The link the QR code holds.
    pub link: String,
    /// The QR code, an SVG document.
    pub svg: String,
    /// Unix seconds after which the invite is dead.
    pub expires_at: u64,
}

/// Snapshot of one session for the status UI.
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors `Grants`: §2.2 requires these permissions to stay               independent flags, and folding them here would hide that"
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStatusDto {
    /// Pseudonymized peer label; never a raw `NodeId` (§15).
    pub peer_label: String,
    /// What the guest said its machine is called (ADR 0121), once it said
    /// so. Shown instead of the label; every command still takes the label.
    pub device_name: Option<String>,
    /// The guest's operating-system tag (`windows`, `macos`, `linux`, …)
    /// for the icon beside that name (ADR 0121).
    pub device_os: Option<String>,
    /// Pending or active.
    pub state: SessionStateDtoWire,
    /// Role requested (pending) or granted (active).
    pub role: RoleDto,
    /// Whether input injection is currently permitted.
    pub input: bool,
    /// Whether the guest may read this host's clipboard (§8.2).
    pub clipboard_read: bool,
    /// Whether the guest may write this host's clipboard (§8.2).
    pub clipboard_write: bool,
    /// Whether the guest may exchange files over `rd/file/1` (§8.2).
    pub file_transfer: bool,
    /// Whether this session may be recorded (§8.2).
    pub recording: bool,
    /// Whether the guest may switch this host's own physical display mode
    /// (§8.2; docs/bugs/16-host-display-mode.md; ADR 0048).
    pub display_mode: bool,
    /// Whether a recording of this session is being written right now (§17).
    ///
    /// Distinct from `recording` above, which is only permission: the
    /// indicator both sides must show while capture is happening (§2.2) hangs
    /// off this one.
    pub recording_active: bool,
    /// Whether this guest asked to be recorded and is still waiting for the
    /// host user's answer (§17).
    pub record_request: bool,
    /// Whether this guest may see the host's secure desktop (UAC prompt,
    /// lock screen, fast user switch) instead of the honest "can't see this"
    /// message (ADR 0049). Independent of every other grant, `input`
    /// included, and off by default.
    pub secure_desktop: bool,
    /// Whether this guest may inject input into the host's secure desktop —
    /// click the UAC prompt, type into the lock screen (ADR 0057). The most
    /// consequential grant: deny-by-default and derived from no role, not even
    /// full control, so it is always the host toggling this switch by hand.
    pub secure_desktop_input: bool,
    /// Whether this guest is, right now, actually seeing it. Distinct from
    /// `secure_desktop` above the same way `recording_active` is distinct
    /// from `recording`: the host's non-removable indicator hangs off this
    /// one (ADR 0049).
    pub secure_desktop_active: bool,
    /// Whether this guest may forward TCP connections into the host's own
    /// network (§8.2; ADR 0078).
    ///
    /// Permission only, and half a decision: the addresses it may reach are a
    /// separate list the host writes one entry at a time, and this flag
    /// without an entry on it reaches nothing.
    pub tunnel: bool,
    /// Whether this guest may start a shell on this host (§8.2; ADR 0079).
    ///
    /// Carried by full control alone and separately revocable, like every
    /// other flag here. `input` does not imply it: a host that handed over
    /// the keyboard can watch what happens on its own screen, and a shell is
    /// not on the screen.
    pub terminal: bool,
    /// Whether this guest has a shell running right now. Distinct from
    /// `terminal` above the same way `recording_active` is distinct from
    /// `recording`: the indicator the host cannot switch off hangs off this
    /// one (ADR 0079).
    pub terminal_active: bool,
    /// Whether this guest came for a shell and nothing else (ADR 0131): a
    /// terminal session, which holds no picture and no input whatever `role`
    /// says, and sits beside the one guest in control rather than instead
    /// of it. What the consent dialog asks about, and how the row reads.
    pub terminal_only: bool,
    /// Whether this guest wrote in the chat and the host has not opened it
    /// yet (§9.2). Cleared by [`chat_mark_read`].
    pub chat_unread: bool,
}

/// One remembered host this node has connected to (§21 punch-list item 5).
///
/// The invite code the row carries stays in Rust: the webview reconnects by
/// label through [`history_connect`], never by handing a code back (§13).
#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntryDto {
    /// Pseudonymized host label, stable across restarts; never a raw `NodeId`
    /// (§15).
    pub peer_label: String,
    /// What the host said its machine is called the last time it admitted
    /// this node (ADR 0121); `None` for a host too old to say.
    pub device_name: Option<String>,
    /// The host's operating-system tag, for the icon beside that name
    /// (ADR 0121).
    pub device_os: Option<String>,
    /// Role the host last granted.
    pub role: RoleDto,
    /// Unix seconds this row was last written — a connect or a disconnect,
    /// whichever happened most recently (docs/bugs/03-connection-list.md,
    /// task 4).
    pub last_seen_at: u64,
    /// Whether a device password is remembered for this host (§8; ADR 0033).
    ///
    /// A boolean, never the password: the webview may know that reconnecting
    /// will log itself in, so it can offer to stop that, and nothing more.
    pub has_password: bool,
    /// Whether this node may dial that host again by itself after the link
    /// goes away (ADR 0084).
    ///
    /// Shown so the row can offer the switch, and so the person can see which
    /// of their remembered hosts hold it. Together with `has_password` it is
    /// also the honest answer to "will this one come back on its own": both
    /// halves or neither.
    pub trusted: bool,
    /// Whether that host answered the last time this node reached for it —
    /// a presence check or a connect — and `None` until something has asked
    /// (ADR 0127).
    pub online: Option<bool>,
    /// Whether this node knows how to wake that host while it sleeps
    /// (ADR 0193).
    pub can_wake: bool,
}

/// Argument of [`history_connect`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryConnectArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
    /// Whether to open a shell and nothing else (ADR 0101).
    ///
    /// The same session and the same role either way; what it changes is that
    /// the guest never dials `rd/media/1`, so the host never builds an encoder
    /// or puts a picture on the wire. Defaulted so the ordinary Connect keeps
    /// sending `{ peer }` alone.
    #[serde(default)]
    pub terminal_only: bool,
    /// Whether to open the file manager and nothing else (ADR 0124).
    ///
    /// No picture either, for the same reason as `terminal_only`. When this
    /// node already has a session open onto that host, no second one is
    /// dialled: the file manager opens beside the one that is running.
    #[serde(default)]
    pub files_only: bool,
}

/// Argument of [`history_remove`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryRemoveArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
}

/// Argument of [`history_forget_password`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryForgetPasswordArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
}

/// Argument of [`history_check`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryCheckArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
}

/// What checking one remembered host found (ADR 0167).
#[derive(Debug, Clone, Serialize)]
pub struct HostCheckDto {
    /// `online`, `offline`, or `dialing` when this node is connecting to that
    /// host right now and the check was not run.
    pub outcome: &'static str,
    /// Round trip of the path that answered, in milliseconds; `null` when
    /// nothing did.
    pub rtt_ms: Option<u32>,
    /// `direct`, `relay` or `unknown`: the path carrying packets, never `mixed`.
    pub path: &'static str,
    /// `iroh` or `obfuscated`; `null` when nothing answered.
    pub transport: Option<&'static str>,
}

/// Argument of [`history_wake`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryWakeArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
}

/// Guest-side state of this node's own outgoing connect attempt (§21
/// punch-list item 6).
#[derive(Debug, Clone, Serialize)]
pub struct ConnectStatusDto {
    /// One of `idle`, `dialing`, `awaiting_consent`, `awaiting_credentials`,
    /// `connected`, `denied`, `failed`.
    pub phase: &'static str,
    /// Whether an attempt is still in flight — dialing, or waiting on the far
    /// side's decision — which is what keeps the Connect button disabled.
    pub pending: bool,
    /// §18 code of the last failure, set only alongside `phase: "failed"`.
    ///
    /// Present because the dial runs off the actor loop and can no longer
    /// fail the IPC call it started from: without it every transport problem
    /// would reach the user as one undifferentiated "could not connect", which
    /// is the report ADR 0026 was written about (ADR 0027).
    pub code: Option<&'static str>,
    /// Whether the host's credential challenge asked for a one-time code, so
    /// the form knows whether to show the field (§8; ADR 0033).
    ///
    /// Only meaningful alongside `phase: "awaiting_credentials"`.
    pub code_required: bool,
    /// Seconds to wait before another attempt, after a lockout (§18).
    ///
    /// The host's own number, passed through unchanged: this side does not
    /// count it down and must not pretend to know better than the host that
    /// is enforcing it.
    pub retry_secs: Option<u64>,
    /// Whether the credential attempt in flight was started automatically
    /// from a remembered password (docs/bugs/02-connect-form.md, task 6). The
    /// form uses this to stay on its status line rather than popping the
    /// credentials modal open for a host it already knows the password to.
    pub credentials_auto: bool,
}

/// One saved device of the host's address book (§8; ADR 0034).
#[derive(Debug, Clone, Serialize)]
pub struct AddressBookEntryDto {
    /// Pseudonymized peer label; never a raw `NodeId` (§15). Also the handle
    /// every other address-book command names this device by.
    pub peer_label: String,
    /// Name the host user gave this device. Free text: rendered through
    /// `lit-html`'s escaping, never assembled into HTML by hand.
    pub name: String,
    /// Grouping tags the host user typed.
    pub tags: Vec<String>,
    /// Free-text note.
    pub notes: String,
    /// Whether this device may attempt an unattended login (§8).
    pub trusted: bool,
    /// Whether it is connected right now.
    pub connected: bool,
}

/// Argument of [`address_book_upsert`].
#[derive(Debug, Clone, Deserialize)]
pub struct AddressBookUpsertArgs {
    /// Pseudonymized label of the device, from `session_status` or
    /// `address_book_list`.
    pub peer: String,
    /// Name to show it under.
    pub name: String,
    /// Grouping tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Free-text note.
    #[serde(default)]
    pub notes: String,
}

/// Argument of [`address_book_remove`].
#[derive(Debug, Clone, Deserialize)]
pub struct AddressBookRemoveArgs {
    /// Pseudonymized label of the device to forget.
    pub peer: String,
}

/// Argument of [`address_book_set_trusted`].
#[derive(Debug, Clone, Deserialize)]
pub struct AddressBookSetTrustedArgs {
    /// Pseudonymized label of the device.
    pub peer: String,
    /// Whether it may attempt an unattended login from now on.
    pub trusted: bool,
}

/// What the host's settings screen may know about unattended access (§8).
///
/// There is no field here for the password, its hash or the TOTP secret, and
/// that is the point: the webview cannot be handed what the type cannot carry
/// (§2.3, §13; ADR 0033).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnattendedStatusDto {
    /// Whether a device password is set.
    pub enabled: bool,
    /// Whether a second factor is required as well.
    pub totp_enabled: bool,
    /// Role a successful unattended login is granted.
    pub role: RoleDto,
    /// Whether this machine is also hosted at its logon screen, with this
    /// account's identity and device password (ADR 0126). `None` where that
    /// cannot be: off Windows, or a run that does not keep its stores where
    /// only administrators can write.
    pub logon_screen: Option<bool>,
    /// True when the session host keeps this policy and this window may only
    /// read it, turn it off, and open the elevated access-settings window to
    /// change it (ADR 0169 §5).
    #[serde(default)]
    pub managed_by_service: bool,
    /// Whether the session host accepts connections from sign-in on, with no
    /// window open (ADR 0169 §9). `None` where there is no session host to
    /// accept them: off Windows, and a run that hosts in process.
    #[serde(default)]
    pub accept_after_sign_in: Option<bool>,
}

/// Argument of [`unattended_set_password`].
#[derive(Debug, Clone, Deserialize)]
pub struct UnattendedSetPasswordArgs {
    /// The new device password, in the clear from the field the host typed it
    /// into. It is hashed in `lumepeer-core` and never stored, logged or
    /// returned in any form.
    pub password: String,
}

/// Argument of [`unattended_set_totp`].
#[derive(Debug, Clone, Deserialize)]
pub struct UnattendedSetTotpArgs {
    /// Whether the second factor should be on.
    pub enabled: bool,
}

/// Argument of [`unattended_set_role`].
#[derive(Debug, Clone, Deserialize)]
pub struct UnattendedSetRoleArgs {
    /// Role a successful unattended login should be granted.
    pub role: RoleDto,
}

/// The one-time provisioning payload for an authenticator app (§8).
#[derive(Debug, Clone, Serialize)]
pub struct TotpProvisioningDto {
    /// The shared secret in base32, for typing in by hand.
    pub secret_base32: String,
    /// The same secret as an `otpauth://` URI, for a QR code.
    pub uri: String,
}

/// Argument of [`unattended_submit`].
#[derive(Debug, Clone, Deserialize)]
pub struct UnattendedSubmitArgs {
    /// The device password for the host being connected to.
    pub password: String,
    /// The one-time code, when the host asked for one.
    #[serde(default)]
    pub code: Option<String>,
    /// Whether to remember this password for this host in the OS keystore
    /// (docs/bugs/02-connect-form.md, task 6; docs/bugs/DECISIONS.md D2).
    #[serde(default)]
    pub remember: bool,
}

/// Whether this host is ready to accept incoming connections.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts the webview reads one by one; none is a state of another"
)]
#[derive(Debug, Clone, Serialize)]
pub struct NetworkStatusDto {
    /// True once the local endpoint has reached a relay and is dialable
    /// from outside the LAN.
    pub ready: bool,
    /// False when this machine has no screen-capture backend at all: it can
    /// still accept a session, grant consent and take input, but it can never
    /// send a picture (§18, docs/adr/0024).
    pub can_capture: bool,
    /// False once a session has found this machine has no video encoder.
    ///
    /// True until then rather than "checked and fine": an encoder is only
    /// ever built inside a session, so nothing has been asked yet on a host
    /// nobody has connected to.
    pub can_encode: bool,
    /// Why `can_capture` is false, when that is something a person can act
    /// on rather than a build without a backend: `chromeos-container` for a
    /// Linux container inside ChromeOS (Crostini), which cannot see the
    /// ChromeOS screen, so hosting has to happen somewhere else (gap-tasks/05).
    /// `null` otherwise.
    pub capture_unavailable_reason: Option<&'static str>,
    /// True when this window is not this machine's host because something
    /// else is — on Windows, the Lumepeer service's session host (ADR 0169).
    /// It still connects out; the window says so rather than staying silent.
    pub hosted_by_service: bool,
    /// True when that session host has not answered for a while: nobody can
    /// reach this machine until the service runs (ADR 0169 §2). The window
    /// says so, and offers [`service_start`].
    pub host_unreachable: bool,
    /// True while this machine keeps to the local network and VPNs (ADR 0195).
    pub lan_only: bool,
}

/// What one live connection's link actually looks like (§18; ADR 0026,
/// ADR 0037).
///
/// The panel ADR 0026 was written about: the product could not say *why* a
/// session was bad, so a user could only guess. Every field here is measured
/// on this machine, and one that nothing has measured yet is `null` rather
/// than a zero pretending to be a reading.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectionStatsDto {
    /// Pseudonymized peer label; never a raw `NodeId` (§15).
    pub peer_label: String,
    /// Smoothed control-channel round trip, in milliseconds.
    pub rtt_ms: Option<u32>,
    /// Share of frames the receiving side could not turn into a picture, in
    /// permille.
    pub loss_permille: Option<u16>,
    /// Media throughput the receiving side observed, in kilobits per second.
    pub goodput_kbps: Option<u32>,
    /// `direct`, `relay`, `mixed` or `unknown`, from iroh's own open paths —
    /// what is happening, not what the settings asked for.
    pub path: &'static str,
    /// `iroh` or `obfuscated`: which of the two transports of ADR 0080 is
    /// carrying this connection (gap-tasks/23 task 3).
    pub transport: &'static str,
    /// Transports the dial gave up on before this connection existed, oldest
    /// first; empty when the first one tried worked (gap-tasks/23 task 3).
    pub fallbacks: Vec<TransportFallbackDto>,
    /// Region of the relay in use, when one is.
    ///
    /// The leading label of its hostname and nothing more. A relay address is
    /// a fact about the *host's* network, and §15 keeps that class of detail
    /// off a screen the host does not control: what a person needs is "through
    /// a relay, roughly there", never an address.
    pub relay_region: Option<String>,
    /// Encoder bitrate this machine is sending at; `null` when it is the one
    /// watching rather than the one sending.
    pub bitrate_kbps: Option<u32>,
    /// Frame rate this machine is sending at; `null` on the watching side.
    pub fps: Option<u8>,
    /// `h264`, `av1` or `vp9`: the codec this connection's picture travels
    /// in, on either side of it; `null` while no picture does (gap-tasks/06;
    /// ADR 0067).
    pub codec: Option<&'static str>,
    /// Sound this machine receives and plays from the peer: the host's
    /// desktop on a guest, the guest's microphone on a host (ADR 0147).
    pub audio_in: Option<AudioMeterDto>,
    /// Sound this machine captures and sends to the peer (ADR 0147).
    pub audio_out: Option<AudioMeterDto>,
}

/// What one direction of a session's sound carried (ADR 0147): counted where
/// it was captured or played, never estimated.
#[derive(Debug, Clone, Serialize)]
pub struct AudioMeterDto {
    /// Audio streams opened or accepted.
    pub streams: u32,
    /// 20 ms chunks captured, or received and decoded.
    pub chunks: u64,
    /// Chunks that were not digital silence.
    pub nonzero: u64,
    /// Chunks that peaked at −30 dBFS or louder.
    pub loud: u64,
    /// Chunks the playback device accepted; 0 on the sending side.
    pub played: u64,
    /// Chunks dropped before the device because it was behind.
    pub dropped: u64,
    /// Loudest sample magnitude, out of 32767.
    pub peak: u16,
    /// Tone of the latest loud chunk, in hertz, when it held a steady one.
    pub loud_hz: Option<u32>,
    /// `unopened`, `open` or `failed`.
    pub device: &'static str,
    /// Why the device last failed, when it did.
    pub device_error: Option<String>,
}

impl From<lumepeer_media::audio_meter::AudioMeterSnapshot> for AudioMeterDto {
    fn from(seen: lumepeer_media::audio_meter::AudioMeterSnapshot) -> Self {
        use lumepeer_media::audio_meter::DeviceState;
        let (device, device_error) = match seen.device {
            DeviceState::Unopened => ("unopened", None),
            DeviceState::Open => ("open", None),
            DeviceState::Failed(error) => ("failed", Some(error)),
        };
        Self {
            streams: seen.streams,
            chunks: seen.chunks,
            nonzero: seen.nonzero,
            loud: seen.loud,
            played: seen.played,
            dropped: seen.dropped,
            peak: seen.peak,
            loud_hz: seen.loud_hz,
            device,
            device_error,
        }
    }
}

/// Stable identifier of a video codec for the webview, which shows the
/// codec's own name — H.264, AV1 and VP9 are names, not phrases, and are the
/// same in every locale.
const fn media_codec_code(codec: MediaCodec) -> &'static str {
    match codec {
        MediaCodec::H264 => "h264",
        MediaCodec::Av1 => "av1",
        MediaCodec::H265 => "h265",
        MediaCodec::Vp9 => "vp9",
    }
}

/// One transport a connect tried and gave up on (gap-tasks/23 task 3;
/// ADR 0083).
///
/// Both fields are stable identifiers the webview turns into localized text,
/// never sentences assembled here. The failure is the same §18 vocabulary a
/// failed connect already reports — what this side observed — and never an
/// interpretation of it: this app cannot tell a blocked network from a bad
/// one, so it does not offer a guess about which it was.
#[derive(Debug, Clone, Serialize)]
pub struct TransportFallbackDto {
    /// `iroh` or `obfuscated`.
    pub transport: &'static str,
    /// §18 code of the last error that transport returned.
    pub failure: &'static str,
}

/// Grants a role. The decision is taken by the actor, never in the webview
/// (§2.3).
///
/// # Errors
/// Rejects calls from other windows; propagates [`ActorError`] as an
/// [`IpcError`] (single-controller rule of §8.2, unknown label).
#[tauri::command]
pub async fn session_grant(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: SessionGrantArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if session_host(&state).is_some() {
        return Err(decided_by_the_host());
    }
    state.network.grant(args.peer, args.role.into()).await?;
    Ok(())
}

/// Revokes every grant of a peer immediately (§8.1).
///
/// Callable from the host's own two surfaces — the main window and the
/// always-on-top session bar — for any peer, and from a `view-{peer}` window
/// for its own peer only: closing a view window ends that session, which is the
/// same one on/off switch as the status list's revoke button rather than a
/// second state to keep in sync.
///
/// # Errors
/// Rejects calls from any other window; propagates [`ActorError`] as an
/// [`IpcError`].
#[tauri::command]
pub async fn session_revoke(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: SessionRevokeArgs,
) -> Result<(), IpcError> {
    if check_host_surface(&window).is_err() {
        check_view_window(&window, &args.peer)?;
        // A view window only ever speaks for its own session. `revoke` would
        // end whichever session the label names, which for a peer that is
        // also this machine's guest can be the host-side one (ADR 0119).
        state.network.leave_view(args.peer).await?;
        return Ok(());
    }
    if let Some(panel) = session_host(&state) {
        use lumepeer_service::host_channel_protocol::Request;

        return panel_act(panel, Request::EndSession { peer: args.peer }).await;
    }
    state.network.revoke(args.peer).await?;
    Ok(())
}

/// Lists pending and active sessions for the status/consent UI, and for the
/// session bar that shows the same list while the main window is away.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn session_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<SessionStatusDto>, IpcError> {
    check_host_surface(&window)?;
    if let Some(panel) = session_host(&state) {
        // No answer is no sessions to show, not an error to raise every
        // second while the session host restarts.
        return Ok(
            tauri::async_runtime::spawn_blocking(move || panel.snapshot())
                .await
                .ok()
                .flatten()
                .map(|snapshot| snapshot.sessions)
                .unwrap_or_default(),
        );
    }
    let snapshot = state.network.status().await?;
    Ok(snapshot.into_iter().map(session_status_dto).collect())
}

/// One host-side session as the webview reads it — here, and on the far side
/// of the session host's channel (ADR 0169 §4), which sends the same rows.
pub fn session_status_dto(s: lumepeer_runtime::network::SessionSnapshot) -> SessionStatusDto {
    SessionStatusDto {
        peer_label: s.label,
        device_os: s.device.as_ref().and_then(|d| d.os.clone()),
        device_name: s.device.map(|d| d.name),
        state: s.state.into(),
        role: s.role.into(),
        input: s.input,
        clipboard_read: s.grants.clipboard_read,
        clipboard_write: s.grants.clipboard_write,
        file_transfer: s.grants.file_transfer,
        recording: s.grants.recording,
        display_mode: s.grants.display_mode,
        recording_active: s.recording_active,
        record_request: s.record_request,
        secure_desktop: s.grants.secure_desktop,
        secure_desktop_input: s.grants.secure_desktop_input,
        secure_desktop_active: s.secure_desktop_active,
        tunnel: s.grants.tunnel,
        terminal: s.grants.terminal,
        terminal_active: s.terminal_active,
        terminal_only: s.kind == lumepeer_core::consent::SessionKind::Terminal,
        chat_unread: s.chat_unread,
    }
}

/// Argument of [`session_set_grant`].
#[derive(Debug, Clone, Deserialize)]
pub struct SessionSetGrantArgs {
    /// Pseudonymized label of the guest whose session is changing.
    pub peer: String,
    /// Which independent grant moves (§8.2).
    pub grant: IndependentGrant,
    /// Its new state.
    pub allowed: bool,
}

/// Host side: turns one independent grant of a running session on or off
/// (§8.2; ADR 0029).
///
/// Main window only, and deliberately not in `capabilities/view.json`: a view
/// window belongs to a guest's side of a session, and a guest granting itself
/// the clipboard would be the whole authorization model inverted (§2.3). The
/// core refuses anything but an active session and cannot reach `view` or
/// `input` through this path at all.
///
/// A tunnel is never switched on here (ADR 0078, amendment of 2026-11-28):
/// no role carries it and no screen names an address, so this command was
/// the one way left to hand it out. Switching it off still works.
///
/// # Errors
/// Rejects calls from any other window and any attempt to turn `tunnel` on;
/// propagates [`ActorError`] as an [`IpcError`].
#[tauri::command]
pub async fn session_set_grant(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: SessionSetGrantArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if args.allowed && args.grant == IndependentGrant::Tunnel {
        return Err(IpcError::core(&lumepeer_core::CoreError::NotPermitted));
    }
    if let Some(panel) = session_host(&state) {
        use lumepeer_service::host_channel_protocol::Request;

        if args.allowed {
            return Err(decided_by_the_host());
        }
        let grant = serde_json::to_value(args.grant)
            .ok()
            .and_then(|name| name.as_str().map(str::to_owned))
            .ok_or_else(|| panel_error(crate::host_panel::PanelError::Refused))?;
        return panel_act(
            panel,
            Request::LowerGrant {
                peer: args.peer,
                grant,
            },
        )
        .await;
    }
    state
        .network
        .set_grant(args.peer, args.grant, args.allowed)
        .await?;
    Ok(())
}

/// What [`session_ask_host`] may ask the session host to put to the person
/// at this machine (pack 04): the channel's own closed list, as the webview
/// spells it.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WideningArg {
    /// View only becoming full control.
    Control,
    /// Answering administrator prompts and the lock screen.
    SecureDesktopInput,
    /// Saving the guest's device as trusted (ADR 0120).
    TrustDevice,
}

impl From<WideningArg> for lumepeer_service::host_channel_protocol::Widening {
    fn from(widening: WideningArg) -> Self {
        match widening {
            WideningArg::Control => Self::Control,
            WideningArg::SecureDesktopInput => Self::SecureDesktopInput,
            WideningArg::TrustDevice => Self::TrustDevice,
        }
    }
}

/// Argument of [`session_ask_host`].
#[derive(Debug, Clone, Deserialize)]
pub struct SessionAskHostArgs {
    /// The session's label, as the session host's snapshot gave it.
    pub peer: String,
    /// What to ask about.
    pub widening: WideningArg,
}

/// Asks the session host to put a question to the person at this machine, in
/// its own dialog: whether `peer`'s session may have one more thing
/// (ADR 0169 §5; pack 04).
///
/// Grants nothing: the answer is given in a window this process cannot press,
/// and only a yes there widens the session. Main window only.
///
/// # Errors
/// Rejects calls from other windows; `NOT_HOSTED_BY_SERVICE` when this
/// process hosts the machine itself; the channel's errors otherwise — among
/// them a refusal when there is nothing to ask (no such session, it already
/// has that, a question about it is already up).
#[tauri::command]
pub async fn session_ask_host(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: SessionAskHostArgs,
) -> Result<(), IpcError> {
    use lumepeer_service::host_channel_protocol::Request;

    check_window(&window)?;
    let Some(panel) = session_host(&state) else {
        return Err(IpcError {
            code: "NOT_HOSTED_BY_SERVICE",
            message: "this window hosts the machine itself; there is no service to ask".to_owned(),
        });
    };
    panel_act(
        panel,
        Request::AskToWiden {
            peer: args.peer,
            widening: args.widening.into(),
        },
    )
    .await
}

/// Lists hosts this node has connected to before, most recent first (§21
/// punch-list item 5).
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn connection_history(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<HistoryEntryDto>, IpcError> {
    check_window(&window)?;
    let entries = state.network.history().await?;
    Ok(entries
        .into_iter()
        .map(|e| HistoryEntryDto {
            peer_label: e.peer_label,
            device_os: e.device.as_ref().and_then(|d| d.os.clone()),
            device_name: e.device.map(|d| d.name),
            role: e.role.into(),
            last_seen_at: e.last_seen_at,
            has_password: e.has_password,
            trusted: e.trusted,
            online: e.online,
            can_wake: e.can_wake,
        })
        .collect())
}

/// Dials a remembered host again, using the invite code kept alongside its
/// history row.
///
/// The code itself never crosses this boundary in either direction: the
/// webview names a remembered host by label, and the actor looks the code up
/// (§13, ADR 0016). The host still decides — reconnecting asks for consent
/// exactly like a first connection does (§2.3).
///
/// # Errors
/// Rejects calls from other windows; propagates [`ActorError`].
#[tauri::command]
pub async fn history_connect(
    app: tauri::AppHandle,
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistoryConnectArgs,
) -> Result<(), IpcError> {
    use lumepeer_runtime::view::ViewSurface;

    check_window(&window)?;
    let surface = match (args.terminal_only, args.files_only) {
        (false, false) => ViewSurface::Screen,
        (true, false) => ViewSurface::Terminal,
        (false, true) => ViewSurface::Files,
        (true, true) => {
            return Err(IpcError {
                code: "BAD_ARGS",
                message: "a connect is for a terminal or for files, not both".to_owned(),
            });
        }
    };
    // A session already running onto that host gets its file manager opened
    // beside it rather than a second connect, which the actor would refuse
    // as a duplicate of the live one (ADR 0124). A terminal the same way
    // (ADR 0131): its shells ride the session that is already there.
    if matches!(surface, ViewSurface::Files | ViewSurface::Terminal)
        && let Some(peer) = state.network.watching_host(args.peer.clone()).await?
    {
        if surface == ViewSurface::Files {
            crate::view_windows::open_files_window(&app, &peer);
        } else {
            crate::view_windows::open_terminal_window(&app, &peer);
        }
        return Ok(());
    }
    codecs_reported(&state).await;
    state.network.history_connect(args.peer, surface).await?;
    Ok(())
}

/// Forgets a remembered host (docs/bugs/03-connection-list.md, task 5).
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
/// Removing a label that was never remembered is not an error.
#[tauri::command]
pub async fn history_remove(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistoryRemoveArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.history_remove(args.peer).await?;
    Ok(())
}

/// Forgets the device password remembered for one host, keeping its history
/// row (§8; ADR 0033).
///
/// Deleting the row forgets the password too, but a host worth keeping in the
/// list is not necessarily one worth logging into unasked, and until this
/// existed there was no way to say so short of deleting the row.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone. A
/// label that never had a password is not an error.
#[tauri::command]
pub async fn history_forget_password(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistoryForgetPasswordArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.history_forget_password(args.peer).await?;
    Ok(())
}

/// Argument of [`guest_key_hint`].
#[derive(Debug, Clone, Deserialize)]
pub struct GuestKeyHintArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
}

/// Whether to tell the person why the remembered host `peer` asked its own
/// person, or turned this computer away, instead of taking the remembered
/// password: this computer has a new guest key since that host last saw it
/// (ADR 0169 §3). `true` once per host that knew the old key, never again.
///
/// # Errors
/// Rejects calls from other windows. An unknown label is `false`.
#[tauri::command]
pub fn guest_key_hint(
    window: Window,
    app: tauri::AppHandle,
    args: GuestKeyHintArgs,
) -> Result<bool, IpcError> {
    check_window(&window)?;
    Ok(crate::bootstrap::guest_key_hint_path(&app)
        .is_some_and(|path| crate::placement::take_guest_key_hint(&path, &args.peer)))
}

/// Argument of [`history_set_trusted`].
#[derive(Debug, Clone, Deserialize)]
pub struct HistorySetTrustedArgs {
    /// Label of the remembered host, as `connection_history` handed it out.
    pub peer: String,
    /// Whether this node may dial that host again by itself after the link
    /// goes away.
    pub trusted: bool,
}

/// Marks a remembered host as one this node may dial again by itself after the
/// link goes away, or withdraws that (ADR 0084).
///
/// The guest-side half of the reboot story, and deliberately a decision of its
/// own: nothing about connecting, being granted a role or saving a password
/// sets it, so a host only ever reconnects unasked because somebody said it
/// may. It widens nothing — the session it eventually reaches is decided by
/// that host from scratch (§2.3) — what it permits is the asking, on this
/// side, without a human pressing the button.
///
/// Answers whether a row was there to change: a host that has since been
/// forgotten is not silently re-created.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn history_set_trusted(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistorySetTrustedArgs,
) -> Result<bool, IpcError> {
    check_window(&window)?;
    Ok(state
        .network
        .history_set_trusted(args.peer, args.trusted)
        .await?)
}

/// Checks which remembered hosts are there, without asking any of them for a
/// session (ADR 0127).
///
/// Answers once the checks are started; each host's answer arrives in the
/// `online` of a later `connection_history`. The webview decides *when* —
/// while its window is the one in front — and never *what*: which hosts are
/// dialed, and how, is the actor's.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn history_probe(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.history_probe().await?;
    Ok(())
}

/// Checks one remembered host now — "check connection" on its card — and
/// answers whether it is there, how long a round trip to it takes and which
/// way it was reached (ADR 0167).
///
/// Asks the host for nothing, like [`history_probe`]: the dial stops at the
/// QUIC handshake. Answers when the check is over, which for a host that is
/// not there is after the whole plan's attempts.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] for a label that names no
/// remembered host, a saved code that no longer verifies, or a gone actor.
#[tauri::command]
pub async fn history_check(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistoryCheckArgs,
) -> Result<HostCheckDto, IpcError> {
    check_window(&window)?;
    let check = state.network.history_check(args.peer).await?;
    Ok(HostCheckDto {
        outcome: check.outcome.code(),
        rtt_ms: check.rtt_ms,
        path: check.path.code(),
        transport: check.transport.map(TransportKind::code),
    })
}

/// Wakes one remembered host — "wake" on the card of one that is offline
/// (ADR 0193) — and answers whether the packet went out anywhere: through a
/// network card of this machine, or from another node that was asked.
///
/// Not whether the host woke. Nothing says that but the host itself, and the
/// webview asks it with [`history_check`].
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] for a label that names no
/// remembered host, one that never said how to wake it, or a gone actor.
#[tauri::command]
pub async fn history_wake(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HistoryWakeArgs,
) -> Result<bool, IpcError> {
    check_window(&window)?;
    let report = state.network.history_wake(args.peer).await?;
    Ok(report.cards > 0 || report.relays > 0)
}

/// What a `RebootRequest` asks for, as the webview names it (ADR 0084).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebootModeDto {
    /// Restart, and come back.
    Reboot,
    /// Power off, and stay off until somebody is physically there.
    Shutdown,
}

impl From<RebootModeDto> for RebootMode {
    fn from(value: RebootModeDto) -> Self {
        match value {
            RebootModeDto::Reboot => Self::Reboot,
            RebootModeDto::Shutdown => Self::Shutdown,
        }
    }
}

impl From<RebootMode> for RebootModeDto {
    fn from(value: RebootMode) -> Self {
        match value {
            RebootMode::Reboot => Self::Reboot,
            RebootMode::Shutdown => Self::Shutdown,
        }
    }
}

/// Argument of [`reboot_request`].
#[derive(Debug, Clone, Deserialize)]
pub struct RebootRequestArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Whether that machine is meant to come back.
    pub mode: RebootModeDto,
}

/// Asks the watched host to restart or shut down (§4.1; ADR 0084).
///
/// View window only, like every other thing a guest may ask a host for: this
/// is the guest's side of a session, and the host still decides. It re-reads
/// its own `reboot` grant, warns the person in front of it and gives them
/// `REBOOT_WARNING_SECS` to refuse — a refusal at either point arrives as the
/// machine still being there, because this message has no answer of its own.
///
/// # Errors
/// Rejects calls from any window but that peer's own view; [`IpcError`]
/// `unsupported` towards a host too old to understand the message.
#[tauri::command]
pub async fn reboot_request(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RebootRequestArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .reboot_request(args.peer, args.mode.into())
        .await?;
    Ok(())
}

/// The reboot warning running on this machine right now, as the banner reads
/// it (ADR 0084).
#[derive(Debug, Clone, Serialize)]
pub struct RebootPendingDto {
    /// Pseudonymized label of the guest that asked (§15).
    pub peer_label: String,
    /// Whether this machine was asked to come back.
    pub mode: RebootModeDto,
    /// Whole seconds left before it happens.
    pub seconds_left: u64,
}

/// What this machine has been asked to do to itself, if anything (ADR 0084).
///
/// Main window only. The actor raises that window the moment the warning
/// starts (`ActorNotification::RebootPending`, `main.rs`), exactly as it does
/// for a consent request, so the one surface that is guaranteed to be in front
/// of the person is the one that carries the banner and its button.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn reboot_pending(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Option<RebootPendingDto>, IpcError> {
    check_window(&window)?;
    Ok(state
        .network
        .reboot_pending()
        .await?
        .map(|pending| RebootPendingDto {
            peer_label: pending.peer_label,
            mode: pending.mode.into(),
            seconds_left: pending.seconds_left,
        }))
}

/// Stops a restart a guest asked for, before it happens (ADR 0084).
///
/// The button on the warning, and the reason the warning exists: a machine is
/// never dropped silently, not even for a guest the host handed full control
/// to. Main window only, for the same reason [`reboot_pending`] is.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
/// Cancelling when nothing is pending is not an error.
#[tauri::command]
pub async fn reboot_cancel(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.reboot_cancel().await?;
    Ok(())
}

/// Reports how this node's own outgoing connect attempt is going, so the
/// connect form can stay disabled while the far side is deciding.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn connect_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<ConnectStatusDto, IpcError> {
    check_window(&window)?;
    let snapshot = state.network.connect_state().await?;
    Ok(ConnectStatusDto {
        phase: snapshot.phase.as_str(),
        pending: snapshot.phase.is_pending(),
        code: snapshot.code,
        code_required: snapshot.code_required,
        retry_secs: snapshot.retry_secs,
        credentials_auto: snapshot.credentials_auto,
    })
}

/// Abandons this node's own outgoing connect attempt, whatever stage it is
/// at (docs/bugs/02-connect-form.md, task 3). Always the one attempt this
/// node has in flight, so there is nothing to name.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn connect_cancel(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.connect_cancel().await?;
    Ok(())
}

/// How long a connect waits for the main window to say what it decodes. A
/// hardware decoder's first start takes seconds on some machines.
const CODECS_REPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Waits until [`report_decoder_codecs`] was called once, or
/// [`CODECS_REPORT_WAIT`] (ADR 0218). What a guest decodes is said when it
/// dials and holds for the session, so one that dialed first went without
/// H.265 to the end of it.
async fn codecs_reported(state: &AppState) {
    let mut reported = state.codecs_reported.subscribe();
    let known = reported.wait_for(|reported| *reported);
    if tokio::time::timeout(CODECS_REPORT_WAIT, known)
        .await
        .is_err()
    {
        tracing::warn!("connecting before the window said what it decodes");
    }
}

/// What one [`report_decoder_codecs`] call carries.
#[derive(Debug, Clone, Deserialize)]
pub struct DecoderCodecsArgs {
    /// `MediaCodec` wire bytes this window's `VideoDecoder` said it supports,
    /// as `view-decoder.ts`'s `supportedOptionalCodecs()` answered.
    pub codecs: Vec<u8>,
}

/// Records which optional video codecs this process's `WebView` can decode,
/// so this node's next `Hello` can advertise them (§11; ADR 0070).
///
/// Called once by the main window at startup. It carries no authorization:
/// the only thing a wrong answer changes is which codec this guest asks a
/// host for, and this guest is the side that would fail to decode it (§2.3).
/// A byte the core has no `MediaCodec` name for is dropped rather than
/// refused, so a webview bundle newer than this binary is not an error.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn report_decoder_codecs(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: DecoderCodecsArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.report_decoder_codecs(args.codecs).await?;
    state.codecs_reported.send_replace(true);
    Ok(())
}

/// Issues an invite for `args.role` and returns its code.
///
/// Where the session host hosts this machine (ADR 0169), this window's own
/// actor is a guest and may not invite anybody (ADR 0085 §4); the session
/// host issues the code instead, always for view only (ADR 0170).
///
/// # Errors
/// Rejects calls from other windows; propagates [`ActorError`].
#[tauri::command]
pub async fn invite_create(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: InviteCreateArgs,
) -> Result<InviteDto, IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        let renew = args.renew;
        return tauri::async_runtime::spawn_blocking(move || panel.invite(renew))
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    let dto = state
        .network
        .invite_create(args.role.into(), args.renew)
        .await?;
    Ok(InviteDto {
        code: dto.code,
        expires_at: dto.expires_at,
    })
}

/// Hands back the invite this host is already living with, or `null`.
///
/// Never issues one: the sidebar calls this on every start so the code is on
/// screen without a click, and a host that has not been asked to invite
/// anybody must not end up handing out a code anyway (ADR 0062).
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn invite_current(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Option<InviteDto>, IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        return tauri::async_runtime::spawn_blocking(move || panel.current_invite())
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    Ok(state.network.invite_current().await?.map(|dto| InviteDto {
        code: dto.code,
        expires_at: dto.expires_at,
    }))
}

/// Starts connecting to the host named by `args.ticket`.
///
/// Returns as soon as the attempt is under way, not when it lands: the dial
/// itself runs off the actor loop so that it cannot freeze the app that
/// started it (ADR 0027). An invite that is malformed, expired or already
/// connected still fails here, synchronously — everything after that is
/// reported through `connect_status`.
///
/// # Errors
/// Rejects calls from other windows; propagates [`ActorError`].
#[tauri::command]
pub async fn invite_connect(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: InviteConnectArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    codecs_reported(&state).await;
    state.network.invite_connect(args.ticket).await?;
    Ok(())
}

/// Draws `args.code` as a QR code of its link (ADR 0192).
///
/// A function of the code alone: it issues nothing and asks nobody, so what is
/// drawn is the invite the window already shows, whichever process issued it.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] when the code is no invite.
#[tauri::command]
pub fn invite_qr(window: Window, args: InviteQrArgs) -> Result<InviteQrDto, IpcError> {
    check_window(&window)?;
    let qr = crate::invite_link::qr_of(&args.code).ok_or(IpcError {
        code: "BAD_TICKET",
        message: "not an invite code".to_owned(),
    })?;
    Ok(InviteQrDto {
        link: qr.link,
        svg: qr.svg,
        expires_at: qr.expires_at,
    })
}

/// The invite code of a `lumepeer://` link that arrived, once (ADR 0192).
///
/// For the connect form to show. The window never dials it by itself.
///
/// # Errors
/// Rejects calls from other windows.
#[tauri::command]
pub fn invite_link_take(
    window: Window,
    pending: tauri::State<'_, crate::invite_link::PendingLink>,
) -> Result<Option<String>, IpcError> {
    check_window(&window)?;
    Ok(pending.take())
}

/// Reports whether this host is ready to accept incoming connections, and
/// whether it can actually produce a picture if one does (§18).
///
/// The second part is why this command exists at all beyond the relay pill:
/// an operator sharing their screen from a machine with no capture backend
/// used to learn nothing, while the guest waited out a reconnect window and
/// was then told the connection had failed. Both sides now say what is really
/// wrong (docs/adr/0024).
///
/// # Errors
/// Rejects calls from other windows.
#[tauri::command]
pub fn network_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<NetworkStatusDto, IpcError> {
    check_window(&window)?;
    let health = state.network.media_health();
    Ok(NetworkStatusDto {
        ready: state.network.online(),
        can_capture: health.can_capture(),
        can_encode: health.can_encode(),
        capture_unavailable_reason: lumepeer_media::capture::inside_chromeos_container()
            .then_some("chromeos-container"),
        hosted_by_service: !state.hosting,
        host_unreachable: session_host(&state).is_some_and(|panel| panel.unreachable()),
        lan_only: state.network.lan_only(),
    })
}

/// Reports what every live connection's link actually looks like (§18).
///
/// Read-only and measured: round trip from this session's own `Ping`/`Pong`,
/// path type from iroh's open paths, loss and goodput from whichever side is
/// receiving pictures, and the quality target from the encode loop. Nothing
/// here is a setting, which is the point — ADR 0026 is about a product that
/// could only tell a user what it had intended.
///
/// # Errors
/// Rejects calls from other windows; [`IpcError`] if the actor is gone.
#[tauri::command]
pub async fn connection_stats(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ConnectionStatsDto>, IpcError> {
    check_window(&window)?;
    let rows = state.network.connection_stats().await?;
    Ok(rows
        .into_iter()
        .map(|row| ConnectionStatsDto {
            peer_label: row.label,
            rtt_ms: row.rtt_ms,
            loss_permille: row.loss_permille,
            goodput_kbps: row.goodput_kbps,
            path: row.path.code(),
            transport: row.transport.code(),
            fallbacks: row
                .fallbacks
                .into_iter()
                .map(|fallback| TransportFallbackDto {
                    transport: fallback.transport.code(),
                    failure: fallback.failure,
                })
                .collect(),
            relay_region: row.relay_region,
            bitrate_kbps: row.bitrate_kbps,
            fps: row.fps,
            codec: row.codec.map(media_codec_code),
            audio_in: row.audio_in.map(AudioMeterDto::from),
            audio_out: row.audio_out.map(AudioMeterDto::from),
        })
        .collect())
}

/// Lists the host's saved devices (§8; ADR 0034).
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] if the actor
/// is gone.
#[tauri::command]
pub async fn address_book_list(
    window: Window,
    app: tauri::AppHandle,
) -> Result<Vec<AddressBookEntryDto>, IpcError> {
    check_window(&window)?;
    let rows = if let Some(editor) = access_settings(&app) {
        editor.book()?
    } else {
        app_state(&app)?.network.address_book_list().await?
    };
    Ok(rows
        .into_iter()
        .map(|row| AddressBookEntryDto {
            peer_label: row.peer_label,
            name: row.name,
            tags: row.tags,
            notes: row.notes,
            trusted: row.trusted,
            connected: row.connected,
        })
        .collect())
}

/// Saves or updates one saved device (§8; ADR 0034).
///
/// Never changes the trust flag — that is [`address_book_set_trusted`]'s job
/// alone, so editing a name can never widen what a device may do.
///
/// # Errors
/// Rejects calls from any window but the main one; `UNKNOWN_PEER` if the label
/// names nothing this run knows about.
#[tauri::command]
pub async fn address_book_upsert(
    window: Window,
    app: tauri::AppHandle,
    args: AddressBookUpsertArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        return Ok(editor.upsert(&args.peer, args.name, args.tags, args.notes)?);
    }
    app_state(&app)?
        .network
        .address_book_upsert(args.peer, args.name, args.tags, args.notes)
        .await?;
    Ok(())
}

/// Forgets one saved device, and any trust it held (§8; ADR 0034).
///
/// # Errors
/// As [`address_book_upsert`].
#[tauri::command]
pub async fn address_book_remove(
    window: Window,
    app: tauri::AppHandle,
    args: AddressBookRemoveArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        return Ok(editor.remove(&args.peer)?);
    }
    app_state(&app)?
        .network
        .address_book_remove(args.peer)
        .await?;
    Ok(())
}

/// Marks a device trusted, or withdraws that (§8; ADR 0034).
///
/// Trusting a device is what lets it try the unattended device password at
/// all, so this is a widening of the host's own exposure: it is reachable only
/// from the main window, it is never called automatically by a successful
/// connection, and the core logs it as an audit event.
///
/// # Errors
/// As [`address_book_upsert`].
#[tauri::command]
pub async fn address_book_set_trusted(
    window: Window,
    app: tauri::AppHandle,
    args: AddressBookSetTrustedArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        return Ok(editor.set_trusted(&args.peer, args.trusted)?);
    }
    app_state(&app)?
        .network
        .address_book_set_trusted(args.peer, args.trusted)
        .await?;
    Ok(())
}

/// Reports whether unattended access is on, and how (§8; ADR 0033).
///
/// # Errors
/// Rejects calls from any window but the main one.
#[tauri::command]
pub async fn unattended_status(
    window: Window,
    app: tauri::AppHandle,
) -> Result<UnattendedStatusDto, IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        let settings = editor.status()?;
        return Ok(UnattendedStatusDto {
            enabled: settings.enabled,
            totp_enabled: settings.totp_enabled,
            role: settings.role.into(),
            logon_screen: editor_logon_screen_status(&editor),
            managed_by_service: false,
            accept_after_sign_in: editor_accept_after_sign_in(&editor),
        });
    }
    let state = app_state(&app)?;
    // The session host keeps the policy; this window reads it from there, and
    // only the elevated access-settings window changes it (ADR 0169 §5).
    if let Some(panel) = session_host(&state) {
        let snapshot = tauri::async_runtime::spawn_blocking(move || panel.snapshot())
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut status = snapshot.unattended.unwrap_or(UnattendedStatusDto {
            enabled: false,
            totp_enabled: false,
            role: RoleDto::ViewOnly,
            logon_screen: None,
            managed_by_service: true,
            accept_after_sign_in: None,
        });
        status.accept_after_sign_in = snapshot.accept_after_sign_in;
        return Ok(status);
    }
    let settings = state.network.unattended_status().await?;
    Ok(UnattendedStatusDto {
        enabled: settings.enabled,
        totp_enabled: settings.totp_enabled,
        role: settings.role.into(),
        logon_screen: logon_screen_status(),
        managed_by_service: false,
        accept_after_sign_in: None,
    })
}

/// The access-settings window's policy, when this process is that window
/// (ADR 0169 §5): the `unattended_*` and `address_book_*` commands act on it
/// instead of on an actor, which that process does not have.
fn access_settings(
    app: &tauri::AppHandle,
) -> Option<tauri::State<'_, crate::access_settings::AccessSettings>> {
    use tauri::Manager as _;
    app.try_state()
}

/// This process's state, which every process but the access-settings window
/// has.
fn app_state(app: &tauri::AppHandle) -> Result<tauri::State<'_, AppState>, IpcError> {
    use tauri::Manager as _;
    app.try_state().ok_or_else(IpcError::poisoned)
}

/// What this window answers when asked to widen the policy the session host
/// keeps: that is the elevated access-settings window's to do (ADR 0169 §5).
fn access_settings_required() -> IpcError {
    IpcError {
        code: "ACCESS_SETTINGS_REQUIRED",
        message: "the Lumepeer service hosts this machine: change this in the access settings, \
                  which ask for administrator rights"
            .to_owned(),
    }
}

/// Whether the logon screen is hosted with the edited account's stores.
#[cfg_attr(
    target_os = "windows",
    allow(
        clippy::unnecessary_wraps,
        reason = "`None` off Windows, as the DTO says"
    )
)]
fn editor_logon_screen_status(editor: &crate::access_settings::AccessSettings) -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        Some(
            lumepeer_service::program_data::logon_host_owner().as_deref() == Some(editor.account()),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = editor;
        None
    }
}

/// Whether the edited account's session host accepts connections after
/// sign-in (ADR 0169 §9), read where the access-settings window writes it.
fn editor_accept_after_sign_in(editor: &crate::access_settings::AccessSettings) -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        lumepeer_service::program_data::user_directory(editor.account())
            .map(|directory| lumepeer_service::program_data::accept_after_sign_in(&directory))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = editor;
        None
    }
}

/// Argument of [`unattended_set_accept_after_sign_in`].
#[derive(Debug, Clone, Deserialize)]
pub struct AcceptAfterSignInArgs {
    /// `true` lets the session host take connections from sign-in on.
    pub enabled: bool,
}

/// Turns "accept connections after sign-in" on or off for this account
/// (ADR 0169 §9).
///
/// On widens — the machine answers with no window open — so only the elevated
/// access-settings window turns it on. Off narrows, so the client asks the
/// session host for it over the channel, with no prompt.
///
/// # Errors
/// Rejects calls from any window but the main one; `ACCESS_SETTINGS_REQUIRED`
/// for "on" from the client; `UNATTENDED` when there is no session host, or
/// it did not take the change.
#[tauri::command]
pub async fn unattended_set_accept_after_sign_in(
    window: Window,
    app: tauri::AppHandle,
    args: AcceptAfterSignInArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    let failed = |message: &str| IpcError {
        code: "UNATTENDED",
        message: message.to_owned(),
    };
    #[cfg(target_os = "windows")]
    if let Some(editor) = access_settings(&app) {
        let written = lumepeer_service::program_data::user_directory(editor.account()).is_some_and(
            |directory| {
                lumepeer_service::program_data::set_accept_after_sign_in(&directory, args.enabled)
            },
        );
        if !written {
            return Err(failed("cannot save the setting"));
        }
        tracing::info!(
            enabled = args.enabled,
            "accepting connections after sign-in changed (access settings)"
        );
        return Ok(());
    }
    let state = app_state(&app)?;
    let Some(panel) = session_host(&state) else {
        return Err(failed("this window hosts this machine itself"));
    };
    if args.enabled {
        return Err(access_settings_required());
    }
    panel_act(
        panel,
        lumepeer_service::host_channel_protocol::Request::AcceptAfterSignInOff,
    )
    .await
}

/// Starts the Lumepeer service where its session host does not answer
/// (ADR 0169 §2): the service binary, elevated — one UAC prompt.
///
/// # Errors
/// Rejects calls from any window but the main one; `SERVICE_START` when the
/// prompt was declined or the service could not be started.
#[tauri::command]
pub async fn service_start(window: Window) -> Result<(), IpcError> {
    check_window(&window)?;
    tauri::async_runtime::spawn_blocking(crate::service_control::start)
        .await
        .map_err(|error| error.to_string())
        .and_then(|started| started)
        .map_err(|message| IpcError {
            code: "SERVICE_START",
            message,
        })
}

/// Opens the access-settings window: this binary, started again elevated —
/// one UAC prompt — to change what this window may only read (ADR 0169 §5).
///
/// # Errors
/// `ACCESS_SETTINGS_NOT_NEEDED` where this window is the host and edits its
/// policy in place; `ACCESS_SETTINGS_CANCELLED` when the prompt was declined;
/// `ACCESS_SETTINGS_FAILED` when Windows would not start it.
#[tauri::command]
pub async fn access_settings_open(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if session_host(&state).is_none() {
        return Err(IpcError {
            code: "ACCESS_SETTINGS_NOT_NEEDED",
            message: "this window hosts this machine and changes its access settings itself"
                .to_owned(),
        });
    }
    #[cfg(target_os = "windows")]
    {
        use lumepeer_service::access_settings::{OpenError, open_elevated};

        let failed = |message: String| IpcError {
            code: "ACCESS_SETTINGS_FAILED",
            message,
        };
        let (account, _) = lumepeer_service::program_data::this_process()
            .ok_or_else(|| failed("cannot tell which account this is".to_owned()))?;
        let exe = std::env::current_exe().map_err(|error| failed(error.to_string()))?;
        let opened = tauri::async_runtime::spawn_blocking(move || open_elevated(&exe, &account))
            .await
            .map_err(|error| failed(error.to_string()))?;
        match opened {
            Ok(()) => Ok(()),
            Err(OpenError::Cancelled) => Err(IpcError {
                code: "ACCESS_SETTINGS_CANCELLED",
                message: "the access settings need administrator rights, and the prompt was \
                          declined"
                    .to_owned(),
            }),
            Err(OpenError::NotAnAccount) => Err(failed("not an account".to_owned())),
            Err(OpenError::Failed(code)) => Err(failed(format!("Windows error {code}"))),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(IpcError::unsupported())
    }
}

/// Whether the logon screen is hosted with this account's stores (ADR 0126),
/// or `None` where it cannot be.
fn logon_screen_status() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        let account = crate::placement::protected_account()?;
        Some(lumepeer_service::program_data::logon_host_owner().as_deref() == Some(&*account))
    }
    #[cfg(target_os = "linux")]
    {
        // The supervisor answers whether this account is the one it hosts
        // with; a connection error means no supervisor runs, so the feature
        // is unavailable rather than off (`None`, as on macOS below).
        use lumepeer_service::logon_enroll::{Reply, Request, ask};
        match ask(&Request::Status) {
            Ok(Reply::Yours) => Some(true),
            Ok(Reply::NotEnrolled | Reply::OtherOwner) => Some(false),
            _ => None,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        // macOS has no runtime query for the LoginWindow agent's state yet;
        // nothing to report here.
        None
    }
}

/// The keystore entries a sign-in-screen host needs, read from this client's
/// own keystore to hand to the Linux supervisor (ADR 0151).
#[cfg(target_os = "linux")]
fn owner_entries() -> Result<Vec<(String, Vec<u8>)>, String> {
    use lumepeer_net::keystore::{
        AUDIT_SALT_ENTRY, IDENTITY_ENTRY, UNATTENDED_PASSWORD_ENTRY, UNATTENDED_ROLE_ENTRY,
        UNATTENDED_TOTP_ENTRY,
    };

    let keystore = lumepeer_net::keystore::open().map_err(|error| error.to_string())?;
    let mut entries = Vec::new();
    for entry in [
        IDENTITY_ENTRY,
        UNATTENDED_PASSWORD_ENTRY,
        UNATTENDED_ROLE_ENTRY,
        UNATTENDED_TOTP_ENTRY,
        AUDIT_SALT_ENTRY,
    ] {
        if let Some(bytes) = keystore
            .load_secret(entry)
            .map_err(|error| error.to_string())?
        {
            entries.push((entry.to_owned(), bytes));
        }
    }
    if lumepeer_runtime::network_mode::NetworkModeSwitch::open(crate::network_mode_directory())
        .lan_only()
    {
        entries.push((
            lumepeer_service::logon_enroll::LAN_ONLY_ENTRY.to_owned(),
            vec![1],
        ));
    }
    Ok(entries)
}

/// Argument of [`unattended_set_logon_screen`].
#[derive(Debug, Clone, Deserialize)]
pub struct LogonScreenArgs {
    /// `true` hosts the logon screen with this account's stores.
    pub enabled: bool,
}

/// Turns hosting the logon screen on or off for this account (ADR 0126).
///
/// On, the helper service keeps this application on the logon screen whenever
/// nobody is signed in, answering as this machine with this account's
/// identity, and admitting only a guest with the device password. Turning it
/// off here only undoes this account's own choice: another account's is left
/// as it is.
///
/// # Errors
/// Rejects calls from any window but the main one; `UNATTENDED` where the
/// feature cannot be (see [`logon_screen_status`]) or the choice cannot be
/// written.
#[tauri::command]
pub fn unattended_set_logon_screen(
    window: Window,
    app: tauri::AppHandle,
    args: LogonScreenArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    #[cfg(target_os = "windows")]
    if let Some(editor) = access_settings(&app) {
        set_logon_screen_for(editor.account(), args.enabled).map_err(|message| IpcError {
            code: "UNATTENDED",
            message,
        })?;
        tracing::info!(
            enabled = args.enabled,
            "hosting the logon screen changed (access settings)"
        );
        return Ok(());
    }
    if app_state(&app).is_ok_and(|state| session_host(&state).is_some()) {
        return Err(access_settings_required());
    }
    set_logon_screen(args.enabled).map_err(|message| IpcError {
        code: "UNATTENDED",
        message,
    })?;
    tracing::info!(enabled = args.enabled, "hosting the logon screen changed");
    Ok(())
}

/// The platform half of [`unattended_set_logon_screen`].
///
/// The switch records the owner's refusal as well as moving the owner file,
/// because since ADR 0133 a start with a device password hosts the logon
/// screen unless it was refused.
fn set_logon_screen(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let Some(account) = crate::placement::protected_account() else {
            return Err("the sign-in screen can only be hosted by the installed app".to_owned());
        };
        set_logon_screen_for(&account, enabled)
    }
    #[cfg(target_os = "linux")]
    {
        // On Linux the credentials cannot be read at the sign-in screen (the
        // keyring is locked until sign-in), so the client hands the
        // supervisor a copy now (ADR 0151). Turning it off withdraws that
        // copy. The supervisor keeps the owner across reboots, so this is a
        // one-time choice, not something re-made every start.
        use lumepeer_service::logon_enroll::{Reply, Request, ask};
        let request = if enabled {
            Request::Enroll(owner_entries()?)
        } else {
            Request::Withdraw
        };
        match ask(&request) {
            Ok(Reply::Yours | Reply::NotEnrolled) => Ok(()),
            Ok(Reply::OtherOwner) => {
                Err("another account on this machine hosts the sign-in screen".to_owned())
            }
            Ok(Reply::Refused | Reply::Failed) => {
                Err("the sign-in screen service refused the setting".to_owned())
            }
            Err(error) => Err(format!(
                "the sign-in screen service is not running: {error}"
            )),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = enabled;
        Err("the sign-in screen is hosted on Windows only".to_owned())
    }
}

/// The Windows half of [`set_logon_screen`], for the account `account`: this
/// run's own, or — in the access-settings window — the one it edits
/// (ADR 0169 §5).
#[cfg(target_os = "windows")]
fn set_logon_screen_for(account: &str, enabled: bool) -> Result<(), String> {
    use lumepeer_service::program_data::{
        logon_host_owner, set_logon_host_declined, set_logon_host_owner, user_directory,
    };

    let recorded = user_directory(account)
        .is_some_and(|directory| set_logon_host_declined(&directory, !enabled));
    if !recorded {
        return Err("cannot save the sign-in screen setting".to_owned());
    }
    let owner = if enabled {
        Some(account)
    } else if logon_host_owner().as_deref() == Some(account) {
        None
    } else {
        return Ok(());
    };
    if set_logon_host_owner(owner) {
        Ok(())
    } else {
        Err("cannot save the sign-in screen setting".to_owned())
    }
}

/// Hosts the logon screen with this account's stores, now that it has a device
/// password — unless its owner turned that off, or another account on this
/// machine already hosts it (ADR 0133).
///
/// Called when a password is set and at every start with unattended access
/// on, so a machine whose password predates ADR 0133 is hosted too. Another
/// account's choice is never moved: one owner per machine (ADR 0126 §3), and
/// only the switch takes it over.
pub fn host_logon_screen_unless_declined() {
    #[cfg(target_os = "windows")]
    {
        if let Some(account) = crate::placement::protected_account() {
            host_logon_screen_unless_declined_for(&account);
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Linux never opts in on its own: the owner's copy can only be read
        // while they are signed in, and enrolling silently would copy a
        // password hash to a root-side file the owner never asked for. But
        // if this account is *already* the one hosting it, refresh the copy
        // so a changed password or role reaches the sign-in screen (ADR 0151).
        use lumepeer_service::logon_enroll::{Reply, Request, ask};
        if matches!(ask(&Request::Status), Ok(Reply::Yours)) {
            match owner_entries() {
                Ok(entries) => {
                    if matches!(ask(&Request::Enroll(entries)), Ok(Reply::Yours)) {
                        tracing::info!(
                            "refreshed the sign-in screen's copy of this account's credentials"
                        );
                    } else {
                        tracing::warn!("could not refresh the sign-in screen's copy");
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot read this account's credentials to refresh the sign-in screen copy");
                }
            }
        }
    }
}

/// The Windows half of [`host_logon_screen_unless_declined`], for the account
/// `account`: this run's own, or the one the access-settings window edits
/// (ADR 0169 §5).
#[cfg(target_os = "windows")]
fn host_logon_screen_unless_declined_for(account: &str) {
    use lumepeer_service::program_data::{
        logon_host_declined, logon_host_owner, set_logon_host_owner, user_directory,
    };

    let Some(directory) = user_directory(account) else {
        return;
    };
    if logon_host_declined(&directory) {
        return;
    }
    match logon_host_owner() {
        Some(owner) if owner == account => {}
        Some(_) => {
            tracing::info!("another account on this machine hosts the sign-in screen");
        }
        None if set_logon_host_owner(Some(account)) => {
            tracing::info!("a device password is set: the sign-in screen is hosted too (ADR 0133)");
        }
        None => tracing::warn!("cannot turn hosting the sign-in screen on"),
    }
}

/// Sets or replaces the device password, turning unattended access on (§8).
///
/// The password travels one way only. It is hashed with Argon2id inside
/// `lumepeer-core`, the hash goes to the OS keystore, and no command hands
/// either back — `unattended_status` has no field that could carry them.
///
/// # Errors
/// `UNATTENDED` if the password fails the policy of §8; `WINDOW_NOT_ALLOWED`
/// from any window but the main one.
#[tauri::command]
pub async fn unattended_set_password(
    window: Window,
    app: tauri::AppHandle,
    args: UnattendedSetPasswordArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        editor.set_password(&args.password)?;
        #[cfg(target_os = "windows")]
        host_logon_screen_unless_declined_for(editor.account());
        return Ok(());
    }
    let state = app_state(&app)?;
    // Never over the channel, not even confirmed in a dialog: a password a
    // program of this user's swapped in would look the same (ADR 0169 §5).
    if session_host(&state).is_some() {
        return Err(access_settings_required());
    }
    state.network.unattended_set_password(args.password).await?;
    host_logon_screen_unless_declined();
    Ok(())
}

/// Turns unattended access off and forgets both factors (§8).
///
/// # Errors
/// Rejects calls from any window but the main one; propagates a keystore
/// failure rather than reporting a success that did not persist.
#[tauri::command]
pub async fn unattended_disable(window: Window, app: tauri::AppHandle) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        return Ok(editor.disable()?);
    }
    let state = app_state(&app)?;
    // Turning it off narrows, so this window may ask the session host for it
    // over the channel, with no prompt (ADR 0169 §4).
    if let Some(panel) = session_host(&state) {
        return panel_act(
            panel,
            lumepeer_service::host_channel_protocol::Request::UnattendedOff,
        )
        .await;
    }
    state.network.unattended_disable().await?;
    Ok(())
}

/// Turns the second factor on or off (§8).
///
/// Turning it on returns the provisioning payload **once**: an authenticator
/// app cannot be set up without seeing the secret, and nothing keeps a copy
/// for a second look. Turning it off returns `null`.
///
/// # Errors
/// `UNATTENDED` if no device password is set — a second factor without a
/// first is not a gate; `WINDOW_NOT_ALLOWED` from any other window.
#[tauri::command]
pub async fn unattended_set_totp(
    window: Window,
    app: tauri::AppHandle,
    args: UnattendedSetTotpArgs,
) -> Result<Option<TotpProvisioningDto>, IpcError> {
    check_window(&window)?;
    let provisioning = if let Some(editor) = access_settings(&app) {
        editor.set_totp(args.enabled)?
    } else {
        let state = app_state(&app)?;
        if session_host(&state).is_some() {
            return Err(access_settings_required());
        }
        state.network.unattended_set_totp(args.enabled).await?
    };
    Ok(provisioning.map(|p| TotpProvisioningDto {
        secret_base32: p.secret_base32,
        uri: p.uri,
    }))
}

/// Chooses the role a successful unattended login is granted (§8.2).
///
/// Applies to the next admission; a session already running keeps the grants
/// it was given.
///
/// # Errors
/// Rejects calls from any window but the main one.
#[tauri::command]
pub async fn unattended_set_role(
    window: Window,
    app: tauri::AppHandle,
    args: UnattendedSetRoleArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(editor) = access_settings(&app) {
        return Ok(editor.set_role(args.role.into())?);
    }
    let state = app_state(&app)?;
    if session_host(&state).is_some() {
        return Err(access_settings_required());
    }
    state.network.unattended_set_role(args.role.into()).await?;
    Ok(())
}

/// Guest side: answers a host's credential challenge (§8; ADR 0033).
///
/// `Ok(())` means the answer was sent, not that it was accepted. The verdict
/// arrives on the wire and shows up in the next `connect_status` poll, which
/// is also where a refusal's §18 code appears.
///
/// # Errors
/// `CORE` if nothing is waiting on a challenge; `WINDOW_NOT_ALLOWED` from any
/// window but the main one — a remote-view window has no business collecting
/// this user's password.
#[tauri::command]
pub async fn unattended_submit(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: UnattendedSubmitArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state
        .network
        .unattended_submit(args.password, args.code, args.remember)
        .await?;
    Ok(())
}

/// Argument of [`donate_open`].
#[derive(Debug, Clone, Deserialize)]
pub struct DonateArgs {
    /// Which of the two pages to open.
    pub page: crate::donate::DonatePage,
}

/// Opens a donation page in the person's own browser (ADR 0186). The webview
/// names one of two pages and never an address: the addresses are this
/// build's own.
///
/// # Errors
/// Rejects calls from other windows; `BROWSER_FAILED` when no browser could
/// be started.
#[tauri::command]
pub fn donate_open(window: Window, args: DonateArgs) -> Result<(), IpcError> {
    check_window(&window)?;
    crate::donate::open(args.page).map_err(|error| {
        tracing::warn!(%error, "cannot open the donation page");
        IpcError {
            code: "BROWSER_FAILED",
            message: error.to_string(),
        }
    })
}

/// Argument of [`view_next_frame`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Timestamp of the picture the caller already has, or 0 if it has none
    /// yet. Lets the actor skip re-serializing the pixel buffer when nothing
    /// new has arrived since the caller's last poll.
    #[serde(default)]
    pub since_us: u64,
}

/// Argument of [`input_pointer_move`].
#[derive(Debug, Clone, Deserialize)]
pub struct PointerMoveArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Horizontal position, normalized to `0..=65535` of the captured surface.
    pub x: u16,
    /// Vertical position, normalized to `0..=65535` of the captured surface.
    pub y: u16,
    /// Modifier bitmask.
    pub modifiers: u32,
}

/// Argument of [`input_press`].
#[derive(Debug, Clone, Deserialize)]
pub struct PressArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Platform-independent logical key or pointer-button identifier.
    pub logical: u32,
    /// Physical scancode as reported by this machine.
    pub scancode: u32,
    /// Modifier bitmask.
    pub modifiers: u32,
    /// `true` for a press, `false` for a release.
    pub pressed: bool,
}

/// Argument of [`input_wheel`].
#[derive(Debug, Clone, Deserialize)]
pub struct WheelArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Horizontal delta.
    pub dx: i16,
    /// Vertical delta.
    pub dy: i16,
    /// Modifier bitmask.
    pub modifiers: u32,
}

/// Newest decoded picture for a view window, as raw bytes.
///
/// The fallback path since ADR 0058, for a `WebView` with no usable
/// `VideoDecoder`: calling this at all is what tells the Rust side to start
/// the sandboxed worker of §11.3 and decode to RGBA. A window that can decode
/// H.264 itself calls [`view_next_chunk`] instead and never pays for the
/// pixels below.
///
/// Binary rather than JSON on purpose: a 1080p RGBA picture is ~8 MB, and
/// base64-ing that per frame would spend the whole latency budget of §15 on
/// encoding. Layout, little endian:
/// `status:u8 | input:u8 | width:u32 | height:u32 | timestamp_us:u64 | RGBA8`.
/// `status` is 0 waiting, 1 live, 2 reconnecting, 3 failed; before the first
/// picture only the 18-byte header comes back. The pixel payload is also
/// omitted whenever `args.since_us` already names the current picture — the
/// caller is polling faster than the video updates, and the header alone
/// tells it that.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`] if
/// no such view exists or the actor is gone.
#[tauri::command]
pub async fn view_next_frame(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewArgs,
) -> Result<tauri::ipc::Response, IpcError> {
    check_view_window(&window, &args.peer)?;
    let bytes = state.network.view_frame(&args.peer, args.since_us)?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Argument of [`view_next_chunk`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewChunkArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Whether the caller's own decoder has nothing left to decode against
    /// and needs an intra frame — it has just been configured, or it failed.
    #[serde(default)]
    pub need_keyframe: bool,
}

/// Encoded video for a view window that decodes it itself (ADR 0058).
///
/// The counterpart of [`view_next_frame`], and the reason that one is now the
/// fallback rather than the path: this hands the window the H.264 bitstream —
/// tens of kilobytes — instead of a decoded RGBA picture, which at 1080p is
/// 8 MiB and cost over a hundred milliseconds per frame to push through
/// `WebView2`'s IPC before anything could be drawn. The window decodes it with
/// `VideoDecoder`, in the `WebView`'s own sandboxed renderer and on the same
/// hardware decoder the sandboxed worker process would have used.
///
/// The call is held open until a frame exists rather than answered
/// immediately, so a window is never polling and a frame is never waiting: it
/// returns with everything that arrived since the previous call, in order,
/// and with an empty body at most every
/// `BITSTREAM_POLL_TIMEOUT_MS` so `status` and the grant flags stay live on a
/// still screen.
///
/// Layout, little endian: `status:u8 | flags:u8 | count:u16 | reserved:u32`,
/// then `count` frames of `keyframe:u8 | timestamp_us:u64 | length:u32 |
/// bitstream`. `flags` bit 2 says the stream was broken since the previous
/// call and the window must reset its decoder.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// if no such view exists or the actor is gone.
#[tauri::command]
pub async fn view_next_chunk(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewChunkArgs,
) -> Result<tauri::ipc::Response, IpcError> {
    check_view_window(&window, &args.peer)?;
    let bytes = state
        .network
        .view_chunk(&args.peer, args.need_keyframe)
        .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Argument of [`view_cursor`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewCursorArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Sequence number of the shape this window already has, or 0 for none.
    pub since_seq: u32,
}

/// The host's cursor for a view window, as raw bytes (§11).
///
/// Binary for the same reason `view_next_frame` is, and polled rather than
/// pushed for a different one: a cursor changes when a pointer crosses a text
/// field, not thirty times a second, so the window asks with the sequence
/// number it already has and gets pixels back only when the host has since
/// announced a different shape. Layout, little endian:
/// `seq:u32 | width:u16 | height:u16 | hotspot_x:u16 | hotspot_y:u16 | BGRA8`.
///
/// A `seq` of 0 means this host has announced no cursor at all — it is still
/// drawing one into the picture — and the window must not draw a second.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// if no such view exists.
#[tauri::command]
pub async fn view_cursor(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewCursorArgs,
) -> Result<tauri::ipc::Response, IpcError> {
    check_view_window(&window, &args.peer)?;
    let bytes = state.network.view_cursor(&args.peer, args.since_seq)?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Argument of [`view_media_stats`] and [`view_host_os`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewStatsArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// What has arrived on this view window's media stream, for its statistics
/// overlay: frame rate, bitrate, frame sizes, how far behind the best recent
/// case the newest frame is, and what QUIC knows about the media connection.
///
/// Polled while the overlay is open and never otherwise.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// if no such view exists.
#[tauri::command]
pub async fn view_media_stats(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewStatsArgs,
) -> Result<lumepeer_runtime::media_stats::MediaStatsSnapshot, IpcError> {
    check_view_window(&window, &args.peer)?;
    Ok(state.network.view_media_stats(&args.peer)?)
}

/// The operating system the watched host says it runs (ADR 0121), so the
/// window can offer a finger that system's own modifier keys (ADR 0196).
/// `None` until the host has said, and for a host too old to say.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// if no such view exists.
#[tauri::command]
pub async fn view_host_os(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewStatsArgs,
) -> Result<Option<String>, IpcError> {
    check_view_window(&window, &args.peer)?;
    Ok(state.network.host_os(args.peer).await?)
}

/// Argument of [`view_window_fit`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewWindowFitArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Width of the host's picture. Only its proportion to the height counts.
    pub width: u32,
    /// Height of the host's picture.
    pub height: u32,
}

/// Makes this view window the shape of the host's picture (ADR 0214), unless
/// a person has given it a size of their own.
///
/// `false` means not now: the window is full screen, maximized or minimized,
/// and the page asks again once it is not.
///
/// # Errors
/// Rejects calls from anything but this peer's own view window.
#[tauri::command]
pub async fn view_window_fit(
    window: Window,
    sizes: tauri::State<'_, crate::view_windows::GivenSizes>,
    args: ViewWindowFitArgs,
) -> Result<bool, IpcError> {
    check_view_window(&window, &args.peer)?;
    Ok(sizes.fit(&window, (args.width, args.height)))
}

/// Forwards absolute pointer motion to the host being watched (§11).
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// with `CORE` if the session no longer holds an `input` grant. The host checks
/// again, per event, and is the authority (§2.3).
#[tauri::command]
pub async fn input_pointer_move(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: PointerMoveArgs,
) -> Result<(), IpcError> {
    use lumepeer_core::protocol::{InputDetail, InputEventPayload};

    check_view_window(&window, &args.peer)?;
    state
        .network
        .input(
            args.peer,
            InputEventPayload {
                logical: 0,
                scancode: 0,
                modifiers: args.modifiers,
                detail: InputDetail::PointerMove {
                    x: args.x,
                    y: args.y,
                },
            },
        )
        .await?;
    Ok(())
}

/// Forwards a key or pointer-button press/release to the host (§11).
///
/// A `Ctrl`, `Alt` or `Shift` the live keyboard grab has already sent is
/// dropped here rather than sent twice: the grab sends those itself, in order
/// with the chord they are held for, and still lets the webview see them
/// (ADR 0107).
///
/// # Errors
/// As [`input_pointer_move`].
#[tauri::command]
pub async fn input_press(
    window: Window,
    state: tauri::State<'_, AppState>,
    grab: tauri::State<'_, crate::keyboard_grab::KeyboardGrab>,
    args: PressArgs,
) -> Result<(), IpcError> {
    use lumepeer_core::protocol::{InputDetail, InputEventPayload};

    check_view_window(&window, &args.peer)?;
    if grab.already_sent(&args.peer, args.scancode, args.pressed) {
        return Ok(());
    }
    state
        .network
        .input(
            args.peer,
            InputEventPayload {
                logical: args.logical,
                scancode: args.scancode,
                modifiers: args.modifiers,
                detail: if args.pressed {
                    InputDetail::Press
                } else {
                    InputDetail::Release
                },
            },
        )
        .await?;
    Ok(())
}

/// Forwards a scroll wheel movement to the host (§11).
///
/// # Errors
/// As [`input_pointer_move`].
#[tauri::command]
pub async fn input_wheel(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: WheelArgs,
) -> Result<(), IpcError> {
    use lumepeer_core::protocol::{InputDetail, InputEventPayload};

    check_view_window(&window, &args.peer)?;
    state
        .network
        .input(
            args.peer,
            InputEventPayload {
                logical: 0,
                scancode: 0,
                modifiers: args.modifiers,
                detail: InputDetail::Wheel {
                    dx: args.dx,
                    dy: args.dy,
                },
            },
        )
        .await?;
    Ok(())
}

/// DTO of one chat transcript row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatEntryDto {
    /// `true` when sent by the local user, `false` when received.
    pub outgoing: bool,
    /// Message text (already validated by the core).
    pub text: String,
    /// Local wall-clock time in Unix seconds; display-only (§15).
    pub at_unix: u64,
}

#[derive(Debug, Deserialize)]
pub struct ChatSendArgs {
    /// Pseudonymized label of the session partner.
    pub peer: String,
    /// Text to send, validated again inside the core (§9.2).
    pub text: String,
}

/// Sends one chat message to `peer` and returns the stored entry (§9.2).
///
/// # Errors
/// [`IpcError`] when the window is not allowed or the actor refuses.
#[tauri::command]
pub async fn chat_send(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ChatSendArgs,
) -> Result<ChatEntryDto, IpcError> {
    check_view_window(&window, &args.peer).or_else(|_| check_window(&window))?;
    // The main window's chat is with the host's guests, and those are the
    // session host's (ADR 0169 §4); a view window's is this process's own.
    if window.label() == MAIN_WINDOW_LABEL
        && let Some(panel) = session_host(&state)
    {
        use lumepeer_service::host_channel_protocol::Request;

        let text = args.text.clone();
        panel_act(
            panel,
            Request::SendChat {
                peer: args.peer,
                text: args.text,
            },
        )
        .await?;
        return Ok(ChatEntryDto {
            outgoing: true,
            text,
            at_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
        });
    }
    let stored = state.network.chat_send(args.peer, args.text).await?;
    Ok(ChatEntryDto {
        outgoing: stored.outgoing,
        text: stored.text,
        at_unix: stored.at_unix,
    })
}

/// Returns the chat transcript with `peer`, oldest first (§9.2).
///
/// # Errors
/// [`IpcError`] when the window is not allowed.
#[tauri::command]
pub async fn chat_transcript(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<Vec<ChatEntryDto>, IpcError> {
    check_view_window(&window, &peer).or_else(|_| check_window(&window))?;
    if window.label() == MAIN_WINDOW_LABEL
        && let Some(panel) = session_host(&state)
    {
        return tauri::async_runtime::spawn_blocking(move || panel.transcript(peer))
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    let rows = state.network.chat_transcript(peer).await?;
    Ok(rows
        .into_iter()
        .map(|e| ChatEntryDto {
            outgoing: e.outgoing,
            text: e.text,
            at_unix: e.at_unix,
        })
        .collect())
}

/// Clears the host's unread mark on the chat with `peer` (§9.2): the drawer
/// is open on it, so the message is on screen.
///
/// # Errors
/// [`IpcError`] when the window is not the main window.
#[tauri::command]
pub async fn chat_mark_read(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        use lumepeer_service::host_channel_protocol::Request;

        return panel_act(panel, Request::MarkChatRead { peer }).await;
    }
    state.network.chat_mark_read(peer).await?;
    Ok(())
}

/// Pulls the newest inbound clipboard payload from `peer`, if any (§9.2).
///
/// Pull semantics keep payloads off any broadcast surface (§15).
///
/// # Errors
/// [`IpcError`] when the window is not allowed.
#[tauri::command]
pub async fn clipboard_pull(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<Option<String>, IpcError> {
    check_view_window(&window, &peer).or_else(|_| check_window(&window))?;
    Ok(state.network.clipboard_pull(peer).await?)
}

#[derive(Debug, Deserialize)]
pub struct FileAcceptArgs {
    /// Pseudonymized label of the session partner.
    pub peer: String,
    /// Whether to take the file.
    pub accept: bool,
    /// Whether the offer being answered came from the peer's clipboard
    /// (docs/bugs/14-clipboard-files.md #3), as the panel showed it.
    ///
    /// Only ever changes which picker this command runs, never what the
    /// actor authorizes: a clipboard-sourced offer always lands in this
    /// node's own clipboard-receive directory regardless of what this field
    /// says, and a lie here in either direction costs at most an
    /// unnecessary dialog or a clean refusal, never a widened grant.
    #[serde(default)]
    pub from_clipboard: bool,
}

/// Answers the oldest offer `peer` made (§9.2; docs/bugs/
/// 14-clipboard-files.md #3).
///
/// On an acceptance of an ordinary offer, the OS directory picker runs here,
/// for the same reason the file picker does: the *receiving* user chooses
/// where the file lands, and the sender only ever chose a name, normalized
/// to a basename before it is ever joined to the chosen directory. A
/// clipboard-sourced offer skips the picker entirely — it always lands in
/// this node's own clipboard-receive directory, so a paste has something to
/// point at.
///
/// # Errors
/// [`IpcError`] when the window is not allowed, there is no offer to answer,
/// or the grant is gone.
#[tauri::command]
pub async fn file_accept(
    app: tauri::AppHandle,
    window: Window,
    state: tauri::State<'_, AppState>,
    args: FileAcceptArgs,
) -> Result<(), IpcError> {
    check_file_window(&window, &args.peer).or_else(|_| check_window(&window))?;
    let directory = if args.accept && !args.from_clipboard {
        let Some(directory) = pick_directory(&app).await else {
            // The picker was dismissed: nothing has been answered yet, so the
            // offer is still there to accept or decline. Saying "declined"
            // here would answer for the user.
            return Ok(());
        };
        Some(directory)
    } else {
        None
    };
    state
        .network
        .file_accept(args.peer, args.accept, directory)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct FileAbortArgs {
    /// Pseudonymized label of the session partner.
    pub peer: String,
    /// Transfer to stop, as `file_transfers` reported it.
    pub transfer_id: u64,
}

/// Stops one running transfer (§9.2).
///
/// # Errors
/// [`IpcError`] when the window is not allowed or no such transfer exists.
#[tauri::command]
pub async fn file_abort(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: FileAbortArgs,
) -> Result<(), IpcError> {
    check_file_window(&window, &args.peer).or_else(|_| check_window(&window))?;
    state
        .network
        .file_abort(args.peer, args.transfer_id)
        .await?;
    Ok(())
}

/// Every offer waiting for an answer and every transfer in flight.
///
/// # Errors
/// [`IpcError`] when the actor is gone.
#[tauri::command]
pub async fn file_transfers(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<lumepeer_runtime::network::FileTransfersDto, IpcError> {
    // Readable from either window: a guest watching its own transfer list is
    // reading its own side of the session, and every row it can see is one it
    // is already a party to.
    if check_window(&window).is_err()
        && !window.label().starts_with(VIEW_WINDOW_PREFIX)
        && !window.label().starts_with(FILES_WINDOW_PREFIX)
    {
        return Err(IpcError::denied());
    }
    Ok(state.network.file_transfers().await?)
}

// -------------------------------------------------------------------------
// File manager (§9.2; ADR 0075, ADR 0076)
// -------------------------------------------------------------------------

/// One entry of either pane of the file manager.
///
/// The same four fields on both sides on purpose: the local pane shows what
/// the remote pane would show of the same directory, so a person comparing
/// them is comparing like with like (ADR 0075 fixes the set — no attributes,
/// no owner, no permissions).
#[derive(Debug, Clone, Serialize)]
pub struct DirEntryDto {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub modified_unix: u64,
}

impl From<lumepeer_core::protocol::DirEntry> for DirEntryDto {
    fn from(entry: lumepeer_core::protocol::DirEntry) -> Self {
        Self {
            name: entry.name,
            size: entry.size,
            is_dir: entry.is_dir,
            modified_unix: entry.modified_unix,
        }
    }
}

/// Why a directory listing carries no entries (§18; ADR 0075).
///
/// A code and not a sentence: the window owns the wording, in the user's own
/// language, and the three cases need three different sentences — "ask the
/// host for permission", "that is not a path", "that directory would not
/// open" — rather than one "nothing found" for all of them.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirRefusalDto {
    NotGranted,
    BadPath,
    Unreadable,
}

impl From<lumepeer_core::protocol::DirListRefusal> for DirRefusalDto {
    fn from(refusal: lumepeer_core::protocol::DirListRefusal) -> Self {
        use lumepeer_core::protocol::DirListRefusal;
        match refusal {
            DirListRefusal::NotGranted => Self::NotGranted,
            DirListRefusal::BadPath => Self::BadPath,
            DirListRefusal::Unreadable => Self::Unreadable,
        }
    }
}

/// Why the host will not send a file this window asked for (§18; ADR 0076).
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchRefusalDto {
    NotGranted,
    BadPath,
    Unreadable,
    TooMany,
}

impl From<lumepeer_core::protocol::FileFetchRefusal> for FetchRefusalDto {
    fn from(refusal: lumepeer_core::protocol::FileFetchRefusal) -> Self {
        use lumepeer_core::protocol::FileFetchRefusal;
        match refusal {
            FileFetchRefusal::NotGranted => Self::NotGranted,
            FileFetchRefusal::BadPath => Self::BadPath,
            FileFetchRefusal::Unreadable => Self::Unreadable,
            FileFetchRefusal::TooMany => Self::TooMany,
        }
    }
}

/// One directory of this machine, for the local pane.
#[derive(Debug, Clone, Serialize)]
pub struct LocalDirDto {
    /// The directory this listing is about, as it was resolved.
    pub path: String,
    /// The directory above it, or `None` at a root — what the "up" button
    /// uses, so no path arithmetic happens in the webview.
    pub parent: Option<String>,
    pub entries: Vec<DirEntryDto>,
    /// Whether the listing stopped at the same entry bound the wire uses.
    pub truncated: bool,
}

/// The remote pane's whole state in one poll (ADR 0075, ADR 0076).
#[derive(Debug, Clone, Serialize)]
pub struct RemoteDirDto {
    /// The directory the last answer was about, empty before the first one.
    pub path: String,
    /// The directory above it, or `None` at a root.
    pub parent: Option<String>,
    pub entries: Vec<DirEntryDto>,
    pub truncated: bool,
    /// Why `entries` is empty, when it is empty for a reason.
    pub refused: Option<DirRefusalDto>,
    /// Why the last download was refused, if one was.
    pub fetch_refused: Option<FetchRefusalDto>,
    /// Whether an answer has arrived at all yet.
    pub answered: bool,
    /// How many downloads the host has refused in this session (ADR 0124).
    pub fetches_refused: u32,
    /// How many uploads went nowhere in this session (ADR 0124).
    pub uploads_refused: u32,
    /// The answers to this window's file operations, oldest first (ADR 0124).
    pub op_results: Vec<FileOpResultDto>,
    /// How many listings the host has answered in this session, so a window
    /// can tell the answer to its own request from the one before (ADR 0124).
    pub listings_answered: u32,
}

/// Why a file operation did not happen, on either machine (§18; ADR 0124).
///
/// One set for both panes: the local pane runs the same plan the host runs,
/// so the window has one sentence per reason whichever side said it.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOpRefusalDto {
    NotGranted,
    BadPath,
    Exists,
    NotFound,
    Busy,
    Failed,
}

impl From<lumepeer_core::protocol::FileOpRefusal> for FileOpRefusalDto {
    fn from(refusal: lumepeer_core::protocol::FileOpRefusal) -> Self {
        use lumepeer_core::protocol::FileOpRefusal;
        match refusal {
            FileOpRefusal::NotGranted => Self::NotGranted,
            FileOpRefusal::BadPath => Self::BadPath,
            FileOpRefusal::Exists => Self::Exists,
            FileOpRefusal::NotFound => Self::NotFound,
            FileOpRefusal::Busy => Self::Busy,
            FileOpRefusal::Failed => Self::Failed,
        }
    }
}

/// How one remote file operation went (ADR 0124).
#[derive(Debug, Clone, Serialize)]
pub struct FileOpResultDto {
    /// The id `remote_file_op` returned.
    pub id: u32,
    /// Why it did not happen, or `None` when it did.
    pub refused: Option<FileOpRefusalDto>,
}

/// The directory above `path`, or `None` when `path` is already a root.
///
/// Its own string arithmetic rather than `std::path::Path::parent`, for the
/// same reason `lumepeer_core::remote_path` parses paths itself: the remote
/// pane's paths belong to an operating system that need not be this one, so
/// `/` and `\` are both separators here whatever this build was compiled for.
fn parent_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    // A Unix root, or a Windows drive root: nothing above either.
    if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':')) {
        return None;
    }
    let cut = trimmed.rfind(['/', '\\'])?;
    let head = &trimmed[..cut];
    if head.is_empty() {
        // `/a` sits directly under the Unix root.
        Some("/".to_owned())
    } else if head.len() == 2 && head.ends_with(':') {
        // `C:\a` sits directly under the drive root, which keeps its
        // separator: `C:` on its own is drive-relative, not a directory.
        Some(format!("{head}\\"))
    } else {
        Some(head.to_owned())
    }
}

#[derive(Debug, Deserialize)]
pub struct LocalDirListArgs {
    /// Pseudonymized label of the host being watched, for the window check.
    pub peer: String,
    /// Directory to list; `None` starts at this user's home directory.
    pub path: Option<String>,
}

/// Guest side: one directory of *this* machine, for the local pane of the
/// file manager (ADR 0076).
///
/// The path goes through the same parser a path from the wire goes through.
/// Nothing here arrives from a peer, but the webview is not a source of
/// authority either (§2.3), and one parser for both panes is what keeps a
/// path that the remote side refuses from being browsable on the local side
/// of the same window.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, when the path is not one
/// this build will resolve, or when the directory will not open.
#[tauri::command]
pub async fn local_dir_list(
    window: Window,
    args: LocalDirListArgs,
) -> Result<LocalDirDto, IpcError> {
    check_file_window(&window, &args.peer)?;
    let path = match args.path {
        Some(path) => path,
        None => lumepeer_runtime::config::home()
            .map(|home| home.to_string_lossy().into_owned())
            .ok_or(IpcError {
                code: "NO_HOME_DIR",
                message: "this machine has no home directory".to_owned(),
            })?,
    };
    let resolved = lumepeer_core::remote_path::safe_browse_path(&path).ok_or(IpcError {
        code: "BAD_PATH",
        message: "that is not a directory this build will open".to_owned(),
    })?;
    let (entries, truncated) = lumepeer_runtime::network::read_directory(std::path::Path::new(
        resolved,
    ))
    .map_err(|_| IpcError {
        code: "UNREADABLE",
        message: "that directory could not be read".to_owned(),
    })?;
    Ok(LocalDirDto {
        parent: parent_of(resolved),
        path: resolved.to_owned(),
        entries: entries.into_iter().map(DirEntryDto::from).collect(),
        truncated,
    })
}

#[derive(Debug, Deserialize)]
pub struct RemoteDirListArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Absolute path on the host.
    pub path: String,
}

/// Guest side: asks the watched host to list one of its directories
/// (ADR 0075).
///
/// Nothing is authorized here: the host re-reads its own `file_browse` grant
/// when the request lands, and answers or refuses on its own. The answer is
/// read back with [`remote_dir_status`].
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old to
/// understand the message, or the path is not one this build will send.
#[tauri::command]
pub async fn remote_dir_list(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RemoteDirListArgs,
) -> Result<(), IpcError> {
    check_file_window(&window, &args.peer)?;
    state.network.request_dir_list(args.peer, args.path).await?;
    Ok(())
}

/// Guest side: the remote pane's state — the last listing and the last
/// refused download (ADR 0075, ADR 0076).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's or the session is gone.
#[tauri::command]
pub async fn remote_dir_status(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<RemoteDirDto, IpcError> {
    check_file_window(&window, &peer)?;
    let status = state.network.dir_listing(peer).await?;
    let fetch_refused = status.fetch_refused.map(FetchRefusalDto::from);
    let op_results = status
        .op_results
        .iter()
        .map(|outcome| FileOpResultDto {
            id: outcome.id,
            refused: outcome.refused.map(FileOpRefusalDto::from),
        })
        .collect();
    let Some(listing) = status.listing else {
        return Ok(RemoteDirDto {
            path: String::new(),
            parent: None,
            entries: Vec::new(),
            truncated: false,
            refused: None,
            fetch_refused,
            answered: false,
            fetches_refused: status.fetches_refused,
            uploads_refused: status.uploads_refused,
            op_results,
            listings_answered: status.listings_answered,
        });
    };
    Ok(RemoteDirDto {
        parent: parent_of(&listing.path),
        path: listing.path,
        entries: listing.entries.into_iter().map(DirEntryDto::from).collect(),
        truncated: listing.truncated,
        refused: listing.refused.map(DirRefusalDto::from),
        fetch_refused,
        answered: true,
        fetches_refused: status.fetches_refused,
        uploads_refused: status.uploads_refused,
        op_results,
        listings_answered: status.listings_answered,
    })
}

#[derive(Debug, Deserialize)]
pub struct RemoteDownloadArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Absolute path of the file on the host.
    pub path: String,
    /// Directory on this machine the file lands in — the one the local pane
    /// is showing, which is why no picker runs here.
    pub into: String,
}

/// Guest side: asks the watched host for one file (ADR 0076).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old, the
/// path is not one this build will send, or `into` is not a directory on this
/// machine.
#[tauri::command]
pub async fn remote_download(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RemoteDownloadArgs,
) -> Result<(), IpcError> {
    check_file_window(&window, &args.peer)?;
    state
        .network
        .remote_download(args.peer, args.path, args.into)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct RemoteUploadArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Absolute path of the file on this machine, as the local pane named it.
    pub local_path: String,
    /// Absolute path of the directory on the host it is for.
    pub remote_dir: String,
}

/// Guest side: offers one local file to the watched host, for a directory on
/// the host's own disk (ADR 0076).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old, or
/// the destination is not a path this build will send.
#[tauri::command]
pub async fn remote_upload(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RemoteUploadArgs,
) -> Result<(), IpcError> {
    check_file_window(&window, &args.peer)?;
    state
        .network
        .remote_upload(args.peer, args.local_path, args.remote_dir)
        .await?;
    Ok(())
}

/// Guest side: opens the file manager beside this view window, or raises it
/// if it is already open (ADR 0124).
///
/// A window of its own rather than a panel over the picture: moving files is
/// work somebody does next to the remote screen, not instead of it, and a
/// panel over the picture hid exactly what the person was copying from.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's view.
#[tauri::command]
pub async fn files_window_open(
    app: tauri::AppHandle,
    window: Window,
    peer: String,
) -> Result<(), IpcError> {
    check_view_window(&window, &peer)?;
    crate::view_windows::open_files_window(&app, &peer);
    Ok(())
}

/// One change to a file or directory, as the file manager names it
/// (ADR 0124).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileOpDto {
    /// Create the directory `path`.
    MakeDir { path: String },
    /// Give the entry at `path` the basename `name`, in the same directory.
    Rename { path: String, name: String },
    /// Delete the entry at `path`, a directory with everything in it.
    Delete { path: String },
}

impl From<FileOpDto> for lumepeer_core::protocol::FileOp {
    fn from(op: FileOpDto) -> Self {
        match op {
            FileOpDto::MakeDir { path } => Self::MakeDir { path },
            FileOpDto::Rename { path, name } => Self::Rename { path, name },
            FileOpDto::Delete { path } => Self::Delete { path },
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct FileOpArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// What to do.
    pub op: FileOpDto,
}

/// Guest side: asks the watched host to make a directory, rename an entry or
/// delete one (ADR 0124).
///
/// Authorizes nothing: the host re-reads `file_browse` and `file_transfer`
/// when the request lands. The answer is read back with
/// [`remote_dir_status`], under the id this returns.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old, or a
/// path or name is not one the host would accept.
#[tauri::command]
pub async fn remote_file_op(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: FileOpArgs,
) -> Result<u32, IpcError> {
    check_file_window(&window, &args.peer)?;
    Ok(state
        .network
        .remote_file_op(args.peer, args.op.into())
        .await?)
}

/// Guest side: makes a directory, renames an entry or deletes one on *this*
/// machine, for the local pane of the file manager (ADR 0124).
///
/// Through the same plan the host runs for a guest — the same parser, the
/// same refusal of a root, the same treatment of links — so the two panes
/// behave alike. Only ever reachable from a window onto a live session, like
/// `local_dir_list`: this is the file manager's local half, not a general
/// filesystem command.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, with the refusal's own
/// code (`BAD_PATH`, `EXISTS`, `NOT_FOUND`, `FAILED`) when nothing happened.
#[tauri::command]
pub async fn local_file_op(window: Window, args: FileOpArgs) -> Result<(), IpcError> {
    use lumepeer_core::protocol::FileOpRefusal;

    check_file_window(&window, &args.peer)?;
    let op: lumepeer_core::protocol::FileOp = args.op.into();
    let plan = lumepeer_runtime::network::FileOpPlan::from_wire(&op).ok_or(IpcError {
        code: "BAD_PATH",
        message: "that is not a path this build will change".to_owned(),
    })?;
    let refused = tokio::task::spawn_blocking(move || plan.run())
        .await
        .unwrap_or(Some(FileOpRefusal::Failed));
    match refused {
        None => Ok(()),
        Some(refusal) => Err(IpcError {
            code: match refusal {
                FileOpRefusal::BadPath => "BAD_PATH",
                FileOpRefusal::Exists => "EXISTS",
                FileOpRefusal::NotFound => "NOT_FOUND",
                FileOpRefusal::NotGranted | FileOpRefusal::Busy | FileOpRefusal::Failed => "FAILED",
            },
            message: "the change could not be made".to_owned(),
        }),
    }
}

/// Guest side: the places the local pane can start from — the home directory
/// first, then every drive or the filesystem root (ADR 0124).
///
/// `parent_of` stops at a drive's root, so without this a local pane that
/// started in the home directory on `C:` could never reach `D:`.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's.
#[tauri::command]
pub async fn local_roots(window: Window, peer: String) -> Result<Vec<String>, IpcError> {
    check_file_window(&window, &peer)?;
    let mut roots: Vec<String> = lumepeer_runtime::config::home()
        .map(|home| home.to_string_lossy().into_owned())
        .into_iter()
        .collect();
    roots.extend(
        tokio::task::spawn_blocking(drive_roots)
            .await
            .unwrap_or_default(),
    );
    Ok(roots)
}

/// Every drive letter with something mounted on it, as `X:\`.
#[cfg(target_os = "windows")]
fn drive_roots() -> Vec<String> {
    // `exists` on a drive root is a metadata call, and an empty card reader
    // or optical drive answers it with "not ready" at once, which reads as
    // absent — the drive with nothing in it is not a place to browse.
    ('A'..='Z')
        .map(|letter| format!("{letter}:\\"))
        .filter(|root| std::path::Path::new(root).exists())
        .collect()
}

/// The one root a Unix filesystem has.
#[cfg(not(target_os = "windows"))]
fn drive_roots() -> Vec<String> {
    vec!["/".to_owned()]
}

// -------------------------------------------------------------------------
// Tunnel (§4.1; ADR 0078)
// -------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct TunnelOpenArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Port on **this** machine to listen on. Bound to the loopback only.
    pub local_port: u16,
    /// Address on the host to forward to.
    pub host: String,
    /// TCP port on the host.
    pub port: u16,
}

/// Guest side: forwards a local port to an address on the watched host
/// (§4.1; ADR 0078).
///
/// Authorizes nothing. The host re-reads its own `tunnel` grant and its own
/// address list for every connection that goes through this, and refuses each
/// one on its own; what can fail here is local — a port already taken, an
/// address this build will not parse, a host too old to understand the
/// message.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old, the
/// address is not one, or the local port cannot be bound.
#[tauri::command]
pub async fn tunnel_open(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TunnelOpenArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .tunnel_open(args.peer, args.local_port, args.host, args.port)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TunnelCloseArgs {
    /// Pseudonymized label of the session whose tunnel is to be closed.
    pub peer: String,
}

/// Closes every forwarded connection with `peer`, and the tunnel under them
/// (§4, §8.1; ADR 0078).
///
/// Reachable from the host's own window and from a guest's view window: on
/// the host it is the "close everything" the operator needs while a tunnel is
/// live, and on the guest it is giving back a port it asked for. Neither is a
/// permission — closing is always allowed.
///
/// # Errors
/// [`IpcError`] when the window is not allowed or no session matches.
#[tauri::command]
pub async fn tunnel_close_all(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TunnelCloseArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer).or_else(|_| check_window(&window))?;
    state.network.tunnel_close_all(args.peer).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TunnelTargetArgs {
    /// Pseudonymized label of the guest session.
    pub peer: String,
    /// Address the tunnel may reach.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// `true` adds it to this session's list, `false` takes it back — which
    /// also closes the connections that were using it.
    pub allowed: bool,
}

/// Host side: names one address this session's tunnel may reach, or takes it
/// back (§8.2; ADR 0078).
///
/// The second half of the decision the `tunnel` grant starts. Main window
/// only: this is the host deciding about its own network, and a guest's view
/// window has no business in it.
///
/// # Errors
/// [`IpcError`] when called from another window, no session matches, the
/// address is not one, or the list is full.
#[tauri::command]
pub async fn tunnel_set_target(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TunnelTargetArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state
        .network
        .tunnel_set_target(args.peer, args.host, args.port, args.allowed)
        .await?;
    Ok(())
}

/// Host side: every tunnel this machine is carrying right now (§15;
/// ADR 0078).
///
/// Main window only, where the session list is: a tunnel shows up on the row
/// of the session carrying it, next to the switch that ends it.
///
/// # Errors
/// [`IpcError`] when the window is not allowed or the actor is gone.
#[tauri::command]
pub async fn tunnel_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<lumepeer_runtime::network::TunnelRow>, IpcError> {
    check_window(&window)?;
    Ok(state.network.tunnel_status().await?)
}

// -------------------------------------------------------------------------
// Terminal (§4.1; ADR 0079)
// -------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct TerminalOpenArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Width of the window asking, in character cells.
    pub cols: u16,
    /// Its height, in character cells.
    pub rows: u16,
}

/// Guest side: asks the watched host to start a shell (§4.1; ADR 0079).
///
/// Authorizes nothing, and names nothing. There is no program in these
/// arguments and no arguments for one: the shell is the host's own, and a
/// guest that could name the executable would hold arbitrary process
/// execution under another name. The host re-reads its `terminal` grant for
/// every one of these and answers with an id or a refusal, which arrives
/// through [`terminal_poll`].
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the host is too old for
/// the terminal messages, or the geometry is not a window.
#[tauri::command]
pub async fn terminal_open(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TerminalOpenArgs,
) -> Result<(), IpcError> {
    let asking = check_terminal_window(&window, &args.peer)?;
    state
        .network
        .terminal_open(args.peer, asking, args.cols, args.rows)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TerminalInputArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Which shell, as the host named it.
    pub shell: u32,
    /// What was typed, as bytes: a terminal's input is not text, and a key
    /// that produces an escape sequence produces bytes that are not one.
    pub data: Vec<u8>,
}

/// Guest side: what was typed, on its way to one shell (ADR 0079).
///
/// Never logged, never kept and never written anywhere on the way through —
/// not here, not in the actor, not on the host (§15; ADR 0041).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's, the payload is over
/// `TERMINAL_OUTPUT_MAX_BYTES`, or the channel to that shell is full.
#[tauri::command]
pub async fn terminal_input(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TerminalInputArgs,
) -> Result<(), IpcError> {
    check_terminal_window(&window, &args.peer)?;
    state
        .network
        .terminal_input(args.peer, args.shell, args.data)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TerminalResizeArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Which shell, as the host named it.
    pub shell: u32,
    /// New width in character cells.
    pub cols: u16,
    /// New height in character cells.
    pub rows: u16,
}

/// Guest side: tells the host one shell's window changed size (ADR 0079).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's or the geometry is not a
/// window.
#[tauri::command]
pub async fn terminal_resize(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TerminalResizeArgs,
) -> Result<(), IpcError> {
    check_terminal_window(&window, &args.peer)?;
    state
        .network
        .terminal_resize(args.peer, args.shell, args.cols, args.rows)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TerminalCloseArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Which shell, as the host named it.
    pub shell: u32,
}

/// Guest side: this window is finished with one shell (ADR 0079).
///
/// The host kills the process and gives the pseudo-terminal back; closing is
/// never a permission, so this only fails when the peer is not one.
///
/// # Errors
/// [`IpcError`] when the window is not this peer's.
#[tauri::command]
pub async fn terminal_close(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TerminalCloseArgs,
) -> Result<(), IpcError> {
    check_terminal_window(&window, &args.peer)?;
    state.network.terminal_close(args.peer, args.shell).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct TerminalPollArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// Guest side: everything this window's shells have said since it last asked
/// (ADR 0079).
///
/// Binary for the same reason `view_cursor` is, and polled for the same one:
/// a terminal produces bytes rather than text, and a `Vec<u8>` through the
/// JSON side of the IPC boundary is one number per byte. Layout, little
/// endian: `count:u16`, then `count` records of `shell:u32 | event:u8 |
/// length:u32 | payload`. `event` is 0 for output, 1 for a shell that opened
/// under that id, 2 for one that closed, and 3 to 6 for the four refusals of
/// §18 — which name no shell.
///
/// The queue is emptied by the call: nothing arrives twice, and nothing is
/// held once it has been read (§15).
///
/// # Errors
/// [`IpcError`] when the window is not this peer's.
#[tauri::command]
pub async fn terminal_poll(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: TerminalPollArgs,
) -> Result<tauri::ipc::Response, IpcError> {
    let asking = check_terminal_window(&window, &args.peer)?;
    let bytes = state.network.terminal_poll(args.peer, asking).await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Runs the OS directory picker, for where a received file should land.
async fn pick_directory(app: &tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |chosen| {
        let _ = tx.send(chosen);
    });
    rx.await.ok().flatten().and_then(path_string)
}

/// Runs the OS save dialog, for a file this process is about to write.
async fn pick_save_path(app: &tauri::AppHandle, suggested: &str) -> Option<String> {
    use tauri_plugin_dialog::DialogExt as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_file_name(suggested)
        .save_file(move |chosen| {
            let _ = tx.send(chosen);
        });
    rx.await.ok().flatten().and_then(path_string)
}

/// A picked path as a plain string, or `None` when it is not a local path.
///
/// The picker can hand back a content URI on mobile; this build is desktop
/// only, and a URI is not something the transfer engine can open.
fn path_string(path: tauri_plugin_dialog::FilePath) -> Option<String> {
    path.into_path()
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

#[derive(Debug, Deserialize)]
pub struct AudioToggleArgs {
    /// Pseudonymized label of the guest session to stream audio to.
    pub peer: String,
    /// `true` starts the stream (§11 `AudioStart`), `false` stops it.
    pub on: bool,
}

/// Host side: turns the desktop-audio stream to `peer` on or off (§11).
///
/// The decision lives in the actor: a live granted session is required there,
/// exactly like every other media surface. Host-side only, so only the main
/// window may call it — a guest's view window has nothing to toggle.
///
/// # Errors
/// [`IpcError`] when unallowed or refused for lack of a grant.
#[tauri::command]
pub async fn audio_toggle(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: AudioToggleArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state.network.audio_toggle(args.peer, args.on).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct RecordToggleArgs {
    /// Pseudonymized label of the session to record.
    pub peer: String,
    /// `true` starts the recording, `false` stops it — and, when the guest
    /// had asked, `false` is also how the host declines.
    pub on: bool,
}

/// Host side: starts or stops the session recording of `peer` (§17).
///
/// The `recording` grant is checked inside the actor (§8.2); this command
/// carries the host user's choice and nothing else. Where the file lands is
/// decided in Rust and only reported back: an untrusted view layer does not
/// pick what path this process writes to (§2.3). Main-window only — the host
/// records, so a guest's view window has nothing to start.
///
/// # Errors
/// [`IpcError`] when unallowed or refused for lack of the grant.
#[tauri::command]
pub async fn recording_toggle(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RecordToggleArgs,
) -> Result<Option<String>, IpcError> {
    check_window(&window)?;
    Ok(state.network.record_toggle(args.peer, args.on).await?)
}

/// Argument of [`record_request`].
#[derive(Debug, Deserialize)]
pub struct RecordRequestArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// Guest side: asks the host to record the session (§17).
///
/// View-window-only by construction — the toolbar lives there. `Ok` means the
/// request left this node, nothing more: the host user decides, the answer
/// arrives as `RecordAck`, and a refusal is an ordinary answer rather than an
/// error. Nothing on this side can start a recording on the host.
///
/// # Errors
/// [`IpcError`] when called from another window, or without a live view.
#[tauri::command]
pub async fn record_request(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RecordRequestArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.record_request(args.peer).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct MicToggleArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// `true` starts the guest's microphone stream (§11; ADR 0028), `false`
    /// stops it.
    pub on: bool,
}

/// Guest side: turns the view window's own microphone towards the watched
/// host on or off (§11; ADR 0028).
///
/// View-window-only by construction — the toolbar lives there — and gated
/// inside the actor on a live session with a live `input` grant: a guest
/// whose role was lowered mid-flight cannot open a new mic stream, and an
/// already-open one is stopped by the actor on the same check.
///
/// # Errors
/// [`IpcError`] when unallowed or refused for lack of the grant.
#[tauri::command]
pub async fn mic_toggle(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: MicToggleArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.mic_toggle(args.peer, args.on).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ViewAudioMuteArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// `true` silences the host's sound in this window, `false` plays it
    /// again (ADR 0171).
    pub muted: bool,
}

/// Guest side: the view window's Sound button (ADR 0171).
///
/// Local to this machine: the host keeps sending its sound and is told
/// nothing; this window's speakers stop taking it until the button is
/// pressed again. No grant is involved — the sound is already this guest's
/// to hear — so the only check is that the call comes from that peer's own
/// view window.
///
/// # Errors
/// [`IpcError`] when unallowed or no such view exists.
#[tauri::command]
pub async fn view_audio_mute(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewAudioMuteArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.view_audio_mute(&args.peer, args.muted)?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct SasRequestArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// Guest side: asks the watched host to deliver Ctrl+Alt+Del to its user
/// (§11; ADR 0028).
///
/// The `input` grant is re-checked on both sides — here to refuse early, and
/// on the host authoritatively, per request. The answer arrives on the wire
/// as `SasAck` and is surfaced in the toolbar; this command's `Ok` only says
/// the request went out.
///
/// # Errors
/// [`IpcError`] when unallowed or refused for lack of the grant.
#[tauri::command]
pub async fn sas_request(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: SasRequestArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.sas_request(args.peer).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct MonitorSelectArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Monitor id as announced in `MonitorsList` (§11).
    pub monitor_id: u32,
}

/// Guest side: picks which of the host's monitors to watch (§11; ADR 0028).
///
/// The host re-checks the `view` grant and the id's range; the next picture
/// this window receives simply shows the new monitor.
///
/// # Errors
/// [`IpcError`] when unallowed or the id names no announced monitor.
#[tauri::command]
pub async fn monitor_select(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: MonitorSelectArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .monitor_select(args.peer, args.monitor_id)
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ViewSetScaleArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Requested ceiling, as a percentage of the host's own captured size
    /// (§11; D7, docs/bugs/13-stream-resolution.md).
    pub scale_percent: u32,
    /// The frame rate the same preset asks for (ADR 0136).
    pub fps: u8,
    /// Whether the preset is `quality`, which the host never reduces and
    /// gives a bitrate that grows with the picture (ADR 0187).
    pub sharp: bool,
    /// The most the picture may cost, in kilobits a second, for the data
    /// saver (ADR 0196).
    pub max_kbps: Option<u32>,
}

/// Guest side: caps the picture at `scale_percent` of the host's own
/// captured size (§11; D7, docs/bugs/13-stream-resolution.md task 3), at the
/// preset's frame rate (ADR 0136).
///
/// The host re-checks the `view` grant and the range before applying
/// anything; this call only says whether the request could be sent at all.
///
/// # Errors
/// [`IpcError`] when unallowed, the value is outside the guest-selectable
/// range, or the host never confirmed it understands the message.
#[tauri::command]
pub async fn view_set_scale(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewSetScaleArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .set_stream_scale(
            args.peer,
            args.scale_percent,
            args.fps,
            args.sharp,
            args.max_kbps,
        )
        .await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ViewSetSizeArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Width, in this window's own device pixels, the picture will be drawn
    /// at (§11; ADR 0060).
    pub width: u32,
    /// Height, in this window's own device pixels.
    pub height: u32,
}

/// Guest side: names the picture size this window will draw (§11; ADR 0060).
///
/// Distinct from [`view_set_scale`], which names a fraction of the *host's*
/// screen: this names device pixels on *this* screen, which is the only
/// number that can make one frame pixel land on one device pixel. The host
/// fits its capture inside the box and never enlarges it, so a request larger
/// than the host's own screen is how a window says "send me everything you
/// have".
///
/// The host re-checks the `view` grant and the range before applying
/// anything; this call only says whether the request could be sent at all.
///
/// # Errors
/// [`IpcError`] when unallowed, the size is outside the range §9.1 bounds, or
/// the host never confirmed it understands the message.
#[tauri::command]
pub async fn view_set_size(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewSetSizeArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .set_stream_size(args.peer, args.width, args.height)
        .await?;
    Ok(())
}

/// Argument of [`view_keyboard_grab`].
#[derive(Debug, Clone, Deserialize)]
pub struct KeyboardGrabArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// `true` to let the system chords reach the host, `false` to keep them
    /// on this machine. `None` only asks what the grab currently is.
    pub on: Option<bool>,
    /// `true` when one of the window's own text fields — the chat box, the
    /// terminal — took the keyboard focus, `false` when none has it any more.
    /// The grab steps aside meanwhile (ADR 0107). `None` leaves it as it is.
    pub local_field: Option<bool>,
    /// The window's own hotkeys, which a grab must leave to it rather than
    /// send to the host (ADR 0174). `None` leaves the list as it is.
    pub local_chords: Option<Vec<LocalChordDto>>,
}

/// One of the view window's hotkeys, as [`KeyboardGrabArgs::local_chords`]
/// carries it.
#[derive(Debug, Clone, Copy, Deserialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a keyboard has exactly these four modifiers, and the webview \
              names them one by one"
)]
pub struct LocalChordDto {
    /// Windows virtual-key code of the key.
    pub virtual_key: u16,
    /// Whether `Ctrl` is held with it.
    pub ctrl: bool,
    /// Whether `Alt` is held with it.
    pub alt: bool,
    /// Whether `Shift` is held with it.
    pub shift: bool,
    /// Whether `Win` (`Command` on a Mac) is held with it.
    pub meta: bool,
}

/// Guest side: whether this machine's own system chords go to the host
/// (ADR 0090), and the answer either way.
///
/// `Win+D`, `Alt+Tab`, `Ctrl+Esc`, `Ctrl+Shift+Esc`, `Alt+F4` and
/// `PrintScreen` never reach a window at all — the shell takes them first — so
/// a remote session cannot be sent them without a keyboard hook, and a hook
/// that is on means the operator's own `Alt+Tab` stops switching *their*
/// windows while the view is focused. That is the trade this switch exists
/// for. It is on by default and the window's own hotkey (`Ctrl+Alt+K` unless
/// the operator changed it) flips it.
///
/// Nothing about a session changes here. The grab decides which keystrokes
/// this machine notices; whether any of them may be injected is the host's
/// decision, re-taken per event (§2.3).
///
/// # Errors
/// [`IpcError`] when the calling window is not the view window of `peer`.
#[tauri::command]
pub fn view_keyboard_grab(
    window: Window,
    grab: tauri::State<'_, crate::keyboard_grab::KeyboardGrab>,
    args: KeyboardGrabArgs,
) -> Result<bool, IpcError> {
    check_view_window(&window, &args.peer)?;
    if let Some(chords) = args.local_chords {
        lumepeer_guestkeys::set_local_chords(
            chords
                .into_iter()
                .map(|chord| lumepeer_guestkeys::LocalChord {
                    virtual_key: chord.virtual_key,
                    held: lumepeer_guestkeys::Held {
                        shift: chord.shift,
                        ctrl: chord.ctrl,
                        alt: chord.alt,
                        meta: chord.meta,
                    },
                })
                .collect(),
        );
    }
    if let Some(typing) = args.local_field {
        grab.typing_here(&args.peer, typing);
    }
    Ok(match args.on {
        Some(on) => grab.set_wanted(on),
        None => grab.wanted(),
    })
}

/// DTO of one monitor of the watched host (§11 `MonitorsList`).
#[derive(Debug, Clone, Serialize)]
pub struct MonitorDto {
    /// Host-assigned stable id a `monitor_select` call passes back.
    pub id: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Whether this is the host's primary display.
    pub primary: bool,
}

/// Guest side: asks the watched host to announce its monitors and returns
/// the list (§11; ADR 0028).
///
/// # Errors
/// [`IpcError`] when unallowed or the actor refuses.
#[tauri::command]
pub async fn monitors_list(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<Vec<MonitorDto>, IpcError> {
    check_view_window(&window, &peer)?;
    let monitors = state.network.monitors_list(peer).await?;
    Ok(monitors
        .into_iter()
        .map(|monitor| MonitorDto {
            id: monitor.id,
            width: monitor.width,
            height: monitor.height,
            primary: monitor.primary,
        })
        .collect())
}

/// DTO of one display mode the watched host's own physical monitor supports
/// (docs/bugs/16-host-display-mode.md #2; ADR 0048).
#[derive(Debug, Clone, Serialize)]
pub struct HostDisplayModeDto {
    /// Host-assigned id a `host_display_set_mode` call passes back.
    pub id: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Refresh rate in Hz.
    pub refresh_hz: u32,
}

/// Why the watched host announced no display modes (docs/bugs/
/// 16-host-display-mode.md #2; ADR 0048), for the toolbar to explain rather
/// than showing an empty select.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostDisplayModeUnavailableReasonDto {
    /// This session does not hold the `display_mode` grant.
    NotGranted,
    /// The host's platform cannot enumerate or change display modes at all.
    PlatformUnsupported,
    /// The host's platform can enumerate but reported nothing for its
    /// currently targeted monitor.
    NoModesReported,
}

impl From<lumepeer_core::protocol::DisplayModeUnavailableReason>
    for HostDisplayModeUnavailableReasonDto
{
    fn from(reason: lumepeer_core::protocol::DisplayModeUnavailableReason) -> Self {
        match reason {
            lumepeer_core::protocol::DisplayModeUnavailableReason::NotGranted => Self::NotGranted,
            lumepeer_core::protocol::DisplayModeUnavailableReason::PlatformUnsupported => {
                Self::PlatformUnsupported
            }
            lumepeer_core::protocol::DisplayModeUnavailableReason::NoModesReported => {
                Self::NoModesReported
            }
        }
    }
}

/// What `host_display_modes` hands back: the list, empty exactly when
/// `reason` explains why (docs/bugs/16-host-display-mode.md #2; ADR 0048).
#[derive(Debug, Clone, Serialize)]
pub struct HostDisplayModesDto {
    pub modes: Vec<HostDisplayModeDto>,
    pub reason: Option<HostDisplayModeUnavailableReasonDto>,
}

/// Guest side: the watched host's own physical display modes, as it last
/// announced them (docs/bugs/16-host-display-mode.md #2; ADR 0048).
///
/// # Errors
/// [`IpcError`] when unallowed or the actor refuses.
#[tauri::command]
pub async fn host_display_modes(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<HostDisplayModesDto, IpcError> {
    check_view_window(&window, &peer)?;
    let (modes, reason) = state.network.host_display_modes(peer).await?;
    Ok(HostDisplayModesDto {
        modes: modes
            .into_iter()
            .map(|mode| HostDisplayModeDto {
                id: mode.id,
                width: mode.width,
                height: mode.height,
                refresh_hz: mode.refresh_hz,
            })
            .collect(),
        reason: reason.map(HostDisplayModeUnavailableReasonDto::from),
    })
}

/// Argument of [`host_display_set_mode`].
#[derive(Debug, Deserialize)]
pub struct HostDisplaySetModeArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Mode id as announced by `host_display_modes`.
    pub mode_id: u32,
}

/// Guest side: asks the watched host to switch its own physical monitor to
/// `mode_id` (docs/bugs/16-host-display-mode.md #2; ADR 0048).
///
/// The host re-checks the independent `display_mode` grant and the id's
/// validity; this call only says whether the request could be sent at all.
///
/// # Errors
/// [`IpcError`] when unallowed, the host announced no such id, or the host
/// never confirmed it understands the message.
#[tauri::command]
pub async fn host_display_set_mode(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HostDisplaySetModeArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state
        .network
        .host_display_set_mode(args.peer, args.mode_id)
        .await?;
    Ok(())
}

/// How the watched host's virtual display stands (ADR 0197).
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VirtualDisplayDto {
    /// There is none, and this guest may ask for one.
    Offered,
    /// Asked for, and not there yet.
    Starting,
    /// It is there, and it is what this window is shown.
    Ready {
        /// Its id in `monitors_list`.
        monitor_id: u32,
        /// Width in pixels, as made.
        width: u32,
        /// Height in pixels, as made.
        height: u32,
    },
    /// There is none, for this reason.
    Unavailable {
        /// `not_granted`, `platform_unsupported`, `in_use` or `refused`.
        reason: &'static str,
    },
}

impl From<VirtualDisplayStatus> for VirtualDisplayDto {
    fn from(status: VirtualDisplayStatus) -> Self {
        match status {
            VirtualDisplayStatus::Offered => Self::Offered,
            VirtualDisplayStatus::Starting => Self::Starting,
            VirtualDisplayStatus::Ready {
                monitor_id,
                width,
                height,
            } => Self::Ready {
                monitor_id,
                width,
                height,
            },
            VirtualDisplayStatus::Unavailable(reason) => Self::Unavailable {
                reason: match reason {
                    VirtualDisplayUnavailableReason::NotGranted => "not_granted",
                    VirtualDisplayUnavailableReason::PlatformUnsupported => "platform_unsupported",
                    VirtualDisplayUnavailableReason::InUse => "in_use",
                    VirtualDisplayUnavailableReason::Refused => "refused",
                },
            },
        }
    }
}

/// Refresh rate a virtual display is asked for: what every desktop can make
/// and a session can carry at any of its sizes (ADR 0197).
pub(crate) const VIRTUAL_DISPLAY_HZ: u32 = 60;

/// Guest side: how the watched host's virtual display stands; `None` from a
/// host too old to have one (ADR 0197).
///
/// # Errors
/// [`IpcError`] when unallowed or the actor refuses.
#[tauri::command]
pub async fn host_virtual_display(
    window: Window,
    state: tauri::State<'_, AppState>,
    peer: String,
) -> Result<Option<VirtualDisplayDto>, IpcError> {
    check_view_window(&window, &peer)?;
    let status = state.network.host_virtual_display(peer).await?;
    Ok(status.map(VirtualDisplayDto::from))
}

/// Argument of [`host_virtual_display_request`].
#[derive(Debug, Deserialize)]
pub struct HostVirtualDisplayRequestArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Scale of the screen this window is on, in percent.
    pub scale_percent: u32,
}

/// Guest side: asks the watched host for a virtual display of this size, or
/// for the one there is to become this size (ADR 0197).
///
/// The host decides; what came of it is read from [`host_virtual_display`].
///
/// # Errors
/// [`IpcError`] when unallowed, the size is out of range, or the host is too
/// old to be asked.
#[tauri::command]
pub async fn host_virtual_display_request(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HostVirtualDisplayRequestArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    let spec = VirtualDisplaySpec {
        width: args.width,
        height: args.height,
        scale_percent: args.scale_percent,
        refresh_hz: VIRTUAL_DISPLAY_HZ,
    };
    state
        .network
        .host_virtual_display_request(args.peer, spec)
        .await?;
    Ok(())
}

/// Argument of [`host_virtual_display_remove`].
#[derive(Debug, Deserialize)]
pub struct HostVirtualDisplayRemoveArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// Guest side: asks the watched host to take this guest's virtual display
/// away (ADR 0197).
///
/// # Errors
/// [`IpcError`] when unallowed or the host is too old to be asked.
#[tauri::command]
pub async fn host_virtual_display_remove(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: HostVirtualDisplayRemoveArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.host_virtual_display_remove(args.peer).await?;
    Ok(())
}

/// One recording this device has written, as the host's own screen sees it
/// (§9.2, §17; ADR 0031, ADR 0035).
///
/// `Deserialize` too: on Windows the session host's recordings reach the
/// client over the host channel in this shape (ADR 0169 §6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingDto {
    /// File name inside the app's recordings directory, never a path.
    ///
    /// A name is all the webview gets and all it may hand back: the directory
    /// is this process's own and is joined on the Rust side, so no string
    /// from the view layer can point the export at a file elsewhere (§2.3).
    pub name: String,
    /// Size on disk in bytes.
    pub bytes: u64,
    /// Unix seconds of the last write, for ordering and for showing an age.
    pub modified: u64,
    /// Whether an export of this recording already sits in `exports/`.
    pub exported: bool,
}

/// Directory the exports of §9.2 are written into, under the recordings
/// directory so one folder holds a session's recording and what came out of
/// it.
pub(crate) const EXPORTS_SUBDIR: &str = "exports";

/// Extension of a session recording (`lumepeer_media::record`).
const RECORDING_EXTENSION: &str = "lmrc";

/// The recordings directory, or the §18 error for a machine with no per-user
/// data directory at all.
fn recordings_dir() -> Result<std::path::PathBuf, IpcError> {
    lumepeer_runtime::config::recordings_dir().ok_or(IpcError {
        code: "NO_DATA_DIR",
        message: "this machine has no per-user data directory".to_owned(),
    })
}

/// Rejects anything that is not a plain recording file name.
///
/// The check is deliberately whole-string rather than a scan for `..`: a name
/// passes only if it is exactly its own `file_name()` and carries the
/// recording extension, so a separator, a drive letter, a parent segment or
/// an absolute path all fail on the same rule. Where this process reads and
/// writes is not a decision the untrusted view layer takes (§2.3).
pub(crate) fn recording_file_name(name: &str) -> Result<&str, IpcError> {
    let path = std::path::Path::new(name);
    // `\` is only a separator to `Path` on Windows; checked here regardless of
    // target so a name a Windows peer would treat as a subdirectory is
    // refused the same way on every platform this runs on.
    let plain =
        !name.contains('\\') && path.file_name().and_then(std::ffi::OsStr::to_str) == Some(name);
    let is_recording = path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case(RECORDING_EXTENSION));
    if plain && is_recording {
        Ok(name)
    } else {
        Err(IpcError {
            code: "BAD_RECORDING",
            message: "not the name of a recording of this device".to_owned(),
        })
    }
}

/// Host side: the recordings this device has written (§9.2, §17; ADR 0035).
///
/// Reads the app's own recordings directory and nothing else — the webview
/// names no path here either, it only receives names. A missing directory is
/// an empty list rather than an error: a host that has never recorded has
/// nothing to show, which is not a failure.
///
/// Main-window only: recordings belong to the machine that wrote them, and a
/// guest's view window has no business enumerating them.
///
/// # Errors
/// [`IpcError`] when called from another window, or when this machine has no
/// per-user data directory.
///
/// While the session host hosts this machine its recordings are its own, in
/// its own tree, and the list comes from it over the host channel
/// (ADR 0169 §6).
#[tauri::command]
pub async fn recordings_list(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<RecordingDto>, IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        return tauri::async_runtime::spawn_blocking(move || panel.recordings())
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    Ok(recordings_in(&recordings_dir()?))
}

/// The recordings in `dir`, newest first; none for a directory that is not
/// there.
pub(crate) fn recordings_in(dir: &std::path::Path) -> Vec<RecordingDto> {
    let exports = dir.join(EXPORTS_SUBDIR);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut recordings: Vec<RecordingDto> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = recording_file_name(path.file_name()?.to_str()?)
                .ok()?
                .to_owned();
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            let exported = exports
                .join(format!(
                    "{stem}.{}",
                    lumepeer_media::export::VIDEO_EXTENSION
                ))
                .exists()
                || exports
                    .join(format!(
                        "{stem}.{}",
                        lumepeer_media::export::AUDIO_EXTENSION
                    ))
                    .exists();
            Some(RecordingDto {
                name,
                bytes: meta.len(),
                modified: modified_unix_secs(&meta),
                exported,
            })
        })
        .collect();
    // Newest first: the recording someone just stopped is the one they are
    // looking for.
    recordings.sort_unstable_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    recordings
}

/// Last-write time of `meta` in unix seconds, `0` where the platform has none.
fn modified_unix_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs())
}

/// Argument of [`recording_export`].
#[derive(Debug, Clone, Deserialize)]
pub struct RecordingExportArgs {
    /// Name of the recording, as a previous [`recordings_list`] reported it.
    pub name: String,
}

/// What one export produced, for the panel that asked for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportDto {
    /// Directory both files were written into, shown so the host can find
    /// them. Travels outwards only, exactly like a recording's own path.
    pub dir: String,
    /// File name of the H.264 elementary stream, when the recording had
    /// video.
    pub video: Option<String>,
    /// File name of the Ogg Opus stream, when the recording had audio.
    pub audio: Option<String>,
    /// Video records written.
    pub video_frames: u64,
    /// Opus packets written.
    pub audio_packets: u64,
    /// Event records skipped: the action log is not a media track (§15).
    pub events_skipped: u64,
}

/// Host side: exports one of this device's recordings into files a player can
/// open (§9.2; ADR 0031, ADR 0035).
///
/// Local from end to end: it reads a file this process wrote, writes two next
/// to it, and touches no session, no peer and no grant. The `recording` grant
/// governed *making* the recording; what the host does afterwards with its own
/// file is not a decision a guest ever had a say in.
///
/// Main-window only, and the name is validated before it is joined onto the
/// recordings directory ([`recording_file_name`]).
///
/// # Errors
/// [`IpcError`] when called from another window, when `name` is not a plain
/// recording name, or when the recording cannot be read or the export
/// written.
///
/// While the session host hosts this machine, it exports its own recording
/// into this person's profile, as them (ADR 0169 §6); this window names the
/// recording and nothing else.
#[tauri::command]
pub async fn recording_export(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: RecordingExportArgs,
) -> Result<ExportDto, IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        let name = recording_file_name(&args.name)?.to_owned();
        return tauri::async_runtime::spawn_blocking(move || panel.export_recording(name))
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    let dir = recordings_dir()?;
    let source = dir.join(recording_file_name(&args.name)?);
    let out_dir = dir.join(EXPORTS_SUBDIR);
    // Off the async runtime: an hour-long session is a streaming read of a
    // file that can run to gigabytes, and the IPC executor is shared with
    // every other command, including a revoke.
    let out_for_task = out_dir.clone();
    let output = tauri::async_runtime::spawn_blocking(move || {
        lumepeer_media::export::export_file(&source, &out_for_task)
    })
    .await
    .map_err(|_| IpcError {
        code: "EXPORT",
        message: "the export did not finish".to_owned(),
    })?
    .map_err(|error| IpcError {
        code: "EXPORT",
        // Safe to show: `RecordingError` carries a format complaint or an I/O
        // string about this machine's own file, and names no peer (§15).
        message: error.to_string(),
    })?;
    Ok(export_dto(&out_dir, &output))
}

/// What the panel is told about one export written into `out_dir`.
pub(crate) fn export_dto(
    out_dir: &std::path::Path,
    output: &lumepeer_media::export::ExportOutput,
) -> ExportDto {
    ExportDto {
        dir: out_dir.to_string_lossy().into_owned(),
        video: file_name_of(output.video.as_deref()),
        audio: file_name_of(output.audio.as_deref()),
        video_frames: output.summary.video_frames,
        audio_packets: output.summary.audio_packets,
        events_skipped: output.summary.events_skipped,
    }
}

/// File name of an exported track, dropping the directory the DTO already
/// carries once.
fn file_name_of(path: Option<&std::path::Path>) -> Option<String> {
    path.and_then(std::path::Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
}

/// What an update check found, when it found something.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateDto {
    /// Version offered by the manifest.
    pub version: String,
    /// Version running right now.
    pub current: String,
    /// Release notes as the manifest carries them, or empty.
    pub notes: String,
    /// Whether the Lumepeer service installs it rather than this window
    /// (ADR 0169 §8).
    pub by_service: bool,
}

/// Where the session host's updates stand, when there is a session host and
/// it installs updates; `None` sends the window down its own path, as before
/// ADR 0169 §8.
async fn host_updates(state: &AppState) -> Option<crate::host_panel::HostUpdate> {
    let panel = session_host(state)?;
    let snapshot = tauri::async_runtime::spawn_blocking(move || panel.snapshot())
        .await
        .ok()
        .flatten()?;
    (snapshot.update != crate::host_panel::HostUpdate::Off).then_some(snapshot.update)
}

/// The release the session host has found, or `None` when it knows of none.
///
/// None is not "there is none": the host looks every few hours, and somebody
/// who presses the button asks about now. The window then asks the channel
/// itself, which only reads; installing is still the host's.
fn host_offer(update: crate::host_panel::HostUpdate, current: String) -> Option<UpdateDto> {
    use crate::host_panel::HostUpdate;

    let (version, notes) = match update {
        HostUpdate::Available { version, notes } => (version, notes),
        HostUpdate::Downloading { version } | HostUpdate::Installing { version } => {
            (version, String::new())
        }
        HostUpdate::Current | HostUpdate::Unknown | HostUpdate::Off => return None,
    };
    Some(UpdateDto {
        version,
        current,
        notes,
        by_service: true,
    })
}

/// Turns an updater failure into an IPC error without leaking a URL.
///
/// The manifest URL is configuration, not a secret, but an error string that
/// carries it ends up in the webview and in screenshots; the code is what the
/// UI branches on and the log already has the detail.
fn update_error(error: &tauri_plugin_updater::Error) -> IpcError {
    tracing::warn!(%error, "update check failed");
    IpcError {
        code: "UPDATE",
        message: "the update check failed".to_owned(),
    }
}

/// Asks the configured channel for a release newer than this build.
///
/// On Windows, installing hands the process to the installer and exits it on
/// the spot. The hook is the last moment before that, after the installer is
/// on disk: every peer is told this process is restarting (ADR 0148), so a
/// guest dials the new one at once instead of finding out from a timeout.
///
/// Every manifest is taken whole, newer release or not, so what it says about
/// H.265 is heard either way (ADR 0190); the version is compared here, as the
/// plugin would. Nothing beyond the one request the check always made.
async fn check_channel(
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<Option<tauri_plugin_updater::Update>, IpcError> {
    use tauri_plugin_updater::UpdaterExt as _;

    let url = state.update_url.as_deref().ok_or(IpcError {
        code: "UPDATE_OFF",
        message: "this build has no update endpoint configured".to_owned(),
    })?;
    let parsed = url.parse().map_err(|_| IpcError {
        code: "UPDATE_OFF",
        message: "the configured update endpoint is not a URL".to_owned(),
    })?;
    let current = app.package_info().version.clone();
    let network = state.network.clone();
    let updater = app
        .updater_builder()
        .endpoints(vec![parsed])
        .map_err(|error| update_error(&error))?
        .on_before_exit(move || announce_restart_blocking(&network))
        // Every release is taken, so its manifest reaches this side; only a
        // newer one is offered, below.
        .version_comparator(|_, _| true)
        .build()
        .map_err(|error| update_error(&error))?;
    let found = updater.check().await;
    if let Ok(Some(update)) = &found {
        state
            .h265
            .heard(lumepeer_runtime::h265::word_in(&update.raw_json));
    }
    match found {
        Ok(Some(update)) => Ok(update
            .version
            .parse::<semver::Version>()
            .is_ok_and(|version| version > current)
            .then_some(update)),
        // A channel whose release names no file for this platform is a
        // channel with nothing for it, as it was before every release was
        // taken whole.
        Ok(None)
        | Err(
            tauri_plugin_updater::Error::TargetNotFound(_)
            | tauri_plugin_updater::Error::TargetsNotFound(..),
        ) => Ok(None),
        Err(error) => Err(update_error(&error)),
    }
}

/// Tells every peer this process is restarting into an update, and waits for
/// the word to leave (ADR 0148).
async fn announce_restart(network: &ActorHandle) {
    if let Err(error) = network.announce_restart().await {
        tracing::warn!(
            ?error,
            "could not tell the peers this process is restarting"
        );
    }
}

/// [`announce_restart`] from the updater's synchronous hook.
///
/// The hook runs inside `install`, on a worker of the async runtime that the
/// actor needs too: `block_in_place` hands this worker's other tasks on, so
/// waiting here does not stop the actor from doing what is waited for.
fn announce_restart_blocking(network: &ActorHandle) {
    tokio::task::block_in_place(|| tauri::async_runtime::block_on(announce_restart(network)));
}

/// Asks the configured channel whether a newer release exists (§21; ADR 0042).
///
/// Only *asks*. Nothing is downloaded and nothing is installed: this app can be
/// in the middle of someone else's remote session, and an update that restarted
/// the process on its own would end that session without anyone deciding to.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when updates
/// are not configured or the manifest cannot be read.
#[tauri::command]
pub async fn update_check(
    window: Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Option<UpdateDto>, IpcError> {
    check_window(&window)?;
    // The session host installs this machine's updates: what it found is
    // what this window shows (ADR 0169 §8).
    let host = host_updates(&state).await;
    let by_service = host.is_some();
    if let Some(offer) =
        host.and_then(|update| host_offer(update, app.package_info().version.to_string()))
    {
        return Ok(Some(offer));
    }
    let found = check_channel(&app, &state).await?;
    Ok(found.map(|update| UpdateDto {
        version: update.version.clone(),
        current: update.current_version.clone(),
        notes: update.body.clone().unwrap_or_default(),
        by_service,
    }))
}

/// Downloads and installs the update the channel offers (§21; ADR 0042).
///
/// The signature is checked by `tauri-plugin-updater` against the public key
/// baked into the bundle before a single byte is installed. There is no path
/// past that check in this command and there must never be one: an artifact
/// whose signature does not verify is not installed, whatever the manifest
/// said, and a network error is a failed update rather than a reason to take
/// anything unsigned.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when there is
/// nothing to install, the download fails, or the signature does not verify.
#[tauri::command]
pub async fn update_install(
    window: Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), IpcError> {
    check_window(&window)?;
    // e2e only: what the Windows updater does once its installer is on disk —
    // the hook, then the exit — with no release to install (ADR 0148).
    // `silent` leaves the hook out, as every build before it did.
    #[cfg(all(debug_assertions, feature = "pilot"))]
    if let Some(fake) = std::env::var_os("LUMEPEER_E2E_FAKE_UPDATE") {
        if fake != "silent" {
            announce_restart_blocking(&state.network);
        }
        std::process::exit(0);
    }
    // The session host installs this machine's updates (ADR 0169 §8): this
    // window only asks it to, and names nothing. Its own installer is never
    // run while the host does that.
    if host_updates(&state).await.is_some()
        && let Some(panel) = session_host(&state)
    {
        tracing::info!("asking the Lumepeer service to install the update");
        return tauri::async_runtime::spawn_blocking(move || panel.install_update())
            .await
            .map_err(|_| panel_error(crate::host_panel::PanelError::Unreachable))?
            .map_err(panel_error);
    }
    let Some(update) = check_channel(&app, &state).await? else {
        return Err(IpcError {
            code: "UPDATE_NONE",
            message: "there is no newer release on this channel".to_owned(),
        });
    };
    tracing::info!(version = %update.version, "installing an update");
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| update_error(&error))?;
    tracing::info!("update installed; restart to run it");
    // Windows' installer closes this process and starts the new one itself.
    // On Linux and macOS nothing does: the package (or the replaced app
    // bundle) sits under a process that keeps running the old one until
    // somebody quits it. Restarting here is what the user expected "install"
    // to mean (ADR 0119, ADR 0155).
    // `request_restart`, not `restart`: it lets the exit run first, and
    // the single-instance plugin gives up its name on the way out, so the
    // new process is not turned away as a second copy of the old one.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        tracing::info!("restarting into the installed update");
        announce_restart(&state.network).await;
        app.request_restart();
    }
    Ok(())
}

/// Where H.265 stands on this machine (ADR 0190), for the settings.
#[derive(Debug, Clone, Serialize)]
pub struct H265StatusDto {
    /// Whether this build has H.265 at all; the switch is not shown without.
    pub built: bool,
    /// The person's switch.
    pub on: bool,
    /// Whether the update channel has turned H.265 off for now.
    pub off_by_channel: bool,
}

/// Where H.265 stands on this machine (ADR 0190).
///
/// # Errors
/// Rejects calls from any window but the main one.
#[tauri::command]
pub fn h265_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<H265StatusDto, IpcError> {
    check_window(&window)?;
    Ok(H265StatusDto {
        built: lumepeer_runtime::h265::BUILT,
        on: state.h265.on_by_person(),
        off_by_channel: state.h265.off_by_channel(),
    })
}

/// Argument of [`h265_set`].
#[derive(Debug, Clone, Deserialize)]
pub struct H265Args {
    /// The switch.
    pub enabled: bool,
}

/// The person's H.265 switch (ADR 0190), from the next session on: here, and
/// on the session host that hosts this machine, if one does.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the
/// switch could not be kept, here or on the session host.
#[tauri::command]
pub async fn h265_set(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: H265Args,
) -> Result<(), IpcError> {
    check_window(&window)?;
    let kept = state.h265.set_by_person(args.enabled);
    if let Some(panel) = session_host(&state) {
        panel_act(
            panel,
            lumepeer_service::host_channel_protocol::Request::H265 { on: args.enabled },
        )
        .await?;
    }
    if kept {
        Ok(())
    } else {
        Err(IpcError {
            code: "H265",
            message: "the H.265 switch holds until Lumepeer is closed".to_owned(),
        })
    }
}

/// Argument of [`network_mode_set`].
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkModeArgs {
    /// `true` keeps this machine to the local network and VPNs.
    pub lan_only: bool,
}

/// The LAN/VPN-only switch (ADR 0195), in use at once: here, on the session
/// host that hosts this machine, if one does, and on the host of its sign-in
/// screen. Every running session ends.
///
/// The session host goes first: while it still answers on public servers, this
/// window must not say the machine is off them.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the mode
/// could not be changed, or not kept, here or on the session host.
#[tauri::command]
pub async fn network_mode_set(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: NetworkModeArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    if let Some(panel) = session_host(&state) {
        panel_act(
            panel,
            lumepeer_service::host_channel_protocol::Request::LanOnly { on: args.lan_only },
        )
        .await?;
    }
    #[cfg_attr(
        target_os = "macos",
        allow(unused_mut, reason = "macOS has no second copy of the mode to keep")
    )]
    let mut kept = state.network.set_lan_only(args.lan_only).await?;
    // The logon host of a client that hosts by itself reads the account's
    // protected directory, or the copy it was handed.
    #[cfg(target_os = "windows")]
    if state.hosting
        && let Some(directory) = crate::placement::protected_account()
            .and_then(|account| lumepeer_service::program_data::user_directory(&account))
    {
        kept &= lumepeer_runtime::network_mode::NetworkModeSwitch::open(Some(directory))
            .set(args.lan_only);
    }
    #[cfg(target_os = "linux")]
    if logon_screen_status() == Some(true)
        && let Err(message) = set_logon_screen(true)
    {
        tracing::warn!(
            message,
            "the sign-in screen host keeps the old network mode"
        );
        kept = false;
    }
    if kept {
        Ok(())
    } else {
        Err(IpcError {
            code: "NETWORK_MODE",
            message: "the network mode was not kept everywhere".to_owned(),
        })
    }
}

/// Argument of [`view_h265_failed`].
#[derive(Debug, Clone, Deserialize)]
pub struct ViewPeerArgs {
    /// Pseudonymized label of the host being watched.
    pub peer: String,
}

/// The view window of `peer` cannot decode the H.265 it is sent: the host is
/// asked for H.264 or AV1 instead (ADR 0190).
///
/// # Errors
/// Rejects calls from anything but this peer's own view window; [`IpcError`]
/// when the host offered nothing else yet, or the actor is gone.
#[tauri::command]
pub async fn view_h265_failed(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: ViewPeerArgs,
) -> Result<(), IpcError> {
    check_view_window(&window, &args.peer)?;
    state.network.h265_decode_failed(args.peer).await?;
    Ok(())
}

/// Whether this installation starts with the user's session (ADR 0042).
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the
/// platform mechanism cannot be read.
#[tauri::command]
pub fn autostart_status(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<bool, IpcError> {
    check_window(&window)?;
    Ok(state.autostart.is_enabled())
}

/// Whether this machine would wake for a magic packet, as its own system
/// settings say (ADR 0193). Read only: nothing here changes them.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the task
/// that asks the system did not finish.
#[tauri::command]
pub async fn wake_readiness(
    window: Window,
) -> Result<crate::wake_readiness::WakeReadiness, IpcError> {
    check_window(&window)?;
    tauri::async_runtime::spawn_blocking(crate::wake_readiness::read)
        .await
        .map_err(|_| IpcError::poisoned())
}

/// Argument of [`autostart_set`].
#[derive(Debug, Clone, Deserialize)]
pub struct AutostartArgs {
    /// `true` adds the per-user startup entry, `false` removes it outright.
    pub enabled: bool,
}

/// Turns autostart on or off (ADR 0042).
///
/// Per-user only, and switching it off removes the entry rather than disabling
/// it. Starting with the session grants nothing: the app comes up and waits for
/// consent exactly as it does when a person launches it.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the
/// platform refuses the change.
#[tauri::command]
pub fn autostart_set(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: AutostartArgs,
) -> Result<(), IpcError> {
    check_window(&window)?;
    state
        .autostart
        .set(args.enabled)
        .map_err(|message| IpcError {
            code: "AUTOSTART",
            message,
        })?;
    tracing::info!(enabled = args.enabled, "autostart changed");
    Ok(())
}

/// Where this Mac's three permissions stand, for the permissions screen, or
/// `null` on any other platform.
///
/// # Errors
/// Rejects calls from any window but the main one.
#[tauri::command]
pub fn mac_permissions(
    window: Window,
) -> Result<Option<crate::mac_permissions::MacPermissions>, IpcError> {
    check_window(&window)?;
    Ok(crate::mac_permissions::read())
}

/// Argument of [`mac_permission_request`].
#[derive(Debug, Clone, Deserialize)]
pub struct MacPermissionArgs {
    /// The permission to ask for.
    pub permission: crate::mac_permissions::MacPermission,
}

/// Asks for one macOS permission: the system's own prompt where it still has
/// one, and System Settings at the permission's list where it does not. A
/// no-op on any other platform.
///
/// # Errors
/// Rejects calls from any window but the main one.
#[tauri::command]
pub fn mac_permission_request(window: Window, args: MacPermissionArgs) -> Result<(), IpcError> {
    check_window(&window)?;
    tracing::info!(permission = ?args.permission, "asking for a macOS permission");
    crate::mac_permissions::request(args.permission);
    Ok(())
}

/// Filter of one [`audit_list`] call.
#[derive(Debug, Clone, Deserialize)]
pub struct AuditListArgs {
    /// Oldest wall-clock second to include, or `None` for "from the start".
    pub since: Option<i64>,
    /// Newest wall-clock second to include, or `None` for "up to now".
    pub until: Option<i64>,
    /// One event kind, as [`audit_kinds`] lists them, or `None` for all.
    pub kind: Option<String>,
}

/// One audit record as the panel shows it (§15).
#[derive(Debug, Clone, Serialize)]
pub struct AuditRowDto {
    /// Wall-clock second the event was recorded at.
    pub at_unix_secs: i64,
    /// Pseudonymized peer label — a hash prefix, never a `NodeId`.
    pub peer: String,
    /// Event kind from the closed vocabulary of [`audit_kinds`].
    pub kind: String,
    /// Extra detail from the same closed vocabulary, or empty.
    pub detail: String,
}

/// Host side: the audit log, filtered by time window and event kind (§15).
///
/// A host running without a usable log answers with an empty list rather than
/// an error: "there is no log" is a true answer, and the panel says as much
/// through [`audit_status`].
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the query
/// fails.
#[tauri::command]
pub async fn audit_list(
    window: Window,
    state: tauri::State<'_, AppState>,
    args: AuditListArgs,
) -> Result<Vec<AuditRowDto>, IpcError> {
    check_window(&window)?;
    let Some(store) = state.network.audit() else {
        return Ok(Vec::new());
    };
    let rows = store
        .list(args.since, args.until, args.kind.as_deref())
        .await
        .map_err(|error| IpcError {
            code: "AUDIT",
            message: error.to_string(),
        })?;
    Ok(rows
        .into_iter()
        .map(|row| AuditRowDto {
            at_unix_secs: row.at_unix_secs,
            peer: row.peer,
            kind: row.kind,
            detail: row.detail,
        })
        .collect())
}

/// Every event kind the log can hold, for the panel's filter (§15).
///
/// Served from Rust rather than hardcoded in the webview so the filter cannot
/// drift away from what `audit_store::event_columns` actually writes.
#[tauri::command]
pub fn audit_kinds(window: Window) -> Result<Vec<&'static str>, IpcError> {
    check_window(&window)?;
    Ok(lumepeer_runtime::audit_store::EVENT_KINDS.to_vec())
}

/// Whether this host is keeping an audit log at all (§15).
///
/// The panel needs to tell "nothing happened yet" apart from "nothing is being
/// recorded", which are the same empty list otherwise (§18).
#[tauri::command]
pub fn audit_status(window: Window, state: tauri::State<'_, AppState>) -> Result<bool, IpcError> {
    check_window(&window)?;
    Ok(state.network.audit().is_some())
}

/// Host side: writes the whole log to a file the host user picks (§15).
///
/// The path comes from the OS save dialog driven here, in Rust: the webview
/// holds no `fs` permission and never names a path, exactly as with recordings
/// (§2.3). Returns the path written, or `None` when the dialog was dismissed.
///
/// CSV of the stored rows, not a copy of the database file — what leaves the
/// machine should be the pseudonymized records themselves.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the log
/// cannot be read or the file cannot be written.
#[tauri::command]
pub async fn audit_export(
    window: Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, IpcError> {
    check_window(&window)?;
    let Some(store) = state.network.audit() else {
        return Ok(None);
    };
    let csv = store.export_csv().await.map_err(|error| IpcError {
        code: "AUDIT",
        message: error.to_string(),
    })?;
    let Some(path) = pick_save_path(&app, "lumepeer-audit.csv").await else {
        return Ok(None);
    };
    std::fs::write(&path, csv).map_err(|error| IpcError {
        code: "AUDIT",
        message: error.to_string(),
    })?;
    tracing::info!("audit log exported");
    Ok(Some(path))
}

/// Host side: deletes every audit record (§15).
///
/// §15 requires the host user be able to erase the log, not only read it. The
/// confirmation is the webview's; this end simply does it, and returns how
/// many records went.
///
/// # Errors
/// Rejects calls from any window but the main one; [`IpcError`] when the
/// delete fails.
#[tauri::command]
pub async fn audit_clear(
    window: Window,
    state: tauri::State<'_, AppState>,
) -> Result<u64, IpcError> {
    check_window(&window)?;
    let Some(store) = state.network.audit() else {
        return Ok(0);
    };
    store.purge().await.map_err(|error| IpcError {
        code: "AUDIT",
        message: error.to_string(),
    })
}

/// Argument of [`host_bar_expand`].
#[derive(Debug, Clone, Deserialize)]
pub struct HostBarExpandArgs {
    /// Whether the bar shows its full card, or collapses to the edge tab.
    pub expanded: bool,
}

/// Opens or collapses the host's session bar (the two states of ADR 0055).
///
/// Geometry only. The bar carries no authority of its own — everything it can
/// actually do goes through the same commands the main window uses — and this
/// exists because the window is undecorated: there is no chrome for the user
/// to resize it by, so the page asks for the size its own state needs.
///
/// The right edge stays where it is across the change, so the bar docked to
/// the screen edge (`keep_host_bar_docked`) does not walk inwards every time
/// it is opened. The result is clamped to the monitor the bar is on, so the
/// open card cannot end up partly off the screen.
///
/// # Errors
/// Rejects calls from any window but the bar itself. A bar that is not up is
/// not an error: it means the last session ended between the click and this
/// call, and there is nothing left to resize.
#[tauri::command]
pub async fn host_bar_expand(
    window: Window,
    app: tauri::AppHandle,
    args: HostBarExpandArgs,
) -> Result<(), IpcError> {
    use tauri::{LogicalSize, Manager as _, PhysicalPosition};

    check_host_bar(&window)?;
    let Some(bar) = app.get_webview_window(crate::view_windows::HOST_BAR_LABEL) else {
        return Ok(());
    };
    let (width, height) = if args.expanded {
        (
            crate::view_windows::HOST_BAR_WIDTH,
            crate::view_windows::HOST_BAR_HEIGHT,
        )
    } else {
        (
            crate::view_windows::HOST_BAR_TAB_WIDTH,
            crate::view_windows::HOST_BAR_TAB_HEIGHT,
        )
    };

    // Read the old geometry before resizing: the anchors are the right edge
    // and the vertical middle the bar has right now, and after `set_size`
    // both have already moved.
    //
    // Read in the frame `set_position` writes. On Linux that is the window
    // itself, while the outer frame Mutter reports for an undecorated window
    // carries an invisible 37 px band on top, and every collapse and expand
    // walked the bar half of that up the screen (ADR 0118).
    #[cfg(target_os = "linux")]
    let (position, size) = (bar.inner_position(), bar.inner_size());
    #[cfg(not(target_os = "linux"))]
    let (position, size) = (bar.outer_position(), bar.outer_size());
    let anchor = position.ok().and_then(|position| {
        let size = size.ok()?;
        let scale = bar.scale_factor().ok()?;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a window's size in physical pixels is far inside i32"
        )]
        let (new_width, new_height) = (
            (width * scale).round() as i32,
            (height * scale).round() as i32,
        );
        let old_width = i32::try_from(size.width).unwrap_or(i32::MAX);
        let old_height = i32::try_from(size.height).unwrap_or(i32::MAX);
        Some((
            position.x + old_width - new_width,
            position.y + (old_height - new_height) / 2,
        ))
    });

    let resize_failed = |_ignored: tauri::Error| IpcError {
        code: "HOST_BAR",
        message: "the session bar could not be resized".to_owned(),
    };
    // Linux pins the bar by min = max rather than by `resizable(false)`
    // (`open_host_bar`, ADR 0118), so the pin moves first: left where it was,
    // GTK would hold the bar at the shape it has now.
    #[cfg(target_os = "linux")]
    {
        let pinned = Some(LogicalSize::new(width, height));
        bar.set_min_size(pinned)
            .and_then(|()| bar.set_max_size(pinned))
            .map_err(resize_failed)?;
    }
    bar.set_size(LogicalSize::new(width, height))
        .map_err(resize_failed)?;
    if let Some((x, y)) = anchor {
        #[cfg(target_os = "linux")]
        wait_for_the_resize(&bar, (width, height)).await;
        let (x, y) = clamp_to_monitor(&bar, (x, y), (width, height));
        let _ = bar.set_position(PhysicalPosition::new(x, y));
    }
    Ok(())
}

/// Waits, briefly, for the window manager to apply the bar's resize.
///
/// An X11 window manager applies a resize when it gets to it, and keeps a
/// move that arrives first on screen by the size the window still has: Mutter
/// put the collapsed tab where the open card's left edge had been, 242 px in
/// from the screen edge, and each expand after that walked the bar further in
/// (ADR 0118). Windows and macOS have resized by the time `set_size` returns.
/// Half a second without the new size moves the bar anyway.
#[cfg(target_os = "linux")]
async fn wait_for_the_resize(bar: &tauri::WebviewWindow, (width, height): (f64, f64)) {
    let Ok(scale) = bar.scale_factor() else {
        return;
    };
    let wanted = tauri::LogicalSize::new(width, height).to_physical::<u32>(scale);
    for _ in 0..50 {
        if bar.inner_size().is_ok_and(|size| size == wanted) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Keeps the whole bar on the monitor it is already on.
///
/// Without this, opening the card while the bar sits near an edge would place
/// it partly off-screen — the anchors are the right edge and the vertical
/// middle, so the extra width and height have to come from somewhere. A
/// monitor Tauri cannot name leaves the position alone rather than guessing
/// at one.
fn clamp_to_monitor(
    bar: &tauri::WebviewWindow,
    (x, y): (i32, i32),
    (logical_width, logical_height): (f64, f64),
) -> (i32, i32) {
    let Ok(Some(monitor)) = bar.current_monitor() else {
        return (x, y);
    };
    let scale = monitor.scale_factor();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a window's size in physical pixels is far inside i32"
    )]
    let (width, height) = (
        (logical_width * scale).round() as i32,
        (logical_height * scale).round() as i32,
    );
    let size = monitor.size();
    let (left, top) = (monitor.position().x, monitor.position().y);
    let right = left + i32::try_from(size.width).unwrap_or(i32::MAX);
    let bottom = top + i32::try_from(size.height).unwrap_or(i32::MAX);
    (
        x.clamp(left, (right - width).max(left)),
        y.clamp(top, (bottom - height).max(top)),
    )
}

/// Brings the main window back from the tray or the taskbar (§18).
///
/// The bar's way out to the full UI: it deliberately carries only the two
/// things a host needs mid-session, and everything else — settings, the audit
/// log, files, chat — lives in the window this raises.
///
/// # Errors
/// Rejects calls from any window but the bar itself.
#[tauri::command]
pub async fn host_bar_focus_main(window: Window, app: tauri::AppHandle) -> Result<(), IpcError> {
    check_host_bar(&window)?;
    crate::focus_main_window(&app);
    Ok(())
}

/// Event that asks the main window to open its chat drawer on one peer.
pub const OPEN_CHAT_EVENT: &str = "lumepeer://open-chat";

/// Argument of [`host_bar_open_chat`].
#[derive(Debug, Deserialize)]
pub struct HostBarOpenChatArgs {
    /// Pseudonymized label of the session whose chat to open.
    pub peer: String,
}

/// Raises the main window with its chat drawer open on `peer` — what the
/// bar's "new message" mark does when pressed.
///
/// The bar still carries no chat of its own: it hands the one label it
/// already shows to the main window, and only to that window, which opens the
/// same drawer its own Chat button does.
///
/// # Errors
/// Rejects calls from any window but the bar itself.
#[tauri::command]
pub async fn host_bar_open_chat(
    window: Window,
    app: tauri::AppHandle,
    args: HostBarOpenChatArgs,
) -> Result<(), IpcError> {
    use tauri::Emitter as _;

    check_host_bar(&window)?;
    crate::focus_main_window(&app);
    // The window is up either way; a drawer that did not open is one click on
    // the card's own chat mark away, not a failure worth an error code.
    if let Err(error) = app.emit_to(MAIN_WINDOW_LABEL, OPEN_CHAT_EVENT, args.peer) {
        tracing::warn!(%error, "could not ask the main window to open the chat");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "a failed assumption must fail the test"
    )]

    use super::*;

    /// ADR 0169 §8: what the service has found is shown as it is, and a last
    /// check that found nothing leaves the question to the channel: it may be
    /// hours old, and "Check for updates" asks about now.
    #[test]
    fn only_a_release_the_service_has_found_answers_for_the_channel() {
        use crate::host_panel::HostUpdate;

        let offer = |update| host_offer(update, "0.0.202".to_owned());
        for nothing in [HostUpdate::Current, HostUpdate::Unknown, HostUpdate::Off] {
            assert!(offer(nothing).is_none());
        }
        let version = "0.0.203".to_owned();
        for found in [
            HostUpdate::Available {
                version: version.clone(),
                notes: "notes".to_owned(),
            },
            HostUpdate::Downloading {
                version: version.clone(),
            },
            HostUpdate::Installing {
                version: version.clone(),
            },
        ] {
            let shown = offer(found).expect("a release the service knows of");
            assert_eq!(shown.version, version);
            assert_eq!(shown.current, "0.0.202");
            assert!(shown.by_service);
        }
    }

    /// Every IPC command asks which window called it before it does anything
    /// (§2.3, §13): the capability files are one half of that rule, a
    /// `check_*` call in the command is the other, and a command without one
    /// would answer any window a capability ever let reach it. Batch 10 of
    /// docs/release-readiness found exactly one, `audit_kinds`.
    #[test]
    fn every_command_checks_its_window() {
        let source = include_str!("commands.rs");
        let mut commands = 0;
        let mut unchecked = Vec::new();
        // Spelled in two halves so this test is not itself one of the chunks.
        for chunk in source.split(concat!("#[tauri::", "command]")).skip(1) {
            let Some(name) = chunk
                .split("fn ")
                .nth(1)
                .and_then(|rest| rest.split(['(', '<']).next())
            else {
                continue;
            };
            // The body ends at the first line that closes an item.
            let body = chunk.split("\n}\n").next().unwrap_or(chunk);
            commands += 1;
            if !body.contains("check_") {
                unchecked.push(name.trim().to_owned());
            }
        }
        assert!(
            commands > 90,
            "found only {commands} commands; the scan is broken"
        );
        assert!(
            unchecked.is_empty(),
            "commands without a window check: {unchecked:?}"
        );
    }

    #[test]
    fn a_plain_recording_name_passes() {
        assert_eq!(
            recording_file_name("session-1700000000-ab12cd.lmrc").unwrap(),
            "session-1700000000-ab12cd.lmrc"
        );
    }

    #[test]
    fn a_name_that_is_a_path_is_refused() {
        for name in [
            "../secrets.lmrc",
            "sub/dir.lmrc",
            "sub\\dir.lmrc",
            "/etc/passwd.lmrc",
            "..",
            "",
        ] {
            assert_eq!(
                recording_file_name(name).unwrap_err().code,
                "BAD_RECORDING",
                "{name} was not refused"
            );
        }
    }

    #[test]
    fn a_file_that_is_not_a_recording_is_refused() {
        for name in ["notes.txt", "session.lmrc.txt", "session", "session."] {
            assert_eq!(
                recording_file_name(name).unwrap_err().code,
                "BAD_RECORDING",
                "{name} was not refused"
            );
        }
    }

    /// Every command Tauri is told to handle must also be declared to
    /// `tauri-build`, or no `allow-<name>` permission is generated for it and
    /// the capability file naming it fails the build — but only once someone
    /// deletes the stale autogenerated `.toml` a previous build left behind.
    /// That drift is invisible until then, which is exactly why it is a test.
    #[test]
    fn every_handled_command_is_declared_to_tauri_build() {
        let declared = command_list(
            include_str!("../build.rs"),
            "const COMMANDS: &[&str] = &[",
            "];",
        );
        let handled: Vec<String> =
            command_list(include_str!("main.rs"), "tauri::generate_handler![", "]")
                .into_iter()
                .map(|line| line.trim_start_matches("commands::").to_owned())
                .collect();
        assert!(!handled.is_empty(), "no handled commands were parsed");
        for command in &handled {
            assert!(
                declared.contains(command),
                "{command} is in generate_handler! but not in build.rs COMMANDS"
            );
        }
        for command in &declared {
            assert!(
                handled.contains(command),
                "{command} is declared in build.rs COMMANDS but is never handled"
            );
        }
    }

    /// The third of the three places a command is registered: a capability
    /// that allows it. A command declared and handled but allowed by no
    /// capability compiles, and every call to it from a window is refused at
    /// run time — which the webview can swallow without a trace, the way a
    /// best-effort `.catch(() => {})` does.
    #[test]
    fn every_command_the_webview_names_is_allowed_by_a_capability() {
        let declared = command_list(
            include_str!("../build.rs"),
            "const COMMANDS: &[&str] = &[",
            "];",
        );
        let allowed: Vec<String> = ["main.json", "view.json", "hostbar.json"]
            .iter()
            .flat_map(|file| capability_commands("capabilities", file))
            .collect();

        let webview = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
        let mut named = Vec::new();
        for entry in std::fs::read_dir(&webview).expect("the webview sources") {
            let path = entry.expect("a directory entry").path();
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let is_source = path.extension().is_some_and(|extension| extension == "ts")
                && !path.file_stem().is_some_and(|stem| {
                    std::path::Path::new(stem)
                        .extension()
                        .is_some_and(|inner| inner == "test")
                });
            if !is_source {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("a webview source");
            for command in &declared {
                if ["'", "\"", "`"]
                    .iter()
                    .any(|quote| source.contains(&format!("{quote}{command}{quote}")))
                {
                    named.push((command.clone(), file.to_owned()));
                }
            }
        }
        assert!(
            !named.is_empty(),
            "no command names were found in the webview"
        );
        for (command, file) in named {
            assert!(
                allowed.contains(&command),
                "{file} calls {command}, but no capability in capabilities/ allows it"
            );
        }
    }

    /// `docs/gap-tasks/README.md`: a pilot capability mirrors its production
    /// counterpart. The pilot build is what end-to-end runs drive, so a
    /// command missing there is one no e2e run can reach. That holds for the
    /// core permissions as much as for the application commands: a scoped
    /// `core:window:allow-set-fullscreen` once reached capabilities/view.json
    /// and not the pilot copy while this compared commands only. The pilot
    /// copies may grant more than production, never less.
    #[test]
    fn the_pilot_capabilities_allow_everything_production_does() {
        for file in ["main.json", "view.json", "hostbar.json", "terminal.json"] {
            let pilot = capability_commands("capabilities-pilot", file);
            for command in capability_commands("capabilities", file) {
                assert!(
                    pilot.contains(&command),
                    "capabilities/{file} allows {command} and capabilities-pilot/{file} does not"
                );
            }
            let pilot = capability_core_permissions("capabilities-pilot", file);
            for permission in capability_core_permissions("capabilities", file) {
                assert!(
                    pilot.contains(&permission),
                    "capabilities/{file} grants {permission} and capabilities-pilot/{file} does not"
                );
            }
        }
    }

    /// ADR 0171: the Sound button belongs to the view window and to nothing
    /// else — it mutes that window's own speakers.
    #[test]
    fn only_the_view_window_may_mute_the_host_sound() {
        for dir in ["capabilities", "capabilities-pilot"] {
            assert!(
                capability_commands(dir, "view.json").contains(&"view_audio_mute".to_owned()),
                "{dir}/view.json does not allow view_audio_mute"
            );
            for file in ["main.json", "hostbar.json", "terminal.json"] {
                assert!(
                    !capability_commands(dir, file).contains(&"view_audio_mute".to_owned()),
                    "{dir}/{file} allows view_audio_mute"
                );
            }
        }
    }

    /// The application commands a capability file allows, as command names.
    fn capability_commands(dir: &str, file: &str) -> Vec<String> {
        capability_permissions(dir, file)
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter_map(|permission| permission.strip_prefix("allow-"))
            .map(|command| command.replace('-', "_"))
            .collect()
    }

    /// The `core:*` permissions a capability file grants: a plain string
    /// entry as itself, an object entry as its identifier and the `allow`
    /// scope that narrows it, so the file's formatting does not count.
    fn capability_core_permissions(dir: &str, file: &str) -> Vec<serde_json::Value> {
        capability_permissions(dir, file)
            .into_iter()
            .map(|permission| match permission.get("identifier") {
                Some(identifier) => serde_json::json!({
                    "identifier": identifier,
                    "allow": permission["allow"],
                }),
                None => permission,
            })
            .filter(|permission| {
                permission
                    .as_str()
                    .or_else(|| permission["identifier"].as_str())
                    .is_some_and(|identifier| identifier.starts_with("core:"))
            })
            .collect()
    }

    /// Every entry of a capability file's permissions list.
    fn capability_permissions(dir: &str, file: &str) -> Vec<serde_json::Value> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(dir)
            .join(file);
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("a capability file"))
                .expect("capability JSON");
        json["permissions"]
            .as_array()
            .expect("a permissions list")
            .clone()
    }

    /// The entries of a bracketed list in a source file, unquoted and without
    /// their trailing commas.
    fn command_list(source: &str, open: &str, close: &str) -> Vec<String> {
        source
            .split_once(open)
            .expect("list opener")
            .1
            .split_once(close)
            .expect("list terminator")
            .0
            .lines()
            .map(|line| line.trim().trim_end_matches(',').trim_matches('"'))
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .map(str::to_owned)
            .collect()
    }
}
