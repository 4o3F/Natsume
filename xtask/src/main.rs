use std::{error::Error, io, process::ExitCode};

use clap::{CommandFactory as _, Parser, error::ErrorKind};
use snafu::{ChainCompat, IntoError as _, Snafu};

#[derive(Parser)]
#[command(
    bin_name = "cargo xtask",
    about = "Natsume workspace tasks",
    disable_help_subcommand = true
)]
enum Task {
    /// Show the available workspace tasks.
    Help,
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
        Err(error)
            if !error.use_stderr()
                || error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand =>
        {
            tracing::info!("{error}");
        }
        Err(error) => return failed("xtask", &ArgumentsSnafu.into_error(error)),
    }
    ExitCode::SUCCESS
}

fn failed(task: &str, error: &dyn Error) -> ExitCode {
    tracing::error!("[{task}] FAILED");
    tracing::error!("{error}");
    for cause in ChainCompat::new(error).skip(1) {
        tracing::error!("Caused by: {cause}");
    }
    ExitCode::FAILURE
}
