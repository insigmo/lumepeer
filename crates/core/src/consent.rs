//! Consent model: roles, consent queue, grants and revocation (design doc §8).
//!
//! Deny-by-default: nothing is permitted unless the host explicitly granted it,
//! and neither the UI nor the guest is a source of authorization (§2.1, §2.3).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::NodeId;
use crate::clock::{Duration, Instant};
use crate::constants::{CONSENT_RATE_PER_MINUTE, MAX_PENDING_CONSENTS};
use crate::error::{CoreError, Result};

/// Role a guest may hold. The role is the one decision the host takes in the
/// consent dialog; [`Grants::from_role`] turns it into the permissions the
/// session starts with, and each of those stays independently revocable
/// afterwards (§2.2, §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    /// Only `view`.
    ViewOnly,
    /// `view` plus allowlisted actions from `config/control_policy.toml` (§8.2).
    ControlLimited,
    /// `view` plus keyboard and mouse.
    FullControl,
}

impl Role {
    /// Whether this role counts against the single-controller rule (§8.2).
    #[must_use]
    pub const fn is_controller(self) -> bool {
        matches!(self, Self::ControlLimited | Self::FullControl)
    }
}

/// What a guest came to this host for (ADR 0131).
///
/// Said by the guest in its `Hello` and never trusted as a claim: a
/// [`Self::Terminal`] session is handed [`Grants::for_terminal`], which is
/// strictly less than the role would give, so a guest that lies about it
/// only ends up with less. That is also why it may sit beside a controller:
/// it holds no picture and no input, and a host that runs one controller and
/// four shells has still let exactly one guest at its screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// The host's screen, with whatever the role grants on top of it.
    #[default]
    Screen,
    /// A shell and nothing else.
    Terminal,
}

/// The independent grants an active session may hold (§8.1).
///
/// All fields default to `false`: a fresh session grants nothing.
#[allow(
    clippy::struct_excessive_bools,
    reason = "§2.2 requires these permissions to stay independent flags"
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Grants {
    /// Receive video and audio.
    pub view: bool,
    /// Inject keyboard and pointer input.
    pub input: bool,
    /// Read the host clipboard.
    pub clipboard_read: bool,
    /// Write the host clipboard.
    pub clipboard_write: bool,
    /// Exchange files over `rd/file/1`.
    pub file_transfer: bool,
    /// List the contents of the host's directories (ADR 0075).
    ///
    /// Deliberately not implied by `file_transfer`, which only covers files
    /// both sides have already named to each other. Reading a directory is
    /// strictly more: it discloses what is on the machine — project names,
    /// client names, the shape of someone's work — to a guest who could not
    /// otherwise have asked for any of it, and it does so without the host
    /// choosing a single file. Carried by [`Role::FullControl`] alone, and
    /// separately revocable like every other flag here.
    pub file_browse: bool,
    /// Record the session.
    pub recording: bool,
    /// Switch the host's own physical display mode (docs/bugs/
    /// 16-host-display-mode.md; ADR 0048).
    ///
    /// Independent of `view`: watching the host's screen implies nothing
    /// about being allowed to move it, and only `FullControl` brings it
    /// (see [`Self::from_role`]). Materially riskier than the other four — a
    /// bad mode can strand the host operator in front of a broken screen —
    /// so it stays separately revocable once the session is running.
    pub display_mode: bool,
    /// Give the host a monitor that exists only in software, and take it away
    /// again (ADR 0197).
    ///
    /// Not implied by `display_mode`: switching a mode changes a screen that
    /// is there, and this one adds a screen, onto which the host's windows may
    /// move. It goes with the session that asked for it. Carried by
    /// [`Role::FullControl`] alone and separately revocable.
    pub virtual_display: bool,
    /// See the host's secure desktop (UAC prompt, lock screen, fast user
    /// switch) instead of the honest "can't see this" message
    /// (`docs/bugs/15-secure-desktop-capture.md`, ADR 0049, ADR 0056).
    ///
    /// On for every role by default (ADR 0056), the same as `view`: seeing
    /// that the remote machine is asking for administrator consent is part of
    /// watching the screen, not a capability above it — the honest message
    /// already discloses that a prompt is up, this only replaces it with the
    /// picture. Still an [`IndependentGrant`], so a host can withdraw it from
    /// a running session and the actor re-reads it before every capture.
    pub secure_desktop: bool,
    /// Forward TCP connections into the host's own network (ADR 0078).
    ///
    /// The most far-reaching grant on this list in what it *reaches*: every
    /// other one acts on the host machine, and this one turns the guest into
    /// a node inside the network the host sits in. Which addresses it may
    /// reach is not part of the grant — the host names those one at a time
    /// (`allowed_targets`), and the default is nothing at all — but without
    /// this flag no address is reachable however the list reads. Re-read for
    /// every connection inside the tunnel rather than only when it opened.
    ///
    /// Carried by no role since the amendment of 2026-11-28 to ADR 0078, full
    /// control included: no screen lets the host name an address, so the
    /// grant would be a promise nothing can keep. The mechanism behind it
    /// stays, and [`Self::set`] still moves the flag.
    pub tunnel: bool,
    /// Start a shell on the host and drive it (§4.1; ADR 0079).
    ///
    /// Measured by what it lets a guest do this sits above `input` rather than
    /// beside it: an operator watching the screen can see a guest type, and a
    /// terminal is a channel with no picture attached to it. It is also the
    /// only grant on this list that *creates a process*. Carried by
    /// [`Role::FullControl`] alone, separately revocable, and re-read for
    /// every shell rather than only when `rd/term/1` came up — a session opens
    /// many shells over its life, and withdrawing this kills the running ones
    /// on the spot.
    ///
    /// It says nothing about privileges. The shell runs as the host's
    /// interactive user whatever this process is running as, or it does not
    /// run at all: on Windows the client is elevated (ADR 0057), so the drop
    /// is explicit and a host that cannot make it gets no terminal rather than
    /// an administrator one (ADR 0079).
    pub terminal: bool,
    /// Inject input into the host's secure desktop — click the UAC prompt,
    /// type into the lock screen (`docs/bugs/15-secure-desktop-capture.md`,
    /// ADR 0057).
    ///
    /// The most consequential grant there is: a guest holding it can approve
    /// an administrator elevation on the host. Deny-by-default for every role
    /// below [`Role::FullControl`], and carried by that one (ADR 0061, which
    /// amends ADR 0057 on this point): "this guest may do everything on this
    /// machine" already includes typing the administrator password into an
    /// elevated window, so withholding the click on the prompt itself bought
    /// no safety and cost every session a switch the host had to find first.
    /// It only has meaning while `secure_desktop` is also on (you cannot aim
    /// at a picture you are not shown), and it stays a separate flag the actor
    /// re-reads before every event, so a revoke lands on the next one.
    pub secure_desktop_input: bool,
    /// Restart or shut down the host machine (ADR 0084).
    ///
    /// The only grant on this list whose use ends the session holding it, and
    /// — for a shutdown — every future one as well, until somebody walks over
    /// to the machine and presses the power button. That is why it is its own
    /// flag rather than something `input` implies: a guest holding the
    /// keyboard can already type a reboot command, but it does so in front of
    /// an operator watching the screen, while this message arrives with no
    /// picture attached to it. Carried by [`Role::FullControl`] alone,
    /// separately revocable, and re-read at the moment the machine is actually
    /// told to go down rather than when the request arrived — the host's own
    /// warning window sits in between, and a revoke landing inside it has to
    /// stop the restart.
    pub reboot: bool,
}

