mod account;
mod compositor;
mod drain;
mod logind;

#[cfg(test)]
mod tests;

use std::path::Path;

use natsume_workstation_ipc::{
    GraphicalSession, GraphicalSessionObservation, GraphicalSessionState,
    ManagedSessionsObservation, ResourceControlError, SessionForeground, SessionRole,
};
use tokio::time::{Duration, timeout};
use zbus::Connection;

pub(crate) use self::account::{
    account, account_name, read_boot_id, rejected, role_name, unavailable, valid_boot_id,
};
pub use self::compositor::probe_desktop;
pub(crate) use self::drain::{drain_contest, drain_waiting, waiting_replacement_ready};
pub(crate) use self::logind::{
    activate_session as activate_greeter, contest_absent, contest_user_absent, fresh_proxy,
    greeter, power_off, terminate,
};

use self::{
    compositor::ready_desktop_foreground,
    logind::{
        active_session, graphical_sessions_for_role, greeter_from_list, listed_sessions,
        local_graphical_sessions, observe_sessions,
    },
};

const OBSERVATION_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Account {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

pub(crate) async fn observe_waiting_identity(
    connection: &Connection,
    root: &Path,
) -> Result<GraphicalSessionObservation, ResourceControlError> {
    timeout(OBSERVATION_TIMEOUT, async {
        let boot = read_boot_id(root)?;
        let sessions = local_graphical_sessions(connection, root, SessionRole::Waiting).await?;
        let mut waiting = observe_sessions(&sessions, boot);
        crate::waiting::observe(root, &mut waiting)?;
        Ok(waiting)
    })
    .await
    .map_err(|_| unavailable("graphical session observation timed out"))?
}

pub(crate) async fn observe(
    connection: &Connection,
    root: &Path,
) -> Result<ManagedSessionsObservation, ResourceControlError> {
    timeout(OBSERVATION_TIMEOUT, observe_inner(connection, root))
        .await
        .map_err(|_| unavailable("graphical session observation timed out"))?
}

async fn probe_running_desktop(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    observation: &GraphicalSessionObservation,
) -> Option<String> {
    if observation.state != GraphicalSessionState::Running {
        return None;
    }
    ready_desktop_foreground(connection, root, role, observation.session.as_ref()?).await
}

async fn observe_inner(
    connection: &Connection,
    root: &Path,
) -> Result<ManagedSessionsObservation, ResourceControlError> {
    let boot = read_boot_id(root)?;
    let started = std::time::Instant::now();
    let listed = listed_sessions(connection).await?;
    let (waiting, contest) = tokio::try_join!(
        graphical_sessions_for_role(connection, root, SessionRole::Waiting, &listed),
        graphical_sessions_for_role(connection, root, SessionRole::Contest, &listed),
    )?;
    tracing::debug!(
        elapsed_ms = started.elapsed().as_millis(),
        "managed logind sessions read"
    );
    let mut waiting = observe_sessions(&waiting, boot.clone());
    let mut contest = observe_sessions(&contest, boot);
    let (waiting_active, contest_active) = tokio::join!(
        probe_running_desktop(connection, root, SessionRole::Waiting, &waiting),
        probe_running_desktop(connection, root, SessionRole::Contest, &contest),
    );
    let active = active_session(connection).await?;
    (waiting.desktop_ready, contest.desktop_ready) = confirmed_readiness(
        waiting_active.as_deref(),
        contest_active.as_deref(),
        &active,
    );
    crate::waiting::observe(root, &mut waiting)?;
    let foreground = if active.is_empty() {
        SessionForeground::None
    } else if waiting
        .session
        .as_ref()
        .is_some_and(|s| s.logind_session_id == active)
    {
        SessionForeground::Waiting
    } else if contest
        .session
        .as_ref()
        .is_some_and(|s| s.logind_session_id == active)
    {
        SessionForeground::Contest
    } else {
        let greeter = greeter_from_list(connection, root, &listed).await?;
        if greeter.as_ref().is_some_and(|(id, _)| *id == active) {
            SessionForeground::Greeter
        } else {
            SessionForeground::Other
        }
    };
    Ok(ManagedSessionsObservation {
        waiting,
        contest,
        foreground,
    })
}

// A foreground change during either successful probe invalidates the pair.
fn confirmed_readiness(waiting: Option<&str>, contest: Option<&str>, active: &str) -> (bool, bool) {
    if waiting.is_some_and(|id| id != active) || contest.is_some_and(|id| id != active) {
        return (false, false);
    }
    (waiting.is_some(), contest.is_some())
}

pub(crate) async fn activate(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    target: &GraphicalSession,
) -> Result<(), ResourceControlError> {
    if read_boot_id(root)? != target.boot_id {
        return Err(rejected("graphical activation belongs to another boot"));
    }
    let sessions = local_graphical_sessions(connection, root, role).await?;
    let observed = observe_sessions(&sessions, target.boot_id.clone());
    if observed.state != GraphicalSessionState::Running
        || observed.session.as_ref() != Some(target)
        || observed.locked_hint
    {
        return Err(rejected(
            "graphical activation target is stale, ambiguous or locked",
        ));
    }
    let active = ready_desktop_foreground(connection, root, role, target)
        .await
        .ok_or_else(|| unavailable("graphical desktop is not ready"))?;
    activate_after_probe(connection, root, role, target, &active).await?;
    // logind activation precedes Mutter's asynchronous output/input resume.
    // Confirm the same session within the operation budget; never retarget it.
    timeout(Duration::from_secs(2), async {
        loop {
            let observed = observe(connection, root).await?;
            let (actual, foreground) = match role {
                SessionRole::Waiting => (&observed.waiting, SessionForeground::Waiting),
                SessionRole::Contest => (&observed.contest, SessionForeground::Contest),
            };
            if actual.session.as_ref() != Some(target)
                || actual.state != GraphicalSessionState::Running
                || actual.locked_hint
            {
                return Err(rejected(
                    "graphical activation target changed during confirmation",
                ));
            }
            if actual.desktop_ready && observed.foreground == foreground {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| unavailable("graphical activation did not verify"))?
}

async fn activate_after_probe(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    target: &GraphicalSession,
    active: &str,
) -> Result<(), ResourceControlError> {
    // The user-bus probe awaited external work. Recheck the role immediately
    // before invoking logind, including a lock that appeared during the probe.
    let sessions = local_graphical_sessions(connection, root, role).await?;
    let observed = observe_sessions(&sessions, target.boot_id.clone());
    if observed.state != GraphicalSessionState::Running
        || observed.session.as_ref() != Some(target)
        || observed.locked_hint
    {
        return Err(rejected(
            "graphical activation target changed during observation",
        ));
    }
    if active != target.logind_session_id {
        logind::activate_session(connection, &target.logind_session_id, &sessions[0].path).await?;
    }
    Ok(())
}
