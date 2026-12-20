use std::{env, error::Error, io, process::ExitCode};

use clap::{CommandFactory as _, Parser, error::ErrorKind};
use snafu::{ChainCompat, IntoError as _, Snafu};
use xtask::{Workspace, prepare::prepare};

#[derive(Parser)]
#[command(
    bin_name = "cargo xtask",
    about = "Natsume workspace tasks",
    disable_help_subcommand = true
)]
enum Task {
    /// Show the available workspace tasks.
    Help,
    /// Fetch locked dependencies and prepare package assets.
    Prepare {
        /// Targets to prepare (default: all targets for this host).
        targets: Vec<String>,
    },
}

#[derive(Debug, Snafu)]
#[snafu(display("Invalid command line"))]
struct ArgumentsError {
    source: clap::Error,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_level(false)
        .init();

    match Task::try_parse() {
        Ok(Task::Help) => tracing::info!("{}", Task::command().render_help()),
        Ok(Task::Prepare { targets }) => {
            let args = targets.iter().map(String::as_str).collect::<Vec<_>>();
            if let Err(error) = prepare(&Workspace::discover(), &args) {
                return failed("prepare", &error);
            }
        }
        Err(error)
            if !error.use_stderr()
                || error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand =>
        {
            tracing::info!("{error}");
        }
        Err(error) => {
            let task = if env::args_os().nth(1).is_some_and(|arg| arg == "prepare") {
                "prepare"
            } else {
                "xtask"
            };
            return failed(task, &ArgumentsSnafu.into_error(error));
        }
    }
    ExitCode::SUCCESS
}

fn failed(task: &str, error: &dyn Error) -> ExitCode {
    tracing::error!("[{task}] FAILED");
    tracing::error!("{error}");
    for cause in ChainCompat::new(error).skip(1) {
        tracing::error!("Caused by: {cause}");
    }
    if task == "prepare" {
        tracing::error!(
            "Preparation is incomplete. Do not continue with offline checks or builds. Fix the error above, then rerun the same prepare command."
        );
    }
    ExitCode::FAILURE
}