/// One of the twelve grants a host may toggle on a session that is already
/// running, without changing its role (§8.2).
///
/// `view` and `input` are deliberately absent: they follow from [`Role`] and
/// change only through a grant or a revoke, so no caller outside this crate
/// can hand a guest input without the host picking a controller role for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndependentGrant {
    /// Read the host clipboard.
    ClipboardRead,
    /// Write the host clipboard.
    ClipboardWrite,
    /// Exchange files over `rd/file/1`.
    FileTransfer,
    /// List the contents of the host's directories (ADR 0075).
    FileBrowse,
    /// Record the session.
    Recording,
    /// Switch the host's own physical display mode (docs/bugs/
    /// 16-host-display-mode.md; ADR 0048).
    DisplayMode,
    /// Add a monitor in software and remove it (ADR 0197).
    VirtualDisplay,
    /// See the host's secure desktop (ADR 0049).
    SecureDesktop,
    /// Inject input into the host's secure desktop (ADR 0057).
    SecureDesktopInput,
    /// Forward TCP connections into the host's own network (ADR 0078).
    Tunnel,
    /// Start a shell on the host and drive it (ADR 0079).
    Terminal,
    /// Restart or shut down the host machine (ADR 0084).
    Reboot,
}

impl Grants {
    /// Grants implied by a role at the moment of `ConsentGrant` (§8.2).
    ///
    /// [`Role::FullControl`] is the host saying "this guest may do everything
    /// on this machine", so it carries every independent grant with it but
    /// `tunnel` (ADR 0078, amendment of 2026-11-28),
    /// `secure_desktop_input` included since ADR 0061 — a host that has
    /// already handed over the keyboard and mouse would otherwise be asked to
    /// re-approve, one switch at a time, permissions the guest can already
    /// exercise by typing. The lesser roles
    /// imply nothing beyond
    /// `view` — a guest that is only watching gets no clipboard, no files, no
    /// recording, no display mode and no secure desktop, and there is no path
    /// from watching to any of them but a new consent at a higher role.
    ///
    /// The grants stay independent flags either way: [`Self::set`] still
    /// moves each one on its own, which is what lets the host withdraw a
    /// single permission from a full-control session without ending it.
    /// See ADR 0054, which amends ADR 0029/0048/0049 on this point only.
    ///
    /// `secure_desktop` is the exception to "lesser roles imply nothing
    /// beyond `view`": ADR 0056 turns it on for every role, because seeing
    /// that the remote machine is asking for administrator consent is part of
    /// watching the screen (the honest message already says as much). It
    /// stays independent, so a host can still revoke it on its own.
    #[must_use]
    pub const fn from_role(role: Role) -> Self {
        let full = matches!(role, Role::FullControl);
        // What reaches past the screen of a computer. A phone has none of it to
        // give (ADR 0212): the files and the shell within reach of this
        // process are the application's own, its keys included, and Android
        // lets nobody in the background read the clipboard.
        let computer = full && !cfg!(target_os = "android");
        Self {
            view: true,
            input: full,
            clipboard_read: computer,
            clipboard_write: full,
            file_transfer: computer,
            file_browse: computer,
            recording: computer,
            display_mode: computer,
            // Full control and nothing below it (ADR 0197): it moves windows
            // on the host's desktop, which watching never does.
            virtual_display: computer,
            // No role, full control included (ADR 0078, amendment of
            // 2026-11-28): no screen lets the host name a tunnel address, so
            // the grant would promise something nothing can deliver. Giving
            // it back is this line plus an interface; the mechanism stays.
            tunnel: false,
            // Full control and nothing below it (ADR 0079). It carries no
            // privileges with it either way: the shell is the interactive
            // user's, or there is no shell.
            terminal: computer,
            // On for every role, like `view` (ADR 0056), not just full
            // control — a view-only guest is the case that needs to see the
            // prompt instead of a frozen picture.
            secure_desktop: true,
            // Full control and nothing below it (ADR 0061, amending ADR
            // 0057). A guest that already holds the keyboard on an elevated
            // window can type an administrator password there; refusing it
            // the click on the prompt was a switch the host had to hunt for,
            // not a boundary. Still independent, so it is revocable on its own.
            secure_desktop_input: computer,
            // Full control and nothing below it (ADR 0084). A guest that holds
            // the keyboard can reach the same result by typing, so withholding
            // the message would not be a boundary — what the flag buys is a
            // permission the host can withdraw without taking the keyboard
            // back, and a name for the thing in the audit log.
            reboot: computer,
        }
    }

