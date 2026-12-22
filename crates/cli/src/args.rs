//! What was typed (ADR 0194).

use std::time::Duration;

/// How long `connect` waits for the person at the other computer.
const DEFAULT_WAIT: Duration = Duration::from_mins(2);
/// The longest wait that can be asked for, a day.
const MAX_WAIT_SECS: u64 = 24 * 60 * 60;

/// `lumepeer-cli --help`.
pub const HELP: &str = "\
lumepeer-cli — talk to the Lumepeer running on this computer

Usage: lumepeer-cli <command> [options]

Commands:
  status                    This computer and its sessions
  invite [--qr] [--renew]   The code and link that let somebody connect here
                            --qr     draw the link as a QR code
                            --renew  issue a new one; the old stops working
  connect <code|link>       Connect to another computer in a Lumepeer window
                            --wait <seconds>  for the answer there (120)
  peers                     The saved computers
  wake <name|id>            Turn a sleeping saved computer on
                            --no-wait  do not wait until it answers
  display add --width <pixels> --height <pixels> [--hidpi]
                            Give this computer an extra screen that exists
                            only in software, or resize the one given before;
                            it stays until it is removed or Lumepeer closes
                            --hidpi  two pixels per point (macOS)
  display remove            Take the extra screen away
  stop [--quit]             End every session
                            --quit  close Lumepeer as well

Options:
  --json      Print one JSON object instead of text
  --version   Print the version of this program
  --help      Print this

Exit codes:
  0  done
  1  something else went wrong
  2  the command, the invite or the name is wrong
  3  Lumepeer is not running
  4  refused, by this computer or by the other one
  5  the network: the other computer cannot be reached
  6  nobody has answered yet, or another connect is still under way
";

/// One command, as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `status`
    Status,
    /// `invite`
    Invite {
        /// `--qr`
        qr: bool,
        /// `--renew`
        renew: bool,
    },
    /// `connect`
    Connect {
        /// The code or link.
        invite: String,
        /// `--wait`
        wait: Duration,
    },
    /// `peers`
    Peers,
    /// `wake`
    Wake {
        /// The name or id.
        target: String,
        /// Whether to wait until it answers.
        wait: bool,
    },
    /// `display add`
    DisplayAdd {
        /// `--width`
        width: u32,
        /// `--height`
        height: u32,
        /// `--hidpi`
        hidpi: bool,
    },
    /// `display remove`
    DisplayRemove,
    /// `stop`
    Stop {
        /// `--quit`
        quit: bool,
    },
    /// `--help`
    Help,
    /// `--version`
    Version,
}

impl Command {
    /// The name JSON output has it under.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Invite { .. } => "invite",
            Self::Connect { .. } => "connect",
            Self::Peers => "peers",
            Self::Wake { .. } => "wake",
            Self::DisplayAdd { .. } | Self::DisplayRemove => "display",
            Self::Stop { .. } => "stop",
            Self::Help => "help",
            Self::Version => "version",
        }
    }
}

/// The whole command line, without the program's own name.
///
/// # Errors
/// What is wrong with it, for the person who typed it.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut words = Vec::new();
    let mut options = Vec::new();
    let mut wait = None;
    let mut size = (None, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Looked for by the caller, since it decides how errors look too.
            "--json" => {}
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" => return Ok(Command::Version),
            "--wait" => {
                let seconds = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .filter(|seconds| *seconds <= MAX_WAIT_SECS)
                    .ok_or("--wait needs a number of seconds")?;
                wait = Some(Duration::from_secs(seconds));
            }
            "--width" | "--height" => {
                let pixels = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .ok_or_else(|| format!("{arg} needs a number of pixels"))?;
                if arg == "--width" {
                    size.0 = Some(pixels);
                } else {
                    size.1 = Some(pixels);
                }
            }
            option if option.starts_with('-') => options.push(option.to_owned()),
            _ => words.push(arg),
        }
    }
    let mut words = words.into_iter();
    let name = words.next().ok_or("no command given; see --help")?;
    let mut has = |option: &str| {
        let found = options.iter().position(|given| given == option);
        found.map(|at| options.remove(at)).is_some()
    };
    let command = match name.as_str() {
        "status" => Command::Status,
        "invite" => Command::Invite {
            qr: has("--qr"),
            renew: has("--renew"),
        },
        "connect" => Command::Connect {
            invite: words.next().ok_or("connect needs an invite code or link")?,
            wait: wait.take().unwrap_or(DEFAULT_WAIT),
        },
        "peers" => Command::Peers,
        "wake" => Command::Wake {
            target: words
                .next()
                .ok_or("wake needs the name or id of a saved computer")?,
            wait: !has("--no-wait"),
        },
        "display" => match words.next().as_deref() {
            Some("add") => Command::DisplayAdd {
                width: size.0.take().ok_or("display add needs --width")?,
                height: size.1.take().ok_or("display add needs --height")?,
                hidpi: has("--hidpi"),
            },
            Some("remove") => Command::DisplayRemove,
            _ => return Err("display needs add or remove; see --help".to_owned()),
        },
        "stop" => Command::Stop {
            quit: has("--quit"),
        },
        "help" => Command::Help,
        other => return Err(format!("there is no command \"{other}\"; see --help")),
    };
    if let Some(extra) = options.first().cloned().or_else(|| words.next()) {
        return Err(format!("{name} does not take \"{extra}\"; see --help"));
    }
    if wait.is_some() {
        return Err(format!("{name} does not take \"--wait\"; see --help"));
    }
    if size != (None, None) {
        return Err(format!("{name} does not take a size; see --help"));
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Command, String> {
        parse(line.split(' ').map(str::to_owned))
    }

    #[test]
    fn every_command_reads_with_its_options_in_any_place() {
        for (line, command) in [
            ("status --json", Command::Status),
            (
                "--json invite --renew --qr",
                Command::Invite {
                    qr: true,
                    renew: true,
                },
            ),
            (
                "connect --wait 5 lumepeer1:A",
                Command::Connect {
                    invite: "lumepeer1:A".to_owned(),
                    wait: Duration::from_secs(5),
                },
            ),
            (
                "connect lumepeer1:A",
                Command::Connect {
                    invite: "lumepeer1:A".to_owned(),
                    wait: DEFAULT_WAIT,
                },
            ),
            ("peers", Command::Peers),
            (
                "wake beta --no-wait",
                Command::Wake {
                    target: "beta".to_owned(),
                    wait: false,
                },
            ),
            (
                "display add --width 1920 --hidpi --height 1080",
                Command::DisplayAdd {
                    width: 1_920,
                    height: 1_080,
                    hidpi: true,
                },
            ),
            ("display remove", Command::DisplayRemove),
            ("stop", Command::Stop { quit: false }),
            ("stop --quit", Command::Stop { quit: true }),
            ("invite --help", Command::Help),
            ("--version", Command::Version),
        ] {
            assert_eq!(parsed(line), Ok(command), "{line}");
        }
    }

    #[test]
    fn a_wrong_line_is_an_error_and_never_a_guess() {
        for line in [
            "--json",
            "dance",
            "status now",
            "status --qr",
            "connect",
            "connect a b",
            "connect a --wait",
            "connect a --wait soon",
            "connect a --wait 999999999",
            "peers --wait 5",
            "wake",
            "stop --quit --quit",
            "display",
            "display add",
            "display add --width 800",
            "display add --width 800 --height wide",
            "display add --width -800 --height 600",
            "display remove --width 800",
            "display remove --hidpi",
        ] {
            assert!(parsed(line).is_err(), "{line}");
        }
    }
}
