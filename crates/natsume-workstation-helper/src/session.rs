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
    activate_greeter, contest_absent, contest_user_absent, fresh_proxy, greeter, power_off,
    terminate,
};

use self::{
    compositor::desktop_ready,
    logind::{
        LOGIN1_SERVICE, LOGIN1_SESSION_INTERFACE, active_session, local_graphical_sessions,
        logind_error, observe_sessions, wait_for_foreground,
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

async fn observe_inner(
    connection: &Connection,
    root: &Path,
) -> Result<ManagedSessionsObservation, ResourceControlError> {
    let boot = read_boot_id(root)?;
    let waiting = local_graphical_sessions(connection, root, SessionRole::Waiting).await?;
    let contest = local_graphical_sessions(connection, root, SessionRole::Contest).await?;
    let mut waiting = observe_sessions(&waiting, boot.clone());
    let mut contest = observe_sessions(&contest, boot);
    for (role, observation) in [
        (SessionRole::Waiting, &mut waiting),
        (SessionRole::Contest, &mut contest),
    ] {
        if observation.state == GraphicalSessionState::Running
            && let Some(session) = observation.session.as_ref()
        {
            observation.desktop_ready = desktop_ready(connection, root, role, session).await;
        }
    }
    crate::waiting::observe(root, &mut waiting)?;
    let active = active_session(connection).await?;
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
        let greeter = greeter(connection, root).await?;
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
    if !desktop_ready(connection, root, role, target).await {
        return Err(unavailable("graphical desktop is not ready"));
    }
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
    let path = &sessions[0].path;
    fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        path.as_str(),
        LOGIN1_SESSION_INTERFACE,
    )
    .await
    .map_err(logind_error)?
    .call::<_, _, ()>("Activate", &())
    .await
    .map_err(logind_error)?;
    wait_for_foreground(connection, &target.logind_session_id).await?;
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