    /// Whether `which` is currently held.
    #[must_use]
    pub const fn get(self, which: IndependentGrant) -> bool {
        // Exhaustive on purpose, with no `_` arm: a thirteenth permission must
        // not be able to appear and silently read as denied here (§2.2).
        match which {
            IndependentGrant::ClipboardRead => self.clipboard_read,
            IndependentGrant::ClipboardWrite => self.clipboard_write,
            IndependentGrant::FileTransfer => self.file_transfer,
            IndependentGrant::FileBrowse => self.file_browse,
            IndependentGrant::Recording => self.recording,
            IndependentGrant::DisplayMode => self.display_mode,
            IndependentGrant::VirtualDisplay => self.virtual_display,
            IndependentGrant::SecureDesktop => self.secure_desktop,
            IndependentGrant::SecureDesktopInput => self.secure_desktop_input,
            IndependentGrant::Tunnel => self.tunnel,
            IndependentGrant::Terminal => self.terminal,
            IndependentGrant::Reboot => self.reboot,
        }
    }

    /// Grants a terminal session starts with (ADR 0131): `terminal`, when the
    /// role would have carried it, and nothing else.
    ///
    /// No `view`, so the host refuses the media connection and never starts
    /// a capture for it; no `input`, so nothing it sends reaches the desktop
    /// of whoever is in control; and none of the rest, because each of them
    /// either acts on the screen or would let a second guest reach past the
    /// one the host put in charge of it. The host can still switch any of the
    /// independent ones on for this session afterwards, as for any other.
    #[must_use]
    pub fn for_terminal(role: Role) -> Self {
        Self {
            terminal: Self::from_role(role).terminal,
            ..Self::default()
        }
    }

    /// Sets `which` to `allowed`, leaving `view` and `input` untouched.
    pub fn set(&mut self, which: IndependentGrant, allowed: bool) {
        match which {
            IndependentGrant::ClipboardRead => self.clipboard_read = allowed,
            IndependentGrant::ClipboardWrite => self.clipboard_write = allowed,
            IndependentGrant::FileTransfer => self.file_transfer = allowed,
            IndependentGrant::FileBrowse => self.file_browse = allowed,
            IndependentGrant::Recording => self.recording = allowed,
            IndependentGrant::DisplayMode => self.display_mode = allowed,
            IndependentGrant::VirtualDisplay => self.virtual_display = allowed,
            IndependentGrant::SecureDesktop => self.secure_desktop = allowed,
            IndependentGrant::SecureDesktopInput => self.secure_desktop_input = allowed,
            IndependentGrant::Tunnel => self.tunnel = allowed,
            IndependentGrant::Terminal => self.terminal = allowed,
            IndependentGrant::Reboot => self.reboot = allowed,
        }
    }
}

/// One allowlistable action of the `ControlLimited` role (§8.2).
///
/// The set is deliberately coarse: a host granting "pointer only" should not
/// have to enumerate keys, and a policy file that needs a scancode table would
/// not be reviewable by the person it protects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    /// Move the pointer.
    PointerMove,
    /// Press or release a pointer button.
    PointerClick,
    /// Scroll the wheel.
    Scroll,
    /// Press or release a key.
    KeyPress,
}

impl ControlAction {
    /// Action an input event asks for (§9.1, §11).
    #[must_use]
    pub const fn of(event: &crate::protocol::InputEventPayload) -> Self {
        use crate::protocol::InputDetail;
        match event.detail {
            InputDetail::PointerMove { .. } => Self::PointerMove,
            InputDetail::Wheel { .. } => Self::Scroll,
            InputDetail::Press | InputDetail::Release => {
                if event.logical >= crate::protocol::POINTER_BUTTON_LOGICAL_BASE {
                    Self::PointerClick
                } else {
                    Self::KeyPress
                }
            }
        }
    }
}

/// Host policy for the `ControlLimited` role (§8.2, §5.1).
///
/// Deny by default: an action is permitted only if a rule names it. The host
/// edits this through its own UI; no guest can reach it, and a
/// change applies to future `ConsentGrant` only — [`super::session::
/// SessionManager`] snapshots the allowlist when it grants, so an edit never
/// widens a session that is already running.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ControlPolicy {
    #[serde(default)]
    defaults: PolicyDefaults,
    #[serde(default)]
    peers: Vec<PolicyPeer>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PolicyDefaults {
    #[serde(default)]
    allow: Vec<ControlAction>,
}

