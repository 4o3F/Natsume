use std::{env, error::Error, ffi::OsString, io, path::PathBuf, process::ExitCode};

use clap::{
    CommandFactory as _, Parser, Subcommand,
    error::{ContextKind, ErrorKind},
};
use snafu::{ChainCompat, IntoError as _, Snafu};
use tracing_subscriber::fmt::writer::MakeWriterExt as _;
use xtask::{
    Workspace,
    build::{self, Action, BuildError},
    native_deps::{self, NativeDepsError},
    package::{self, PackageError},
    prepare::{PrepareError, prepare},
    release::{self, ReleaseError},
};

mod bench;

#[derive(Parser)]
#[command(
    bin_name = "cargo xtask",
    about = "Natsume workspace tasks",
    disable_help_subcommand = true
)]
enum Task {
    /// Show the available workspace tasks.
    Help,
    /// Run benchmarks, analyze journals and check anonymized datasets.
    #[command(subcommand)]
    Bench(bench::Command),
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
    /// Package prepared binaries for this host.
    #[command(args_override_self = true, disable_help_flag = true)]
    Package {
        /// Packages to create (default: all packages for this host).
        targets: Vec<String>,
        /// Add the CI suffix to the default workspace version.
        #[arg(long, require_equals = true, num_args = 0..=1, default_missing_value = "true")]
        ci: Option<String>,
        /// Override VERSION and the workspace version.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        version: Option<String>,
        /// Destination directory (default: dist/packages).
        #[arg(long, value_name = "DIR", num_args = 0..=1, default_missing_value = "")]
        output: Option<OsString>,
    },
    /// Install native Ubuntu prerequisites before preparation.
    #[command(disable_help_flag = true)]
    NativeDeps { packages: Vec<String> },
    /// Validate a release tag or publish verified packages.
    #[command(subcommand, disable_help_flag = true)]
    Release(Release),
    /// Export the server's TypeScript definitions.
    Api {
        /// Compare the generated definitions without changing the working file.
        #[arg(long)]
        check: bool,
    },
    /// Compare the server's Diesel schemas with the migrations.
    Schema,
}

#[derive(Subcommand)]
enum Release {
    /// Append the versions derived from `RELEASE_TAG` to `GITHUB_OUTPUT`.
    Version,
    /// Verify all packages, write SHA256SUMS and create a GitHub release.
    Publish { package_directory: PathBuf },
}

#[derive(Debug, Snafu)]
enum TaskError {
    #[snafu(transparent)]
    Bench { source: bench::Error },
    #[snafu(display("{message}"))]
    Arguments {
        message: String,
        source: clap::Error,
    },
    #[snafu(transparent)]
    Prepare { source: PrepareError },
    #[snafu(transparent)]
    Build { source: BuildError },
    #[snafu(transparent)]
    Package { source: PackageError },
    #[snafu(transparent)]
    NativeDeps { source: NativeDepsError },
    #[snafu(transparent)]
    Release { source: ReleaseError },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(
            io::stdout
                .with_filter(|metadata| metadata.target() == "bench_result")
                .or_else(io::stderr),
        )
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
    let result = match Task::try_parse_from(arguments(name)) {
        Ok(task) => execute(task),
        Err(error)
            if !error.use_stderr()
                || (name == "xtask"
                    && error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand) =>
        {
            tracing::info!("{error}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            let message = match name {
                "api" => "api only accepts --check".to_owned(),
                "schema" => "schema does not accept arguments".to_owned(),
                "release" => "Expected version or publish <package-directory>".to_owned(),
                "package" if error.kind() == ErrorKind::UnknownArgument => {
                    format!(
                        "Unknown option: {}",
                        error
                            .get(ContextKind::InvalidArg)
                            .map(ToString::to_string)
                            .unwrap_or_default()
                    )
                }
                _ => "Invalid command line".to_owned(),
            };
            Err(ArgumentsSnafu { message }.into_error(error))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(TaskError::Bench { source }) => {
            // Journal parse errors can contain private input, including in their sources.
            source.report();
            ExitCode::FAILURE
        }
        Err(error) => failed(name, &error),
    }
}

fn arguments(task: &str) -> Vec<OsString> {
    let mut raw = env::args_os().peekable();
    let command_len = if matches!(task, "release" | "bench") {
        3
    } else {
        2
    };
    let mut args: Vec<_> = raw.by_ref().take(command_len).collect();
    if matches!(task, "native-deps" | "release" | "bench") {
        // Preserve positional arguments and benchmark flags, including a literal `--`.
        args.push("--".into());
    } else if task == "package" {
        // Only literal booleans after --ci are values. Other words are targets.
        while let Some(mut arg) = raw.next() {
            if arg == "--" {
                args.push(arg);
                break;
            }
            if arg == "--ci"
                && let Some(value) = raw.next_if(|value| value == "true" || value == "false")
            {
                arg.push("=");
                arg.push(value);
            }
            args.push(arg);
        }
    }
    args.extend(raw);
    args
}

fn args(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

fn execute(task: Task) -> Result<(), TaskError> {
    let workspace = Workspace::discover();
    match task {
        Task::Help => tracing::info!("{}", Task::command().render_help()),
        Task::Bench(command) => bench::run(command)?,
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
        Task::Package {
            targets,
            ci,
            version,
            output,
        } => {
            let ci = ci.is_some_and(|value| value != "false");
            package::package(&workspace, &args(&targets), ci, version, output)?;
        }
        Task::NativeDeps { packages } => native_deps::install(&workspace, &packages)?,
        Task::Release(Release::Version) => release::version()?,
        Task::Release(Release::Publish { package_directory }) => {
            release::publish(&workspace.root.join(package_directory))?;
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
