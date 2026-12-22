//! Carrying a command out: what is asked of the application, in what order,
//! and when to stop waiting (ADR 0194).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::args::Command;
use crate::channel::{self, AskError};
use crate::output::{self, Answer};
use crate::protocol::{ConnectState, Failure, Peer, Reply, Request};

/// Pause between two looks at a connect that is under way.
const CONNECT_POLL: Duration = Duration::from_millis(500);
/// Pause between two checks whether a computer has woken up.
const WAKE_POLL: Duration = Duration::from_secs(5);
/// How many of them: a computer takes up to a minute and a half to come out of
/// sleep and find its network.
const WAKE_CHECKS: u32 = 18;

/// Pause between two looks at a display that is being made.
const DISPLAY_POLL: Duration = Duration::from_millis(500);
/// How long to look: longer than the application itself waits for it, so that
/// it is the one that says why there is none.
const DISPLAY_WAIT: Duration = Duration::from_secs(150);

/// How the phases begin in which a person at the other computer is to act.
const AWAITING: &str = "awaiting_";

/// The running application, and the clock; a test puts its own in place.
pub trait Application {
    /// Asks one thing.
    ///
    /// # Errors
    /// [`AskError`] when there is no answer.
    fn ask(&self, request: &Request) -> Result<Reply, AskError>;
    /// Lets time pass.
    fn pause(&self, time: Duration);
    /// Tells the person what is being waited for.
    fn progress(&self, text: &str);
}

/// The application running as this user.
#[derive(Debug)]
pub struct Running {
    /// Whether to say what is being waited for.
    pub quiet: bool,
}

impl Application for Running {
    fn ask(&self, request: &Request) -> Result<Reply, AskError> {
        channel::ask(request)
    }

    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }

    fn progress(&self, text: &str) {
        if !self.quiet {
            eprintln!("{text}");
        }
    }
}

/// Carries `command` out. `colour` is whether text goes to a terminal.
///
/// # Errors
/// Why it was not carried out.
pub fn run(command: &Command, app: &impl Application, colour: bool) -> Result<Answer, Failure> {
    match command {
        Command::Status => match ask(app, &Request::Status)? {
            Reply::Status(status) => Ok(output::status(&status)),
            _ => Err(nonsense()),
        },
        Command::Invite { qr, renew } => match ask(app, &Request::Invite { renew: *renew })? {
            Reply::Invite(invite) => output::invite(&invite, *qr, colour, now()),
            _ => Err(nonsense()),
        },
        Command::Connect { invite, wait } => connect(app, invite, *wait),
        Command::Peers => match ask(app, &Request::Peers)? {
            Reply::Peers(peers) => Ok(output::peers(&peers, now())),
            _ => Err(nonsense()),
        },
        Command::Wake { target, wait } => wake(app, target, *wait),
        Command::DisplayAdd {
            width,
            height,
            hidpi,
        } => add_display(app, *width, *height, *hidpi),
        Command::DisplayRemove => match ask(app, &Request::DisplayRemove)? {
            Reply::DisplayRemoved(done) => Ok(Answer::new(
                if done.removed {
                    "The extra screen is gone."
                } else {
                    "There was no extra screen."
                },
                &done,
            )),
            _ => Err(nonsense()),
        },
        Command::Stop { quit } => match ask(app, &Request::Stop { quit: *quit })? {
            Reply::Stopped(stopped) => {
                let mut text = match stopped.sessions {
                    0 => "There was no session to end.".to_owned(),
                    1 => "Ended 1 session.".to_owned(),
                    more => format!("Ended {more} sessions."),
                };
                if stopped.quitting {
                    text.push_str(" Lumepeer is closing.");
                }
                Ok(Answer::new(text, &stopped))
            }
            _ => Err(nonsense()),
        },
        Command::Help => Ok(Answer::new(crate::args::HELP.trim_end(), &json!({}))),
        Command::Version => {
            let version = env!("CARGO_PKG_VERSION");
            Ok(Answer::new(
                format!("lumepeer-cli {version}"),
                &json!({ "version": version }),
            ))
        }
    }
}

/// Seconds since 1970; zero on a clock set before that.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// One question, with every way of not getting an answer turned into a
/// [`Failure`].
fn ask(app: &impl Application, request: &Request) -> Result<Reply, Failure> {
    match app.ask(request) {
        Ok(Reply::Failed(failure)) => Err(failure),
        Ok(reply) => Ok(reply),
        Err(AskError::NotRunning) => Err(Failure::new(
            "NOT_RUNNING",
            "Lumepeer is not running for this user, or is older than this program",
        )),
        Err(AskError::Refused) => Err(Failure::new(
            "REFUSED",
            "the running Lumepeer belongs to another user",
        )),
        Err(AskError::NoAnswer) => Err(Failure::new("NO_ANSWER", "Lumepeer does not answer")),
    }
}

/// The application answered something else than it was asked.
fn nonsense() -> Failure {
    Failure::new("NO_ANSWER", "Lumepeer gave an answer that does not fit")
}