#[derive(Debug, Clone, Deserialize)]
struct PolicyPeer {
    /// Hex endpoint id the rule applies to.
    peer: String,
    #[serde(default)]
    allow: Vec<ControlAction>,
}

impl ControlPolicy {
    /// A policy that permits nothing.
    #[must_use]
    pub fn deny_all() -> Self {
        Self::default()
    }

    /// Parses `config/control_policy.toml`.
    ///
    /// # Errors
    /// [`CoreError::Malformed`] if the file is not valid TOML for this shape.
    /// A policy that fails to parse is not silently replaced by a permissive
    /// one: the caller keeps denying (§2.1).
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|_| CoreError::Malformed)
    }

    /// Actions `peer` may perform under `ControlLimited`.
    #[must_use]
    pub fn allowed_for(&self, peer: &NodeId) -> Vec<ControlAction> {
        let hex = peer.to_string();
        let mut allowed = self.defaults.allow.clone();
        for rule in &self.peers {
            if rule.peer.eq_ignore_ascii_case(&hex) {
                allowed.extend_from_slice(&rule.allow);
            }
        }
        allowed.sort_unstable();
        allowed.dedup();
        allowed
    }
}

/// Opaque handle handed to the host when a consent request is queued (§8.3).
///
/// A guest cannot forge it; the host uses it to grant or revoke one specific
/// request without re-authenticating the peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentTicket {
    /// Peer that asked for consent.
    pub peer: NodeId,
    /// Role the peer asked for; the host may grant a lower one.
    pub requested_role: Role,
    /// What the peer came for, so the dialog can say so (ADR 0131).
    pub kind: SessionKind,
    /// Monotonic instant, not wall-clock (§12.3).
    pub requested_at: Instant,
    /// 0-based position, bounded by `MAX_PENDING_CONSENTS`.
    pub queue_position: u8,
}

/// FIFO queue of unanswered consent requests, bounded by
/// `MAX_PENDING_CONSENTS` across all guests (§8.1).
#[derive(Debug, Default)]
pub struct ConsentQueue {
    pending: Vec<ConsentTicket>,
}

impl ConsentQueue {
    /// Creates an empty queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    /// Number of unanswered requests.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Whether the queue holds no requests.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Queues a request and returns its ticket.
    ///
    /// A full queue rejects the newcomer instead of evicting an older request
    /// (§8.1, §18); the existing queue is left untouched.
    ///
    /// # Errors
    /// [`CoreError::PendingConsentQueueFull`] when the queue already holds
    /// `MAX_PENDING_CONSENTS` requests.
    pub fn push(&mut self, peer: NodeId, requested_role: Role) -> Result<ConsentTicket> {
        self.push_as(peer, requested_role, SessionKind::Screen)
    }

    /// [`Self::push`], for a request that says what it came for (ADR 0131).
    ///
    /// # Errors
    /// As [`Self::push`].
    pub fn push_as(
        &mut self,
        peer: NodeId,
        requested_role: Role,
        kind: SessionKind,
    ) -> Result<ConsentTicket> {
        if self.pending.len() >= MAX_PENDING_CONSENTS {
            return Err(CoreError::PendingConsentQueueFull);
        }
        let ticket = ConsentTicket {
            peer,
            requested_role,
            kind,
            requested_at: Instant::now(),
            queue_position: u8::try_from(self.pending.len()).unwrap_or(u8::MAX),
        };
        self.pending.push(ticket.clone());
        Ok(ticket)
    }

    /// Removes the request of `peer`, if any, and renumbers the remaining ones.
    pub fn remove(&mut self, peer: &NodeId) -> Option<ConsentTicket> {
        let index = self.pending.iter().position(|t| &t.peer == peer)?;
        let removed = self.pending.remove(index);
        for (position, ticket) in self.pending.iter_mut().enumerate() {
            ticket.queue_position = u8::try_from(position).unwrap_or(u8::MAX);
        }
        Some(removed)
    }

    /// Whether `peer` already has an unanswered request.
    #[must_use]
    pub fn contains(&self, peer: &NodeId) -> bool {
        self.pending.iter().any(|t| &t.peer == peer)
    }

    /// Currently queued requests, oldest first.
    #[must_use]
    pub fn tickets(&self) -> &[ConsentTicket] {
        &self.pending
    }

    /// Drops every pending request, e.g. on screen lock or session end (§18).
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Sliding-window rate limit of `ConsentRequest` per authenticated peer (§9.2).
///
/// Independent of [`ConsentQueue`]: this bounds how often one `NodeId` may ask,
/// the queue bounds how many unanswered requests exist across all guests (§8.1).
/// Measured on the monotonic clock, so a wall-clock rollback cannot widen the
/// window (§12.3).
#[derive(Debug, Default)]
pub struct ConsentRateLimiter {
    hits: HashMap<NodeId, Vec<Instant>>,
}

impl ConsentRateLimiter {
    /// Creates an empty limiter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            hits: HashMap::new(),
        }
    }

    /// Records one request from `peer`.
    ///
    /// # Errors
    /// [`CoreError::ConsentRateLimited`] once `peer` has already made
    /// `CONSENT_RATE_PER_MINUTE` requests inside the last minute. The excess
    /// request is not recorded, so it cannot push the window forward.
    pub fn check(&mut self, peer: NodeId) -> Result<()> {
        self.check_at(peer, Instant::now())
    }

    /// [`Self::check`] against an explicit instant, for tests.
    ///
    /// # Errors
    /// Same as [`Self::check`].
    pub fn check_at(&mut self, peer: NodeId, now: Instant) -> Result<()> {
        let window = Duration::from_mins(1);
        let hits = self.hits.entry(peer).or_default();
        hits.retain(|at| now.duration_since(*at) < window);
        if hits.len() >= CONSENT_RATE_PER_MINUTE as usize {
            return Err(CoreError::ConsentRateLimited);
        }
        hits.push(now);
        Ok(())
    }

    /// Forgets the history of `peer`, e.g. after the session ended.
    pub fn forget(&mut self, peer: &NodeId) {
        self.hits.remove(peer);
    }

    /// Forgets every peer.
    pub fn clear(&mut self) {
        self.hits.clear();
    }
}

