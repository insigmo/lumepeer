//! How an answer looks: as text for a person, as JSON for a program
//! (ADR 0194).

use std::fmt::Write as _;

use qrcode::render::unicode::Dense1x2;
use qrcode::{EcLevel, QrCode};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::protocol::{Direction, Display, Failure, Invite, Peers, Status};

/// Version of the JSON output. A field may be added under the same number; it
/// goes up when one changes its meaning or goes away.
pub const SCHEMA: u32 = 1;

/// What a command that was carried out has to say.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// For a person; may be several lines, without the last line break.
    pub text: String,
    /// The fields of the JSON object.
    pub fields: Map<String, Value>,
}

impl Answer {
    /// `text`, with the fields of `data`, which must be a struct.
    #[must_use]
    pub fn new(text: impl Into<String>, data: &impl Serialize) -> Self {
        let fields = match serde_json::to_value(data) {
            Ok(Value::Object(fields)) => fields,
            _ => Map::new(),
        };
        Self {
            text: text.into(),
            fields,
        }
    }
}

/// The one JSON object a command prints.
#[must_use]
pub fn json(command: &str, outcome: &Result<Answer, Failure>) -> String {
    let mut object = Map::new();
    object.insert("schema".to_owned(), json!(SCHEMA));
    object.insert("ok".to_owned(), json!(outcome.is_ok()));
    object.insert("command".to_owned(), json!(command));
    match outcome {
        Ok(answer) => object.extend(answer.fields.clone()),
        Err(failure) => {
            object.insert(
                "error".to_owned(),
                json!({ "code": failure.code, "message": failure.message }),
            );
        }
    }
    Value::Object(object).to_string()
}

/// The exit code of a failure, as `--help` lists them.
#[must_use]
pub fn exit_code(failure: &Failure) -> u8 {
    match failure.code.as_str() {
        "USAGE" | "BAD_TICKET" | "UNKNOWN_PEER" | "AMBIGUOUS_NAME" => 2,
        "NOT_RUNNING" => 3,
        "REFUSED"
        | "DISPLAY_REFUSED"
        | "DISPLAY_IN_USE"
        | "DENIED"
        | "REJECTED"
        | "FREE_LIMIT_HOST"
        | "WINDOW_NOT_ALLOWED"
        | "HOST_SERVICE_REFUSED" => 4,
        "DIAL_FAILED" | "LAN_UNREACHABLE" | "OFFLINE" | "TRANSPORT_LOST" | "WAKE_NOT_SENT"
        | "STILL_ASLEEP" => 5,
        "NOBODY_ANSWERED" | "CONNECT_UNDER_WAY" => 6,
        _ => 1,
    }
}

/// A computer in a sentence: its name, and its id where names repeat.
fn called<'a>(name: Option<&'a str>, id: &'a str) -> &'a str {
    name.unwrap_or(id)
}

/// `status`.
#[must_use]
pub fn status(status: &Status) -> Answer {
    let mut text = format!("Lumepeer {}", status.version);
    if let Some(device) = &status.device {
        let _ = write!(text, " on {device}");
    }
    text.push_str(match (status.online, status.lan_only) {
        (true, false) => "\nReachable: yes",
        (true, true) => "\nReachable: from the local network and VPNs only",
        (false, false) => "\nReachable: directly at most, no relay answers yet",
        (false, true) => "\nReachable: no, this computer is on no network",
    });
    if status.hosted_by_service {
        text.push_str("\nHosted by the system service, also with the window closed");
    }
    if status.sessions.is_empty() {
        text.push_str("\nSessions: none");
    }
    for session in &status.sessions {
        let name = called(session.name.as_deref(), &session.id);
        let _ = match (session.direction, session.state == "pending") {
            (Direction::Incoming, false) => write!(text, "\nSession: {name} is connected here"),
            (Direction::Incoming, true) => write!(
                text,
                "\nSession: {name} wants to connect and waits for an answer on this screen"
            ),
            (Direction::Outgoing, false) => write!(text, "\nSession: connected to {name}"),
            (Direction::Outgoing, true) => {
                write!(
                    text,
                    "\nSession: waiting for {name} to let this computer in"
                )
            }
        };
        if let Some(path) = &session.path {
            let _ = write!(text, ", path: {path}");
        }
        if let Some(rtt) = session.rtt_ms {
            let _ = write!(text, ", {rtt} ms");
        }
    }
    Answer::new(text, status)
}

