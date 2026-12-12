use std::{fs, path::Path};

use natsume_workstation_ipc::{GraphicalSession, ResourceControlError, SessionRole};
use tokio::time::{Duration, timeout};
use zbus::{Connection, OwnedObjectPath};

use super::{
    account::{account, account_name, rejected, role_name, unavailable},
    logind::{
        LOGIN1_MANAGER_INTERFACE, LOGIN1_MANAGER_PATH, LOGIN1_SERVICE, LOGIN1_SESSION_INTERFACE,
        MANAGED_SEAT, active_session, fresh_proxy,
    },
};

/// Returns the captured seat0 foreground only when all desktop checks pass.
pub(super) async fn ready_desktop_foreground(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    session: &GraphicalSession,
) -> Option<String> {
    let started = std::time::Instant::now();
    let operation = async {
        let expected = account(root, account_name(role))
            .map_err(|_| zbus::Error::Failure("account unavailable".to_owned()))?;
        let manager = fresh_proxy(
            connection,
            LOGIN1_SERVICE,
            LOGIN1_MANAGER_PATH,
            LOGIN1_MANAGER_INTERFACE,
        )
        .await?;
        let path: OwnedObjectPath = manager.call("GetUser", &(expected.uid,)).await?;
        let user = fresh_proxy(
            connection,
            LOGIN1_SERVICE,
            path.as_str(),
            "org.freedesktop.login1.User",
        )
        .await?;
        let (user_display, _): (String, OwnedObjectPath) = user.get_property("Display").await?;
        if user_display != session.logind_session_id {
            return Ok(None);
        }
        let active_before = active_session(connection)
            .await
            .map_err(|_| zbus::Error::Failure("foreground unavailable".to_owned()))?;
        let output = tokio::process::Command::new("/usr/bin/setpriv")
            .args([
                "--reuid",
                &expected.uid.to_string(),
                "--regid",
                &expected.gid.to_string(),
                "--clear-groups",
                "--no-new-privs",
                "/usr/lib/natsume/natsume-privileged-helper",
                "desktop-status",
                role_name(role),
            ])
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|_| zbus::Error::Failure("desktop probe unavailable".to_owned()))?;
        let active_after = active_session(connection)
            .await
            .map_err(|_| zbus::Error::Failure("foreground unavailable".to_owned()))?;
        let (display_after, _): (String, OwnedObjectPath) = user.get_property("Display").await?;
        // Both the role and its foreground must remain the captured observation.
        let expected_foreground: &[u8] = if active_before == session.logind_session_id {
            b"true\n"
        } else {
            b"false\n"
        };
        Ok::<_, zbus::Error>(
            (output.status.success()
                && output.stdout == expected_foreground
                && active_before == active_after
                && display_after == session.logind_session_id)
                .then_some(active_after),
        )
    };
    let result = timeout(Duration::from_secs(2), operation).await;
    tracing::debug!(
        role = role_name(role),
        elapsed_ms = started.elapsed().as_millis(),
        timed_out = result.is_err(),
        ready = matches!(result, Ok(Ok(Some(_)))),
        "desktop probe completed"
    );
    result.ok()?.ok()?
}

async fn role_foreground(uid: u32) -> Result<bool, ResourceControlError> {
    let connection = Connection::system().await?;
    let manager = fresh_proxy(
        &connection,
        LOGIN1_SERVICE,
        LOGIN1_MANAGER_PATH,
        LOGIN1_MANAGER_INTERFACE,
    )
    .await?;
    let path: OwnedObjectPath = manager.call("GetUser", &(uid,)).await?;
    let user = fresh_proxy(
        &connection,
        LOGIN1_SERVICE,
        path.as_str(),
        "org.freedesktop.login1.User",
    )
    .await?;
    let (id, path): (String, OwnedObjectPath) = user.get_property("Display").await?;
    if id.is_empty() {
        return Err(unavailable("managed graphical session is unavailable"));
    }
    let session = fresh_proxy(
        &connection,
        LOGIN1_SERVICE,
        path.as_str(),
        LOGIN1_SESSION_INTERFACE,
    )
    .await?;
    let (owner, _): (u32, OwnedObjectPath) = session.get_property("User").await?;
    let (seat, _): (String, OwnedObjectPath) = session.get_property("Seat").await?;
    if owner != uid
        || seat != MANAGED_SEAT
        || session.get_property::<String>("Type").await? != "wayland"
        || session.get_property::<String>("Class").await? != "user"
        || session.get_property::<bool>("Remote").await?
    {
        return Err(rejected("managed Wayland session identity is invalid"));
    }
    Ok(session.get_property("Active").await?)
}

