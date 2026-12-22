//! Answers `lumepeer-cli` (ADR 0194).
//!
//! Every request goes through the command the main window itself calls, with
//! that window as the caller, so the command line can never do more than the
//! window can, and a check added to a command holds for both. What a person
//! has to decide is not among the requests at all: nothing here grants a
//! session, changes a permission or answers for a password (§2.3, §8).

use std::time::Duration;

use lumepeer_cli::protocol::{
    Check, ConnectState, Direction, Display, DisplayRemoved, Failure, Invite, Peer, Peers, Reply,
    Request, Session, Status, Stopped, Wake,
};
use lumepeer_core::protocol::{VirtualDisplayStatus, VirtualDisplayUnavailableReason as Reason};
use lumepeer_media::capture::VirtualDisplaySpec;
use lumepeer_net::ticket::{invite_code_in, invite_link};
use lumepeer_runtime::network::{ActorError, PeerDevice};
use tauri::Manager as _;

use crate::AppState;
use crate::commands::{
    self, HistoryCheckArgs, HistoryWakeArgs, InviteConnectArgs, InviteCreateArgs, IpcError,
    RoleDto, SessionRevokeArgs, SessionStateDtoWire,
};

/// How long the application stays after `stop --quit` was answered, for the
/// answer to be read.
const QUIT_DELAY: Duration = Duration::from_millis(300);

/// Starts answering, on a thread of its own for as long as the application
/// runs. Without the channel everything else still works.
pub(crate) fn start(app: &tauri::AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let error = lumepeer_cli::channel::serve(move |request| {
            tauri::async_runtime::block_on(answer(&app, request))
                .unwrap_or_else(|error| Reply::Failed(Failure::new(error.code, error.message)))
        });
        tracing::warn!(%error, "lumepeer-cli cannot talk to this instance");
    });
}

async fn answer(app: &tauri::AppHandle, request: Request) -> Result<Reply, IpcError> {
    let state = || app.state::<AppState>();
    let window = || {
        app.get_webview_window(commands::MAIN_WINDOW_LABEL)
            .map(|window| window.as_ref().window())
            .ok_or(IpcError {
                code: "NOT_READY",
                message: "Lumepeer has no main window yet".to_owned(),
            })
    };
    Ok(match request {
        Request::Status => Reply::Status(status(app, &window()?).await?),
        Request::Invite { renew } => {
            // The role the window asks for. Any other would replace the
            // invite the window shows, and the code already given out with it.
            let args = InviteCreateArgs {
                role: RoleDto::ViewOnly,
                renew,
            };
            let invite = commands::invite_create(window()?, state(), args).await?;
            Reply::Invite(Invite {
                link: invite_link(&invite.code),
                code: invite.code,
                expires_at: invite.expires_at,
            })
        }
        Request::Connect { invite } => {
            let ticket = invite_code_in(&invite)
                .map_err(|_| IpcError {
                    code: "BAD_TICKET",
                    message: "that is not an invite code or link".to_owned(),
                })?
                .to_owned();
            commands::invite_connect(window()?, state(), InviteConnectArgs { ticket }).await?;
            Reply::Done
        }
        Request::ConnectStatus => {
            let connect = commands::connect_status(window()?, state()).await?;
            Reply::Connect(ConnectState {
                phase: connect.phase.to_owned(),
                code: connect.code.map(str::to_owned),
            })
        }
        Request::ConnectCancel => {
            commands::connect_cancel(window()?, state()).await?;
            Reply::Done
        }
        Request::Peers => Reply::Peers(peers(&state, &window()?).await?),
        Request::Wake { id } => {
            let args = HistoryWakeArgs { peer: id };
            let sent = commands::history_wake(window()?, state(), args).await?;
            Reply::Wake(Wake { sent })
        }
        Request::Check { id } => {
            let args = HistoryCheckArgs { peer: id };
            let check = commands::history_check(window()?, state(), args).await?;
            Reply::Check(Check {
                online: check.outcome == "online",
                rtt_ms: check.rtt_ms,
            })
        }
        Request::DisplayAdd {
            width,
            height,
            hidpi,
        } => {
            let spec = VirtualDisplaySpec {
                width,
                height,
                scale_percent: if hidpi { 200 } else { 100 },
                refresh_hz: commands::VIRTUAL_DISPLAY_HZ,
            };
            display(state().network.virtual_display_add(spec).await)?
        }
        Request::DisplayStatus => display(state().network.virtual_display_status().await)?,
        Request::DisplayRemove => {
            let removed = state().network.virtual_display_remove().await?;
            Reply::DisplayRemoved(DisplayRemoved { removed })
        }
        Request::Stop { quit } => {
            let sessions = stop(app, &window()?).await?;
            if quit {
                let app = app.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(QUIT_DELAY);
                    app.exit(0);
                });
            }
            Reply::Stopped(Stopped {
                sessions,
                quitting: quit,
            })
        }
    })
}

async fn peers<'a>(
    state: &impl Fn() -> tauri::State<'a, AppState>,
    window: &tauri::Window,
) -> Result<Peers, IpcError> {
    let saved = commands::connection_history(window.clone(), state()).await?;
    Ok(Peers {
        peers: saved
            .into_iter()
            .map(|entry| Peer {
                id: entry.peer_label,
                name: entry.device_name,
                os: entry.device_os,
                online: entry.online,
                last_seen_at: entry.last_seen_at,
                can_wake: entry.can_wake,
            })
            .collect(),
    })
}

