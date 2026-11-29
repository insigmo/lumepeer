//! Session state machine and the host-side authorization decision point
//! (design doc §8, §8.3, §10).
//!
//! Public signatures follow §8.3. `Role`, `ConsentTicket` and `ConsentQueue`
//! are defined in [`crate::consent`] (§6 puts them there) and re-exported here
//! so that `session::Role` used by §8.3 resolves.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::Rng as _;

use crate::NodeId;
use crate::audit::AuditEvent;
pub use serde::{Deserialize, Serialize};

use crate::constants::{MAX_TERMINAL_SESSIONS, MAX_TUNNEL_TARGETS_PER_SESSION};

use crate::consent::{
    ConsentQueue, ConsentRateLimiter, ConsentTicket, ControlAction, ControlPolicy, Grants,
    IndependentGrant, Role, SessionKind,
};
use crate::constants::RECONNECT_WINDOW_SECS;
use crate::error::{CoreError, Result};
use crate::license::Plan;
use crate::protocol::InputEventPayload;

/// States of a single guest session (§8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// No peer attached.
    Idle,
    /// An invite was issued but not yet claimed.
    Invited,
    /// Transport dial in progress.
    Connecting,
    /// Handshake and invite proof verification in progress.
    Authenticating,
    /// Waiting for the host user's decision.
    AwaitingConsent,
    /// Consent granted; grants are live.
    Active,
    /// Transport lost, inside the reconnect window (§10).
    Reconnecting,
    /// Terminal state.
    Ended,
}

impl SessionState {
    const fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Invited => "Invited",
            Self::Connecting => "Connecting",
            Self::Authenticating => "Authenticating",
            Self::AwaitingConsent => "AwaitingConsent",
            Self::Active => "Active",
            Self::Reconnecting => "Reconnecting",
            Self::Ended => "Ended",
        }
    }
}

/// Outcome of a reconnect attempt (§10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    /// Same peer, same session, unchanged grants, inside the window.
    Resume {
        /// Session that may be resumed.
        session_id: [u8; 16],
    },
    /// Reconnect refused; a new invite and a new consent are required.
    Reject {
        /// Machine-readable reason, mirrored into the audit log (§15).
        reason: RejectReason,
    },
}

/// Why a reconnect was refused (§10, §18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// The reconnect window of `RECONNECT_WINDOW_SECS` has elapsed.
    WindowElapsed,
    /// The peer has no session in `Reconnecting` state.
    UnknownSession,
}

/// One authorized guest.
#[derive(Debug, Clone)]
struct ActiveSession {
    session_id: [u8; 16],
    role: Role,
    /// What the guest came for (ADR 0131). A [`SessionKind::Terminal`]
    /// session is not the controller and holds no place under the plan's
    /// guest limit, whatever its role says.
    kind: SessionKind,
    grants: Grants,
    /// Allowlist captured when consent was granted. §8.2: a later policy edit
    /// applies to future grants only and never widens a running session.
    allowed_actions: Vec<ControlAction>,
    state: SessionState,
    /// Monotonic instant the session entered `Reconnecting` (§12.3: never
    /// wall-clock).
    disconnected_at: Option<Instant>,
    /// Addresses this session's tunnel may reach, snapshotted at the moment
    /// of the grant and added to only by a deliberate act on this session
    /// (§8.2; ADR 0078).
    ///
    /// Empty by default and empty for every role but [`Role::FullControl`],
    /// which is the whole of the default policy: the `tunnel` grant says a
    /// tunnel may exist, and this says where it may go. Neither implies the
    /// other.
    allowed_targets: Vec<TunnelTarget>,
}

/// One address a session's tunnel is allowed to reach (§4.1; ADR 0078).
///
/// A host and a port, both as the host named them: the guest's request is
/// compared against this and never the other way round.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TunnelTarget {
    /// Host as a literal address or a name, lowercased on construction so
    /// two spellings of one host are one entry.
    pub host: String,
    /// TCP port.
    pub port: u16,
}

impl TunnelTarget {
    /// A target the host has named, or `None` for one this build will not
    /// forward to (§18; ADR 0078).
    ///
    /// The default policy, and it is a policy rather than a check on a peer:
    /// only the loopback addresses, because "the service on the host's own
    /// machine" is what a port forward is for, and anything else is the
    /// host's own subnet — which it may still allow, one address at a time,
    /// by naming it through [`Self::named`].
    #[must_use]
    pub fn loopback(host: &str, port: u16) -> Option<Self> {
        let target = Self::named(host, port)?;
        if target.is_loopback() {
            Some(target)
        } else {
            None
        }
    }

