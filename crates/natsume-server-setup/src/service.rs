//! Fixed systemd lifecycle operations for the packaged Server unit.

use crate::{account::SYSTEM_PATH, config::SERVICE_UNIT};
use snafu::{ResultExt as _, Snafu, ensure};
use std::{
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};
use tokio::io::AsyncReadExt as _;

const MAX_ENABLEMENT_BYTES: usize = 64;

/// Lifecycle operations permitted during first installation and rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Makes systemd reread packaged unit files.
    DaemonReload,
    /// Installs boot-time activation links for Server.
    Enable,
    /// Undoes Enable when rolling back a failed first installation.
    Disable,
    /// Starts the newly deployed Server.
    Start,
    /// Stops Server before failed installation files are removed.
    Stop,
}

impl ServiceAction {
    /// Returns fixed systemctl arguments without shell interpretation.
    #[must_use]
    pub fn arguments(self) -> Vec<&'static str> {
        match self {
            Self::DaemonReload => vec!["daemon-reload"],
            Self::Enable => vec!["enable", SERVICE_UNIT],
            Self::Disable => vec!["disable", SERVICE_UNIT],
            Self::Start => vec!["start", SERVICE_UNIT],
            Self::Stop => vec!["stop", SERVICE_UNIT],
        }
    }
}

fn systemctl_command() -> Command {
    let mut command = Command::new("/usr/bin/systemctl");
    command
        .env_clear()
        .env("PATH", SYSTEM_PATH)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit());
    command
}

pub(crate) async fn is_enabled() -> Result<bool, ServiceError> {
    let mut child = tokio::process::Command::from(systemctl_command())
        .args(["is-enabled", SERVICE_UNIT])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context(QueryEnablementSnafu)?;
    let mut output = Vec::new();
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take(MAX_ENABLEMENT_BYTES as u64 + 1)
                .read_to_end(&mut output)
                .await?;
        }
        child.wait().await
    })
    .await
    .context(EnablementTimeoutSnafu)?
    .context(QueryEnablementSnafu)?;
    parse_enablement(status, &output)
}

fn parse_enablement(status: ExitStatus, stdout: &[u8]) -> Result<bool, ServiceError> {
    ensure!(
        stdout.len() <= MAX_ENABLEMENT_BYTES,
        UnknownEnablementSnafu { status }
    );
    // A failed query can have the same exit code as a disabled unit.
    match (status.code(), stdout.trim_ascii()) {
        (Some(0), b"enabled" | b"enabled-runtime") => Ok(true),
        (Some(1..), b"disabled") => Ok(false),
        _ => UnknownEnablementSnafu { status }.fail(),
    }
}

/// Runs systemctl, preserving its stderr diagnostics for the administrator.
///
/// # Errors
/// Returns launch, wait or nonzero exit status failures with the requested action.
pub fn systemctl(action: ServiceAction) -> Result<(), ServiceError> {
    let mut child = systemctl_command()
        .args(action.arguments())
        .stdout(Stdio::inherit())
        .spawn()
        .context(LaunchSnafu { action })?;
    let status = child.wait().context(WaitSnafu { action })?;
    ensure!(status.success(), StatusSnafu { action, status });
    Ok(())
}

/// Systemd failed to apply a requested installation action.
#[derive(Debug, Snafu)]
pub enum ServiceError {
    /// The unit's enablement could not be read.
    #[snafu(display("cannot query systemctl is-enabled"))]
    QueryEnablement {
        /// Process launch or output failure.
        source: std::io::Error,
    },
    /// The enablement query exceeded its time limit.
    #[snafu(display("systemctl is-enabled timed out"))]
    EnablementTimeout {
        /// Elapsed query deadline.
        source: tokio::time::error::Elapsed,
    },
    /// The packaged unit was neither enabled nor explicitly disabled.
    #[snafu(display("cannot determine Server enablement from systemctl is-enabled: {status}"))]
    UnknownEnablement {
        /// Original status including signal termination.
        status: ExitStatus,
    },
    /// The OS could not launch systemctl.
    #[snafu(display("cannot launch systemctl for {action:?}"))]
    Launch {
        /// Installation operation being performed.
        action: ServiceAction,
        /// Original process creation failure.
        source: std::io::Error,
    },
    /// Systemctl started but its exit status could not be collected.
    #[snafu(display("cannot wait for systemctl {action:?}"))]
    Wait {
        /// Installation operation being performed.
        action: ServiceAction,
        /// Original process wait failure.
        source: std::io::Error,
    },
    /// Systemctl reported failure or signal termination.
    #[snafu(display("systemctl {action:?} failed: {status}"))]
    Status {
        /// Installation operation being performed.
        action: ServiceAction,
        /// Original status including signal termination.
        status: ExitStatus,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt as _;

    #[test]
    fn enablement_requires_a_matching_state_and_exit_status() -> Result<(), ServiceError> {
        let success = ExitStatus::from_raw(0);
        let failure = ExitStatus::from_raw(1 << 8);
        assert!(parse_enablement(success, b"enabled\n")?);
        assert!(parse_enablement(success, b"enabled-runtime\n")?);
        assert!(!parse_enablement(failure, b"disabled\n")?);
        let mut oversized = b"disabled".to_vec();
        oversized.resize(MAX_ENABLEMENT_BYTES + 1, b' ');
        for (status, state) in [
            (failure, b"".as_slice()),
            (failure, oversized.as_slice()),
            (failure, b"enabled"),
            (success, b"disabled"),
            (success, b"static"),
            (ExitStatus::from_raw(15), b"disabled"),
        ] {
            assert!(matches!(
                parse_enablement(status, state),
                Err(ServiceError::UnknownEnablement { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn only_fixed_unit_actions_are_constructed() {
        assert_eq!(ServiceAction::DaemonReload.arguments(), ["daemon-reload"]);
        assert_eq!(
            ServiceAction::Enable.arguments(),
            ["enable", "natsume-server.service"]
        );
        assert_eq!(
            ServiceAction::Disable.arguments(),
            ["disable", "natsume-server.service"]
        );
        assert_eq!(
            ServiceAction::Start.arguments(),
            ["start", "natsume-server.service"]
        );
        assert_eq!(
            ServiceAction::Stop.arguments(),
            ["stop", "natsume-server.service"]
        );
    }
}
