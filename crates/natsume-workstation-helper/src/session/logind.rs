use std::path::Path;

use natsume_workstation_ipc::{
    GraphicalSession, GraphicalSessionObservation, GraphicalSessionState, ResourceControlError,
    SessionRole,
};
use tokio::time::{Duration, timeout};
use zbus::{Connection, OwnedObjectPath, Proxy, proxy::CacheProperties};

use super::account::{account, account_name, read_boot_id, rejected, unavailable, valid_boot_id};

pub(super) const LOGIN1_SERVICE: &str = "org.freedesktop.login1";
pub(super) const LOGIN1_MANAGER_PATH: &str = "/org/freedesktop/login1";
pub(super) const LOGIN1_MANAGER_INTERFACE: &str = "org.freedesktop.login1.Manager";
pub(super) const LOGIN1_SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";
pub(super) const MANAGED_SEAT: &str = "seat0";

pub(super) type ListedSession = (String, u32, String, String, OwnedObjectPath);

pub(super) struct LocalGraphicalSession {
    pub(super) id: String,
    pub(super) path: OwnedObjectPath,
    pub(super) seat: String,
    pub(super) locked: bool,
    pub(super) is_wayland: bool,
    pub(super) state: GraphicalSessionState,
}

pub(super) fn logind_error(error: zbus::Error) -> ResourceControlError {
    match zbus::fdo::Error::from(error) {
        zbus::fdo::Error::Failed(_)
        | zbus::fdo::Error::NoReply(_)
        | zbus::fdo::Error::Timeout(_)
        | zbus::fdo::Error::Disconnected(_)
        | zbus::fdo::Error::ServiceUnknown(_)
        | zbus::fdo::Error::NameHasNoOwner(_)
        | zbus::fdo::Error::IOError(_)
        | zbus::fdo::Error::NoMemory(_)
        | zbus::fdo::Error::ZBus(zbus::Error::InputOutput(_)) => {
            unavailable("logind operation is unavailable")
        }
        _ => rejected("logind operation was rejected"),
    }
}

pub(crate) async fn fresh_proxy<'a>(
    connection: &'a Connection,
    destination: &'a str,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<Proxy<'a>> {
    zbus::proxy::Builder::<Proxy<'_>>::new(connection)
        .destination(destination)
        .path(path)
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

pub(super) async fn listed_sessions(
    connection: &Connection,
) -> Result<Vec<ListedSession>, ResourceControlError> {
    fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        LOGIN1_MANAGER_PATH,
        LOGIN1_MANAGER_INTERFACE,
    )
    .await
    .map_err(logind_error)?
    .call("ListSessions", &())
    .await
    .map_err(logind_error)
}

pub(super) async fn local_graphical_sessions(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
) -> Result<Vec<LocalGraphicalSession>, ResourceControlError> {
    let listed = listed_sessions(connection).await?;
    graphical_sessions_for_role(connection, root, role, &listed).await
}

pub(super) async fn graphical_sessions_for_role(
    connection: &Connection,
    root: &Path,
    role: SessionRole,
    listed: &[ListedSession],
) -> Result<Vec<LocalGraphicalSession>, ResourceControlError> {
    let expected = account(root, account_name(role))?;
    let mut sessions = Vec::new();
    for (id, uid, user, seat, path) in listed {
        if *uid != expected.uid && user != account_name(role) {
            continue;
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
        if remote || class != "user" || !matches!(kind.as_str(), "x11" | "wayland") {
            continue;
        }
        let locked = session
            .get_property("LockedHint")
            .await
            .map_err(logind_error)?;
        let state: String = session.get_property("State").await.map_err(logind_error)?;
        let state = match state.as_str() {
            "opening" => GraphicalSessionState::Starting,
            "active" | "online" => GraphicalSessionState::Running,
            "closing" => GraphicalSessionState::Terminating,
            _ => GraphicalSessionState::Error,
        };
        sessions.push(LocalGraphicalSession {
            id: id.clone(),
            path: path.clone(),
            seat: seat.clone(),
            locked,
            state,
            is_wayland: kind == "wayland" && *uid == expected.uid && user == account_name(role),
        });
    }
    Ok(sessions)
}

pub(super) async fn active_session(
    connection: &Connection,
) -> Result<String, ResourceControlError> {
    let manager = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        LOGIN1_MANAGER_PATH,
        LOGIN1_MANAGER_INTERFACE,
    )
    .await
    .map_err(logind_error)?;
    let path: OwnedObjectPath = manager
        .call("GetSeat", &(MANAGED_SEAT,))
        .await
        .map_err(logind_error)?;
    let seat = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        path.as_str(),
        "org.freedesktop.login1.Seat",
    )
    .await
    .map_err(logind_error)?;
    let (id, _): (String, OwnedObjectPath) = seat
        .get_property("ActiveSession")
        .await
        .map_err(logind_error)?;
    Ok(id)
}

pub(crate) async fn contest_absent(
    connection: &Connection,
    root: &Path,
) -> Result<bool, ResourceControlError> {
    Ok(
        local_graphical_sessions(connection, root, SessionRole::Contest)
            .await?
            .is_empty(),
    )
}

pub(super) fn observe_sessions(
    sessions: &[LocalGraphicalSession],
    boot_id: String,
) -> GraphicalSessionObservation {
    let (state, session, locked_hint) = match sessions {
        [] => (GraphicalSessionState::None, None, false),
        [session] if session.seat == MANAGED_SEAT && session.is_wayland => (
            session.state,
            matches!(
                session.state,
                GraphicalSessionState::Starting
                    | GraphicalSessionState::Running
                    | GraphicalSessionState::Terminating
            )
            .then(|| GraphicalSession {
                logind_session_id: session.id.clone(),
                boot_id,
            }),
            session.locked,
        ),
        _ => (GraphicalSessionState::Ambiguous, None, false),
    };
    GraphicalSessionObservation {
        state,
        session,
        desktop_ready: false,
        locked_hint,
    }
}

