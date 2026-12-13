use std::{fs, path::Path};

use natsume_workstation_ipc::{
    GraphicalSession, GraphicalSessionState, ResourceControlError, SessionRole,
};
use rustix::process::Signal;
use tokio::time::{Duration, Instant, sleep};
use zbus::{Connection, OwnedObjectPath};

use super::{
    account::{account, account_name, read_boot_id, rejected, unavailable},
    compositor::ready_desktop_foreground,
    logind::{
        LOGIN1_SERVICE, LOGIN1_SESSION_INTERFACE, MANAGED_SEAT, contest_user_absent,
        exact_termination_path, fresh_proxy, listed_sessions, local_graphical_sessions,
        logind_error, observe_sessions,
    },
};

/// Drain only the captured contest generation. Unexpected logins are a fault,
/// including remote/TTY sessions which ordinary desktop observation ignores.
pub(crate) async fn drain_contest(
    connection: &Connection,
    root: &Path,
    captured: Option<&GraphicalSession>,
) -> Result<(), ResourceControlError> {
    drain(connection, root, SessionRole::Contest, captured).await
}

pub(crate) async fn drain_waiting(
    connection: &Connection,
    root: &Path,
    captured: Option<&GraphicalSession>,
) -> Result<(), ResourceControlError> {
    drain(connection, root, SessionRole::Waiting, captured).await
}

/// GDM may auto-login waiting after the captured session has fully disappeared.
/// Reuse that healthy replacement; never drain a new session as the old one.
pub(crate) async fn waiting_replacement_ready(
    connection: &Connection,
    root: &Path,
    captured: Option<&GraphicalSession>,
) -> Result<bool, ResourceControlError> {
    clear_failed_waiting_scope(connection, root, captured).await?;
    let sessions = local_graphical_sessions(connection, root, SessionRole::Waiting).await?;
    let observed = observe_sessions(&sessions, read_boot_id(root)?);
    let Some(replacement) = observed.session.as_ref().filter(|session| {
        observed.state == GraphicalSessionState::Running
            && !observed.locked_hint
            && Some(*session) != captured
    }) else {
        return Ok(false);
    };
    // This additionally rejects other waiting UID sessions, including TTY/SSH
    // which the graphical observation intentionally does not enumerate.
    require_captured_role(connection, root, SessionRole::Waiting, Some(replacement)).await?;
    Ok(
        ready_desktop_foreground(connection, root, SessionRole::Waiting, replacement)
            .await
            .is_some(),
    )
}

/// A timed-out GDM worker can leave an empty failed scope keeping the captured
/// login in `closing`. Reset only that dead scope, even if GDM has already
/// created another waiting login. Ordinary observation never performs cleanup.
pub(super) async fn clear_failed_waiting_scope(
    connection: &Connection,
    root: &Path,
    captured: Option<&GraphicalSession>,
) -> Result<(), ResourceControlError> {
    let Some(captured) = captured.filter(|s| !s.logind_session_id.is_empty()) else {
        return Ok(());
    };
    if read_boot_id(root)? != captured.boot_id {
        return Ok(());
    }
    let sessions = local_graphical_sessions(connection, root, SessionRole::Waiting).await?;
    let Some(path) = exact_termination_path(&sessions, &captured.logind_session_id)? else {
        return Ok(());
    };
    if !sessions.iter().any(|s| {
        s.id == captured.logind_session_id
            && s.is_wayland
            && s.seat == MANAGED_SEAT
            && s.state == GraphicalSessionState::Terminating
    }) {
        return Ok(());
    }
    let session = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        path.as_str(),
        LOGIN1_SESSION_INTERFACE,
    )
    .await
    .map_err(logind_error)?;
    let scope: String = session.get_property("Scope").await.map_err(logind_error)?;
    if scope != format!("session-{}.scope", captured.logind_session_id) {
        return Err(rejected("captured waiting scope does not match"));
    }
    let leader: u32 = session.get_property("Leader").await.map_err(logind_error)?;
    if leader <= 1 {
        return Err(rejected("captured waiting leader is invalid"));
    }
    match fs::symlink_metadata(root.join("proc").join(leader.to_string())) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(unavailable("captured waiting leader cannot be inspected")),
    }
    let systemd = fresh_proxy(
        connection,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await
    .map_err(logind_error)?;
    let path: OwnedObjectPath = match systemd.call("GetUnit", &(&scope,)).await {
        Ok(path) => path,
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
        {
            return Ok(());
        }
        Err(error) => return Err(logind_error(error)),
    };
    let unit = fresh_proxy(
        connection,
        "org.freedesktop.systemd1",
        path.as_str(),
        "org.freedesktop.systemd1.Unit",
    )
    .await
    .map_err(logind_error)?;
    let state: String = unit
        .get_property("ActiveState")
        .await
        .map_err(logind_error)?;
    if state != "failed" {
        return Ok(());
    }
    let scope = fresh_proxy(
        connection,
        "org.freedesktop.systemd1",
        path.as_str(),
        "org.freedesktop.systemd1.Scope",
    )
    .await
    .map_err(logind_error)?;
    let cgroup: String = scope
        .get_property("ControlGroup")
        .await
        .map_err(logind_error)?;
    if cgroup.is_empty() {
        unit.call::<_, _, ()>("ResetFailed", &())
            .await
            .map_err(logind_error)?;
    }
    Ok(())
}

