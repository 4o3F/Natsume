use std::{env, error::Error, io, process::ExitCode};

use clap::{CommandFactory as _, Parser, Subcommand as _, error::ErrorKind};
use snafu::{ChainCompat, IntoError as _, Snafu};
use xtask::{
    Workspace,
    build::{self, Action, BuildError},
    prepare::{PrepareError, prepare},
};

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
    /// Run Clippy and Web type checking.
    Check {
        /// Targets to check (default: all targets for this host).
        targets: Vec<String>,
        /// Check only the Rust crates owning these repository-relative files.
        #[arg(long, value_name = "FILE", num_args = 0.., conflicts_with = "targets")]
        changed: Option<Vec<String>>,
    },
    /// Run Rust and Web tests.
    Test {
        /// Targets to test (default: all targets for this host).
        targets: Vec<String>,
    },
    /// Build Rust release binaries and Web assets.
    Build {
        /// Targets to build (default: all targets for this host).
        targets: Vec<String>,
    },
    /// Export the server's TypeScript definitions.
    Api {
        /// Compare the generated definitions without changing the working file.
        #[arg(long)]
        check: bool,
    },
    /// Compare the server's Diesel schemas with the migrations.
    Schema,
}

#[derive(Debug, Snafu)]
enum TaskError {
    #[snafu(display("{message}"))]
    Arguments {
        message: &'static str,
        source: clap::Error,
    },
    #[snafu(transparent)]
    Prepare { source: PrepareError },
    #[snafu(transparent)]
    Build { source: BuildError },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_level(false)
        .init();

    let argument = env::args_os().nth(1);
    let name = argument
        .as_deref()
        .and_then(|name| name.to_str())
        .filter(|name| Task::has_subcommand(name))
        .unwrap_or("xtask");
    let result = match Task::try_parse() {
        Ok(task) => execute(task),
        Err(error)
            if !error.use_stderr()
                || error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand =>
        {
            tracing::info!("{error}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            let message = match name {
                "api" => "api only accepts --check",
                "schema" => "schema does not accept arguments",
                _ => "Invalid command line",
            };
            Err(ArgumentsSnafu { message }.into_error(error))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failed(name, &error),
    }
}

fn args(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

fn execute(task: Task) -> Result<(), TaskError> {
    let workspace = Workspace::discover();
    match task {
        Task::Help => tracing::info!("{}", Task::command().render_help()),
        Task::Prepare { targets } => prepare(&workspace, &args(&targets))?,
        Task::Check {
            changed: Some(files),
            ..
        } => build::check_changed(&workspace, &args(&files))?,
        Task::Check { targets, .. } => {
            build::run_targets(&workspace, Action::Check, &args(&targets))?;
        }
        Task::Test { targets } => {
            build::run_targets(&workspace, Action::Test, &args(&targets))?;
        }
        Task::Build { targets } => {
            build::run_targets(&workspace, Action::Build, &args(&targets))?;
        }
        Task::Api { check } => build::export_api(&workspace, check)?,
        Task::Schema => build::check_schema(&workspace)?,
    }
    Ok(())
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
