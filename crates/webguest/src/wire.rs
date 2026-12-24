//! What the page and the session say to each other, as JSON.

use lumepeer_core::CoreError;
use lumepeer_core::consent::Role;
use lumepeer_core::protocol::{MessageKind, UnattendedRejection};
use lumepeer_guest::session::{End, Event};
use lumepeer_net::NetError;
use serde::Serialize;

/// One [`Event`], as the page reads it.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Said {
    Reached {
        minor: u16,
    },
    Granted {
        role: Role,
    },
    PasswordAsked {
        code_required: bool,
    },
    PasswordRefused {
        reason: UnattendedRejection,
    },
    PasswordWithheld,
    Chat {
        text: String,
    },
    Clipboard {
        text: String,
    },
    FileOffered {
        name: String,
        size: u64,
    },
    FileProgress {
        id: u64,
        incoming: bool,
        moved: u64,
    },
    FileEnded {
        id: u64,
        incoming: bool,
        completed: bool,
    },
    Reconnecting,
    /// Its pixels go beside the JSON: as numbers in it they would be four
    /// times their size and parsed one by one.
    Cursor {
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
    },
    Message {
        message: MessageKind,
    },
    Ended {
        reason: &'static str,
    },
}

/// `event` as JSON, and the bytes that do not belong in JSON.
///
/// # Errors
/// Whatever `serde_json` refuses to write.
pub fn say(event: Event) -> serde_json::Result<(String, Option<Vec<u8>>)> {
    let mut pixels = None;
    let said = match event {
        Event::Reached { minor } => Said::Reached { minor },
        Event::Granted(role) => Said::Granted { role },
        Event::PasswordAsked { code_required } => Said::PasswordAsked { code_required },
        Event::PasswordRefused(reason) => Said::PasswordRefused { reason },
        Event::PasswordWithheld => Said::PasswordWithheld,
        Event::Chat(text) => Said::Chat { text },
        Event::Clipboard(text) => Said::Clipboard { text },
        Event::FileOffered { name, size } => Said::FileOffered { name, size },
        Event::FileProgress { transfer, moved } => Said::FileProgress {
            id: transfer.id,
            incoming: transfer.incoming,
            moved,
        },
        Event::FileEnded {
            transfer,
            completed,
        } => Said::FileEnded {
            id: transfer.id,
            incoming: transfer.incoming,
            completed,
        },
        Event::Reconnecting => Said::Reconnecting,
        Event::Message(MessageKind::CursorShape { shape }) => {
            pixels = Some(shape.rgba);
            Said::Cursor {
                width: shape.width,
                height: shape.height,
                hotspot_x: shape.hotspot_x,
                hotspot_y: shape.hotspot_y,
            }
        }
        Event::Message(message) => Said::Message { message },
        Event::Ended(end) => Said::Ended {
            reason: reason(&end),
        },
    };
    Ok((serde_json::to_string(&said)?, pixels))
}

/// Why a session is over, as the word the page has a sentence for.
const fn reason(end: &End) -> &'static str {
    match end {
        End::Left => "left",
        End::Denied => "denied",
        End::Revoked => "revoked",
        End::Refused(error) => refusal(error),
        End::Lost(_) => "lost",
    }
}

/// The same word for a session that never began.
#[must_use]
pub const fn refusal(error: &NetError) -> &'static str {
    match error {
        NetError::InvalidTicket | NetError::MalformedTicket => "ticket",
        NetError::Framing(CoreError::IncompatibleVersion { .. }) => "version",
        NetError::FreeLimit => "free_limit",
        _ => "refused",
    }
}

/// A message the page wants sent, or `None` if it is not one.
#[must_use]
pub fn message(json: &str) -> Option<MessageKind> {
    serde_json::from_str(json).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lumepeer_core::protocol::{CursorShapeData, Direction};
    use lumepeer_guest::files::Transfer;
    use serde_json::{Value, json};

    use super::*;

    /// The messages the page's own tests are written against. A field renamed
    /// in the protocol fails here rather than in somebody's browser.
    fn listed(which: &str) -> Vec<Value> {
        let file: Value =
            serde_json::from_str(include_str!("../../../apps/desktop/src/web/messages.json"))
                .unwrap();
        file[which].as_array().unwrap().clone()
    }

    #[test]
    fn every_message_the_page_sends_is_one_a_guest_may_send() {
        for sent in listed("sent") {
            let kind = message(&sent.to_string()).unwrap_or_else(|| panic!("{sent}"));
            assert_ne!(kind.direction(), Some(Direction::HostToGuest), "{sent}");
            assert_eq!(serde_json::to_value(&kind).unwrap(), sent);
        }
    }

    #[test]
    fn every_message_the_page_reads_looks_the_way_it_expects() {
        for received in listed("received") {
            let kind = message(&received.to_string()).unwrap_or_else(|| panic!("{received}"));
            let (said, bytes) = say(Event::Message(kind)).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&said).unwrap(),
                json!({ "type": "message", "message": received })
            );
            assert!(bytes.is_none());
        }
    }

    #[test]
    fn events_carry_the_names_the_page_reads() {
        let transfer = Transfer {
            id: 3,
            incoming: true,
        };
        for (event, expected) in [
            (
                Event::Granted(Role::FullControl),
                json!({ "type": "granted", "role": "FullControl" }),
            ),
            (
                Event::PasswordRefused(UnattendedRejection::LockedOut { remaining_secs: 9 }),
                json!({
                    "type": "password_refused",
                    "reason": { "LockedOut": { "remaining_secs": 9 } }
                }),
            ),
            (
                Event::FileEnded {
                    transfer,
                    completed: true,
                },
                json!({ "type": "file_ended", "id": 3, "incoming": true, "completed": true }),
            ),
            (
                Event::Ended(End::Refused(NetError::InvalidTicket)),
                json!({ "type": "ended", "reason": "ticket" }),
            ),
            (
                Event::Ended(End::Lost(NetError::Offline)),
                json!({ "type": "ended", "reason": "lost" }),
            ),
        ] {
            let (said, _) = say(event).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&said).unwrap(), expected);
        }
    }

    #[test]
    fn a_cursor_travels_with_its_pixels_beside_it() {
        let shape = CursorShapeData {
            width: 1,
            height: 1,
            hotspot_x: 0,
            hotspot_y: 0,
            rgba: vec![1, 2, 3, 4],
        };
        let (said, bytes) = say(Event::Message(MessageKind::CursorShape { shape })).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&said).unwrap(),
            json!({ "type": "cursor", "width": 1, "height": 1, "hotspot_x": 0, "hotspot_y": 0 })
        );
        assert_eq!(bytes, Some(vec![1, 2, 3, 4]));
    }
}
