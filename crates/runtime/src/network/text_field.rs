//! Telling a phone that its click landed in a text field, so that it brings up
//! its own keyboard (ADR 0211). How that is told on this desktop is
//! `lumepeer_media::capture`'s business; here is whose clicks are looked after.

use std::collections::HashSet;
use std::time::Duration;

use lumepeer_core::NodeId;
use lumepeer_core::constants::TEXT_FIELD_LOOKS_MS;
use lumepeer_core::protocol::{
    InputDetail, InputEventPayload, MessageKind, POINTER_BUTTON_LOGICAL_BASE,
};

use super::{Actor, ActorEvent};

/// Host side: the guests that asked to be told, and the click being looked
/// after.
#[derive(Debug, Default)]
pub(super) struct TextFields {
    asked: HashSet<NodeId>,
    /// Counts the clicks, so that the answer to an earlier one is dropped.
    look: u64,
}

impl TextFields {
    pub(super) fn asked_by(&mut self, peer: NodeId, asked: bool) {
        if asked {
            self.asked.insert(peer);
        } else {
            self.asked.remove(&peer);
        }
    }
}

/// Stands in for this desktop in the tests: what has the focus on a build
/// machine is nobody's test data.
#[cfg(test)]
#[expect(clippy::unnecessary_wraps, reason = "the shape of the real one")]
fn text_field_focused() -> Option<bool> {
    Some(true)
}

#[cfg(not(test))]
use lumepeer_media::capture::text_field_focused;

impl Actor {
    /// Host side: looks what `event` left the focus in, if it ended a click of
    /// a guest that asked to be told.
    ///
    /// Only a guest whose input is performed learns anything, and only one bit:
    /// it can see the field in its picture already.
    pub(super) fn look_for_text_field(&mut self, peer: NodeId, event: &InputEventPayload) {
        if event.logical != POINTER_BUTTON_LOGICAL_BASE
            || event.detail != InputDetail::Release
            || !self.text_fields.asked.contains(&peer)
            || self.sessions.authorize_input(&peer, event).is_err()
        {
            return;
        }
        // The question is put to this process's own desktop, and the click
        // landed on another.
        if self.windows.on_secure_desktop()
            || self
                .media
                .get(&peer)
                .is_some_and(|session| session.control.secure_desktop_blocked())
        {
            return;
        }
        self.text_fields.look = self.text_fields.look.wrapping_add(1);
        let look = self.text_fields.look;
        let events = self.events_tx.clone();
        tokio::spawn(async move {
            let mut seen = None;
            for wait in TEXT_FIELD_LOOKS_MS {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                seen = tokio::task::spawn_blocking(text_field_focused)
                    .await
                    .ok()
                    .flatten();
                if seen != Some(false) {
                    break;
                }
            }
            if let Some(focused) = seen {
                let _ = events
                    .send(ActorEvent::TextFieldSeen {
                        peer,
                        look,
                        focused,
                    })
                    .await;
            }
        });
    }

    pub(super) fn on_text_field_seen(&mut self, peer: NodeId, look: u64, focused: bool) {
        // A session that ended meanwhile, or lost its input, is told nothing.
        if look == self.text_fields.look
            && self.text_fields.asked.contains(&peer)
            && self.sessions.grants(&peer).is_some_and(|g| g.input)
        {
            self.send_to(&peer, MessageKind::TextField { focused });
        }
    }
}