/// `invite`, with the QR code of its link when `qr` is set. `colour` is for a
/// terminal, where the code has to be dark on light whatever the theme.
///
/// # Errors
/// When the link does not fit a QR code, which no link Lumepeer issues does.
pub fn invite(invite: &Invite, qr: bool, colour: bool, now: u64) -> Result<Answer, Failure> {
    let left = duration(invite.expires_at.saturating_sub(now));
    let mut text = format!(
        "{}\n\nCode: {}\n\nValid for {left}. Whoever has it can ask to connect to this computer.",
        invite.link, invite.code
    );
    let mut fields = Answer::new("", invite).fields;
    if qr {
        let drawn = draw(&invite.link)
            .ok_or_else(|| Failure::new("INTERNAL", "the link does not fit a QR code"))?;
        let shown = if colour {
            // Per line, or a terminal colours the rest of its width too.
            drawn
                .lines()
                .map(|line| format!("\x1b[97;40m{line}\x1b[0m"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            drawn.clone()
        };
        text = format!("{shown}\n\n{text}");
        fields.insert("qr".to_owned(), Value::String(drawn));
    }
    Ok(Answer { text, fields })
}

/// `link` as a QR code in half blocks, light modules filled in, as light on a
/// dark terminal. Level L, like the one in the window (ADR 0192).
fn draw(link: &str) -> Option<String> {
    let code = QrCode::with_error_correction_level(link, EcLevel::L).ok()?;
    Some(
        code.render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .build(),
    )
}

/// `peers`.
#[must_use]
pub fn peers(peers: &Peers, now: u64) -> Answer {
    let mut lines = Vec::new();
    for peer in &peers.peers {
        let mut line = called(peer.name.as_deref(), &peer.id).to_owned();
        if let Some(os) = &peer.os {
            let _ = write!(line, " ({os})");
        }
        line.push_str(match peer.online {
            Some(true) => ", online",
            Some(false) => ", does not answer",
            None => "",
        });
        let _ = write!(
            line,
            ", last session {} ago",
            duration(now.saturating_sub(peer.last_seen_at))
        );
        if peer.can_wake {
            line.push_str(", can be woken");
        }
        let _ = write!(line, ", id {}", peer.id);
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push("No saved computers.".to_owned());
    }
    Answer::new(lines.join("\n"), peers)
}

/// `display add`, once the screen is there.
#[must_use]
pub fn display(display: &Display) -> Answer {
    let mut text = "The extra screen is there".to_owned();
    if let (Some(width), Some(height)) = (display.width, display.height) {
        let _ = write!(text, ": {width}x{height}");
    }
    if let Some(monitor) = display.monitor {
        let _ = write!(text, ", screen {monitor}");
    }
    text.push('.');
    Answer::new(text, display)
}

/// A length of time, to its largest unit.
fn duration(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "less than a minute".to_owned(),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_of_time_reads_naturally() {
        for (seconds, text) in [
            (0, "less than a minute"),
            (60, "1 minute"),
            (7_199, "1 hour"),
            (7_200, "2 hours"),
            (86_400, "1 day"),
            (u64::MAX, "213503982334601 days"),
        ] {
            assert_eq!(duration(seconds), text);
        }
    }

    /// The drawn code is the same picture as the module matrix, inverted for
    /// a dark terminal, with the quiet zone a camera needs around it.
    #[test]
    fn the_code_is_drawn_module_for_module() {
        let link = "https://insigmo.github.io/lumepeer/c#lumepeer1:ABCDEFG";
        let drawn = draw(link).unwrap_or_default();
        let rows: Vec<Vec<bool>> = drawn
            .lines()
            .flat_map(|line| {
                let half = |filled: [char; 2]| {
                    line.chars()
                        .map(|block| filled.contains(&block))
                        .collect::<Vec<_>>()
                };
                [
                    half(['\u{2588}', '\u{2580}']),
                    half(['\u{2588}', '\u{2584}']),
                ]
            })
            .collect();
        let code = QrCode::with_error_correction_level(link, EcLevel::L);
        let Ok(code) = code else {
            panic!("the link does not fit")
        };
        let quiet = 4;
        let width = code.width();
        assert_eq!(rows.first().map(Vec::len), Some(width + 2 * quiet));
        for y in 0..width {
            for x in 0..width {
                let dark = code[(x, y)] == qrcode::Color::Dark;
                assert_eq!(rows[y + quiet][x + quiet], !dark, "module {x},{y}");
            }
        }
        assert!(rows[..quiet].iter().flatten().all(|light| *light));
    }
}
