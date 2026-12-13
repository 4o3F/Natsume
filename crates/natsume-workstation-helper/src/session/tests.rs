use std::fs;

use natsume_workstation_ipc::{GraphicalSession, GraphicalSessionState, SessionRole};
use tempfile::TempDir;
use zbus::OwnedObjectPath;

use super::{
    account::{BOOT_ID_PATH, account, account_name, read_boot_id, role_name, valid_boot_id},
    drain::clear_failed_waiting_scope,
    logind::{
        ListedSession, LocalGraphicalSession, exact_termination_path, logind_error,
        observe_sessions, user_absent_result, wait_for_foreground,
    },
};

fn candidate(id: &str, path: &str, seat: &str) -> LocalGraphicalSession {
    let path = OwnedObjectPath::try_from(path)
        .unwrap_or_else(|error| panic!("fixture object path failed: {error}"));
    LocalGraphicalSession {
        id: id.to_owned(),
        path,
        seat: seat.to_owned(),
        locked: false,
        is_wayland: true,
        state: GraphicalSessionState::Running,
    }
}

#[test]
fn logind_availability_and_safety_errors_stay_distinct() {
    assert!(matches!(
        logind_error(zbus::fdo::Error::NoReply("timeout".to_owned()).into()),
        natsume_workstation_ipc::ResourceControlError::Unavailable(_)
    ));
    assert!(matches!(
        logind_error(zbus::fdo::Error::AccessDenied("denied".to_owned()).into()),
        natsume_workstation_ipc::ResourceControlError::Rejected(_)
    ));
    assert!(matches!(
        logind_error(zbus::Error::Failure("unknown".to_owned())),
        natsume_workstation_ipc::ResourceControlError::Rejected(_)
    ));
}

#[test]
fn boot_id_requires_canonical_lowercase_uuid() {
    let fixture = TempDir::new().unwrap_or_else(|error| panic!("fixture failed: {error}"));
    let path = fixture.path().join("proc/sys/kernel/random");
    fs::create_dir_all(&path).unwrap_or_else(|error| panic!("fixture directory failed: {error}"));
    fs::write(
        path.join("boot_id"),
        "550e8400-e29b-41d4-a716-446655440000\n",
    )
    .unwrap_or_else(|error| panic!("fixture write failed: {error}"));

    assert!(matches!(
        read_boot_id(fixture.path()).as_deref(),
        Ok("550e8400-e29b-41d4-a716-446655440000")
    ));

    fs::write(
        path.join("boot_id"),
        "550E8400-E29B-41D4-A716-446655440000\n",
    )
    .unwrap_or_else(|error| panic!("fixture rewrite failed: {error}"));
    assert!(matches!(
        read_boot_id(fixture.path()),
        Err(natsume_workstation_ipc::ResourceControlError::Rejected(_))
    ));
    assert!(!valid_boot_id("not-a-boot-id"));
}

#[test]
fn exact_session_never_retargets_or_selects_an_ambiguous_candidate() {
    let replacement = [candidate(
        "c3",
        "/org/freedesktop/login1/session/c3",
        "seat0",
    )];
    assert_eq!(
        exact_termination_path(&replacement, "c2")
            .unwrap_or_else(|error| panic!("absent session lookup failed: {error}")),
        None
    );

    let ambiguous = [
        candidate("c2", "/org/freedesktop/login1/session/c2", "seat0"),
        candidate("c3", "/org/freedesktop/login1/session/c3", "seat0"),
    ];
    assert_eq!(
        exact_termination_path(&ambiguous, "c2")
            .unwrap_or_else(|error| panic!("old session lookup failed: {error}"))
            .unwrap_or_else(|| panic!("old session must be found"))
            .as_str(),
        "/org/freedesktop/login1/session/c2"
    );
}

#[test]
fn a_background_session_is_running_but_another_seat_is_ambiguous() {
    let boot_id = "550e8400-e29b-41d4-a716-446655440000".to_owned();
    let inactive = [candidate(
        "c2",
        "/org/freedesktop/login1/session/c2",
        "seat0",
    )];
    assert_eq!(
        observe_sessions(&inactive, boot_id.clone()).state,
        GraphicalSessionState::Running
    );

    let other_seat = [candidate(
        "c3",
        "/org/freedesktop/login1/session/c3",
        "seat1",
    )];
    assert_eq!(
        observe_sessions(&other_seat, boot_id).state,
        GraphicalSessionState::Ambiguous
    );
}