fn connect(app: &impl Application, invite: &str, wait: Duration) -> Result<Answer, Failure> {
    let connected = |text: &str| Ok(Answer::new(text, &json!({ "phase": "connected" })));
    let request = Request::Connect {
        invite: invite.to_owned(),
    };
    match ask(app, &request) {
        Ok(_) => {}
        // Said of a session that stands and of a connect still under way,
        // here or from the window, to this computer or to another.
        Err(failure) if failure.code == "ALREADY_CONNECTED" => {
            let Reply::Connect(state) = ask(app, &Request::ConnectStatus)? else {
                return Err(nonsense());
            };
            if state.phase == "dialing" || state.phase.starts_with(AWAITING) {
                return Err(Failure::new(
                    "CONNECT_UNDER_WAY",
                    "another connect is still under way: wait for it, or call it off in the \
                     Lumepeer window",
                ));
            }
            return connected("Already connected.");
        }
        Err(failure) => return Err(failure),
    }
    let mut waited = Duration::ZERO;
    let mut told = String::new();
    loop {
        let Reply::Connect(ConnectState { phase, code }) = ask(app, &Request::ConnectStatus)?
        else {
            return Err(nonsense());
        };
        let waiting_for = match phase.as_str() {
            "connected" => return connected("Connected. The session is in a Lumepeer window."),
            "denied" => {
                return Err(Failure::new(
                    "DENIED",
                    "the other computer did not let this one in",
                ));
            }
            "failed" => {
                let code = code.as_deref().unwrap_or("DIAL_FAILED");
                return Err(Failure::new(code, "the connection was not made"));
            }
            "idle" => return Err(Failure::new("CANCELLED", "the connect was called off")),
            "awaiting_consent" => "Waiting for the person at the other computer to agree...",
            "awaiting_credentials" => {
                "The other computer asks for its password: type it in the Lumepeer window."
            }
            _ => "Connecting...",
        };
        if told != waiting_for {
            app.progress(waiting_for);
            waiting_for.clone_into(&mut told);
        }
        if waited >= wait {
            if phase.starts_with(AWAITING) {
                // Left to run: somebody may still answer it.
                return Err(Failure::new(
                    "NOBODY_ANSWERED",
                    "nobody has answered yet; the connect goes on in the Lumepeer window",
                ));
            }
            let _ = ask(app, &Request::ConnectCancel);
            return Err(Failure::new(
                "DIAL_FAILED",
                "the other computer could not be reached",
            ));
        }
        app.pause(CONNECT_POLL);
        waited += CONNECT_POLL;
    }
}

fn add_display(
    app: &impl Application,
    width: u32,
    height: u32,
    hidpi: bool,
) -> Result<Answer, Failure> {
    let mut reply = ask(
        app,
        &Request::DisplayAdd {
            width,
            height,
            hidpi,
        },
    )?;
    let mut waited = Duration::ZERO;
    loop {
        let Reply::Display(display) = reply else {
            return Err(nonsense());
        };
        match display.state.as_str() {
            "ready" => return Ok(output::display(&display)),
            "starting" if waited < DISPLAY_WAIT => {}
            _ => {
                return Err(Failure::new(
                    "DISPLAY_REFUSED",
                    "this computer made no extra screen",
                ));
            }
        }
        if waited.is_zero() {
            app.progress("Waiting for the screen. The system may ask for permission first...");
        }
        app.pause(DISPLAY_POLL);
        waited += DISPLAY_POLL;
        reply = ask(app, &Request::DisplayStatus)?;
    }
}

fn wake(app: &impl Application, target: &str, wait: bool) -> Result<Answer, Failure> {
    let Reply::Peers(peers) = ask(app, &Request::Peers)? else {
        return Err(nonsense());
    };
    let peer = find(&peers.peers, target)?;
    let name = peer.name.as_deref().unwrap_or(&peer.id);
    if !peer.can_wake {
        return Err(Failure::new(
            "CANNOT_WAKE",
            format!(
                "the network card of {name} is not known: connect to it once while it is on, \
                 with Lumepeer up to date there"
            ),
        ));
    }
    let id = || peer.id.clone();
    match ask(app, &Request::Wake { id: id() })? {
        Reply::Wake(wake) if wake.sent => {}
        Reply::Wake(_) => {
            return Err(Failure::new(
                "WAKE_NOT_SENT",
                format!("no wake-up packet could be sent to {name}"),
            ));
        }
        _ => return Err(nonsense()),
    }
    if !wait {
        return Ok(Answer::new(
            format!("Wake-up packet sent to {name}."),
            &json!({ "id": peer.id, "sent": true, "online": null }),
        ));
    }
    app.progress(&format!(
        "Wake-up packet sent. Waiting for {name} to answer..."
    ));
    for _ in 0..WAKE_CHECKS {
        if let Reply::Check(check) = ask(app, &Request::Check { id: id() })?
            && check.online
        {
            return Ok(Answer::new(
                format!("{name} is on."),
                &json!({ "id": peer.id, "sent": true, "online": true }),
            ));
        }
        app.pause(WAKE_POLL);
    }
    Err(Failure::new(
        "STILL_ASLEEP",
        format!("the packet went out, and {name} does not answer"),
    ))
}

/// The saved computer `target` names: by id, or by name in any case. Two of
/// one name are not guessed between.
fn find<'a>(peers: &'a [Peer], target: &str) -> Result<&'a Peer, Failure> {
    if let Some(peer) = peers.iter().find(|peer| peer.id == target) {
        return Ok(peer);
    }
    let wanted = target.to_lowercase();
    let mut named = peers.iter().filter(|peer| {
        peer.name
            .as_ref()
            .is_some_and(|name| name.to_lowercase() == wanted)
    });
    match (named.next(), named.next()) {
        (Some(peer), None) => Ok(peer),
        (Some(_), Some(_)) => Err(Failure::new(
            "AMBIGUOUS_NAME",
            format!("several saved computers are called \"{target}\"; use the id from peers"),
        )),
        _ => Err(Failure::new(
            "UNKNOWN_PEER",
            format!("no saved computer is called \"{target}\"; see peers"),
        )),
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
