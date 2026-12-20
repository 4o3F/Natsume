//! Install Ubuntu build prerequisites before any targets have been prepared.

use std::process::Command;

use snafu::{Snafu, ensure};

use crate::{
    Workspace,
    process::{RunError, Stdout, run},
};

/// Native prerequisites were rejected or an installation command failed.
#[derive(Debug, Snafu)]
pub enum NativeDepsError {
    #[snafu(display("Expected Ubuntu package names on Linux"))]
    InvalidPackages,
    #[snafu(transparent)]
    Command { source: RunError },
}

fn valid_name(name: &str) -> bool {
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let mut bytes = name.bytes();
    bytes.next().is_some_and(alphanumeric)
        && bytes.all(|byte| alphanumeric(byte) || b"+.-".contains(&byte))
}

/// Installs all requested packages after updating the package index.
///
/// # Errors
/// Rejects unsupported hosts or invalid names before running either command.
pub fn install(workspace: &Workspace, packages: &[String]) -> Result<(), NativeDepsError> {
    ensure!(
        cfg!(target_os = "linux")
            && !packages.is_empty()
            && packages.iter().all(|name| valid_name(name)),
        InvalidPackagesSnafu
    );
    run(
        Command::new("sudo")
            .current_dir(&workspace.root)
            .args(["apt-get", "update"]),
        Stdout::Stream,
    )?;
    run(
        Command::new("sudo")
            .current_dir(&workspace.root)
            .args([
                "env",
                "DEBIAN_FRONTEND=noninteractive",
                "apt-get",
                "install",
                "--yes",
                "--no-install-recommends",
            ])
            .args(packages),
        Stdout::Stream,
    )?;
    Ok(())
}
