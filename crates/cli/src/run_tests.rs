#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a failed assumption must fail the test"
)]

use std::cell::RefCell;
use std::collections::VecDeque;

use serde_json::Value;

use super::*;
use crate::output::{exit_code, json};
use crate::protocol::{
    Check, Direction, Display, DisplayRemoved, Invite, Peers, Session, Status, Stopped,
    UNSUPPORTED, Wake,
};

/// An application that gives the answers it was told to, in order, and notes
/// what it was asked. The last answer repeats.
struct Scripted {
    answers: RefCell<VecDeque<Result<Reply, AskError>>>,
    asked: RefCell<Vec<Request>>,
    waited: RefCell<Duration>,
}

impl Scripted {
    fn new(answers: impl IntoIterator<Item = Result<Reply, AskError>>) -> Self {
        Self {
            answers: RefCell::new(answers.into_iter().collect()),
            asked: RefCell::default(),
            waited: RefCell::default(),
        }
    }

    fn run(&self, line: &[&str]) -> Result<Answer, Failure> {
        let command = crate::args::parse(line.iter().map(|word| (*word).to_owned())).unwrap();
        run(&command, self, false)
    }
}

impl Application for Scripted {
    fn ask(&self, request: &Request) -> Result<Reply, AskError> {
        self.asked.borrow_mut().push(request.clone());
        let mut answers = self.answers.borrow_mut();
        if answers.len() > 1 {
            answers.pop_front().unwrap()
        } else {
            answers.front().cloned().unwrap()
        }
    }

    fn pause(&self, time: Duration) {
        *self.waited.borrow_mut() += time;
    }

    fn progress(&self, _: &str) {}
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "stands among answers that do fail"
)]
fn phase(phase: &str, code: Option<&str>) -> Result<Reply, AskError> {
    Ok(Reply::Connect(ConnectState {
        phase: phase.to_owned(),
        code: code.map(str::to_owned),
    }))
}

fn peer(id: &str, name: &str, can_wake: bool) -> Peer {
    Peer {
        id: id.to_owned(),
        name: Some(name.to_owned()),
        os: Some("windows".to_owned()),
        online: Some(false),
        last_seen_at: 1_700_000_000,
        can_wake,
    }
}

fn peers() -> Reply {
    Reply::Peers(Peers {
        peers: vec![
            peer("peer-1", "Beta", true),
            peer("peer-2", "laptop", false),
            peer("peer-3", "twin", true),
            peer("peer-4", "Twin", true),
        ],
    })
}

/// What `--json` prints, as a value.
fn printed(command: &str, outcome: &Result<Answer, Failure>) -> Value {
    serde_json::from_str(&json(command, outcome)).unwrap()
}