    /// A target the host has named explicitly, loopback or not.
    ///
    /// # Errors
    /// `None` for an empty host, one over
    /// [`crate::constants::TUNNEL_HOST_MAX_BYTES`], one carrying a control
    /// character or whitespace, or port zero — none of which is an address.
    #[must_use]
    pub fn named(host: &str, port: u16) -> Option<Self> {
        if host.is_empty()
            || host.len() > crate::constants::TUNNEL_HOST_MAX_BYTES
            || port == 0
            || host
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
        {
            return None;
        }
        Some(Self {
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    /// Whether this address is the machine the host is already running on.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        matches!(self.host.as_str(), "127.0.0.1" | "::1" | "localhost")
    }
}

/// Owner of all session state on the host. The only component allowed to move
/// a session from `AwaitingConsent` to `Active` (§2.3, §8.1).
#[derive(Debug)]
pub struct SessionManager {
    plan: Plan,
    queue: ConsentQueue,
    limiter: ConsentRateLimiter,
    policy: ControlPolicy,
    sessions: HashMap<NodeId, ActiveSession>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    /// Creates a manager on the free plan; the license layer replaces the
    /// plan once a token is validated (§12, ADR 0163).
    #[must_use]
    pub fn new() -> Self {
        Self::with_plan(Plan::Free)
    }

    /// Creates a manager for an explicit plan.
    #[must_use]
    pub fn with_plan(plan: Plan) -> Self {
        Self {
            plan,
            queue: ConsentQueue::new(),
            limiter: ConsentRateLimiter::new(),
            policy: ControlPolicy::deny_all(),
            sessions: HashMap::new(),
        }
    }

    /// Plan currently in force.
    #[must_use]
    pub const fn plan(&self) -> Plan {
        self.plan
    }

    /// Replaces the plan, e.g. after a license refresh (§12.2).
    pub const fn set_plan(&mut self, plan: Plan) {
        self.plan = plan;
    }

    /// Replaces the `ControlLimited` policy (§8.2).
    ///
    /// Running sessions keep the allowlist they were granted under; the new
    /// policy applies to the next `ConsentGrant`.
    pub fn set_control_policy(&mut self, policy: ControlPolicy) {
        self.policy = policy;
    }

    /// Queues a consent request for `peer`.
    ///
    /// # Errors
    /// [`CoreError::PendingConsentQueueFull`] when the queue is full (§8.1);
    /// the existing queue is not modified and nothing is evicted.
    pub fn request_consent(&mut self, peer: NodeId) -> Result<ConsentTicket> {
        self.request_consent_as(peer, Role::ViewOnly)
    }

    /// Queues a consent request for an explicitly requested role.
    ///
    /// The requested role is advisory: the host may grant a lower one (§2.3).
    ///
    /// # Errors
    /// - [`CoreError::ConsentRateLimited`] when `peer` exceeded
    ///   `CONSENT_RATE_PER_MINUTE` (§9.2). Checked before the queue so that a
    ///   flooding peer cannot fill it.
    /// - [`CoreError::PendingConsentQueueFull`] as in [`Self::request_consent`].
    pub fn request_consent_as(&mut self, peer: NodeId, role: Role) -> Result<ConsentTicket> {
        self.request_consent_for(peer, role, SessionKind::Screen)
    }

    /// [`Self::request_consent_as`], for a guest that said what it came for
    /// (ADR 0131), so the host's dialog can say it too.
    ///
    /// # Errors
    /// As [`Self::request_consent_as`].
    pub fn request_consent_for(
        &mut self,
        peer: NodeId,
        role: Role,
        kind: SessionKind,
    ) -> Result<ConsentTicket> {
        self.limiter.check(peer)?;
        self.queue.push_as(peer, role, kind)
    }

    /// Forgets `peer`'s consent-request history, e.g. after a session with it
    /// ended normally (docs/bugs/03-connection-list.md, task 2).
    ///
    /// The limiter stays private to this module — `crates/core` is the sole
    /// authorization point — so a caller that needs to reset it after a
    /// session ends goes through this wrapper rather than reaching into
    /// `ConsentRateLimiter` directly.
    pub fn forget_consent_rate(&mut self, peer: &NodeId) {
        self.limiter.forget(peer);
    }

    /// Grants `role` to `peer` for a session onto the screen, moving it to
    /// `Active`.
    ///
    /// # Errors
    /// - [`CoreError::ConcurrentGuestLimit`] if the plan ceiling would be
    ///   exceeded (§8.2).
    /// - [`CoreError::ControllerAlreadyGranted`] if another peer already holds
    ///   a controller role; the old controller must be revoked first (§8.2).
    pub fn grant(&mut self, peer: NodeId, role: Role) -> Result<()> {
        self.grant_as(peer, role, SessionKind::Screen)
    }

    /// Grants `role` to `peer` for what it came for, moving it to `Active`
    /// (ADR 0131).
    ///
    /// A [`SessionKind::Screen`] session is held to the plan's guest limit and
    /// to the single controller of §8.2, exactly as before. A
    /// [`SessionKind::Terminal`] one is held to neither: it starts with
    /// [`Grants::for_terminal`], which has no picture and no input in it, so
    /// it takes nothing from the guest in control. It is held to
    /// [`MAX_TERMINAL_SESSIONS`] instead.
    ///
    /// # Errors
    /// - [`CoreError::ConcurrentGuestLimit`] and
    ///   [`CoreError::ControllerAlreadyGranted`], for a screen session, as in
    ///   [`Self::grant`].
    /// - [`CoreError::TerminalSessionLimit`] if that many other terminal
    ///   sessions are already running.
    pub fn grant_as(&mut self, peer: NodeId, role: Role, kind: SessionKind) -> Result<()> {
        // A re-grant of the session this peer already holds is not a new
        // guest. One of the other kind is: it takes a place of this kind,
        // which is exactly what the count below has to see.
        let already_active = self
            .sessions
            .get(&peer)
            .is_some_and(|session| session.kind == kind);
        let others = self
            .sessions
            .iter()
            .filter(|(holder, session)| **holder != peer && session.kind == kind)
            .count();
        match kind {
            SessionKind::Screen => {
                if let Some(limit) = self.plan.max_concurrent_guests()
                    && !already_active
                    && others >= usize::from(limit)
                {
                    return Err(CoreError::ConcurrentGuestLimit { limit });
                }
                if role.is_controller() && self.controller().is_some_and(|holder| holder != peer) {
                    return Err(CoreError::ControllerAlreadyGranted);
                }
            }
            SessionKind::Terminal => {
                if !already_active && others >= MAX_TERMINAL_SESSIONS {
                    return Err(CoreError::TerminalSessionLimit {
                        limit: MAX_TERMINAL_SESSIONS,
                    });
                }
            }
        }

        self.queue.remove(&peer);
        let session_id = self
            .sessions
            .get(&peer)
            .map_or_else(Self::new_session_id, |s| s.session_id);
        // Never for a terminal session: an allowlisted action is input, and
        // input is exactly what that session does not get.
        let allowed_actions = if role == Role::ControlLimited && kind == SessionKind::Screen {
            self.policy.allowed_for(&peer)
        } else {
            Vec::new()
        };
        // Snapshotted the same way the control allowlist is, and starting
        // empty: a session that may tunnel still reaches nowhere until the
        // host names an address for it (§8.2; ADR 0078). A re-grant of a
        // session that is already active keeps what it was already allowed —
        // the host said those addresses about this guest, and the role
        // decision is not a retraction of them.
        let allowed_targets = self
            .sessions
            .get(&peer)
            .map(|session| session.allowed_targets.clone())
            .unwrap_or_default();
        self.sessions.insert(
            peer,
            ActiveSession {
                session_id,
                role,
                kind,
                grants: match kind {
                    SessionKind::Screen => Grants::from_role(role),
                    SessionKind::Terminal => Grants::for_terminal(role),
                },
                allowed_actions,
                state: SessionState::Active,
                disconnected_at: None,
                allowed_targets,
            },
        );
        Ok(())
    }

    /// Revokes every grant of `peer` and ends its session (§8.1).
    ///
    /// # Errors
    /// [`CoreError::UnknownPeer`] if the peer has neither a queued request nor
    /// an active session.
    pub fn revoke(&mut self, peer: NodeId) -> Result<()> {
        let had_session = self.sessions.remove(&peer).is_some();
        let had_request = self.queue.remove(&peer).is_some();
        if had_session || had_request {
            Ok(())
        } else {
            Err(CoreError::UnknownPeer)
        }
    }

    /// Turns one independent grant of `peer` on or off (§8.2).
    ///
    /// Only the four grants of [`IndependentGrant`] can move this way: `view`
    /// and `input` follow the role and change only through [`Self::grant`] and
    /// [`Self::revoke`], so no caller can widen a session into a controller
    /// behind the host's back. The change applies to this session's own
    /// snapshot and dies with it — [`Self::revoke`] drops the whole session,
    /// and the next [`Self::grant`] starts again from [`Grants::from_role`],
    /// which grants none of the four.
    ///
    /// Returns the [`AuditEvent`] the caller is expected to append: the
    /// manager holds no sink of its own (§15).
    ///
    /// # Errors
    /// - [`CoreError::UnknownPeer`] if the peer holds no session.
    /// - [`CoreError::NotPermitted`] if the session is not `Active`; a
    ///   pending, reconnecting or ended session is never widened.
    pub fn set_grant(
        &mut self,
        peer: NodeId,
        which: IndependentGrant,
        allowed: bool,
    ) -> Result<AuditEvent> {
        let session = self.sessions.get_mut(&peer).ok_or(CoreError::UnknownPeer)?;
        if session.state != SessionState::Active {
            return Err(CoreError::NotPermitted);
        }
        session.grants.set(which, allowed);
        Ok(AuditEvent::GrantChanged {
            grant: which,
            enabled: allowed,
        })
    }

    /// Number of guests currently holding grants, controller included (§8.2).
    #[must_use]
    pub fn active_guest_count(&self) -> usize {
        self.sessions.len()
    }

    /// Decides whether `peer` may resume its session (§10).
    #[must_use]
    pub fn on_reconnect(&mut self, peer: NodeId) -> ReconnectDecision {
        let Some(session) = self.sessions.get(&peer) else {
            return ReconnectDecision::Reject {
                reason: RejectReason::UnknownSession,
            };
        };
        let within_window = session
            .disconnected_at
            .is_some_and(|at| at.elapsed() <= Duration::from_secs(RECONNECT_WINDOW_SECS));
        if !within_window {
            self.sessions.remove(&peer);
            return ReconnectDecision::Reject {
                reason: RejectReason::WindowElapsed,
            };
        }
        let session_id = session.session_id;
        if let Some(session) = self.sessions.get_mut(&peer) {
            session.state = SessionState::Active;
            session.disconnected_at = None;
        }
        ReconnectDecision::Resume { session_id }
    }

    /// Marks `peer` as disconnected, starting the reconnect window (§10).
    ///
    /// # Errors
    /// [`CoreError::UnknownPeer`] if the peer holds no session.
    pub fn on_disconnect(&mut self, peer: NodeId) -> Result<()> {
        let session = self.sessions.get_mut(&peer).ok_or(CoreError::UnknownPeer)?;
        session.state = SessionState::Reconnecting;
        session.disconnected_at = Some(Instant::now());
        Ok(())
    }

    /// Grants currently held by `peer`, if it has an active session.
    #[must_use]
    pub fn grants(&self, peer: &NodeId) -> Option<Grants> {
        self.sessions.get(peer).map(|s| s.grants)
    }

    /// Adds one address this session's tunnel may reach (§8.2; ADR 0078).
    ///
    /// A deliberate act on one session, which is what makes it different
    /// from editing a policy file: [`Self::set_control_policy`] must not
    /// widen a running session, and this is the host saying "this guest, this
    /// address" about a session it is looking at. It does **not** grant
    /// `tunnel`; a target on the list of a session without that flag is
    /// reachable by nobody.
    ///
    /// # Errors
    /// [`CoreError::NotPermitted`] when there is no active session for
    /// `peer`, or when its list already holds
    /// [`MAX_TUNNEL_TARGETS_PER_SESSION`] addresses.
    pub fn allow_tunnel_target(&mut self, peer: NodeId, target: TunnelTarget) -> Result<()> {
        let session = self
            .sessions
            .get_mut(&peer)
            .filter(|session| session.state == SessionState::Active)
            .ok_or(CoreError::NotPermitted)?;
        if session.allowed_targets.contains(&target) {
            return Ok(());
        }
        if session.allowed_targets.len() >= MAX_TUNNEL_TARGETS_PER_SESSION {
            return Err(CoreError::NotPermitted);
        }
        session.allowed_targets.push(target);
        Ok(())
    }

    /// Takes one address off a session's tunnel allowlist (§8.2; ADR 0078).
    ///
    /// Streams already open through it are not closed by this — the caller
    /// closes those, because what a socket already carrying bytes should do
    /// is a decision about the tunnel and not about the list.
    pub fn deny_tunnel_target(&mut self, peer: NodeId, target: &TunnelTarget) {
        if let Some(session) = self.sessions.get_mut(&peer) {
            session.allowed_targets.retain(|allowed| allowed != target);
        }
    }

    /// Addresses `peer`'s tunnel may currently reach.
    #[must_use]
    pub fn tunnel_targets(&self, peer: &NodeId) -> Vec<TunnelTarget> {
        self.sessions
            .get(peer)
            .map(|session| session.allowed_targets.clone())
            .unwrap_or_default()
    }

    /// Whether `peer` may open a tunnel stream to `host:port` **right now**
    /// (§2.3, §8.2; ADR 0078).
    ///
    /// Both halves, read at the moment the connection is asked for rather
    /// than when the tunnel opened: the session must be active and hold
    /// `tunnel`, and the address must be one the host named for it. Either
    /// withdrawn stops the next connection, which is the difference between
    /// a revoke that lands and one that waits for a socket to close.
    #[must_use]
    pub fn tunnel_allows(&self, peer: &NodeId, host: &str, port: u16) -> bool {
        let Some(session) = self.sessions.get(peer) else {
            return false;
        };
        if session.state != SessionState::Active || !session.grants.tunnel {
            return false;
        }
        let Some(asked) = TunnelTarget::named(host, port) else {
            return false;
        };
        session.allowed_targets.contains(&asked)
    }

    /// Whether `peer` may start a shell on this host **right now** (§2.3,
    /// §8.2; ADR 0079).
    ///
    /// Read at the moment a shell is asked for rather than when `rd/term/1`
    /// came up, the same rule [`Self::tunnel_allows`] follows: a session opens
    /// many shells over its life, and a revoke that landed only on the first
    /// would be a revoke waiting for somebody to type `exit`.
    ///
    /// It says nothing about privileges. What the shell is allowed to *be* is
    /// decided where it is spawned (`lumepeer-terminal`), which refuses
    /// outright rather than inheriting this process's own token.
    #[must_use]
    pub fn terminal_allows(&self, peer: &NodeId) -> bool {
        self.sessions
            .get(peer)
            .is_some_and(|session| session.state == SessionState::Active && session.grants.terminal)
    }

    /// Whether `peer` may take this machine down **right now** (§2.3, §8.2;
    /// ADR 0084).
    ///
    /// Asked twice on purpose, and the second time is the one that decides:
    /// once when the request arrives, so a guest without the grant never puts
    /// a warning on somebody's screen, and again when the warning window
    /// closes, so a host that revoked while the countdown ran keeps its
    /// machine. The same read-at-the-moment-of-use rule
    /// [`Self::terminal_allows`] follows, on the one action that cannot be
    /// undone afterwards.
    #[must_use]
    pub fn reboot_allows(&self, peer: &NodeId) -> bool {
        self.sessions
            .get(peer)
            .is_some_and(|session| session.state == SessionState::Active && session.grants.reboot)
    }

    /// State of `peer`'s session; `Idle` if it has none.
    #[must_use]
    pub fn state(&self, peer: &NodeId) -> SessionState {
        self.sessions
            .get(peer)
            .map_or(SessionState::Idle, |s| s.state)
    }

    /// Pending consent requests, oldest first.
    #[must_use]
    pub fn pending(&self) -> &[ConsentTicket] {
        self.queue.tickets()
    }

    /// Peer holding a controller role, if any (§8.2: at most one).
    ///
    /// Only a session onto the screen can be it: a terminal session keeps the
    /// role its invite named, but holds neither the picture nor the input the
    /// role is about (ADR 0131).
    #[must_use]
    pub fn controller(&self) -> Option<NodeId> {
        self.sessions
            .iter()
            .find(|(_, s)| s.kind == SessionKind::Screen && s.role.is_controller())
            .map(|(peer, _)| *peer)
    }

    /// Decides whether one input event may reach the platform adapter (§11).
    ///
    /// Every event passes through here: the adapter is not allowed to inject
    /// anything the core has not authorized, and the check is per event rather
    /// than per session so that a revoke takes effect on the next event.
    ///
    /// # Errors
    /// - [`CoreError::UnknownPeer`] if the peer holds no session.
    /// - [`CoreError::NotPermitted`] if the session is not active, holds no
    ///   `input` grant, or asks for an action outside its allowlist (§8.2).
    pub fn authorize_input(&self, peer: &NodeId, event: &InputEventPayload) -> Result<()> {
        let session = self.sessions.get(peer).ok_or(CoreError::UnknownPeer)?;
        if session.state != SessionState::Active {
            return Err(CoreError::NotPermitted);
        }
        let permitted = match session.role {
            // `view` only: nothing to inject, ever.
            Role::ViewOnly => false,
            // The grant is the authority, not the role name.
            Role::FullControl => session.grants.input,
            Role::ControlLimited => session.allowed_actions.contains(&ControlAction::of(event)),
        };
        if permitted {
            Ok(())
        } else {
            Err(CoreError::NotPermitted)
        }
    }

    /// Whether any active session could get some input past
    /// [`Self::authorize_input`] — the guests whose next keystroke or mouse
    /// move would wake this machine if it had gone idle (ADR 0123).
    #[must_use]
    pub fn someone_may_inject(&self) -> bool {
        self.sessions.values().any(|session| {
            session.state == SessionState::Active
                && match session.role {
                    Role::ViewOnly => false,
                    Role::FullControl => session.grants.input,
                    Role::ControlLimited => !session.allowed_actions.is_empty(),
                }
        })
    }

    /// Actions `peer` may perform right now, as captured at grant time.
    #[must_use]
    pub fn allowed_actions(&self, peer: &NodeId) -> &[ControlAction] {
        self.sessions
            .get(peer)
            .map_or(&[], |session| session.allowed_actions.as_slice())
    }

    /// Every guest holding grants, in no particular order.
    #[must_use]
    pub fn active(&self) -> Vec<(NodeId, Role, Grants)> {
        self.sessions
            .iter()
            .map(|(peer, session)| (*peer, session.role, session.grants))
            .collect()
    }

    /// Session id assigned to `peer`, if it has a session.
    #[must_use]
    pub fn session_id(&self, peer: &NodeId) -> Option<[u8; 16]> {
        self.sessions.get(peer).map(|s| s.session_id)
    }

    /// Role currently held by `peer`, if it has an active session.
    #[must_use]
    pub fn role(&self, peer: &NodeId) -> Option<Role> {
        self.sessions.get(peer).map(|s| s.role)
    }

    /// What `peer`'s session is for, if it has one (ADR 0131).
    #[must_use]
    pub fn kind(&self, peer: &NodeId) -> Option<SessionKind> {
        self.sessions.get(peer).map(|s| s.kind)
    }

    /// Ends every session and drops the queue: screen lock, user switch,
    /// license expiry (§8.1, §18).
    pub fn end_all(&mut self) {
        self.queue.clear();
        self.sessions.clear();
    }

    /// Fresh session id from the CSPRNG, generated by the host after the
    /// authenticated handshake (§9.1). It is never derived from peer identity.
    #[must_use]
    pub fn new_session_id() -> [u8; 16] {
        let mut id = [0u8; 16];
        rand::rng().fill_bytes(&mut id);
        id
    }

    /// Validates a transition against the state machine of §8.1.
    ///
    /// # Errors
    /// [`CoreError::InvalidTransition`] when the transition is not allowed.
    #[allow(
        clippy::unnested_or_patterns,
        reason = "one arm per edge of the §8.1 state machine reads closer to the spec"
    )]
    pub const fn check_transition(from: SessionState, to: SessionState) -> Result<()> {
        use SessionState::{
            Active, Authenticating, AwaitingConsent, Connecting, Ended, Idle, Invited, Reconnecting,
        };
        let allowed = matches!(
            (from, to),
            (Idle, Invited)
                | (Invited, Connecting)
                | (Connecting, Authenticating)
                | (Authenticating, AwaitingConsent)
                | (AwaitingConsent, Active)
                | (Active, Reconnecting)
                | (Reconnecting, Active)
                | (
                    Idle | Invited
                        | Connecting
                        | Authenticating
                        | AwaitingConsent
                        | Active
                        | Reconnecting,
                    Ended
                )
        );
        if allowed {
            Ok(())
        } else {
            Err(CoreError::InvalidTransition {
                from: from.name(),
                to: to.name(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;

    use super::*;
    use crate::constants::CONSENT_RATE_PER_MINUTE;

    fn peer(n: u8) -> NodeId {
        iroh_base::SecretKey::from_bytes(&[n; 32]).public()
    }

    const ALL_STATES: [SessionState; 8] = [
        SessionState::Idle,
        SessionState::Invited,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::AwaitingConsent,
        SessionState::Active,
        SessionState::Reconnecting,
        SessionState::Ended,
    ];

    #[test]
    fn trial_and_free_admit_exactly_one_guest() {
        for plan in [Plan::Trial, Plan::Free] {
            let mut manager = SessionManager::with_plan(plan);
            manager.grant(peer(1), Role::ViewOnly).unwrap();
            let second = manager.grant(peer(2), Role::ViewOnly);
            assert!(matches!(
                second,
                Err(CoreError::ConcurrentGuestLimit { limit: 1 })
            ));
            assert_eq!(manager.active_guest_count(), 1);
        }
    }

    /// ADR 0173: a paid host has no limit on concurrent guests.
    #[test]
    fn pro_admits_more_than_one_guest() {
        let mut manager = SessionManager::with_plan(Plan::Pro);
        for n in 1..=3 {
            manager.grant(peer(n), Role::ViewOnly).unwrap();
        }
        assert_eq!(manager.active_guest_count(), 3);
    }

    /// docs/bugs/03-connection-list.md, task 2: a peer that completed a
    /// clean session gets its consent-request counter forgotten, so a normal
    /// reconnect right after does not inherit the count from the session
    /// that just ended.
    #[test]
    fn forgetting_the_consent_rate_lets_a_sixth_request_through() {
        let mut manager = SessionManager::new();
        let who = peer(1);
        // Each cycle resolves before the next request, the way a real
        // grant-then-revoke does — `MAX_PENDING_CONSENTS` (unresolved
        // requests) is a different, smaller limit than the rate limiter
        // under test here, and would otherwise trip first.
        for _ in 0..CONSENT_RATE_PER_MINUTE {
            manager.request_consent(who).unwrap();
            manager.grant(who, Role::ViewOnly).unwrap();
            manager.revoke(who).unwrap();
        }
        assert!(matches!(
            manager.request_consent(who),
            Err(CoreError::ConsentRateLimited)
        ));

        manager.forget_consent_rate(&who);
        assert!(manager.request_consent(who).is_ok());
    }

    #[test]
    fn team_counts_the_controller_inside_the_ceiling_of_five() {
        let mut manager = SessionManager::with_plan(Plan::Team);
        manager.grant(peer(1), Role::FullControl).unwrap();
        for n in 2..=5 {
            manager.grant(peer(n), Role::ViewOnly).unwrap();
        }
        assert_eq!(manager.active_guest_count(), 5);
        let sixth = manager.grant(peer(6), Role::ViewOnly);
        assert!(matches!(
            sixth,
            Err(CoreError::ConcurrentGuestLimit { limit: 5 })
        ));
    }

    #[test]
    fn a_second_controller_needs_the_first_revoked() {
        let mut manager = SessionManager::with_plan(Plan::Team);
        manager.grant(peer(1), Role::ControlLimited).unwrap();
        let clash = manager.grant(peer(2), Role::FullControl);
        assert!(matches!(clash, Err(CoreError::ControllerAlreadyGranted)));
        manager.revoke(peer(1)).unwrap();
        manager.grant(peer(2), Role::FullControl).unwrap();
        assert_eq!(manager.controller(), Some(peer(2)));
    }

    fn key_event() -> InputEventPayload {
        InputEventPayload {
            logical: 65,
            scancode: 30,
            modifiers: 0,
            detail: crate::protocol::InputDetail::Press,
        }
    }

    fn move_event() -> InputEventPayload {
        InputEventPayload {
            logical: 0,
            scancode: 0,
            modifiers: 0,
            detail: crate::protocol::InputDetail::PointerMove { x: 1, y: 2 },
        }
    }

    #[test]
    fn view_only_may_never_inject_anything() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        assert!(matches!(
            manager.authorize_input(&peer(1), &key_event()),
            Err(CoreError::NotPermitted)
        ));
        assert!(matches!(
            manager.authorize_input(&peer(1), &move_event()),
            Err(CoreError::NotPermitted)
        ));
    }

    #[test]
    fn full_control_may_inject_and_an_unknown_peer_may_not() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager.authorize_input(&peer(1), &key_event()).unwrap();
        assert!(matches!(
            manager.authorize_input(&peer(2), &key_event()),
            Err(CoreError::UnknownPeer)
        ));
    }

    #[test]
    fn only_a_session_that_can_inject_keeps_the_host_awake() {
        let mut manager = SessionManager::with_plan(Plan::Team);
        assert!(!manager.someone_may_inject());
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        assert!(
            !manager.someone_may_inject(),
            "a viewer never wakes the host"
        );
        // A limited role with nothing on its allowlist injects nothing either.
        manager.grant(peer(2), Role::ControlLimited).unwrap();
        assert!(!manager.someone_may_inject());
        manager.revoke(peer(2)).unwrap();

        manager.grant(peer(3), Role::FullControl).unwrap();
        assert!(manager.someone_may_inject());
        // Parked for its reconnect window, the session sends nothing until it
        // resumes, and a resume is itself the next input.
        manager.on_disconnect(peer(3)).unwrap();
        assert!(!manager.someone_may_inject());
    }

    #[test]
    fn control_limited_is_deny_by_default_and_follows_the_allowlist() {
        let policy = ControlPolicy::from_toml(
            r#"
            [defaults]
            allow = ["pointer_move"]
            "#,
        )
        .unwrap();

        let mut manager = SessionManager::new();
        // Without a policy nothing is permitted, not even with the role.
        manager.grant(peer(1), Role::ControlLimited).unwrap();
        assert!(matches!(
            manager.authorize_input(&peer(1), &move_event()),
            Err(CoreError::NotPermitted)
        ));

        manager.revoke(peer(1)).unwrap();
        manager.set_control_policy(policy);
        manager.grant(peer(1), Role::ControlLimited).unwrap();
        manager.authorize_input(&peer(1), &move_event()).unwrap();
        // Keys are not on the allowlist.
        assert!(matches!(
            manager.authorize_input(&peer(1), &key_event()),
            Err(CoreError::NotPermitted)
        ));
    }

    #[test]
    fn a_policy_edit_does_not_widen_a_running_session() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::ControlLimited).unwrap();

        // The host widens the policy while the session runs (§8.2).
        manager.set_control_policy(
            ControlPolicy::from_toml(
                r#"
                [defaults]
                allow = ["pointer_move", "key_press"]
                "#,
            )
            .unwrap(),
        );
        assert!(manager.allowed_actions(&peer(1)).is_empty());
        assert!(matches!(
            manager.authorize_input(&peer(1), &move_event()),
            Err(CoreError::NotPermitted)
        ));

        // Only the next grant picks it up.
        manager.revoke(peer(1)).unwrap();
        manager.grant(peer(1), Role::ControlLimited).unwrap();
        manager.authorize_input(&peer(1), &move_event()).unwrap();
    }

    #[test]
    fn a_per_peer_rule_adds_to_the_defaults() {
        let policy = ControlPolicy::from_toml(&format!(
            r#"
            [defaults]
            allow = ["pointer_move"]

            [[peers]]
            peer = "{}"
            allow = ["scroll"]
            "#,
            peer(1)
        ))
        .unwrap();
        assert_eq!(
            policy.allowed_for(&peer(1)),
            vec![ControlAction::PointerMove, ControlAction::Scroll]
        );
        assert_eq!(
            policy.allowed_for(&peer(2)),
            vec![ControlAction::PointerMove]
        );
    }

    #[test]
    fn a_malformed_policy_does_not_become_a_permissive_one() {
        assert!(ControlPolicy::from_toml("this is not toml [[[").is_err());
        assert!(
            ControlPolicy::from_toml(
                r#"[defaults]
            allow = ["fly_the_plane"]"#
            )
            .is_err()
        );
    }

    #[test]
    fn the_checked_in_policy_file_permits_nothing() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config/control_policy.toml"
        ))
        .unwrap();
        let policy = ControlPolicy::from_toml(&text).unwrap();
        assert!(policy.allowed_for(&peer(1)).is_empty());
    }

    #[test]
    fn a_revoked_session_stops_authorizing_on_the_next_event() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager.authorize_input(&peer(1), &key_event()).unwrap();
        manager.revoke(peer(1)).unwrap();
        assert!(matches!(
            manager.authorize_input(&peer(1), &key_event()),
            Err(CoreError::UnknownPeer)
        ));
    }

    #[test]
    fn a_disconnected_session_does_not_authorize_input() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager.on_disconnect(peer(1)).unwrap();
        assert!(matches!(
            manager.authorize_input(&peer(1), &key_event()),
            Err(CoreError::NotPermitted)
        ));
    }

    #[test]
    fn revoke_drops_every_grant() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager.revoke(peer(1)).unwrap();
        assert_eq!(manager.grants(&peer(1)), None);
        assert_eq!(manager.state(&peer(1)), SessionState::Idle);
        assert!(matches!(
            manager.revoke(peer(1)),
            Err(CoreError::UnknownPeer)
        ));
    }

    #[test]
    fn session_ids_are_random_not_derived_from_the_peer() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        let first = manager.session_id(&peer(1)).unwrap();
        manager.revoke(peer(1)).unwrap();
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        let second = manager.session_id(&peer(1)).unwrap();
        assert_ne!(first, second);
        assert_ne!(first, [0u8; 16]);
        assert!(!peer(1).as_bytes().starts_with(&first));
    }

    #[test]
    fn reconnect_needs_a_disconnected_session() {
        let mut manager = SessionManager::new();
        assert!(matches!(
            manager.on_reconnect(peer(1)),
            ReconnectDecision::Reject {
                reason: RejectReason::UnknownSession
            }
        ));
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        // Still connected: nothing to resume, the window never opened.
        assert!(matches!(
            manager.on_reconnect(peer(1)),
            ReconnectDecision::Reject {
                reason: RejectReason::WindowElapsed
            }
        ));
    }

    #[test]
    fn reconnect_inside_the_window_keeps_the_session_id_and_grants() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        let before = manager.session_id(&peer(1)).unwrap();
        let grants = manager.grants(&peer(1)).unwrap();
        manager.on_disconnect(peer(1)).unwrap();
        assert_eq!(manager.state(&peer(1)), SessionState::Reconnecting);
        let ReconnectDecision::Resume { session_id } = manager.on_reconnect(peer(1)) else {
            panic!("expected resume inside the window");
        };
        assert_eq!(session_id, before);
        assert_eq!(manager.grants(&peer(1)), Some(grants));
        assert_eq!(manager.state(&peer(1)), SessionState::Active);
    }

    const ALL_INDEPENDENT: [IndependentGrant; 10] = [
        IndependentGrant::ClipboardRead,
        IndependentGrant::ClipboardWrite,
        IndependentGrant::FileTransfer,
        IndependentGrant::Recording,
        IndependentGrant::DisplayMode,
        IndependentGrant::SecureDesktop,
        IndependentGrant::SecureDesktopInput,
        IndependentGrant::Tunnel,
        IndependentGrant::Terminal,
        IndependentGrant::Reboot,
    ];

    /// ADR 0084: the machine may be taken down only by a live session that
    /// holds the grant, read at the moment it would happen.
    #[test]
    fn a_reboot_needs_the_grant_and_an_active_session() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        assert!(manager.reboot_allows(&peer(1)));

        // Withdrawn on its own, with the role and the keyboard untouched —
        // which is the whole reason it is an independent grant.
        manager
            .set_grant(peer(1), IndependentGrant::Reboot, false)
            .unwrap();
        assert!(!manager.reboot_allows(&peer(1)));
        assert!(manager.grants(&peer(1)).is_some_and(|g| g.input));
        manager
            .set_grant(peer(1), IndependentGrant::Reboot, true)
            .unwrap();
        assert!(manager.reboot_allows(&peer(1)));

        // A lesser role never carries it, however long the session runs. One
        // manager each: the default plan allows a single concurrent guest.
        for (index, role) in [Role::ViewOnly, Role::ControlLimited]
            .into_iter()
            .enumerate()
        {
            let mut lesser = SessionManager::new();
            #[allow(
                clippy::cast_possible_truncation,
                reason = "two iterations; the index is 0 or 1"
            )]
            let guest = peer(index as u8 + 2);
            lesser.grant(guest, role).unwrap();
            assert!(!lesser.reboot_allows(&guest));
        }

        // And a session inside its reconnect window is not one that may take
        // the machine down: the link is gone, so nobody is watching the
        // warning that would have been shown.
        manager.on_disconnect(peer(1)).unwrap();
        assert!(!manager.reboot_allows(&peer(1)));
    }

    /// ADR 0084, and the rule the whole reboot story rests on: a machine that
    /// was away longer than the resume window comes back to *no* session, so
    /// the grants it held are gone and the guest needs a fresh consent or a
    /// fresh device password. Nothing here stretches
    /// `RECONNECT_WINDOW_SECS` to cover a restart.
    #[test]
    fn grants_do_not_come_back_after_the_resume_window_elapsed() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        assert!(manager.reboot_allows(&peer(1)));
        manager.on_disconnect(peer(1)).unwrap();

        // The window measured from the disconnect, pushed past its end. The
        // manager keeps its own `Instant`, so the only honest way to age it is
        // to age the recorded instant itself.
        let elapsed = Duration::from_secs(RECONNECT_WINDOW_SECS + 1);
        let session = manager.sessions.get_mut(&peer(1)).unwrap();
        // `checked_sub` rather than `-`: the process has not been running
        // since the epoch, but saying so is cheaper than explaining why a
        // bare subtraction cannot underflow.
        session.disconnected_at = Some(Instant::now().checked_sub(elapsed).unwrap());

        assert!(matches!(
            manager.on_reconnect(peer(1)),
            ReconnectDecision::Reject {
                reason: RejectReason::WindowElapsed
            }
        ));
        // Not merely refused: the session is gone, so nothing is left for a
        // later connection from the same device to inherit.
        assert_eq!(manager.state(&peer(1)), SessionState::Idle);
        assert_eq!(manager.grants(&peer(1)), None);
        assert!(!manager.reboot_allows(&peer(1)));
        assert!(!manager.terminal_allows(&peer(1)));

        // The only way back is a new grant, and it starts from the role rather
        // than from whatever the old session had been narrowed to.
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        assert_eq!(
            manager.grants(&peer(1)),
            Some(Grants::from_role(Role::ViewOnly))
        );
    }

    /// ADR 0079: a shell needs the grant and a live session, and both are read
    /// at the moment it is asked for rather than when the channel came up.
    #[test]
    fn a_terminal_needs_the_grant_and_an_active_session() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        assert!(manager.terminal_allows(&peer(1)));

        // Withdrawn on its own, with the role untouched.
        manager
            .set_grant(peer(1), IndependentGrant::Terminal, false)
            .unwrap();
        assert!(!manager.terminal_allows(&peer(1)));
        assert!(manager.grants(&peer(1)).is_some_and(|g| g.input));
        manager
            .set_grant(peer(1), IndependentGrant::Terminal, true)
            .unwrap();
        assert!(manager.terminal_allows(&peer(1)));

        // A session that is no longer running cannot start one, grant or not
        // (§8.2), and neither can a peer that has no session at all.
        manager.on_disconnect(peer(1)).unwrap();
        assert!(!manager.terminal_allows(&peer(1)));
        assert!(!manager.terminal_allows(&peer(2)));

        // And nothing below full control brings it.
        let mut lesser = SessionManager::new();
        lesser.grant(peer(3), Role::ControlLimited).unwrap();
        assert!(!lesser.terminal_allows(&peer(3)));
    }

    /// ADR 0131: one guest in control, and terminal sessions beside it —
    /// on the plans that admit a single guest, where it matters most.
    #[test]
    fn terminal_sessions_sit_beside_the_controller_and_outside_the_plan() {
        for plan in [Plan::Trial, Plan::Free] {
            let mut manager = SessionManager::with_plan(plan);
            manager.grant(peer(1), Role::FullControl).unwrap();
            for n in 2..=3 {
                manager
                    .grant_as(peer(n), Role::FullControl, SessionKind::Terminal)
                    .unwrap();
            }
            assert_eq!(manager.controller(), Some(peer(1)));
            assert_eq!(manager.kind(&peer(2)), Some(SessionKind::Terminal));
            assert!(manager.terminal_allows(&peer(2)));

            // The screen is still one guest's, and the plan still one guest's.
            assert!(matches!(
                manager.grant(peer(9), Role::ViewOnly),
                Err(CoreError::ConcurrentGuestLimit { limit: 1 })
            ));
        }
    }

    /// ADR 0131: a terminal session holds a shell and nothing that reaches
    /// the screen, the keyboard or the machine itself — whatever its role.
    #[test]
    fn a_terminal_session_holds_the_shell_and_nothing_else() {
        let key = InputEventPayload {
            logical: 0x41,
            scancode: 0x1e,
            modifiers: 0,
            detail: crate::protocol::InputDetail::Press,
        };
        let mut manager = SessionManager::new();
        manager
            .grant_as(peer(1), Role::FullControl, SessionKind::Terminal)
            .unwrap();
        assert_eq!(
            manager.grants(&peer(1)),
            Some(Grants {
                terminal: true,
                ..Grants::default()
            })
        );
        assert!(manager.authorize_input(&peer(1), &key).is_err());
        assert_eq!(manager.controller(), None);

        // A limited role whose allowlist names every action still injects
        // nothing: the allowlist is input, and input belongs to the screen.
        let mut limited = SessionManager::new();
        limited.set_control_policy(
            ControlPolicy::from_toml(
                "[defaults]\nallow = [\"pointer_move\", \"pointer_click\", \"scroll\", \"key_press\"]\n",
            )
            .unwrap(),
        );
        limited
            .grant_as(peer(2), Role::ControlLimited, SessionKind::Terminal)
            .unwrap();
        assert!(limited.allowed_actions(&peer(2)).is_empty());
        assert!(limited.authorize_input(&peer(2), &key).is_err());
        // And that role never carried a shell in the first place.
        assert!(!limited.terminal_allows(&peer(2)));
    }

    /// ADR 0131: terminal sessions have a ceiling of their own.
    #[test]
    fn terminal_sessions_stop_at_their_own_limit() {
        let mut manager = SessionManager::new();
        for n in 1..=MAX_TERMINAL_SESSIONS {
            manager
                .grant_as(
                    peer(u8::try_from(n).unwrap()),
                    Role::FullControl,
                    SessionKind::Terminal,
                )
                .unwrap();
        }
        assert!(matches!(
            manager.grant_as(peer(100), Role::FullControl, SessionKind::Terminal),
            Err(CoreError::TerminalSessionLimit {
                limit: MAX_TERMINAL_SESSIONS
            })
        ));
        // A re-grant of one that is already running is not a new one.
        manager
            .grant_as(peer(1), Role::FullControl, SessionKind::Terminal)
            .unwrap();
        // And the screen is still there for one guest.
        manager.grant(peer(100), Role::FullControl).unwrap();
    }

    /// ADR 0131: a guest that held a terminal and asks for the screen is a
    /// new screen guest, held to the plan like one.
    #[test]
    fn a_terminal_session_asking_for_the_screen_counts_as_a_screen_guest() {
        let mut manager = SessionManager::with_plan(Plan::Free);
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager
            .grant_as(peer(2), Role::FullControl, SessionKind::Terminal)
            .unwrap();
        assert!(matches!(
            manager.grant(peer(2), Role::ViewOnly),
            Err(CoreError::ConcurrentGuestLimit { limit: 1 })
        ));
        assert_eq!(manager.kind(&peer(2)), Some(SessionKind::Terminal));
    }

    /// ADR 0131: the host's dialog is told what the guest came for.
    #[test]
    fn a_queued_request_carries_what_it_came_for() {
        let mut manager = SessionManager::new();
        manager
            .request_consent_for(peer(1), Role::FullControl, SessionKind::Terminal)
            .unwrap();
        manager
            .request_consent_as(peer(2), Role::FullControl)
            .unwrap();
        let kinds: Vec<_> = manager.pending().iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [SessionKind::Terminal, SessionKind::Screen]);
    }

    /// ADR 0078: the grant and the address are two decisions, and a tunnel
    /// needs both. Neither one alone reaches anything.
    #[test]
    fn a_tunnel_needs_the_grant_and_an_address_the_host_named() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();

        // Full control no longer carries the flag (ADR 0078, amendment of
        // 2026-11-28), and the list starts empty: nothing reaches anywhere.
        assert!(manager.grants(&peer(1)).is_some_and(|g| !g.tunnel));
        assert!(manager.tunnel_targets(&peer(1)).is_empty());
        assert!(!manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));

        // The mechanism stays. Switched on by hand, the flag alone still
        // reaches nowhere until the host says where.
        manager
            .set_grant(peer(1), IndependentGrant::Tunnel, true)
            .unwrap();
        assert!(!manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));

        let target = TunnelTarget::loopback("127.0.0.1", 8080).unwrap();
        manager
            .allow_tunnel_target(peer(1), target.clone())
            .unwrap();
        assert!(manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));
        // One address is one address: not the port next to it, not another
        // host, and not a spelling nobody named.
        assert!(!manager.tunnel_allows(&peer(1), "127.0.0.1", 8081));
        assert!(!manager.tunnel_allows(&peer(1), "10.0.0.5", 8080));

        // The flag off closes it, with the address still on the list — and
        // back on reopens it, because the host never withdrew the address.
        manager
            .set_grant(peer(1), IndependentGrant::Tunnel, false)
            .unwrap();
        assert!(!manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));
        assert_eq!(manager.tunnel_targets(&peer(1)), vec![target.clone()]);
        manager
            .set_grant(peer(1), IndependentGrant::Tunnel, true)
            .unwrap();
        assert!(manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));

        // The address off closes it with the flag still on.
        manager.deny_tunnel_target(peer(1), &target);
        assert!(!manager.tunnel_allows(&peer(1), "127.0.0.1", 8080));

        // A session that never held the grant is refused whatever its list
        // says, and a peer with no session at all is refused outright.
        let mut lesser = SessionManager::new();
        lesser.grant(peer(2), Role::ViewOnly).unwrap();
        lesser
            .allow_tunnel_target(peer(2), TunnelTarget::loopback("127.0.0.1", 22).unwrap())
            .unwrap();
        assert!(!lesser.tunnel_allows(&peer(2), "127.0.0.1", 22));
        assert!(!lesser.tunnel_allows(&peer(3), "127.0.0.1", 22));
    }

    /// ADR 0078: the default policy is the loopback and nothing else, and an
    /// address that is not one is refused before it can be named.
    #[test]
    fn only_the_loopback_is_a_default_target_and_a_non_address_is_none() {
        assert!(TunnelTarget::loopback("127.0.0.1", 80).is_some());
        assert!(TunnelTarget::loopback("::1", 80).is_some());
        assert!(TunnelTarget::loopback("LocalHost", 80).is_some());
        for host in ["10.0.0.5", "example.com", "192.168.1.1"] {
            assert!(
                TunnelTarget::loopback(host, 80).is_none(),
                "{host} was treated as the host's own machine"
            );
            // Still nameable by hand: the host may decide, one at a time.
            assert!(TunnelTarget::named(host, 80).is_some());
        }
        for (host, port) in [
            ("", 80u16),
            ("127.0.0.1", 0),
            ("127.0.0.1/../x", 80),
            ("with space", 80),
            ("with\ttab", 80),
        ] {
            assert!(
                TunnelTarget::named(host, port).is_none(),
                "{host}:{port} was accepted as an address"
            );
        }
        assert!(
            TunnelTarget::named(&"a".repeat(crate::constants::TUNNEL_HOST_MAX_BYTES + 1), 80)
                .is_none()
        );
    }

    #[test]
    fn every_independent_grant_can_be_turned_on_and_off() {
        // A view-only session starts most grants off, but `secure_desktop` on
        // (ADR 0056), so "moving one leaves the others where they were" is
        // measured against the role's own defaults, not against all-off.
        let base = Grants::from_role(Role::ViewOnly);
        for which in ALL_INDEPENDENT {
            let mut manager = SessionManager::new();
            manager.grant(peer(1), Role::ViewOnly).unwrap();

            // Drive `which` to the opposite of its default and back, so every
            // grant is exercised in both directions regardless of where it
            // starts.
            let default = base.get(which);
            let event = manager.set_grant(peer(1), which, !default).unwrap();
            assert_eq!(
                event,
                AuditEvent::GrantChanged {
                    grant: which,
                    enabled: !default
                }
            );
            assert_eq!(manager.grants(&peer(1)).unwrap().get(which), !default);
            // One grant moving leaves the other five at their defaults.
            for other in ALL_INDEPENDENT.into_iter().filter(|o| *o != which) {
                assert_eq!(
                    manager.grants(&peer(1)).unwrap().get(other),
                    base.get(other)
                );
            }

            manager.set_grant(peer(1), which, default).unwrap();
            assert_eq!(manager.grants(&peer(1)).unwrap().get(which), default);
        }
    }

    #[test]
    fn a_grant_never_reaches_view_or_input() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        for which in ALL_INDEPENDENT {
            manager.set_grant(peer(1), which, true).unwrap();
        }
        let grants = manager.grants(&peer(1)).unwrap();
        assert!(grants.view);
        assert!(!grants.input);
        assert!(matches!(
            manager.authorize_input(&peer(1), &key_event()),
            Err(CoreError::NotPermitted)
        ));
    }

    #[test]
    fn only_an_active_session_takes_a_grant() {
        let mut manager = SessionManager::new();
        // Unknown peer: nothing to widen.
        assert!(matches!(
            manager.set_grant(peer(1), IndependentGrant::FileTransfer, true),
            Err(CoreError::UnknownPeer)
        ));

        // Pending consent is not a session yet.
        manager.request_consent_as(peer(1), Role::ViewOnly).unwrap();
        assert!(matches!(
            manager.set_grant(peer(1), IndependentGrant::FileTransfer, true),
            Err(CoreError::UnknownPeer)
        ));

        // Inside the reconnect window the picture is not on screen; a grant
        // made here would land on a session nobody is watching.
        manager.grant(peer(1), Role::ViewOnly).unwrap();
        manager.on_disconnect(peer(1)).unwrap();
        assert!(matches!(
            manager.set_grant(peer(1), IndependentGrant::FileTransfer, true),
            Err(CoreError::NotPermitted)
        ));

        // Ended: revoke removed the session outright.
        manager.revoke(peer(1)).unwrap();
        assert!(matches!(
            manager.set_grant(peer(1), IndependentGrant::FileTransfer, true),
            Err(CoreError::UnknownPeer)
        ));
    }

    #[test]
    fn revoke_drops_independent_grants_and_a_new_grant_does_not_restore_them() {
        let mut manager = SessionManager::new();
        manager.grant(peer(1), Role::FullControl).unwrap();
        manager
            .set_grant(peer(1), IndependentGrant::FileTransfer, true)
            .unwrap();
        manager
            .set_grant(peer(1), IndependentGrant::Recording, true)
            .unwrap();

        manager.revoke(peer(1)).unwrap();
        assert_eq!(manager.grants(&peer(1)), None);

        manager.grant(peer(1), Role::FullControl).unwrap();
        assert_eq!(
            manager.grants(&peer(1)),
            Some(Grants::from_role(Role::FullControl))
        );
    }

    proptest! {
        /// No sequence of `set_grant` can reach `view` or `input`: those two
        /// follow the role, and this is the property the split of §8.2 into a
        /// role plus independent grants exists to hold.
        #[test]
        fn set_grant_never_moves_view_or_input(
            role_index in 0usize..3,
            steps in prop::collection::vec((0usize..ALL_INDEPENDENT.len(), any::<bool>()), 0..24),
        ) {
            let role = [Role::ViewOnly, Role::ControlLimited, Role::FullControl][role_index];
            let mut manager = SessionManager::new();
            manager.grant(peer(1), role).unwrap();
            let expected = Grants::from_role(role);

            for (which, allowed) in steps {
                manager.set_grant(peer(1), ALL_INDEPENDENT[which], allowed).unwrap();
                let grants = manager.grants(&peer(1)).unwrap();
                prop_assert_eq!(grants.view, expected.view);
                prop_assert_eq!(grants.input, expected.input);
            }
        }

        /// Only the edges drawn in §8.1 are accepted, in both directions of the
        /// pair, and every state may end.
        #[test]
        fn transitions_match_the_state_machine(
            from in 0usize..ALL_STATES.len(),
            to in 0usize..ALL_STATES.len(),
        ) {
            let from = ALL_STATES[from];
            let to = ALL_STATES[to];
            let allowed = SessionManager::check_transition(from, to).is_ok();
            // Spelled out edge by edge on purpose: the point of the test is to
            // restate §8.1 independently of how `check_transition` groups them.
            #[allow(clippy::unnested_or_patterns, reason = "mirrors the §8.1 table")]
            let expected = matches!(
                (from, to),
                (SessionState::Idle, SessionState::Invited)
                    | (SessionState::Invited, SessionState::Connecting)
                    | (SessionState::Connecting, SessionState::Authenticating)
                    | (SessionState::Authenticating, SessionState::AwaitingConsent)
                    | (SessionState::AwaitingConsent, SessionState::Active)
                    | (SessionState::Active, SessionState::Reconnecting)
                    | (SessionState::Reconnecting, SessionState::Active)
            ) || (to == SessionState::Ended && from != SessionState::Ended);
            prop_assert_eq!(allowed, expected);
        }

        /// `Ended` is terminal and no state may loop back into itself.
        #[test]
        fn ended_is_terminal_and_no_self_loops(index in 0usize..ALL_STATES.len()) {
            let state = ALL_STATES[index];
            prop_assert!(SessionManager::check_transition(SessionState::Ended, state).is_err());
            prop_assert!(SessionManager::check_transition(state, state).is_err());
        }
    }
}