/// Whether anybody is in front of this host to answer a consent dialog
/// (ADR 0085 §2).
///
/// A fact about the machine, never about the peer: it says whether a person
/// *could* decide, not whether one would. A host running inside somebody's
/// desktop session is [`Attended`](Self::Attended) whether or not they are
/// looking; a host running as a service on a machine nobody has signed in to
/// is [`Unattended`](Self::Unattended) no matter how trusted the guest is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAttendance {
    /// There is an interactive session, so the consent dialog can be shown to
    /// somebody and answered.
    Attended,
    /// There is none. Nothing this host renders would be seen by anyone.
    Unattended,
}

/// The ways in a host is prepared to offer a peer that has just handshaked
/// (§8.1; ADR 0033, ADR 0063, ADR 0085 §2).
///
/// One place, so there is one answer. ADR 0063 made a host offer both ways at
/// once — the consent dialog for the person and the credential challenge for
/// a trusted device — because guessing which one applied was wrong in the
/// worst direction: the guest waited on a password only the owner knew while
/// the owner sat in front of a window showing nothing. ADR 0085 adds the case
/// that guess never had to cover, a host with no session of its own at all,
/// and answers it the only way that keeps "anything not explicitly permitted
/// is forbidden" true: the credential path, or nothing.
///
/// What this type deliberately cannot express is the tempting fourth state.
/// There is no "nobody can be asked, so let the guest in": the absence of a
/// person is not a permission, and [`refuses`](Self::refuses) is what a host
/// with neither way in is left with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    /// Queue a consent request and show it to whoever is at the machine.
    pub ask_the_person: bool,
    /// Send the device-password challenge of §8.
    pub offer_credentials: bool,
}

impl Admission {
    /// Decides what a host offers a peer that has just handshaked.
    ///
    /// `device_may_try_credentials` is the caller's already-made answer to
    /// "is unattended access configured, is this device in the address book
    /// marked trusted, and does it speak the credential messages at all"
    /// (ADR 0033, ADR 0034). This function does not re-derive it: trust is
    /// re-read at the moment it is used, and the caller is the only one that
    /// knows when that moment is.
    #[must_use]
    pub const fn decide(attendance: HostAttendance, device_may_try_credentials: bool) -> Self {
        Self {
            ask_the_person: matches!(attendance, HostAttendance::Attended),
            offer_credentials: device_may_try_credentials,
        }
    }