/// The schema of ADR 0194, field by field: a change that breaks a program
/// reading it breaks this test first.
#[test]
fn the_json_of_every_command_keeps_its_schema() {
    let status = Status {
        version: "1.2.3".to_owned(),
        device: Some("desk".to_owned()),
        online: true,
        lan_only: false,
        hosted_by_service: true,
        sessions: vec![Session {
            id: "peer-1".to_owned(),
            name: Some("Beta".to_owned()),
            direction: Direction::Outgoing,
            state: "active".to_owned(),
            path: Some("direct".to_owned()),
            rtt_ms: Some(12),
        }],
    };
    assert_eq!(
        printed(
            "status",
            &Scripted::new([Ok(Reply::Status(status))]).run(&["status"])
        ),
        json!({
            "schema": 1, "ok": true, "command": "status",
            "version": "1.2.3", "device": "desk", "online": true,
            "lan_only": false, "hosted_by_service": true,
            "sessions": [{
                "id": "peer-1", "name": "Beta", "direction": "outgoing",
                "state": "active", "path": "direct", "rtt_ms": 12,
            }],
        })
    );
    let invite = Invite {
        code: "lumepeer1:A".to_owned(),
        link: "https://insigmo.github.io/lumepeer/c#lumepeer1:A".to_owned(),
        expires_at: 1_800_000_000,
    };
    let app = Scripted::new([Ok(Reply::Invite(invite))]);
    let mut with_qr = printed("invite", &app.run(&["invite", "--qr", "--renew"]));
    assert_eq!(*app.asked.borrow(), [Request::Invite { renew: true }]);
    let qr = with_qr.as_object_mut().unwrap().remove("qr").unwrap();
    assert!(qr.as_str().unwrap().contains('\u{2588}'));
    let plain = printed("invite", &app.run(&["invite"]));
    assert_eq!(with_qr, plain, "--qr adds one field");
    assert_eq!(
        plain,
        json!({
            "schema": 1, "ok": true, "command": "invite",
            "code": "lumepeer1:A",
            "link": "https://insigmo.github.io/lumepeer/c#lumepeer1:A",
            "expires_at": 1_800_000_000,
        })
    );
    let listed = printed("peers", &Scripted::new([Ok(peers())]).run(&["peers"]));
    assert_eq!(
        listed["peers"][0],
        json!({
            "id": "peer-1", "name": "Beta", "os": "windows", "online": false,
            "last_seen_at": 1_700_000_000, "can_wake": true,
        })
    );
    let app = Scripted::new([Ok(Reply::Done), phase("connected", None)]);
    assert_eq!(
        printed("connect", &app.run(&["connect", "lumepeer1:A"])),
        json!({ "schema": 1, "ok": true, "command": "connect", "phase": "connected" })
    );
    let sent = Ok(Reply::Wake(Wake { sent: true }));
    let app = Scripted::new([Ok(peers()), sent]);
    assert_eq!(
        printed("wake", &app.run(&["wake", "beta", "--no-wait"])),
        json!({
            "schema": 1, "ok": true, "command": "wake",
            "id": "peer-1", "sent": true, "online": null,
        })
    );
    let stopped = Reply::Stopped(Stopped {
        sessions: 2,
        quitting: false,
    });
    assert_eq!(
        printed("stop", &Scripted::new([Ok(stopped)]).run(&["stop"])),
        json!({
            "schema": 1, "ok": true, "command": "stop",
            "sessions": 2, "quitting": false,
        })
    );
    let app = Scripted::new([Err(AskError::NotRunning)]);
    let mut failed = printed("status", &app.run(&["status"]));
    let message = failed["error"].as_object_mut().unwrap().remove("message");
    assert!(message.is_some_and(|text| text.is_string()));
    assert_eq!(
        failed,
        json!({
            "schema": 1, "ok": false, "command": "status",
            "error": { "code": "NOT_RUNNING" },
        })
    );
}

#[test]
fn the_exit_code_says_what_kind_of_no_it_was() {
    let code = |answers: Vec<Result<Reply, AskError>>, line: &[&str]| {
        let failure = Scripted::new(answers).run(line).unwrap_err();
        exit_code(&failure)
    };
    let connect = |last| code(vec![Ok(Reply::Done), last], &["connect", "x"]);
    assert_eq!(code(vec![Err(AskError::NotRunning)], &["status"]), 3);
    assert_eq!(code(vec![Err(AskError::Refused)], &["status"]), 4);
    assert_eq!(code(vec![Err(AskError::NoAnswer)], &["status"]), 1);
    assert_eq!(connect(phase("denied", None)), 4);
    assert_eq!(connect(phase("failed", Some("REJECTED"))), 4);
    assert_eq!(connect(phase("failed", Some("LAN_UNREACHABLE"))), 5);
    assert_eq!(connect(phase("failed", None)), 5);
    assert_eq!(connect(phase("dialing", None)), 5);
    assert_eq!(connect(phase("awaiting_consent", None)), 6);
    let bad = Reply::Failed(Failure::new("BAD_TICKET", ""));
    assert_eq!(code(vec![Ok(bad)], &["connect", "x"]), 2);
    let old = Reply::Failed(Failure::new(UNSUPPORTED, ""));
    assert_eq!(code(vec![Ok(old)], &["peers"]), 1);
}

/// A connect nobody could reach is called off; one that somebody may still
/// answer goes on without the command line.
#[test]
fn a_connect_is_waited_for_as_long_as_was_asked() {
    let line = ["connect", "x", "--wait", "10"];
    let app = Scripted::new([Ok(Reply::Done), phase("dialing", None)]);
    app.run(&line).unwrap_err();
    assert_eq!(*app.waited.borrow(), Duration::from_secs(10));
    assert_eq!(app.asked.borrow().last(), Some(&Request::ConnectCancel));

    let app = Scripted::new([Ok(Reply::Done), phase("awaiting_credentials", None)]);
    app.run(&line).unwrap_err();
    assert_eq!(app.asked.borrow().last(), Some(&Request::ConnectStatus));

    let already = Reply::Failed(Failure::new("ALREADY_CONNECTED", ""));
    let again = |now| Scripted::new([Ok(already.clone()), now]).run(&line);
    assert!(again(phase("connected", None)).is_ok());
    assert!(again(phase("idle", None)).is_ok());
    for unfinished in ["dialing", "awaiting_consent", "awaiting_credentials"] {
        let failure = again(phase(unfinished, None)).unwrap_err();
        assert_eq!(failure.code, "CONNECT_UNDER_WAY", "{unfinished}");
        assert_eq!(exit_code(&failure), 6);
    }
}