async fn drain(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    captured: Option<&GraphicalSession>,
) -> Result<(), ResourceControlError> {
    let uid = account(root, account_name(role))?.uid;
    require_captured_role(connection, root, role, captured).await?;
    crate::login::cancel(connection, root, role).await?;
    if let Some(path) = require_captured_role(connection, root, role, captured).await? {
        let result = fresh_proxy(
            connection,
            LOGIN1_SERVICE,
            path.as_str(),
            LOGIN1_SESSION_INTERFACE,
        )
        .await
        .map_err(logind_error)?
        .call::<_, _, ()>("Terminate", &())
        .await;
        if let Err(error) = result {
            require_captured_role(connection, root, role, captured).await?;
            if !matches!(&error, zbus::Error::MethodError(name, _, _) if name.as_str() == "org.freedesktop.login1.NoSuchSession")
            {
                return Err(logind_error(error));
            }
        }
    }
    let systemd = fresh_proxy(
        connection,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await
    .map_err(|_| unavailable("managed user manager is unavailable"))?;
    let unit = format!("user@{uid}.service");
    let path: OwnedObjectPath = systemd
        .call("LoadUnit", &(&unit,))
        .await
        .map_err(|_| unavailable("managed user manager is unavailable"))?;
    let _: OwnedObjectPath = systemd
        .call("StopUnit", &(&unit, "replace"))
        .await
        .map_err(|_| unavailable("managed user manager cannot be stopped"))?;
    let user = fresh_proxy(
        connection,
        "org.freedesktop.systemd1",
        path.as_str(),
        "org.freedesktop.systemd1.Unit",
    )
    .await
    .map_err(|_| unavailable("managed user manager is unavailable"))?;
    let started = Instant::now();
    loop {
        let remaining = require_captured_role(connection, root, role, captured).await?;
        let processes = crate::processes::owned_by(root, uid)?;
        let state: String = user
            .get_property("ActiveState")
            .await
            .map_err(|_| unavailable("managed user manager state is unavailable"))?;
        if remaining.is_none()
            && processes.is_empty()
            && matches!(state.as_str(), "inactive" | "failed")
            && (role == SessionRole::Waiting
                || (crate::admission::require_no_workers(root).is_ok()
                    && contest_user_absent(connection, root).await?))
        {
            return Ok(());
        }
        let signal = if started.elapsed() < Duration::from_secs(1) {
            Signal::TERM
        } else {
            Signal::KILL
        };
        if role == SessionRole::Contest {
            crate::admission::stop_workers(root, signal)?;
        }
        for identity in processes {
            crate::processes::signal(identity, signal)?;
        }
        if signal == Signal::KILL
            && let Some(path) = remaining
        {
            // UID drainage does not reach the root GDM worker. Its exact
            // captured session scope is also ours to terminate, not GDM itself.
            fresh_proxy(
                connection,
                LOGIN1_SERVICE,
                path.as_str(),
                LOGIN1_SESSION_INTERFACE,
            )
            .await
            .map_err(logind_error)?
            .call::<_, _, ()>("Kill", &("all", 9_i32))
            .await
            .map_err(logind_error)?;
        }
        if started.elapsed() >= Duration::from_secs(5) {
            return Err(unavailable("managed user drainage is incomplete"));
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn require_captured_role(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    captured: Option<&GraphicalSession>,
) -> Result<Option<OwnedObjectPath>, ResourceControlError> {
    let name = account_name(role);
    let uid = account(root, name)?.uid;
    let boot = read_boot_id(root)?;
    let mut matching = listed_sessions(connection)
        .await?
        .into_iter()
        .filter(|(_, actual_uid, actual_name, _, _)| *actual_uid == uid || actual_name == name);
    let Some((id, actual_uid, actual_name, seat, path)) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some()
        || actual_uid != uid
        || actual_name != name
        || seat != MANAGED_SEAT
        || captured
            .is_none_or(|expected| expected.boot_id != boot || expected.logind_session_id != id)
    {
        return Err(rejected("managed drainage found an uncaptured session"));
    }
    let session = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        path.as_str(),
        LOGIN1_SESSION_INTERFACE,
    )
    .await
    .map_err(logind_error)?;
    let remote: bool = session.get_property("Remote").await.map_err(logind_error)?;
    let class: String = session.get_property("Class").await.map_err(logind_error)?;
    let kind: String = session.get_property("Type").await.map_err(logind_error)?;
    if remote || class != "user" || kind != "wayland" {
        return Err(rejected("managed drainage found an unsupported session"));
    }
    Ok(Some(path))
}
