//! A monitor that exists only in software, on both sides of a session
//! (ADR 0197). How one is made is `lumepeer_media::capture`'s business; here
//! is who may have one, for how long, and who is told.

use std::time::Duration;

use lumepeer_core::constants::{
    MAX_STREAM_PIXELS, VIRTUAL_DISPLAY_CHECK_MS, VIRTUAL_DISPLAY_MAX_REFRESH_HZ,
    VIRTUAL_DISPLAY_MAX_SCALE_PERCENT, VIRTUAL_DISPLAY_MIN_PX, VIRTUAL_DISPLAY_START_TIMEOUT_SECS,
};
use lumepeer_core::protocol::{
    MessageKind, VirtualDisplayStatus as Status, VirtualDisplayUnavailableReason as Reason,
};
use lumepeer_core::session::SessionState;
use lumepeer_core::{CoreError, NodeId};
use lumepeer_media::capture::{VirtualDisplaySpec, VirtualDisplayState};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::{Actor, ActorCommand, ActorError, ActorEvent, ActorHandle};
use crate::view::lock_capture;

/// First `PROTOCOL_MINOR` that carries the three virtual display messages.
///
/// Read in both directions: a peer below it would take any of them for
/// malformed and close the connection (§9.1).
const VIRTUAL_DISPLAY_MINOR: u16 = 27;

/// Host side: the one virtual display this host can have.
#[derive(Debug)]
pub(super) struct HostVirtualDisplay {
    /// The display there is, or is about to be.
    made: Option<Made>,
    /// Counts what was asked of the display, so that a check armed for an
    /// earlier request does nothing.
    generation: u64,
    /// How the last display asked for at this computer went, for the command
    /// line that asked.
    local: Status,
}

impl Default for HostVirtualDisplay {
    fn default() -> Self {
        Self {
            made: None,
            generation: 0,
            local: Status::Offered,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Made {
    /// The guest it goes with; `None` for one made at this computer, which
    /// stays until it is taken away there.
    owner: Option<NodeId>,
    /// [`Status::Starting`] or [`Status::Ready`].
    status: Status,
    /// When to stop waiting for the system.
    deadline: Instant,
}

/// What this module is asked through [`ActorHandle`].
#[derive(Debug)]
pub(super) enum VirtualDisplayCommand {
    /// Guest side: how the host's virtual display stands.
    Status {
        label: String,
        reply: oneshot::Sender<Result<Option<Status>, ActorError>>,
    },
    /// Guest side: ask the host for one, or for another size of it.
    Request {
        label: String,
        spec: VirtualDisplaySpec,
        reply: oneshot::Sender<Result<(), ActorError>>,
    },
    /// Guest side: ask the host to take it away.
    Remove {
        label: String,
        reply: oneshot::Sender<Result<(), ActorError>>,
    },
    /// Host side: make one here, whoever connects later.
    LocalAdd {
        spec: VirtualDisplaySpec,
        reply: oneshot::Sender<Result<Status, ActorError>>,
    },
    /// Host side: how the one asked for here stands.
    LocalStatus {
        reply: oneshot::Sender<Result<Status, ActorError>>,
    },
    /// Host side: take this computer's virtual display away, whoever made it.
    LocalRemove {
        reply: oneshot::Sender<Result<bool, ActorError>>,
    },
}

impl ActorHandle {
    async fn ask_virtual_display<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, ActorError>>) -> VirtualDisplayCommand,
    ) -> Result<T, ActorError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(ActorCommand::VirtualDisplay(command(reply)))
            .await
            .map_err(|_| ActorError::ChannelClosed)?;
        answer.await.map_err(|_| ActorError::ChannelClosed)?
    }