/// A virtual display as the command line reads it: one there is, or is about
/// to be, or why there is none.
fn display(status: Result<VirtualDisplayStatus, ActorError>) -> Result<Reply, IpcError> {
    let refused = |code, message: &str| {
        Err(IpcError {
            code,
            message: message.to_owned(),
        })
    };
    let (state, made) = match status {
        Err(ActorError::Core(_)) => {
            return refused("USAGE", "no screen of that size can be made");
        }
        Err(error) => return Err(error.into()),
        Ok(VirtualDisplayStatus::Unavailable(reason)) => {
            return match reason {
                Reason::PlatformUnsupported => refused(
                    "DISPLAY_UNSUPPORTED",
                    "this computer has no way to make an extra screen",
                ),
                Reason::InUse => refused(
                    "DISPLAY_IN_USE",
                    "the extra screen belongs to somebody who is connected",
                ),
                Reason::NotGranted | Reason::Refused => {
                    refused("DISPLAY_REFUSED", "the system refused to make the screen")
                }
            };
        }
        Ok(VirtualDisplayStatus::Offered) => ("none", None),
        Ok(VirtualDisplayStatus::Starting) => ("starting", None),
        Ok(VirtualDisplayStatus::Ready {
            monitor_id,
            width,
            height,
        }) => ("ready", Some((monitor_id, width, height))),
    };
    Ok(Reply::Display(Display {
        state: state.to_owned(),
        // Counted from one, as the window counts them.
        monitor: made.map(|(id, _, _)| id + 1),
        width: made.map(|(_, width, _)| width),
        height: made.map(|(_, _, height)| height),
    }))
}

async fn status(app: &tauri::AppHandle, window: &tauri::Window) -> Result<Status, IpcError> {
    let state = || app.state::<AppState>();
    let network = commands::network_status(window.clone(), state())?;
    // Whichever process hosts this computer is the one that is reachable.
    let online = match state().host_panel.clone() {
        Some(panel) => tauri::async_runtime::spawn_blocking(move || panel.snapshot())
            .await
            .ok()
            .flatten()
            .is_some_and(|snapshot| snapshot.ready),
        None => network.ready,
    };
    Ok(Status {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        device: PeerDevice::local().map(|device| device.name),
        online,
        lan_only: network.lan_only,
        hosted_by_service: network.hosted_by_service,
        sessions: sessions(app, window).await?,
    })
}

/// Every session of this computer, those from outside first.
async fn sessions(
    app: &tauri::AppHandle,
    window: &tauri::Window,
) -> Result<Vec<Session>, IpcError> {
    let state = || app.state::<AppState>();
    let links = commands::connection_stats(window.clone(), state()).await?;
    let link_of = |id: &str| links.iter().find(|link| link.peer_label == id);
    let mut sessions: Vec<Session> = commands::session_status(window.clone(), state())
        .await?
        .into_iter()
        .map(|row| {
            let link = link_of(&row.peer_label);
            Session {
                direction: Direction::Incoming,
                name: row.device_name,
                state: pending_or_active(matches!(row.state, SessionStateDtoWire::Pending)),
                path: link.map(|link| link.path.to_owned()),
                rtt_ms: link.and_then(|link| link.rtt_ms),
                id: row.peer_label,
            }
        })
        .collect();
    let incoming = sessions.len();
    // A saved computer goes by a label of its own, which outlives the session;
    // the view a host opens the moment it lets this one in connects the two.
    let mut watched = Vec::new();
    for entry in commands::connection_history(window.clone(), state()).await? {
        if let Some(session) = state().network.watching_host(entry.peer_label).await? {
            watched.push((session, entry.device_name));
        }
    }
    let connecting = commands::connect_status(window.clone(), state())
        .await?
        .pending;
    for link in &links {
        let id = &link.peer_label;
        if sessions[..incoming].iter().any(|session| session.id == *id) {
            continue;
        }
        let host = watched.iter().find(|(session, _)| session == id);
        sessions.push(Session {
            direction: Direction::Outgoing,
            name: host.and_then(|(_, name)| name.clone()),
            state: pending_or_active(host.is_none() && connecting),
            path: Some(link.path.to_owned()),
            rtt_ms: link.rtt_ms,
            id: id.clone(),
        });
    }
    Ok(sessions)
}

fn pending_or_active(pending: bool) -> String {
    if pending { "pending" } else { "active" }.to_owned()
}

/// Ends every session and the connect under way; how many sessions that was.
async fn stop(app: &tauri::AppHandle, window: &tauri::Window) -> Result<u32, IpcError> {
    let state = || app.state::<AppState>();
    let sessions = sessions(app, window).await?;
    if commands::connect_status(window.clone(), state())
        .await?
        .pending
    {
        commands::connect_cancel(window.clone(), state()).await?;
    }
    let mut ended = 0;
    for session in sessions {
        let outcome = match session.direction {
            Direction::Incoming => {
                let args = SessionRevokeArgs { peer: session.id };
                commands::session_revoke(window.clone(), state(), args).await
            }
            Direction::Outgoing => state()
                .network
                .leave_view(session.id)
                .await
                .map_err(IpcError::from),
        };
        match outcome {
            Ok(()) => ended += 1,
            // Over by itself in the meantime, or the connect just called off.
            Err(error) if error.code == "UNKNOWN_PEER" => {}
            Err(error) => return Err(error),
        }
    }
    Ok(ended)
}

#[cfg(all(test, unix))]
mod tests {
    /// `lumepeer-cli` works the path out by itself, without this crate's
    /// configuration code; the two must not part ways.
    #[test]
    fn the_socket_is_in_this_applications_own_directory() {
        assert_eq!(
            lumepeer_cli::channel::socket_path(),
            lumepeer_runtime::config::data_dir().map(|dir| dir.join("run").join("cli.sock"))
        );
    }
}