    /// Whether this host has no way to admit the peer at all.
    ///
    /// The case worth naming: a host with no interactive session and no
    /// unattended credentials configured. It does not fall back to asking —
    /// there is nobody to ask — and it does not fall back to the address book,
    /// because trust narrows who may *try* a factor and never substitutes for
    /// one (ADR 0034 §1). The connection is closed, which is a worse
    /// experience than guessing and the only one that is honest.
    #[must_use]
    pub const fn refuses(self) -> bool {
        !self.ask_the_person && !self.offer_credentials
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Deterministic test peer.
    pub(crate) fn peer(n: u8) -> NodeId {
        iroh_base::SecretKey::from_bytes(&[n; 32]).public()
    }

    #[test]
    fn queue_overflow_rejects_newcomer_without_evicting() {
        let mut queue = ConsentQueue::new();
        for n in 0..u8::try_from(MAX_PENDING_CONSENTS).unwrap() {
            queue.push(peer(n + 1), Role::ViewOnly).unwrap();
        }
        let overflow = queue.push(peer(200), Role::ViewOnly);
        assert!(matches!(overflow, Err(CoreError::PendingConsentQueueFull)));
        // §8.1: the existing queue is untouched, nothing is evicted.
        assert_eq!(queue.len(), MAX_PENDING_CONSENTS);
        assert!(queue.contains(&peer(1)));
        assert!(!queue.contains(&peer(200)));
    }

    #[test]
    fn removing_a_ticket_renumbers_the_rest() {
        let mut queue = ConsentQueue::new();
        queue.push(peer(1), Role::ViewOnly).unwrap();
        queue.push(peer(2), Role::ViewOnly).unwrap();
        queue.push(peer(3), Role::FullControl).unwrap();
        queue.remove(&peer(1)).unwrap();
        let positions: Vec<u8> = queue.tickets().iter().map(|t| t.queue_position).collect();
        assert_eq!(positions, vec![0, 1]);
    }

    #[test]
    fn full_control_brings_every_grant_and_the_lesser_roles_bring_none() {
        let grants = Grants::from_role(Role::FullControl);
        assert!(grants.view && grants.input);
        assert!(grants.clipboard_read);
        assert!(grants.clipboard_write);
        assert!(grants.file_transfer);
        assert!(grants.file_browse);
        assert!(grants.recording);
        assert!(grants.display_mode);
        assert!(grants.virtual_display);
        assert!(grants.secure_desktop);
        // Except a tunnel: no role hands that out (ADR 0078, amendment of
        // 2026-11-28).
        assert!(!grants.tunnel);
        assert!(grants.terminal);
        // Full control means full control: the click on the UAC prompt rides
        // along with the keyboard that can already type into the elevated
        // window it opens (ADR 0061, amending ADR 0057).
        assert!(grants.secure_desktop_input);

        // Watching is watching: nothing else rides along with it — except
        // `secure_desktop`, which ADR 0056 puts on for every role the same
        // way `view` is, so a view-only guest sees a UAC prompt instead of a
        // frozen picture.
        for role in [Role::ViewOnly, Role::ControlLimited] {
            let lesser = Grants::from_role(role);
            assert!(lesser.view);
            assert!(!lesser.clipboard_read);
            assert!(!lesser.clipboard_write);
            assert!(!lesser.file_transfer);
            assert!(!lesser.file_browse);
            assert!(!lesser.recording);
            assert!(!lesser.display_mode);
            assert!(!lesser.virtual_display);
            assert!(lesser.secure_desktop);
            assert!(!lesser.secure_desktop_input);
            assert!(!lesser.tunnel);
            assert!(!lesser.terminal);
            assert!(!lesser.reboot);
        }
    }

    /// ADR 0084: restarting the machine is not something the keyboard implies,
    /// and taking it back leaves every other grant where it was.
    #[test]
    fn rebooting_follows_full_control_and_toggles_on_its_own() {
        for role in [Role::ViewOnly, Role::ControlLimited] {
            assert!(!Grants::from_role(role).get(IndependentGrant::Reboot));
        }
        assert!(Grants::from_role(Role::FullControl).get(IndependentGrant::Reboot));

        // The implication this grant exists to refuse: a session may hold the
        // host's keyboard without being allowed to take the machine down with
        // a message that has no picture attached to it.
        let mut narrowed = Grants::from_role(Role::FullControl);
        narrowed.set(IndependentGrant::Reboot, false);
        assert!(narrowed.input);
        assert!(!narrowed.get(IndependentGrant::Reboot));
        assert!(narrowed.get(IndependentGrant::Terminal));
        assert!(narrowed.get(IndependentGrant::SecureDesktopInput));
        narrowed.set(IndependentGrant::Reboot, true);
        assert!(narrowed.get(IndependentGrant::Reboot));
    }

    /// ADR 0079: a shell is not something the keyboard implies, and taking it
    /// back leaves everything else where it was.
    #[test]
    fn a_terminal_follows_full_control_and_is_not_implied_by_input() {
        for role in [Role::ViewOnly, Role::ControlLimited] {
            assert!(!Grants::from_role(role).get(IndependentGrant::Terminal));
        }
        assert!(Grants::from_role(Role::FullControl).get(IndependentGrant::Terminal));

        // The implication this grant exists to refuse: a session may hold the
        // host's keyboard without being able to start a shell behind the
        // picture. `input` follows the role, so build the case by hand.
        let mut narrowed = Grants::from_role(Role::FullControl);
        narrowed.set(IndependentGrant::Terminal, false);
        assert!(narrowed.input);
        assert!(!narrowed.get(IndependentGrant::Terminal));
        // Nothing else moved with it.
        assert!(narrowed.get(IndependentGrant::FileTransfer));
        assert!(narrowed.get(IndependentGrant::SecureDesktopInput));
        narrowed.set(IndependentGrant::Terminal, true);
        assert!(narrowed.get(IndependentGrant::Terminal));
    }

    /// ADR 0078, amendment of 2026-11-28: no role hands out a tunnel, full
    /// control included, while no screen lets the host name an address.
    #[test]
    fn no_role_grants_a_tunnel() {
        // Exhaustive on purpose, with no `_` arm: a fourth role does not
        // compile here until somebody has decided whether it may tunnel.
        let every_role = [Role::ViewOnly, Role::ControlLimited, Role::FullControl];
        for role in every_role {
            match role {
                Role::ViewOnly | Role::ControlLimited | Role::FullControl => {}
            }
            assert!(!Grants::from_role(role).get(IndependentGrant::Tunnel));
            assert!(!Grants::for_terminal(role).get(IndependentGrant::Tunnel));
        }
    }

    /// ADR 0078: the flag is still its own independent grant — the mechanism
    /// stays so the feature can come back — and moving it disturbs nothing
    /// else. `SessionManager` holds the other half, the address.
    #[test]
    fn the_tunnel_flag_still_toggles_on_its_own() {
        let mut grants = Grants::from_role(Role::FullControl);
        grants.set(IndependentGrant::Tunnel, true);
        assert!(grants.get(IndependentGrant::Tunnel));
        grants.set(IndependentGrant::Tunnel, false);
        assert!(!grants.get(IndependentGrant::Tunnel));
        // Nothing else moved with it.
        assert!(grants.get(IndependentGrant::FileTransfer));
        assert!(grants.get(IndependentGrant::Terminal));
        assert!(grants.get(IndependentGrant::SecureDesktopInput));
        assert!(grants.input);
    }

    /// The consent screen tells the host, in plain words, what full control
    /// hands over (`docs/release-readiness/04-consent-text.md`). This names
    /// every field of [`Grants`] with no `..`, so a new grant does not compile
    /// here until somebody has decided how the screen describes it.
    ///
    /// Update together with the list in apps/desktop/src/consent-dialog.ts
    /// (`FULL_CONTROL_GRANTS`).
    #[test]
    fn the_consent_dialog_names_every_grant_full_control_carries() {
        let Grants {
            view,
            input,
            clipboard_read,
            clipboard_write,
            file_transfer,
            file_browse,
            recording,
            display_mode,
            virtual_display,
            secure_desktop,
            tunnel,
            terminal,
            secure_desktop_input,
            reboot,
        } = Grants::from_role(Role::FullControl);

        // The body, not the list: view only sees the screen too, UAC
        // prompts included (ADR 0056).
        assert!(view && secure_desktop);
        // `consent.full.input`: the mouse and keyboard, administrator
        // windows included (ADR 0061).
        assert!(input && secure_desktop_input);
        // `consent.full.terminal` (ADR 0079).
        assert!(terminal);
        // `consent.full.reboot`, after the on-screen warning (ADR 0084).
        assert!(reboot);
        // `consent.full.files`: transfer and browsing (ADR 0075).
        assert!(file_transfer && file_browse);
        // `consent.full.clipboard`: both directions.
        assert!(clipboard_read && clipboard_write);
        // `consent.full.recording`.
        assert!(recording);
        // `consent.full.displayMode` (ADR 0048).
        assert!(display_mode);
        // `consent.full.virtualDisplay` (ADR 0197).
        assert!(virtual_display);
        // Not on the list, because full control does not carry it (ADR 0078,
        // amendment of 2026-11-28).
        assert!(!tunnel);
    }

    #[test]
    fn secure_desktop_input_follows_full_control_and_toggles_on_its_own() {
        // Full control carries it; nothing below full control does (ADR 0061,
        // amending ADR 0057). Watching, and watching plus a narrowed keyboard,
        // still cannot approve an elevation.
        for role in [Role::ViewOnly, Role::ControlLimited] {
            assert!(!Grants::from_role(role).get(IndependentGrant::SecureDesktopInput));
        }
        assert!(Grants::from_role(Role::FullControl).get(IndependentGrant::SecureDesktopInput));
        // It is set and revoked on its own, and disturbs nothing else — in
        // particular not `secure_desktop`, the viewing grant it rides beside.
        let mut grants = Grants::from_role(Role::FullControl);
        grants.set(IndependentGrant::SecureDesktopInput, false);
        assert!(!grants.get(IndependentGrant::SecureDesktopInput));
        assert!(grants.get(IndependentGrant::SecureDesktop));
        assert!(grants.input);
        grants.set(IndependentGrant::SecureDesktopInput, true);
        assert!(grants.get(IndependentGrant::SecureDesktopInput));
        assert!(grants.get(IndependentGrant::SecureDesktop));
    }

    /// ADR 0075: reading the host's directories is not something exchanging
    /// agreed files implies, and not something watching the screen implies
    /// either. Full control brings it, nothing below does, and it comes and
    /// goes on its own.
    #[test]
    fn file_browse_is_its_own_grant_and_file_transfer_does_not_imply_it() {
        for role in [Role::ViewOnly, Role::ControlLimited] {
            assert!(!Grants::from_role(role).get(IndependentGrant::FileBrowse));
        }
        assert!(Grants::from_role(Role::FullControl).get(IndependentGrant::FileBrowse));

        // The implication this grant exists to refuse: a session may exchange
        // files without being able to enumerate the disk they came from.
        let mut grants = Grants::from_role(Role::ViewOnly);
        grants.set(IndependentGrant::FileTransfer, true);
        assert!(grants.get(IndependentGrant::FileTransfer));
        assert!(!grants.get(IndependentGrant::FileBrowse));

        // Withdrawn on its own from a session that got it from the role,
        // and nothing else moves with it.
        let mut full = Grants::from_role(Role::FullControl);
        full.set(IndependentGrant::FileBrowse, false);
        assert!(!full.get(IndependentGrant::FileBrowse));
        assert!(full.get(IndependentGrant::FileTransfer));
        assert!(full.get(IndependentGrant::ClipboardRead));
        assert!(full.get(IndependentGrant::Recording));
        assert!(full.get(IndependentGrant::DisplayMode));
        assert!(full.get(IndependentGrant::SecureDesktop));
        assert!(full.get(IndependentGrant::SecureDesktopInput));
        assert!(full.view && full.input);
    }

    #[test]
    fn display_mode_is_independent_of_every_other_grant() {
        let mut grants = Grants::from_role(Role::ViewOnly);
        assert!(!grants.get(IndependentGrant::DisplayMode));
        grants.set(IndependentGrant::DisplayMode, true);
        assert!(grants.get(IndependentGrant::DisplayMode));
        // Nothing else moved. `secure_desktop` is on for a view-only base by
        // default (ADR 0056) and toggling `display_mode` must not disturb it.
        assert!(grants.view && !grants.input);
        assert!(!grants.clipboard_read);
        assert!(!grants.clipboard_write);
        assert!(!grants.file_transfer);
        assert!(!grants.file_browse);
        assert!(!grants.recording);
        assert!(grants.secure_desktop);
        // And it is still withdrawable on its own from a session that got it
        // from the role rather than from a switch.
        let mut full = Grants::from_role(Role::FullControl);
        full.set(IndependentGrant::DisplayMode, false);
        assert!(!full.get(IndependentGrant::DisplayMode));
        assert!(full.get(IndependentGrant::SecureDesktop));
    }

    /// ADR 0197: adding a screen is not something switching a mode implies,
    /// nor the other way round.
    #[test]
    fn virtual_display_and_display_mode_move_apart() {
        let mut grants = Grants::from_role(Role::ViewOnly);
        grants.set(IndependentGrant::VirtualDisplay, true);
        assert!(grants.get(IndependentGrant::VirtualDisplay));
        assert!(!grants.get(IndependentGrant::DisplayMode));

        let mut full = Grants::from_role(Role::FullControl);
        full.set(IndependentGrant::VirtualDisplay, false);
        assert!(!full.get(IndependentGrant::VirtualDisplay));
        assert!(full.get(IndependentGrant::DisplayMode));
        assert!(full.view && full.input);
    }

    #[test]
    fn secure_desktop_is_independent_of_every_other_grant() {
        // On by default for a view-only base (ADR 0056); withdraw it and put
        // it back, checking nothing else moves either way.
        let mut grants = Grants::from_role(Role::ViewOnly);
        assert!(grants.get(IndependentGrant::SecureDesktop));
        grants.set(IndependentGrant::SecureDesktop, false);
        assert!(!grants.get(IndependentGrant::SecureDesktop));
        grants.set(IndependentGrant::SecureDesktop, true);
        assert!(grants.get(IndependentGrant::SecureDesktop));
        // Nothing else moved.
        assert!(grants.view && !grants.input);
        assert!(!grants.clipboard_read);
        assert!(!grants.clipboard_write);
        assert!(!grants.file_transfer);
        assert!(!grants.file_browse);
        assert!(!grants.recording);
        assert!(!grants.display_mode);
        let mut full = Grants::from_role(Role::FullControl);
        full.set(IndependentGrant::SecureDesktop, false);
        assert!(!full.get(IndependentGrant::SecureDesktop));
        assert!(full.get(IndependentGrant::DisplayMode));
    }

    #[test]
    fn rate_limiter_allows_the_quota_then_refuses_within_the_minute() {
        let mut limiter = ConsentRateLimiter::new();
        let start = Instant::now();
        for i in 0..CONSENT_RATE_PER_MINUTE {
            limiter
                .check_at(peer(1), start + Duration::from_secs(u64::from(i)))
                .unwrap();
        }
        let refused = limiter.check_at(peer(1), start + Duration::from_secs(10));
        assert!(matches!(refused, Err(CoreError::ConsentRateLimited)));
        // A different peer has its own budget (§9.2 is per authenticated NodeId).
        limiter
            .check_at(peer(2), start + Duration::from_secs(10))
            .unwrap();
        // Once the window has passed the peer may ask again.
        limiter
            .check_at(peer(1), start + Duration::from_secs(61))
            .unwrap();
    }

    /// ADR 0063, restated as a test: a host somebody is sitting at offers
    /// both ways in at once to a device that could use either.
    #[test]
    fn an_attended_host_offers_both_ways_in() {
        let admission = Admission::decide(HostAttendance::Attended, true);
        assert!(admission.ask_the_person);
        assert!(admission.offer_credentials);
        assert!(!admission.refuses());
    }

    /// The ordinary case: nobody has configured unattended access, and a
    /// person answers the dialog. No credential challenge is offered, because
    /// there is no credential to answer it with.
    #[test]
    fn an_attended_host_without_credentials_only_asks_the_person() {
        let admission = Admission::decide(HostAttendance::Attended, false);
        assert!(admission.ask_the_person);
        assert!(!admission.offer_credentials);
        assert!(!admission.refuses());
    }

    /// ADR 0085 §2: with nobody at the machine the credential path is the
    /// only one offered. The dialog is not queued, because queueing a
    /// question nobody can see is how a guest ends up waiting forever on a
    /// host that looks alive.
    #[test]
    fn an_unattended_host_offers_only_the_credential_path() {
        let admission = Admission::decide(HostAttendance::Unattended, true);
        assert!(!admission.ask_the_person);
        assert!(admission.offer_credentials);
        assert!(!admission.refuses());
    }

    /// The refusal this whole type exists for: no session to show a dialog in
    /// and no device password configured is **no way in**, not a reason to
    /// relax either half. A host that admitted a guest here would be deciding
    /// that the absence of a person is a permission.
    #[test]
    fn an_unattended_host_without_credentials_admits_nobody() {
        let admission = Admission::decide(HostAttendance::Unattended, false);
        assert!(!admission.ask_the_person);
        assert!(!admission.offer_credentials);
        assert!(
            admission.refuses(),
            "with nobody to ask and nothing to verify, the only answer is no"
        );
    }

    /// Exhaustive over both inputs: exactly one of the four combinations
    /// refuses, and it is the one where neither way in exists. Stated as a
    /// sweep so a future third way in cannot quietly make `refuses` mean
    /// something narrower.
    #[test]
    fn exactly_one_combination_refuses() {
        let mut refusals = 0;
        for attendance in [HostAttendance::Attended, HostAttendance::Unattended] {
            for credentials in [true, false] {
                let admission = Admission::decide(attendance, credentials);
                if admission.refuses() {
                    refusals += 1;
                    assert_eq!(attendance, HostAttendance::Unattended);
                    assert!(!credentials);
                }
            }
        }
        assert_eq!(refusals, 1);
    }
}