    /// Guest side: how the watched host's virtual display stands, as it last
    /// said; `None` from a host that has never said, being too old to
    /// (ADR 0197).
    ///
    /// # Errors
    /// [`ActorError::UnknownPeer`] when this node is not watching `label`;
    /// [`ActorError::ChannelClosed`] if the actor is gone.
    pub async fn host_virtual_display(&self, label: String) -> Result<Option<Status>, ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::Status { label, reply })
            .await
    }

    /// Guest side: asks the watched host for a virtual display of this size,
    /// or for the one it made this guest to become this size (ADR 0197).
    ///
    /// # Errors
    /// [`ActorError::UnknownPeer`] when this node is not watching `label`;
    /// [`ActorError::Core`] for a size no host may be asked for;
    /// [`ActorError::Unsupported`] towards a host too old to have one;
    /// [`ActorError::ChannelClosed`] if the actor is gone.
    pub async fn host_virtual_display_request(
        &self,
        label: String,
        spec: VirtualDisplaySpec,
    ) -> Result<(), ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::Request { label, spec, reply })
            .await
    }

    /// Guest side: asks the watched host to take this guest's virtual display
    /// away (ADR 0197).
    ///
    /// # Errors
    /// As [`Self::host_virtual_display_request`].
    pub async fn host_virtual_display_remove(&self, label: String) -> Result<(), ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::Remove { label, reply })
            .await
    }

    /// Host side: makes a virtual display on this computer that stays until
    /// [`Self::virtual_display_remove`] or until the application ends
    /// (ADR 0197). [`Self::virtual_display_status`] says how it went.
    ///
    /// # Errors
    /// [`ActorError::NotTheHost`] when another process hosts this computer;
    /// [`ActorError::Core`] for a size out of range;
    /// [`ActorError::ChannelClosed`] if the actor is gone.
    pub async fn virtual_display_add(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<Status, ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::LocalAdd { spec, reply })
            .await
    }

    /// Host side: how the display [`Self::virtual_display_add`] asked for
    /// stands.
    ///
    /// # Errors
    /// [`ActorError::NotTheHost`] when another process hosts this computer;
    /// [`ActorError::ChannelClosed`] if the actor is gone.
    pub async fn virtual_display_status(&self) -> Result<Status, ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::LocalStatus { reply })
            .await
    }

    /// Host side: takes this computer's virtual display away, a guest's too.
    /// Whether there was one.
    ///
    /// # Errors
    /// As [`Self::virtual_display_status`].
    pub async fn virtual_display_remove(&self) -> Result<bool, ActorError> {
        self.ask_virtual_display(|reply| VirtualDisplayCommand::LocalRemove { reply })
            .await
    }
}

/// Whether `MessageEnvelope::check_limits` lets a host be asked for `spec`.
const fn in_range(spec: VirtualDisplaySpec) -> bool {
    spec.width >= VIRTUAL_DISPLAY_MIN_PX
        && spec.height >= VIRTUAL_DISPLAY_MIN_PX
        && (spec.width as usize).saturating_mul(spec.height as usize) <= MAX_STREAM_PIXELS
        && spec.scale_percent >= 100
        && spec.scale_percent <= VIRTUAL_DISPLAY_MAX_SCALE_PERCENT
        && spec.refresh_hz >= 1
        && spec.refresh_hz <= VIRTUAL_DISPLAY_MAX_REFRESH_HZ
}

const fn request_of(spec: VirtualDisplaySpec) -> MessageKind {
    MessageKind::VirtualDisplayRequest {
        width: spec.width,
        height: spec.height,
        scale_percent: spec.scale_percent,
        refresh_hz: spec.refresh_hz,
    }
}

impl Actor {
    pub(super) fn on_virtual_display_command(&mut self, command: VirtualDisplayCommand) {
        match command {
            VirtualDisplayCommand::Status { label, reply } => {
                let _ = reply.send(self.resolve(&label).and_then(|peer| {
                    let view = self.views.get(&peer).ok_or(ActorError::UnknownPeer)?;
                    Ok(view.virtual_display)
                }));
            }
            VirtualDisplayCommand::Request { label, spec, reply } => {
                let _ = reply.send(self.ask_host_for_display(&label, Some(spec)));
            }
            VirtualDisplayCommand::Remove { label, reply } => {
                let _ = reply.send(self.ask_host_for_display(&label, None));
            }
            VirtualDisplayCommand::LocalAdd { spec, reply } => {
                let _ = reply.send(self.add_local_display(spec));
            }
            VirtualDisplayCommand::LocalStatus { reply } => {
                let _ = reply.send(if self.hosting {
                    Ok(self.virtual_display.local)
                } else {
                    Err(ActorError::NotTheHost)
                });
            }
            VirtualDisplayCommand::LocalRemove { reply } => {
                let _ = reply.send(if self.hosting {
                    self.virtual_display.local = Status::Offered;
                    Ok(self.take_display_away())
                } else {
                    Err(ActorError::NotTheHost)
                });
            }
        }
    }

    // ---- Guest side ----