#[test]
fn lock_hint_and_session_presence_cannot_claim_desktop_readiness() {
    let mut session = candidate("c2", "/org/freedesktop/login1/session/c2", "seat0");
    session.locked = true;
    let observed = observe_sessions(
        &[session],
        "550e8400-e29b-41d4-a716-446655440000".to_owned(),
    );
    assert_eq!(observed.state, GraphicalSessionState::Running);
    assert!(observed.locked_hint);
    assert!(!observed.desktop_ready);
    assert!(observed.session.is_some());
}

#[test]
fn unsupported_graphics_and_multiple_candidates_are_not_absent_or_running() {
    let boot = "550e8400-e29b-41d4-a716-446655440000".to_owned();
    let mut unsupported = candidate("c2", "/org/freedesktop/login1/session/c2", "seat0");
    unsupported.is_wayland = false;
    assert_eq!(
        observe_sessions(&[unsupported], boot.clone()).state,
        GraphicalSessionState::Ambiguous
    );
    let multiple = [
        candidate("c2", "/org/freedesktop/login1/session/c2", "seat0"),
        candidate("c3", "/org/freedesktop/login1/session/c3", "seat0"),
    ];
    let observed = observe_sessions(&multiple, boot);
    assert_eq!(observed.state, GraphicalSessionState::Ambiguous);
    assert!(observed.session.is_none());
    assert!(!observed.desktop_ready);
}

#[test]
fn fixed_accounts_reject_missing_malformed_root_and_uid_aliases()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = TempDir::new()?;
    fs::create_dir(fixture.path().join("etc"))?;
    for contents in [
        "",
        "waiting:x:1002:1002",
        "waiting:x:0:0::/home/waiting:/bin/bash\n",
        "waiting:x:1002:1002::/home/waiting:/bin/bash\nalias:x:1002:1002::/:/bin/bash\n",
        "waiting:x:1002:1002::/home/waiting:/bin/bash\nwaiting:x:1003:1003::/:/bin/bash\n",
    ] {
        fs::write(fixture.path().join("etc/passwd"), contents)?;
        assert!(account(fixture.path(), "waiting").is_err());
    }
    fs::write(
        fixture.path().join("etc/passwd"),
        "waiting:x:1002:1002::/home/waiting:/bin/bash\n",
    )?;
    assert_eq!(account(fixture.path(), "waiting")?.uid, 1002);
    Ok(())
}

#[test]
fn contest_role_resolves_teams_without_adopting_a_legacy_named_account()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = TempDir::new()?;
    fs::create_dir(fixture.path().join("etc"))?;
    let passwd = fixture.path().join("etc/passwd");
    let legacy = "contest:x:1001:1001::/home/contest:/bin/bash\n";
    fs::write(&passwd, legacy)?;
    assert!(account(fixture.path(), account_name(SessionRole::Contest)).is_err());
    fs::write(
        &passwd,
        format!("{legacy}teams:x:1101:1101::/home/teams:/bin/bash\n"),
    )?;
    assert_eq!(
        account(fixture.path(), account_name(SessionRole::Contest))?.uid,
        1101,
    );
    assert_eq!(role_name(SessionRole::Contest), "contest");
    Ok(())
}

