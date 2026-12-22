//! `lumepeer-cli`: one command to the running application, one answer
//! (ADR 0194).

use std::io::{IsTerminal as _, Write as _};
use std::process::ExitCode;

use lumepeer_cli::args::parse;
use lumepeer_cli::output::{exit_code, json};
use lumepeer_cli::protocol::Failure;
use lumepeer_cli::run::{Running, run};

fn main() -> ExitCode {
    // An argument that is not Unicode is no code, link or name of ours.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let as_json = args.iter().any(|arg| arg == "--json");
    let (name, outcome) = match parse(args) {
        Ok(command) => {
            let colour = !as_json && std::io::stdout().is_terminal();
            let app = Running { quiet: as_json };
            (command.name(), run(&command, &app, colour))
        }
        Err(message) => ("", Err(Failure::new("USAGE", message))),
    };
    let code = outcome.as_ref().map_or_else(exit_code, |_| 0);
    // Writing fails when the reader has gone (`| head`), which is not worth a
    // panic or another exit code.
    let _ = if as_json {
        writeln!(std::io::stdout(), "{}", json(name, &outcome))
    } else {
        match outcome {
            Ok(answer) => writeln!(std::io::stdout(), "{}", answer.text),
            Err(failure) => writeln!(
                std::io::stderr(),
                "lumepeer-cli: {} [{}]",
                failure.message,
                failure.code
            ),
        }
    };
    ExitCode::from(code)
}