async fn require_session_manager(bus: &Connection, uid: u32) -> Result<(), ResourceControlError> {
    let dbus = zbus::fdo::DBusProxy::new(bus).await?;
    let manager_owner = dbus
        .get_name_owner("org.gnome.SessionManager".try_into()?)
        .await
        .map_err(zbus::Error::from)?;
    if dbus
        .get_connection_unix_user(manager_owner.into())
        .await
        .map_err(zbus::Error::from)?
        != uid
    {
        return Err(rejected("GNOME session manager owner is invalid"));
    }
    let gnome = fresh_proxy(
        bus,
        "org.gnome.SessionManager",
        "/org/gnome/SessionManager",
        "org.gnome.SessionManager",
    )
    .await?;
    if !gnome.call::<_, _, bool>("IsSessionRunning", &()).await? {
        return Err(unavailable("GNOME desktop is still starting"));
    }
    Ok(())
}

async fn compositor_context(
    role: SessionRole,
    uid: u32,
) -> Result<(crate::processes::Identity, bool), ResourceControlError> {
    let address = format!("unix:path=/run/user/{uid}/bus");
    let bus = zbus::connection::Builder::address(address.as_str())
        .method_timeout(Duration::from_secs(1))
        .build()
        .await?;
    let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
    let (name, executable) = match role {
        SessionRole::Waiting => ("org.gnome.Kiosk", "/usr/bin/gnome-kiosk"),
        SessionRole::Contest => ("org.gnome.Shell", "/usr/bin/gnome-shell"),
    };
    let owner = dbus
        .get_name_owner(name.try_into()?)
        .await
        .map_err(zbus::Error::from)?;
    if dbus
        .get_connection_unix_user(owner.clone().into())
        .await
        .map_err(zbus::Error::from)?
        != uid
    {
        return Err(rejected("compositor owner is not the managed user"));
    }
    let pid = dbus
        .get_connection_unix_process_id(owner.clone().into())
        .await
        .map_err(zbus::Error::from)?;
    let pid = i32::try_from(pid).map_err(|_| rejected("compositor PID is invalid"))?;
    let process = procfs::process::Process::new(pid)
        .map_err(|_| unavailable("compositor process is unavailable"))?;
    let expected_executable = fs::canonicalize(executable)
        .map_err(|_| unavailable("the compositor executable is unavailable"))?;
    if process.exe().ok().as_ref() != Some(&expected_executable) {
        return Err(rejected("compositor executable is invalid"));
    }
    let identity = crate::processes::Identity {
        pid,
        start: process
            .stat()
            .map_err(|_| unavailable("compositor identity is unavailable"))?
            .starttime,
    };
    require_session_manager(&bus, uid).await?;
    let display_owner = dbus
        .get_name_owner("org.gnome.Mutter.DisplayConfig".try_into()?)
        .await
        .map_err(zbus::Error::from)?;
    if dbus
        .get_connection_unix_process_id(display_owner.clone().into())
        .await
        .map_err(zbus::Error::from)?
        != u32::try_from(pid).map_err(|_| rejected("compositor PID is invalid"))?
        || dbus
            .get_connection_unix_user(display_owner.into())
            .await
            .map_err(zbus::Error::from)?
            != uid
    {
        return Err(rejected(
            "display configuration belongs to another compositor",
        ));
    }
    let foreground = role_foreground(uid).await?;
    if foreground {
        let display = fresh_proxy(
            &bus,
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
        )
        .await?;
        if display.get_property::<i32>("PowerSaveMode").await? != 0 {
            return Err(unavailable("foreground Wayland display is not powered on"));
        }
    }
    Ok((identity, foreground))
}

/// Queries the fixed role's GNOME and Wayland protocols under that role's UID.
/// Returns the current foreground state for the parent's consistency check.
///
/// # Errors
/// Rejects wrong users, missing owners, invalid outputs and unavailable input.
pub async fn probe_desktop(role: SessionRole) -> Result<bool, ResourceControlError> {
    let expected = account(Path::new("/"), account_name(role))?;
    if rustix::process::getuid().as_raw() != expected.uid
        || rustix::process::geteuid().as_raw() != expected.uid
    {
        return Err(rejected("desktop probe requires its fixed role identity"));
    }
    let (identity, foreground) = timeout(
        Duration::from_secs(1),
        compositor_context(role, expected.uid),
    )
    .await
    .map_err(|_| unavailable("GNOME compositor observation timed out"))??;
    crate::display::probe(expected.uid, identity.pid, foreground)?;
    if crate::processes::start_time(Path::new("/"), identity.pid)? != Some(identity.start) {
        return Err(unavailable("compositor changed during display observation"));
    }
    Ok(foreground)
}