#[test]
fn incomplete_lifecycles_keep_identity_without_claiming_readiness() {
    for state in [
        GraphicalSessionState::Starting,
        GraphicalSessionState::Terminating,
    ] {
        let mut session = candidate("c2", "/org/freedesktop/login1/session/c2", "seat0");
        session.state = state;
        let observed = observe_sessions(
            &[session],
            "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        );
        assert_eq!(observed.state, state);
        assert!(observed.session.is_some());
        assert!(!observed.desktop_ready);
    }
}

struct TestSeat(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[zbus::interface(name = "org.freedesktop.login1.Seat")]
impl TestSeat {
    #[zbus(property)]
    fn active_session(&self) -> (String, OwnedObjectPath) {
        let reads = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let id = if reads == 0 { "old" } else { "c2" };
        (
            id.to_owned(),
            OwnedObjectPath::try_from("/session")
                .unwrap_or_else(|error| panic!("fixture path: {error}")),
        )
    }
}

struct TestLogin {
    lists: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    probes: tokio::sync::Barrier,
    completed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for TestLogin {
    fn default() -> Self {
        Self {
            lists: std::sync::Arc::default(),
            probes: tokio::sync::Barrier::new(2),
            completed: std::sync::Arc::default(),
        }
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl TestLogin {
    async fn get_user(&self, uid: u32) -> zbus::fdo::Result<OwnedObjectPath> {
        assert!(matches!(uid, 1001 | 1002));
        // Release both calls before the client can time out the first probe.
        tokio::time::timeout(std::time::Duration::from_secs(1), self.probes.wait())
            .await
            .map_err(|_| zbus::fdo::Error::Failed("probes did not overlap".to_owned()))?;
        self.completed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(zbus::fdo::Error::Failed("probe unavailable".to_owned()))
    }

    fn list_sessions(&self) -> Vec<ListedSession> {
        self.lists.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        [
            ("c1", 1001, "teams", "/contest"),
            ("c2", 1002, "waiting", "/waiting"),
        ]
        .into_iter()
        .map(|(id, uid, name, path)| {
            (
                id.to_owned(),
                uid,
                name.to_owned(),
                "seat0".to_owned(),
                OwnedObjectPath::try_from(path).unwrap_or_else(|e| panic!("fixture path: {e}")),
            )
        })
        .collect()
    }

    #[allow(clippy::unused_self)]
    fn get_seat(&self, seat: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        assert_eq!(seat, "seat0");
        OwnedObjectPath::try_from("/seat")
            .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
    }
}

#[tokio::test]
async fn activation_waits_for_the_observed_foreground_transition()
-> Result<(), Box<dyn std::error::Error>> {
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (server, client) = tokio::net::UnixStream::pair()?;
    let server = zbus::connection::Builder::unix_stream(server.into_std()?)
        .server(zbus::Guid::generate())
        .p2p()
        .serve_at("/org/freedesktop/login1", TestLogin::default())
        .serve_at("/seat", TestSeat(reads.clone()));
    let client = zbus::connection::Builder::unix_stream(client.into_std()?).p2p();
    let (_server, client) = tokio::try_join!(server.build(), client.build())?;
    wait_for_foreground(&client, "c2").await?;
    assert!(reads.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    assert!(wait_for_foreground(&client, "never-active").await.is_err());
    Ok(())
}

#[derive(Debug, snafu::Snafu)]
enum ObservationTestError {
    #[snafu(context(false))]
    Io { source: std::io::Error },
    #[snafu(context(false))]
    Bus { source: zbus::Error },
    #[snafu(context(false))]
    Control {
        source: natsume_workstation_ipc::ResourceControlError,
    },
}

#[tokio::test]
async fn shared_listing_and_parallel_probes_recheck_the_final_foreground()
-> Result<(), ObservationTestError> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root = TempDir::new()?;
    let root = root.path();
    let boot = "550e8400-e29b-41d4-a716-446655440000";
    fs::create_dir_all(root.join("proc/sys/kernel/random"))?;
    fs::create_dir(root.join("etc"))?;
    fs::write(root.join(BOOT_ID_PATH), boot)?;
    fs::write(
        root.join("etc/passwd"),
        "waiting:x:1002:1002::/home/waiting:/bin/bash\nteams:x:1001:1001::/home/teams:/bin/bash\n",
    )?;

    let login = TestLogin::default();
    let lists = login.lists.clone();
    let completed = login.completed.clone();
    let (server, client) = tokio::net::UnixStream::pair()?;
    let server = zbus::connection::Builder::unix_stream(server.into_std()?)
        .server(zbus::Guid::generate())
        .p2p()
        .serve_at("/org/freedesktop/login1", login)
        .serve_at("/seat", TestSeat(Arc::new(AtomicUsize::new(1))))
        .serve_at(
            "/contest",
            ScopeSession {
                case: Arc::default(),
                old: false,
            },
        )
        .serve_at(
            "/waiting",
            ScopeSession {
                case: Arc::default(),
                old: false,
            },
        );
    let client = zbus::connection::Builder::unix_stream(client.into_std()?).p2p();
    let (_server, client) = tokio::try_join!(server.build(), client.build())?;

    let observed = super::observe(&client, root).await?;
    assert_eq!(completed.load(Ordering::SeqCst), 2);
    assert_eq!(lists.load(Ordering::SeqCst), 1);
    assert_eq!(
        observed.foreground,
        natsume_workstation_ipc::SessionForeground::Waiting
    );
    assert!(!observed.waiting.desktop_ready);
    assert!(!observed.contest.desktop_ready);

    // The fixture has no Activate method. The foreground target still requires a fresh identity check.
    let waiting = GraphicalSession {
        boot_id: boot.to_owned(),
        logind_session_id: "c2".to_owned(),
    };
    super::activate_after_probe(&client, root, SessionRole::Waiting, &waiting, "c2").await?;
    assert_eq!(lists.load(Ordering::SeqCst), 2);
    assert!(
        super::activate_after_probe(&client, root, SessionRole::Waiting, &waiting, "c1")
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn readiness_requires_a_consistent_foreground_for_all_successful_probes() {
    use super::confirmed_readiness;
    assert_eq!(confirmed_readiness(Some("a"), Some("a"), "a"), (true, true));
    assert_eq!(confirmed_readiness(None, Some("a"), "a"), (false, true));
    assert_eq!(
        confirmed_readiness(Some("a"), Some("b"), "a"),
        (false, false)
    );
    assert_eq!(
        confirmed_readiness(Some("a"), Some("a"), "b"),
        (false, false)
    );
}

struct ScopeCase {
    session_state: &'static str,
    seat: &'static str,
    kind: &'static str,
    uid: u32,
    scope: &'static str,
    unit_state: &'static str,
    cgroup: Option<&'static str>,
}

impl Default for ScopeCase {
    fn default() -> Self {
        Self {
            session_state: "closing",
            seat: "seat0",
            kind: "wayland",
            uid: 1002,
            scope: "session-c1.scope",
            unit_state: "failed",
            cgroup: Some(""),
        }
    }
}

struct ScopeLogin(std::sync::Arc<ScopeCase>);

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl ScopeLogin {
    fn list_sessions(&self) -> Vec<ListedSession> {
        [
            ("c1", self.0.uid, self.0.seat, "/old"),
            ("c2", 1002, "seat0", "/new"),
        ]
        .into_iter()
        .map(|(id, uid, seat, path)| {
            (
                id.to_owned(),
                uid,
                "waiting".to_owned(),
                seat.to_owned(),
                OwnedObjectPath::try_from(path).unwrap_or_else(|e| panic!("fixture path: {e}")),
            )
        })
        .collect()
    }
}

struct ScopeSession {
    case: std::sync::Arc<ScopeCase>,
    old: bool,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
#[allow(clippy::unused_self)]
impl ScopeSession {
    #[zbus(property)]
    fn remote(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn class(&self) -> &'static str {
        "user"
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        self.case.kind
    }
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn state(&self) -> &str {
        if self.old {
            self.case.session_state
        } else {
            "active"
        }
    }
    #[zbus(property)]
    fn scope(&self) -> &str {
        if self.old {
            self.case.scope
        } else {
            "session-c2.scope"
        }
    }
    #[zbus(property)]
    fn leader(&self) -> u32 {
        610
    }
}

struct ScopeManager;

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
#[allow(clippy::unused_self)]
impl ScopeManager {
    fn get_unit(&self, name: &str) -> OwnedObjectPath {
        assert_eq!(
            name, "session-c1.scope",
            "must never address the replacement scope"
        );
        OwnedObjectPath::try_from("/old_scope").unwrap_or_else(|e| panic!("fixture path: {e}"))
    }
}

struct ScopeUnit {
    case: std::sync::Arc<ScopeCase>,
    resets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl ScopeUnit {
    #[zbus(property)]
    fn active_state(&self) -> &str {
        self.case.unit_state
    }
    fn reset_failed(&self) {
        self.resets
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct ScopeControl(std::sync::Arc<ScopeCase>);

#[zbus::interface(name = "org.freedesktop.systemd1.Scope")]
impl ScopeControl {
    #[zbus(property)]
    fn control_group(&self) -> zbus::fdo::Result<&str> {
        self.0
            .cgroup
            .ok_or_else(|| zbus::fdo::Error::Failed("fixture observation failure".to_owned()))
    }
}

#[tokio::test]
async fn only_the_captured_dead_empty_failed_waiting_scope_is_reset()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let boot = "550e8400-e29b-41d4-a716-446655440000";
    for name in [
        "dead",
        "uncaptured",
        "old-boot",
        "missing",
        "replacement",
        "live-leader",
        "active-login",
        "wrong-seat",
        "x11",
        "wrong-uid",
        "wrong-scope",
        "active-scope",
        "occupied-scope",
        "unreadable-cgroup",
    ] {
        let mut case = ScopeCase::default();
        let mut captured = Some(("c1", boot));
        match name {
            "uncaptured" => captured = None,
            "old-boot" => captured = Some(("c1", "550e8400-e29b-41d4-a716-446655440001")),
            "missing" => captured = Some(("missing", boot)),
            "replacement" => captured = Some(("c2", boot)),
            "active-login" => case.session_state = "active",
            "wrong-seat" => case.seat = "seat1",
            "x11" => case.kind = "x11",
            "wrong-uid" => case.uid = 1001,
            "wrong-scope" => case.scope = "session-c2.scope",
            "active-scope" => case.unit_state = "active",
            "occupied-scope" => case.cgroup = Some("/user.slice/occupied"),
            "unreadable-cgroup" => case.cgroup = None,
            "dead" | "live-leader" => {}
            _ => unreachable!(),
        }
        let root = TempDir::new()?;
        fs::create_dir_all(root.path().join("proc/sys/kernel/random"))?;
        fs::create_dir_all(root.path().join("etc"))?;
        fs::write(root.path().join(BOOT_ID_PATH), boot)?;
        fs::write(
            root.path().join("etc/passwd"),
            "waiting:x:1002:1002::/home/waiting:/bin/bash\n",
        )?;
        if name == "live-leader" {
            fs::create_dir(root.path().join("proc/610"))?;
        }
        let case = Arc::new(case);
        let resets = Arc::new(AtomicUsize::new(0));
        let (server, client) = tokio::net::UnixStream::pair()?;
        let server = zbus::connection::Builder::unix_stream(server.into_std()?)
            .server(zbus::Guid::generate())
            .p2p()
            .serve_at("/org/freedesktop/login1", ScopeLogin(case.clone()))
            .serve_at(
                "/old",
                ScopeSession {
                    case: case.clone(),
                    old: true,
                },
            )
            .serve_at(
                "/new",
                ScopeSession {
                    case: case.clone(),
                    old: false,
                },
            )
            .serve_at("/org/freedesktop/systemd1", ScopeManager)
            .serve_at(
                "/old_scope",
                ScopeUnit {
                    case: case.clone(),
                    resets: resets.clone(),
                },
            )
            .serve_at("/old_scope", ScopeControl(case));
        let client = zbus::connection::Builder::unix_stream(client.into_std()?).p2p();
        let (_server, client) = tokio::try_join!(server.build(), client.build())?;
        let captured = captured.map(|(id, boot)| GraphicalSession {
            logind_session_id: id.to_owned(),
            boot_id: boot.to_owned(),
        });
        let result = clear_failed_waiting_scope(&client, root.path(), captured.as_ref()).await;
        assert_eq!(
            result.is_err(),
            matches!(name, "wrong-scope" | "unreadable-cgroup"),
            "{name}"
        );
        assert_eq!(
            resets.load(Ordering::SeqCst),
            usize::from(name == "dead"),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn only_specific_get_user_no_such_user_proves_finalization()
-> Result<(), crate::home::cleanup::tests::TestError> {
    assert!(!user_absent_result(Ok(OwnedObjectPath::try_from(
        "/user/2000"
    )?))?);
    let missing = zbus::Error::MethodError(
        zbus::names::OwnedErrorName::try_from("org.freedesktop.login1.NoSuchUser")?,
        None,
        zbus::message::Message::method_call("/", "GetUser").build(&())?,
    );
    assert!(user_absent_result(Err(missing))?);
    for error in [
        zbus::fdo::Error::UnknownObject("gone".to_owned()),
        zbus::fdo::Error::AccessDenied("denied".to_owned()),
        zbus::fdo::Error::NoReply("timeout".to_owned()),
    ] {
        assert!(user_absent_result(Err(error.into())).is_err());
    }
    Ok(())
}
