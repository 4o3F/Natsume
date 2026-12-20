//! External commands run with closed stdin and live stderr.

use std::{
    io, iter,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
};

use snafu::{IntoError as _, ResultExt as _, Snafu, ensure};

use crate::{Workspace, display_value};

/// Environment overrides for offline checks and builds.
pub const OFFLINE: [(&str, &str); 3] = [
    ("CARGO_NET_OFFLINE", "true"),
    ("COREPACK_ENABLE_NETWORK", "0"),
    ("npm_config_offline", "true"),
];

/// Only small metadata queries should capture stdout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stdout {
    Stream,
    Capture,
}

/// A command could not start, finish or return success.
#[derive(Debug, Snafu)]
pub enum RunError {
    #[snafu(display(
        "Command not found: {tool}\nCheck that the required tool or prepared executable exists and is available on PATH or at the specified path.\nWorking directory: {}",
        display_value(cwd.as_os_str())
    ))]
    CommandNotFound {
        tool: String,
        cwd: PathBuf,
        source: io::Error,
    },
    #[snafu(display("Could not start command: {invocation}\nWorking directory: {}", display_value(cwd.as_os_str())))]
    Spawn {
        invocation: String,
        cwd: PathBuf,
        source: io::Error,
    },
    #[snafu(display("Could not wait for command: {invocation}\nWorking directory: {}", display_value(cwd.as_os_str())))]
    Wait {
        invocation: String,
        cwd: PathBuf,
        source: io::Error,
    },
    #[snafu(display(
        "Command failed ({}): {invocation}\nWorking directory: {}\nSee the command output above for details.",
        status.code().map_or_else(|| status.to_string(), |code| format!("exit {code}")),
        display_value(cwd.as_os_str())
    ))]
    Failed {
        invocation: String,
        cwd: PathBuf,
        status: ExitStatus,
    },
}

/// Runs a command in its configured directory or the repository root.
/// The invocation is logged, so pass secrets through `Command::envs`.
/// Streamed commands return an empty string.
///
/// # Errors
/// Reports the invocation and working directory on launch, wait or exit failure.
pub fn run(command: &mut Command, stdout: Stdout) -> Result<String, RunError> {
    let cwd = command
        .get_current_dir()
        .map_or_else(|| Workspace::discover().root, Path::to_owned);
    let invocation = iter::once(command.get_program())
        .chain(command.get_args())
        .map(display_value)
        .collect::<Vec<_>>()
        .join(" ");
    tracing::info!("$ {invocation}");
    let child = command
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .stdout(match stdout {
            Stdout::Stream => Stdio::inherit(),
            Stdout::Capture => Stdio::piped(),
        })
        .spawn()
        .map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                CommandNotFoundSnafu {
                    tool: display_value(command.get_program()),
                    cwd: &cwd,
                }
                .into_error(source)
            } else {
                SpawnSnafu {
                    invocation: &invocation,
                    cwd: &cwd,
                }
                .into_error(source)
            }
        })?;
    let output = child.wait_with_output().context(WaitSnafu {
        invocation: &invocation,
        cwd: &cwd,
    })?;
    ensure!(
        output.status.success(),
        FailedSnafu {
            invocation,
            cwd,
            status: output.status
        }
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