    /// Sends the request for `spec`, or for no display at all, and remembers
    /// it for a session that comes back (ADR 0144).
    fn ask_host_for_display(
        &mut self,
        label: &str,
        spec: Option<VirtualDisplaySpec>,
    ) -> Result<(), ActorError> {
        let peer = self.resolve(label)?;
        if !self.views.contains_key(&peer) {
            return Err(ActorError::UnknownPeer);
        }
        if spec.is_some_and(|spec| !in_range(spec)) {
            return Err(ActorError::Core(CoreError::Malformed));
        }
        if !self.speaks_virtual_display(&peer) {
            return Err(ActorError::Unsupported);
        }
        if let Some(view) = self.views.get_mut(&peer) {
            view.asked.virtual_display = spec;
            if spec.is_some() {
                // Until the host answers: a window polling for the outcome
                // must not read the one before.
                view.virtual_display = Some(Status::Starting);
            }
        }
        self.send_to(
            &peer,
            spec.map_or(MessageKind::VirtualDisplayRemove, request_of),
        );
        Ok(())
    }

    /// Asks again for the display of a session that came back: the host took
    /// it away with the old one.
    pub(super) fn repeat_display_request(&mut self, peer: NodeId, spec: VirtualDisplaySpec) {
        if self.speaks_virtual_display(&peer) {
            self.send_to(&peer, request_of(spec));
        }
    }

    pub(super) fn on_virtual_display_status(&mut self, peer: NodeId, status: Status) {
        if let Some(view) = self.views.get_mut(&peer) {
            view.virtual_display = Some(status);
            if matches!(status, Status::Unavailable(_)) {
                // A host that said no, or the person at it, is not asked
                // again by a reconnect.
                view.asked.virtual_display = None;
            }
        }
    }

    // ---- Host side ----

    fn speaks_virtual_display(&self, peer: &NodeId) -> bool {
        self.connections
            .get(peer)
            .is_some_and(|connection| connection.peer_minor >= VIRTUAL_DISPLAY_MINOR)
    }

    fn may_have_display(&self, peer: &NodeId) -> bool {
        self.connections.contains_key(peer)
            && self.sessions.state(peer) == SessionState::Active
            && self
                .sessions
                .grants(peer)
                .is_some_and(|grants| grants.virtual_display)
    }

    /// What `peer` is to be told about the display as things are now.
    fn display_status_for(&self, peer: &NodeId) -> Status {
        if !self.may_have_display(peer) {
            return Status::Unavailable(Reason::NotGranted);
        }
        match self.virtual_display.made {
            Some(made) if made.owner == Some(*peer) => made.status,
            Some(_) => Status::Unavailable(Reason::InUse),
            None if lock_capture(&self.capture).virtual_display_supported() => Status::Offered,
            None => Status::Unavailable(Reason::PlatformUnsupported),
        }
    }

    /// Tells `peer` how the virtual display stands, with the grant that made
    /// it a viewer and whenever that grant moves. A guest that no longer
    /// holds the grant loses its display here, not only its next request.
    pub(super) fn announce_virtual_display(&mut self, peer: NodeId) {
        if !self.may_have_display(&peer) {
            self.drop_display_of(peer);
        }
        let status = self.display_status_for(&peer);
        self.tell_display_status(peer, status);
    }

    fn tell_display_status(&mut self, peer: NodeId, status: Status) {
        if self.speaks_virtual_display(&peer) {
            self.send_to(&peer, MessageKind::VirtualDisplayStatus(status));
        }
    }

    /// Every guest that may watch.
    fn viewers(&self) -> Vec<NodeId> {
        self.connections
            .keys()
            .filter(|peer| {
                self.sessions.state(peer) == SessionState::Active
                    && self.sessions.grants(peer).is_some_and(|grants| grants.view)
            })
            .copied()
            .collect()
    }

    /// A guest that came to a computer without a monitor was admitted with
    /// nothing to capture, and so to no picture. Now there is something.
    fn admit_every_viewer(&self) {
        for peer in self.viewers() {
            if let Err(error) = lock_capture(&self.capture).add_viewer(peer) {
                tracing::warn!(peer = %self.label_of(&peer), %error, "still nothing to show");
            }
        }
    }

    /// The set of monitors changed: every guest that watches gets the new
    /// list, and then how the display stands. `answer` is what the guest that
    /// asked is told where that is more than the state it left.
    fn tell_every_viewer(&mut self, answer: Option<(NodeId, Status)>) {
        for peer in self.viewers() {
            self.announce_monitors(peer);
            let status = match answer {
                Some((asked, status)) if asked == peer => status,
                _ => self.display_status_for(&peer),
            };
            self.tell_display_status(peer, status);
        }
    }

    /// A guest asked for a display of its own, or for another size of it.
    ///
    /// The grant is read here and not trusted from an earlier look: one
    /// revoked a moment ago must not be honoured by a message already on its
    /// way (§2.3).
    pub(super) fn on_virtual_display_request(&mut self, peer: NodeId, spec: VirtualDisplaySpec) {
        let tag = self.label_of(&peer);
        let mut status = self.display_status_for(&peer);
        if matches!(status, Status::Unavailable(_)) {
            tracing::warn!(peer = %tag, ?status, "virtual display request refused");
        } else {
            tracing::info!(peer = %tag, ?spec, "virtual display asked for");
            status = self.make_display(Some(peer), spec);
        }
        self.tell_display_status(peer, status);
    }