pub(crate) async fn greeter(
    connection: &Connection,
    root: &Path,
) -> Result<Option<(String, OwnedObjectPath)>, ResourceControlError> {
    let listed = listed_sessions(connection).await?;
    greeter_from_list(connection, root, &listed).await
}

pub(super) async fn greeter_from_list(
    connection: &Connection,
    root: &Path,
    listed: &[ListedSession],
) -> Result<Option<(String, OwnedObjectPath)>, ResourceControlError> {
    let gdm = account(root, "gdm")?;
    let mut candidates = Vec::new();
    for (id, uid, _, seat, path) in listed {
        if *uid != gdm.uid || seat != MANAGED_SEAT {
            continue;
        }
        let session = fresh_proxy(
            connection,
            LOGIN1_SERVICE,
            path.as_str(),
            LOGIN1_SESSION_INTERFACE,
        )
        .await
        .map_err(logind_error)?;
        let class: String = session.get_property("Class").await.map_err(logind_error)?;
        let state: String = session.get_property("State").await.map_err(logind_error)?;
        let remote: bool = session.get_property("Remote").await.map_err(logind_error)?;
        if class == "greeter" && state != "closing" && !remote {
            candidates.push((id.clone(), path.clone()));
        }
    }
    if candidates.len() > 1 {
        return Err(rejected("GDM greeter is ambiguous"));
    }
    Ok(candidates.pop())
}

pub(crate) async fn activate_session(
    connection: &Connection,
    id: &str,
    path: &OwnedObjectPath,
) -> Result<(), ResourceControlError> {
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
    wait_for_foreground(connection, id).await
}

pub(super) async fn wait_for_foreground(
    connection: &Connection,
    id: &str,
) -> Result<(), ResourceControlError> {
    // logind can acknowledge Activate before the asynchronous VT transition is
    // reflected by Seat.ActiveSession. Observe that transition, never guess it.
    timeout(Duration::from_secs(2), async {
        while active_session(connection).await? != id {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| unavailable("graphical foreground transition is incomplete"))?
}

pub(super) fn exact_termination_path(
    sessions: &[LocalGraphicalSession],
    target_id: &str,
) -> Result<Option<OwnedObjectPath>, ResourceControlError> {
    let mut matches = sessions.iter().filter(|session| session.id == target_id);
    let target = matches.next();
    if matches.next().is_some() {
        return Err(rejected("graphical session target is not unique"));
    }
    Ok(target.map(|target| target.path.clone()))
}

pub(crate) async fn terminate(
    connection: &Connection,
    root: &Path,
    target: &GraphicalSession,
) -> Result<(), ResourceControlError> {
    if !valid_boot_id(&target.boot_id) {
        return Err(rejected("graphical session target is invalid"));
    }
    if read_boot_id(root)? != target.boot_id {
        return Ok(());
    }
    let sessions = local_graphical_sessions(connection, root, SessionRole::Contest).await?;
    let Some(path) = exact_termination_path(&sessions, &target.logind_session_id)? else {
        return Ok(());
    };
    if sessions.iter().any(|session| {
        session.id == target.logind_session_id
            && (!session.is_wayland || session.seat != MANAGED_SEAT)
    }) {
        return Err(rejected("captured contest role no longer matches"));
    }
    fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        path.as_str(),
        LOGIN1_SESSION_INTERFACE,
    )
    .await
    .map_err(logind_error)?
    .call::<_, _, ()>("Terminate", &())
    .await
    .map_err(logind_error)?;
    let remaining = local_graphical_sessions(connection, root, SessionRole::Contest).await?;
    if exact_termination_path(&remaining, &target.logind_session_id)?.is_some() {
        return Err(unavailable("logind session termination is incomplete"));
    }
    Ok(())
}

/// Uses logind's normal shutdown path so inhibitors and service ordering remain active.
pub(crate) async fn power_off(connection: &Connection) -> Result<(), ResourceControlError> {
    let manager = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        LOGIN1_MANAGER_PATH,
        LOGIN1_MANAGER_INTERFACE,
    )
    .await
    .map_err(logind_error)?;
    let capability: String = manager
        .call("CanPowerOff", &())
        .await
        .map_err(logind_error)?;
    if capability != "yes" {
        return Err(rejected("logind power-off is not available"));
    }
    manager
        .call::<_, _, ()>("PowerOff", &(false))
        .await
        .map_err(logind_error)
}

/// Only `GetUser`'s documented `NoSuchUser` reply proves `RemoveIPC` finalization.
pub(crate) async fn contest_user_absent(
    connection: &Connection,
    root: &Path,
) -> Result<bool, ResourceControlError> {
    let uid = account(root, account_name(SessionRole::Contest))?.uid;
    let manager = fresh_proxy(
        connection,
        LOGIN1_SERVICE,
        LOGIN1_MANAGER_PATH,
        LOGIN1_MANAGER_INTERFACE,
    )
    .await
    .map_err(logind_error)?;
    user_absent_result(
        manager
            .call::<_, _, OwnedObjectPath>("GetUser", &(uid,))
            .await,
    )
}

pub(super) fn user_absent_result(
    result: zbus::Result<OwnedObjectPath>,
) -> Result<bool, ResourceControlError> {
    match result {
        Ok(_) => Ok(false),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.login1.NoSuchUser" =>
        {
            Ok(true)
        }
        Err(error) => Err(logind_error(error)),
    }
}