#[test]
fn a_computer_is_woken_by_name_or_id_and_never_by_guess() {
    let error = |name: &str| {
        let app = Scripted::new([Ok(peers())]);
        let failure = app.run(&["wake", name]).unwrap_err();
        assert_eq!(*app.asked.borrow(), [Request::Peers], "nothing was sent");
        failure.code
    };
    assert_eq!(error("nobody"), "UNKNOWN_PEER");
    assert_eq!(error("TWIN"), "AMBIGUOUS_NAME");
    assert_eq!(error("laptop"), "CANNOT_WAKE");

    let check = |online| {
        Ok(Reply::Check(Check {
            online,
            rtt_ms: None,
        }))
    };
    let sent = || Ok(Reply::Wake(Wake { sent: true }));
    let app = Scripted::new([Ok(peers()), sent(), check(false), check(true)]);
    let answer = app.run(&["wake", "peer-4"]).unwrap();
    assert_eq!(answer.fields["online"], json!(true));
    assert_eq!(
        app.asked.borrow()[1],
        Request::Wake {
            id: "peer-4".to_owned()
        }
    );
    let app = Scripted::new([Ok(peers()), sent(), check(false)]);
    let asleep = app.run(&["wake", "beta"]).unwrap_err();
    assert_eq!(
        (asleep.code.as_str(), exit_code(&asleep)),
        ("STILL_ASLEEP", 5)
    );
}

#[test]
fn an_extra_screen_is_waited_for_and_a_no_says_why() {
    let line = ["display", "add", "--width", "1600", "--height", "900"];
    let display = |state: &str, made: bool| {
        Ok(Reply::Display(Display {
            state: state.to_owned(),
            monitor: made.then_some(2),
            width: made.then_some(1_600),
            height: made.then_some(900),
        }))
    };
    let app = Scripted::new([
        display("starting", false),
        display("starting", false),
        display("ready", true),
    ]);
    let answer = app.run(&line).unwrap();
    assert_eq!(
        answer.text,
        "The extra screen is there: 1600x900, screen 2."
    );
    assert_eq!(answer.fields["monitor"], json!(2));
    assert_eq!(
        *app.asked.borrow(),
        [
            Request::DisplayAdd {
                width: 1_600,
                height: 900,
                hidpi: false
            },
            Request::DisplayStatus,
            Request::DisplayStatus,
        ]
    );

    let app = Scripted::new([display("starting", false), display("none", false)]);
    let gone = app.run(&line).unwrap_err();
    assert_eq!(
        (gone.code.as_str(), exit_code(&gone)),
        ("DISPLAY_REFUSED", 4)
    );

    let removed = |removed| Ok(Reply::DisplayRemoved(DisplayRemoved { removed }));
    let text = |answer| {
        Scripted::new([answer])
            .run(&["display", "remove"])
            .unwrap()
            .text
    };
    assert_eq!(text(removed(true)), "The extra screen is gone.");
    assert_eq!(text(removed(false)), "There was no extra screen.");
}

#[test]
fn text_says_what_a_person_needs() {
    let status = |sessions| {
        Ok(Reply::Status(Status {
            version: "1.2.3".to_owned(),
            device: None,
            online: false,
            lan_only: true,
            hosted_by_service: false,
            sessions,
        }))
    };
    let app = Scripted::new([status(vec![])]);
    assert_eq!(
        app.run(&["status"]).unwrap().text,
        "Lumepeer 1.2.3\nReachable: no, this computer is on no network\nSessions: none"
    );
    let waiting = Session {
        id: "peer-9".to_owned(),
        name: None,
        direction: Direction::Incoming,
        state: "pending".to_owned(),
        path: None,
        rtt_ms: None,
    };
    let text = Scripted::new([status(vec![waiting])]).run(&["status"]);
    assert!(
        text.unwrap()
            .text
            .ends_with("peer-9 wants to connect and waits for an answer on this screen")
    );
}