    pub(super) fn on_virtual_display_remove(&mut self, peer: NodeId) {
        if !self.drop_display_of(peer) {
            let status = self.display_status_for(&peer);
            self.tell_display_status(peer, status);
        }
    }

    fn add_local_display(&mut self, spec: VirtualDisplaySpec) -> Result<Status, ActorError> {
        if !self.hosting {
            return Err(ActorError::NotTheHost);
        }
        if !in_range(spec) {
            return Err(ActorError::Core(CoreError::Malformed));
        }
        let supported = lock_capture(&self.capture).virtual_display_supported();
        let status = match self.virtual_display.made {
            Some(made) if made.owner.is_some() => Status::Unavailable(Reason::InUse),
            None if !supported => Status::Unavailable(Reason::PlatformUnsupported),
            _ => {
                tracing::info!(?spec, "virtual display asked for at this computer");
                self.make_display(None, spec)
            }
        };
        self.virtual_display.local = status;
        Ok(status)
    }

    /// Asks the system for the display and starts looking for it.
    fn make_display(&mut self, owner: Option<NodeId>, spec: VirtualDisplaySpec) -> Status {
        let asked = lock_capture(&self.capture).add_virtual_display(spec);
        self.virtual_display.generation += 1;
        if let Err(error) = asked {
            tracing::warn!(%error, "no virtual display");
            let refused = Status::Unavailable(Reason::Refused);
            if self.virtual_display.made.take().is_some() {
                self.tell_every_viewer(owner.map(|owner| (owner, refused)));
            }
            return refused;
        }
        self.virtual_display.made = Some(Made {
            owner,
            status: Status::Starting,
            deadline: Instant::now() + Duration::from_secs(VIRTUAL_DISPLAY_START_TIMEOUT_SECS),
        });
        self.arm_display_check();
        Status::Starting
    }

    /// Only the waiting is off the actor loop (ADR 0027); the look itself is
    /// [`Self::on_display_check`].
    fn arm_display_check(&self) {
        let events = self.events_tx.clone();
        let generation = self.virtual_display.generation;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(VIRTUAL_DISPLAY_CHECK_MS)).await;
            let _ = events
                .send(ActorEvent::VirtualDisplayCheck { generation })
                .await;
        });
    }

    pub(super) fn on_display_check(&mut self, generation: u64) {
        if generation != self.virtual_display.generation {
            return;
        }
        let Some(made) = self.virtual_display.made else {
            return;
        };
        let state = lock_capture(&self.capture).virtual_display();
        let status = match state {
            VirtualDisplayState::Ready(monitor) => {
                tracing::info!(?monitor, "the virtual display is there");
                Status::Ready {
                    monitor_id: monitor.id,
                    width: monitor.width,
                    height: monitor.height,
                }
            }
            VirtualDisplayState::Starting if Instant::now() < made.deadline => {
                self.arm_display_check();
                return;
            }
            other => {
                tracing::warn!(state = ?other, "the virtual display never came");
                lock_capture(&self.capture).remove_virtual_display();
                Status::Unavailable(Reason::Refused)
            }
        };
        self.virtual_display.made =
            matches!(status, Status::Ready { .. }).then_some(Made { status, ..made });
        if made.owner.is_none() {
            self.virtual_display.local = status;
        }
        if matches!(status, Status::Ready { .. }) {
            self.admit_every_viewer();
        }
        self.tell_every_viewer(made.owner.map(|owner| (owner, status)));
    }

    /// Takes the display away if it is `peer`'s. Whether it was.
    pub(super) fn drop_display_of(&mut self, peer: NodeId) -> bool {
        self.virtual_display
            .made
            .is_some_and(|made| made.owner == Some(peer))
            && self.take_display_away()
    }

    /// Takes the display away, whoever's it is, and tells everybody who is
    /// watching. Whether there was one.
    fn take_display_away(&mut self) -> bool {
        if self.virtual_display.made.take().is_none() {
            return false;
        }
        self.virtual_display.generation += 1;
        lock_capture(&self.capture).remove_virtual_display();
        tracing::info!("the virtual display is gone");
        self.tell_every_viewer(None);
        true
    }
}

#[cfg(test)]
#[path = "virtual_display_tests.rs"]
mod tests;
