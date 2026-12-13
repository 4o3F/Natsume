#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    application::run_application()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt().with_target(false).init();
    tracing::error!("the workstation Session Agent requires Linux with GNOME Wayland");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod application {
    use std::{
        env,
        ffi::OsStr,
        fs::{self, File, OpenOptions},
        io::{self, Write as _},
        os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
        path::Path,
        process::ExitCode,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use futures_util::{Stream, StreamExt as _};
    use natsume_workstation_agent::ui;
    use natsume_workstation_ipc::{
        BindingSubmission, Device1Proxy, GraphicalSession, SESSION_AGENT_SINGLETON_RELATIVE_PATH,
        SessionAgentLease, SessionPresentation, SessionScreenKind, SessionUiChanged,
        SessionUiSnapshot,
    };
    use rustix::fs::{FlockOperation, flock};
    use slint::winit_030::winit::platform::wayland::EventLoopBuilderExtWayland as _;
    use tokio::{
        sync::{mpsc, watch},
        time::Instant,
    };
    use uuid::Uuid;

    const LOGGING_FAILURE_ID: &str = "NATSUME_SESSION_AGENT_LOGGING_INIT_FAILED";
    const EVENT_LOOP_FAILURE_REASON: &str = "slint_event_loop_failed";
    const BOOT_ID_PATH: &str = "/proc/sys/kernel/random/boot_id";

    enum RunError {
        Invocation(&'static str),
        Identity(&'static str),
        Platform(slint::PlatformError),
        Runtime(io::Error),
    }

    enum ConnectionEnd {
        Disconnected(&'static str),
        Shutdown,
    }

    fn canonical_boot_id() -> Result<String, RunError> {
        let encoded = fs::read_to_string(BOOT_ID_PATH)
            .map_err(|_| RunError::Identity("boot identity is unavailable"))?;
        let encoded = encoded.trim();
        let boot_id =
            Uuid::parse_str(encoded).map_err(|_| RunError::Identity("boot identity is invalid"))?;
        let canonical = boot_id.hyphenated().to_string();
        if canonical != encoded {
            return Err(RunError::Identity("boot identity is invalid"));
        }
        Ok(canonical)
    }

    fn session_identity() -> Result<GraphicalSession, RunError> {
        let logind_session_id = env::var("XDG_SESSION_ID")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_default();
        match env::var("XDG_SESSION_TYPE").as_deref() {
            Ok("wayland") => {}
            _ => return Err(RunError::Identity("graphical session type is unsupported")),
        }
        Ok(GraphicalSession {
            logind_session_id,
            boot_id: canonical_boot_id()?,
        })
    }

    /// GNOME user services may run without `XDG_SESSION_ID`.
    /// Resolve this process's display once; Device1 independently authenticates it.
    /// Until then the local window needs no identity and cannot confirm readiness.
    async fn resolve_session(session: &mut GraphicalSession) -> zbus::Result<()> {
        if !session.logind_session_id.is_empty() {
            return Ok(());
        }
        let connection = zbus::connection::Builder::system()
            .method_timeout(Duration::from_secs(2))
            .build()
            .await?;
        let manager = zbus::Proxy::new(
            &connection,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        let path: zbus::OwnedObjectPath =
            manager.call("GetUserByPID", &(std::process::id(),)).await?;
        let user = zbus::Proxy::new(
            &connection,
            "org.freedesktop.login1",
            path.as_str(),
            "org.freedesktop.login1.User",
        )
        .await?;
        let uid: u32 = user.get_property("UID").await?;
        let (display, _): (String, zbus::OwnedObjectPath) = user.get_property("Display").await?;
        if uid != rustix::process::geteuid().as_raw() || display.is_empty() {
            return Err(zbus::Error::Failure(
                "waiting display is unavailable".into(),
            ));
        }
        session.logind_session_id = display;
        Ok(())
    }

    fn is_waiting_user() -> Result<bool, RunError> {
        let uid = rustix::process::geteuid().as_raw();
        let passwd = fs::read_to_string("/etc/passwd").map_err(RunError::Runtime)?;
        let mut users = passwd.lines().filter_map(|line| {
            let fields: Vec<_> = line.split(':').collect();
            (fields.len() == 7 && fields[2].parse::<u32>().ok() == Some(uid)).then_some(fields[0])
        });
        Ok(users.next() == Some("waiting") && users.next().is_none())
    }

    fn singleton_lock(runtime_directory: &Path) -> io::Result<File> {
        let lock_path = runtime_directory.join(SESSION_AGENT_SINGLETON_RELATIVE_PATH);
        let lock_directory = lock_path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "singleton path has no parent")
        })?;
        fs::create_dir_all(lock_directory)?;
        fs::set_permissions(lock_directory, fs::Permissions::from_mode(0o700))?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)?;
        lock.set_permissions(fs::Permissions::from_mode(0o600))?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(io::Error::from)?;
        Ok(lock)
    }

    fn lease_deadline(lease: &SessionAgentLease) -> Instant {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(i64::MAX);
        Instant::now()
            + Duration::from_millis(
                u64::try_from(lease.expires_at_unix_ms.saturating_sub(now)).unwrap_or(0),
            )
    }

    fn log_rpc_failure(operation: &'static str, error: &zbus::Error) {
        let category = match error {
            zbus::Error::MethodError(name, _, _) => match name.as_str() {
                "org.freedesktop.DBus.Error.AccessDenied"
                | "org.freedesktop.DBus.Error.AuthFailed" => "authorization",
                "org.freedesktop.DBus.Error.Failed" => "rejected",
                _ => "method_error",
            },
            zbus::Error::FDO(error) => match error.as_ref() {
                zbus::fdo::Error::AccessDenied(_) | zbus::fdo::Error::AuthFailed(_) => {
                    "authorization"
                }
                zbus::fdo::Error::Failed(_) => "rejected",
                _ => "method_error",
            },
            zbus::Error::InputOutput(_) => "transport",
            _ => "protocol_or_transport",
        };
        tracing::warn!(operation, category, "Device1 local RPC failed");
    }

    fn operation_expired(operation: &'static str) -> ConnectionEnd {
        tracing::warn!(
            operation,
            category = "lease_deadline",
            "Device1 local RPC failed"
        );
        ConnectionEnd::Disconnected("Session Agent lease expired during a local operation")
    }

    async fn lease_call<T>(
        deadline: Instant,
        operation_name: &'static str,
        operation: impl std::future::Future<Output = zbus::Result<T>>,
    ) -> Result<T, ConnectionEnd> {
        if Instant::now() >= deadline {
            return Err(operation_expired(operation_name));
        }
        let response = tokio::time::timeout_at(deadline, operation)
            .await
            .map_err(|_| operation_expired(operation_name))?
            .map_err(|error| {
                log_rpc_failure(operation_name, &error);
                ConnectionEnd::Disconnected("Device1 operation failed")
            })?;
        if Instant::now() >= deadline {
            return Err(operation_expired(operation_name));
        }
        Ok(response)
    }

    struct PresentationTiming {
        registered_at: Instant,
        revision: u64,
        revision_queued_at: Instant,
        confirmed: bool,
    }

    impl PresentationTiming {
        fn new(revision: u64, now: Instant) -> Self {
            Self {
                registered_at: now,
                revision,
                revision_queued_at: now,
                confirmed: false,
            }
        }

        fn queued(&mut self, revision: u64, now: Instant) {
            self.revision = revision;
            self.revision_queued_at = now;
            self.confirmed = false;
        }

        fn confirmed(&mut self, frame: &SessionPresentation, now: Instant) {
            if !frame.first_frame_presented || frame.ui_revision != self.revision || self.confirmed
            {
                return;
            }
            let since_lease_us = u64::try_from(now.duration_since(self.registered_at).as_micros())
                .unwrap_or(u64::MAX);
            let since_revision_us =
                u64::try_from(now.duration_since(self.revision_queued_at).as_micros())
                    .unwrap_or(u64::MAX);
            tracing::info!(
                role = "waiting",
                ui_revision = frame.ui_revision,
                since_lease_us,
                since_revision_us,
                "frame presented"
            );
            self.confirmed = true;
        }
    }

    async fn confirm_presentation(
        proxy: &Device1Proxy<'_>,
        lease: &SessionAgentLease,
        deadline: Instant,
        frame: &SessionPresentation,
        timing: &mut PresentationTiming,
    ) -> Result<Option<SessionUiSnapshot>, ConnectionEnd> {
        const OPERATION: &str = "ConfirmSessionPresentation";
        if Instant::now() >= deadline {
            return Err(operation_expired(OPERATION));
        }
        let result = tokio::time::timeout_at(
            deadline,
            proxy.confirm_session_presentation(&lease.lease_id, frame),
        )
        .await
        .map_err(|_| operation_expired(OPERATION))?;
        if Instant::now() >= deadline {
            return Err(operation_expired(OPERATION));
        }
        let Err(error) = result else {
            timing.confirmed(frame, Instant::now());
            return Ok(None);
        };
        log_rpc_failure(OPERATION, &error);
        let dimensions_valid = if frame.first_frame_presented {
            frame.fullscreen_width > 0 && frame.fullscreen_height > 0
        } else {
            frame.fullscreen_width == 0 && frame.fullscreen_height == 0
        };
        // Device1 uses Failed for several terminal fences. Only this existing
        // rejection can be supersession, and a fresh authenticated read must prove it.
        let failed_message = match &error {
            zbus::Error::MethodError(name, message, _)
                if name.as_str() == "org.freedesktop.DBus.Error.Failed" =>
            {
                message.as_deref()
            }
            zbus::Error::FDO(error) => match error.as_ref() {
                zbus::fdo::Error::Failed(message) => Some(message.as_str()),
                _ => None,
            },
            _ => None,
        };
        if failed_message != Some("Session presentation is incomplete or stale")
            || !dimensions_valid
            || frame.session != lease.session
            || frame.agent_lease_id != lease.lease_id
        {
            return Err(ConnectionEnd::Disconnected("Device1 operation failed"));
        }
        let snapshot = fetch_snapshot(proxy, lease, deadline).await?;
        if snapshot.ui_revision <= frame.ui_revision {
            return Err(ConnectionEnd::Disconnected(
                "Device1 did not return a superseding snapshot on the same lease",
            ));
        }
        // The caller applies the replacement snapshot, not the rejected frame.
        // Its actual UI presentation must arrive before another confirmation.
        Ok(Some(snapshot))
    }

    fn renew_after(lease: &SessionAgentLease) -> Duration {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(i64::MAX);
        let remaining = lease.expires_at_unix_ms.saturating_sub(now);
        Duration::from_millis(u64::try_from((remaining / 2).max(1_000)).unwrap_or(1_000))
    }

    fn waiting_snapshot(session: &GraphicalSession) -> SessionUiSnapshot {
        SessionUiSnapshot {
            agent_lease_id: String::new(),
            session: session.clone(),
            ui_revision: 0,
            screen: SessionScreenKind::Waiting,
            team: None,
            announcement: None,
            rotation: natsume_workstation_ipc::WaitingRotation::default(),
            logo_path: None,
            offline: true,
            binding_error_code: None,
            negotiation_id: None,
            submission_epoch: None,
        }
    }

    fn offline_snapshot(
        session: &GraphicalSession,
        previous: &SessionUiSnapshot,
    ) -> Option<SessionUiSnapshot> {
        let offline = SessionUiSnapshot {
            team: previous.team.clone(),
            rotation: previous.rotation.clone(),
            logo_path: previous.logo_path.clone(),
            ..waiting_snapshot(session)
        };
        (offline != *previous).then_some(offline)
    }

    async fn fetch_snapshot(
        proxy: &Device1Proxy<'_>,
        lease: &SessionAgentLease,
        deadline: Instant,
    ) -> Result<SessionUiSnapshot, ConnectionEnd> {
        let snapshot = lease_call(
            deadline,
            "GetSessionUiSnapshot",
            proxy.get_session_ui_snapshot(&lease.lease_id, &lease.session),
        )
        .await?;
        if snapshot.session != lease.session || snapshot.agent_lease_id != lease.lease_id {
            return Err(ConnectionEnd::Disconnected(
                "Device1 returned a different Agent lease or session",
            ));
        }
        Ok(snapshot)
    }

    async fn next_refresh(
        signals: &mut (impl Stream<Item = SessionUiChanged> + Unpin),
        fallback: &mut tokio::time::Interval,
        revision: u64,
    ) -> Result<(), ConnectionEnd> {
        loop {
            tokio::select! {
                _ = fallback.tick() => return Ok(()),
                signal = signals.next() => {
                    let signal = signal.ok_or(ConnectionEnd::Disconnected("Device1 notification stream closed"))?;
                    // A single pull covers all queued hints up to the returned revision.
                    if let Ok(args) = signal.args() && args.ui_revision > revision {
                        tracing::info!(ui_revision = args.ui_revision, "session UI notification received");
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn register(
        proxy: &Device1Proxy<'_>,
        session: &GraphicalSession,
    ) -> Result<(SessionAgentLease, SessionUiSnapshot), ConnectionEnd> {
        let (lease, initial) = proxy
            .register_session_agent(
                natsume_workstation_ipc::SESSION_AGENT_PROTOCOL_VERSION,
                session,
            )
            .await
            .map_err(|error| {
                log_rpc_failure("RegisterSessionAgent", &error);
                ConnectionEnd::Disconnected("Session Agent registration failed")
            })?;
        if lease.session != *session
            || initial.session != *session
            || initial.agent_lease_id != lease.lease_id
        {
            return Err(ConnectionEnd::Disconnected(
                "Device1 returned a different graphical session",
            ));
        }
        Ok((lease, initial))
    }

    async fn connected(
        session: &GraphicalSession,
        last: &mut SessionUiSnapshot,
        submissions: &mut mpsc::Receiver<BindingSubmission>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Result<(), ConnectionEnd> {
        let connection = tokio::time::timeout(Duration::from_secs(10), async {
            zbus::connection::Builder::system()
                .method_timeout(Duration::from_secs(10))
                .build()
                .await
        })
        .await
        .map_err(|_| ConnectionEnd::Disconnected("system D-Bus timed out"))?
        .map_err(|_| ConnectionEnd::Disconnected("system D-Bus is unavailable"))?;
        let proxy = Device1Proxy::new(&connection)
            .await
            .map_err(|_| ConnectionEnd::Disconnected("Device1 is unavailable"))?;
        let mut owners = proxy
            .inner()
            .receive_owner_changed()
            .await
            .map_err(|_| ConnectionEnd::Disconnected("Device1 owner watch failed"))?;
        let mut signals = proxy
            .receive_session_ui_changed()
            .await
            .map_err(|_| ConnectionEnd::Disconnected("Device1 notification subscription failed"))?;
        let (mut lease, initial) = register(&proxy, session).await?;
        let mut revision = initial.ui_revision;
        let mut timing = PresentationTiming::new(revision, Instant::now());
        let mut presentations = ui::presentation_receiver();
        let mut deadline = lease_deadline(&lease);
        if Instant::now() >= deadline {
            return Err(operation_expired("RegisterSessionAgent"));
        }
        last.clone_from(&initial);
        timing.queued(revision, Instant::now());
        ui::queue(initial);

        let mut geometry = tokio::time::interval(Duration::from_secs(1));
        geometry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut fallback = tokio::time::interval(Duration::from_secs(5));
        fallback.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        fallback.reset();
        let renewal = tokio::time::sleep(renew_after(&lease));
        tokio::pin!(renewal);

        loop {
            tokio::select! {
                () = &mut renewal => {
                    let renewed = lease_call(deadline, "RenewSessionAgentLease", proxy.renew_session_agent_lease(&lease.lease_id, session)).await?;
                    if renewed.session != *session || renewed.lease_id != lease.lease_id {
                        return Err(ConnectionEnd::Disconnected("Device1 renewed a different Agent lease or session"));
                    }
                    lease = renewed;
                    deadline = lease_deadline(&lease);
                    if Instant::now() >= deadline {
                        return Err(operation_expired("RenewSessionAgentLease"));
                    }
                    renewal.as_mut().reset(Instant::now() + renew_after(&lease));
                }
                _ = owners.next() => return Err(ConnectionEnd::Disconnected("Device1 owner changed")),
                _ = geometry.tick() => ui::retry_presentation(),
                trigger = next_refresh(&mut signals, &mut fallback, revision) => {
                    trigger?;
                    let started = Instant::now();
                    let snapshot = fetch_snapshot(&proxy, &lease, deadline).await?;
                    fallback.reset();
                    if snapshot.ui_revision > revision {
                        revision = snapshot.ui_revision;
                        last.clone_from(&snapshot);
                        timing.queued(revision, Instant::now());
                        tracing::info!(ui_revision = revision, fetch_us = started.elapsed().as_micros(), "session UI snapshot queued");
                        ui::queue(snapshot);
                    }
                }
                submission = submissions.recv() => {
                    let Some(submission) = submission else {
                        return Err(ConnectionEnd::Disconnected("Binding submission channel closed"));
                    };
                    lease_call(deadline, "SubmitBinding", proxy.submit_binding(&lease.lease_id, &submission)).await?;
                }
                changed = presentations.changed() => {
                    if changed.is_err() { return Err(ConnectionEnd::Disconnected("presentation channel closed")); }
                    let frame = presentations.borrow_and_update().clone();
                    if let Some(frame) = frame
                        && frame.session == *session && frame.ui_revision == revision && frame.agent_lease_id == lease.lease_id
                        && let Some(snapshot) = confirm_presentation(&proxy, &lease, deadline, &frame, &mut timing).await?
                    {
                        revision = snapshot.ui_revision;
                        last.clone_from(&snapshot);
                        timing.queued(revision, Instant::now());
                        ui::queue(snapshot);
                    }
                }
                () = tokio::time::sleep_until(deadline) => {
                    return Err(ConnectionEnd::Disconnected("Session Agent lease expired"));
                }
                result = shutdown.changed() => {
                    if result.is_err() || *shutdown.borrow() {
                        return Err(ConnectionEnd::Shutdown);
                    }
                }
            }
        }
    }

    async fn device_loop(
        mut session: GraphicalSession,
        mut submissions: mpsc::Receiver<BindingSubmission>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let mut last = waiting_snapshot(&session);
        loop {
            let result = if matches!(
                tokio::time::timeout(Duration::from_secs(5), resolve_session(&mut session)).await,
                Ok(Ok(()))
            ) {
                connected(&session, &mut last, &mut submissions, &mut shutdown).await
            } else {
                Err(ConnectionEnd::Disconnected(
                    "waiting display is unavailable",
                ))
            };
            match result {
                Err(ConnectionEnd::Disconnected(reason)) => {
                    tracing::warn!(reason, "Session Agent disconnected from Device1");
                    if let Some(offline) = offline_snapshot(&session, &last) {
                        last = offline;
                        ui::queue(last.clone());
                    }
                }
                Err(ConnectionEnd::Shutdown) => return,
                Ok(()) => {}
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                result = shutdown.changed() => {
                    if result.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
            }
        }
    }

    async fn diagnostics_loop(boot_id: String, mut shutdown: watch::Receiver<bool>) {
        use natsume_workstation_agent::diagnostics::DiagnosticReader;

        let mut reader = DiagnosticReader::new(boot_id.clone());
        let mut refresh = tokio::time::interval(Duration::from_secs(2));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = refresh.tick() => {
                    let read = tokio::task::spawn_blocking(move || {
                        let evidence = reader.read_if_changed();
                        (reader, evidence)
                    });
                    let result = tokio::select! {
                        result = read => result,
                        _ = shutdown.changed() => return,
                    };
                    let Ok((next, evidence)) = result else {
                        reader = DiagnosticReader::new(boot_id.clone());
                        tracing::warn!("Diagnostic evidence reader unavailable");
                        continue;
                    };
                    reader = next;
                    if let Some(evidence) = evidence {
                        ui::queue_diagnostics(evidence);
                    }
                }
                _ = shutdown.changed() => return,
            }
        }
    }

    fn run() -> Result<(), RunError> {
        let mut args = env::args_os().skip(1);
        match (args.next().as_deref(), args.next()) {
            (Some(mode), None) if mode == OsStr::new("run") => {
                if !is_waiting_user()? {
                    return Ok(());
                }
                let runtime = tokio::runtime::Runtime::new().map_err(RunError::Runtime)?;
                let session = session_identity()?;
                let runtime_directory = env::var_os("XDG_RUNTIME_DIR")
                    .filter(|value| !value.is_empty())
                    .map(std::path::PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or(RunError::Identity("XDG_RUNTIME_DIR is unavailable"))?;
                let _singleton_lock =
                    singleton_lock(&runtime_directory).map_err(RunError::Runtime)?;
                let runtime_guard = runtime.enter();
                let (submission_sender, submission_receiver) = mpsc::channel(1);
                let (shutdown_sender, shutdown_receiver) = watch::channel(false);
                ui::set_binding_submission_sender(submission_sender)
                    .map_err(|_| RunError::Identity("Binding submission channel is duplicated"))?;
                let mut event_loop =
                    slint::winit_030::winit::event_loop::EventLoop::with_user_event();
                event_loop.with_wayland();
                slint::BackendSelector::new()
                    .backend_name("winit".into())
                    .renderer_name("skia".into())
                    .with_winit_event_loop_builder(event_loop)
                    .select()
                    .map_err(RunError::Platform)?;
                ui::apply(&waiting_snapshot(&session)).map_err(RunError::Platform)?;
                let device_task = runtime.spawn(device_loop(
                    session.clone(),
                    submission_receiver,
                    shutdown_receiver.clone(),
                ));
                let diagnostics_task =
                    runtime.spawn(diagnostics_loop(session.boot_id.clone(), shutdown_receiver));

                let event_loop_result = slint::run_event_loop_until_quit();
                let _shutdown_send_result = shutdown_sender.send(true);
                drop(runtime_guard);
                let _shutdown_result = runtime.block_on(async {
                    tokio::time::timeout(Duration::from_secs(1), async {
                        let _device_result = device_task.await;
                        let _diagnostics_result = diagnostics_task.await;
                    })
                    .await
                });
                event_loop_result.map_err(RunError::Platform)
            }
            _ => Err(RunError::Invocation("usage: natsume-session-agent run")),
        }
    }

    fn initialize_logging() -> Result<(), ()> {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .try_init()
            .map_err(|_| ())
    }

    pub(super) fn run_application() -> ExitCode {
        if initialize_logging().is_err() {
            let _write_result = writeln!(io::stderr().lock(), "{LOGGING_FAILURE_ID}");
            return ExitCode::FAILURE;
        }
        match run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(RunError::Invocation(error) | RunError::Identity(error)) => {
                tracing::error!(reason = error, "session agent startup rejected");
                ExitCode::from(2)
            }
            Err(RunError::Platform(error)) => {
                tracing::error!(reason = EVENT_LOOP_FAILURE_REASON, error = %error, "session agent event loop failed");
                ExitCode::from(3)
            }
            Err(RunError::Runtime(error)) => {
                tracing::error!(reason = EVENT_LOOP_FAILURE_REASON, error = %error, "session agent runtime initialization failed");
                ExitCode::from(3)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt as _;

        use natsume_workstation_ipc::{
            GraphicalSession, SESSION_AGENT_SINGLETON_RELATIVE_PATH, SessionScreenKind,
        };
        use tempfile::TempDir;

        use super::{singleton_lock, waiting_snapshot};

        #[tokio::test]
        async fn diagnostic_polling_stops_without_waiting_for_a_device_lease() {
            let (sender, receiver) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(super::diagnostics_loop(
                "7138aed1-5921-4c4b-8e35-110806942def".into(),
                receiver,
            ));
            sender
                .send(true)
                .unwrap_or_else(|error| panic!("shutdown: {error}"));
            let result = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
            assert!(matches!(result, Ok(Ok(()))));
        }

        #[tokio::test]
        async fn an_unresponsive_local_call_cannot_outlive_the_lease() {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(10);
            let result = super::lease_call(
                deadline,
                "GetSessionUiSnapshot",
                std::future::pending::<zbus::Result<()>>(),
            )
            .await;
            assert!(matches!(result, Err(super::ConnectionEnd::Disconnected(_))));
        }

        #[test]
        fn daemon_disconnect_keeps_only_nonsecret_display_and_withdraws_old_lease() {
            let session = natsume_workstation_ipc::GraphicalSession {
                logind_session_id: "waiting".into(),
                boot_id: "boot".into(),
            };
            let mut previous = waiting_snapshot(&session);
            previous.agent_lease_id = "old-lease".into();
            previous.offline = false;
            previous.negotiation_id = Some("old-negotiation".into());
            previous.submission_epoch = Some(2);
            previous.logo_path = Some("/var/lib/natsume-display/test.png".into());
            previous.team = Some(natsume_workstation_ipc::WaitingTeam {
                binding_id: "binding".into(),
                account_id: "account".into(),
                seat_code: "A-01".into(),
                organization_id: "INST-001".into(),
                team_name_zh: "队伍".into(),
                team_name_en: String::new(),
                school_name_zh: "大学".into(),
                school_name_en: String::new(),
            });
            let offline = super::offline_snapshot(&session, &previous)
                .unwrap_or_else(|| panic!("disconnect must revoke the active lease"));
            assert_eq!(super::offline_snapshot(&session, &offline), None);
            assert!(offline.offline);
            assert_eq!(offline.team, previous.team);
            assert_eq!(offline.logo_path, previous.logo_path);
            assert!(offline.negotiation_id.is_none());
            assert!(offline.submission_epoch.is_none());
            assert_eq!(offline.agent_lease_id, "");
            assert_eq!(offline.ui_revision, 0);
        }

        #[test]
        fn disconnect_snapshot_keeps_waiting_without_stale_binding_data() {
            let session = GraphicalSession {
                logind_session_id: "c2".to_owned(),
                boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
            };
            let snapshot = waiting_snapshot(&session);

            assert_eq!(snapshot.session, session);
            assert_eq!(snapshot.screen, SessionScreenKind::Waiting);
            assert!(snapshot.binding_error_code.is_none());
            assert!(snapshot.negotiation_id.is_none());
            assert!(snapshot.submission_epoch.is_none());
        }

        #[test]
        fn singleton_lock_is_owner_only_and_exclusive() {
            let runtime = TempDir::new()
                .unwrap_or_else(|error| panic!("runtime fixture creation failed: {error}"));
            let first = singleton_lock(runtime.path())
                .unwrap_or_else(|error| panic!("first singleton lock failed: {error}"));
            assert!(singleton_lock(runtime.path()).is_err());

            let lock_path = runtime.path().join(SESSION_AGENT_SINGLETON_RELATIVE_PATH);
            let directory_mode = lock_path
                .parent()
                .unwrap_or_else(|| panic!("lock path must have a parent"))
                .metadata()
                .unwrap_or_else(|error| panic!("lock directory metadata failed: {error}"))
                .permissions()
                .mode();
            let file_mode = lock_path
                .metadata()
                .unwrap_or_else(|error| panic!("lock metadata failed: {error}"))
                .permissions()
                .mode();
            assert_eq!(directory_mode & 0o777, 0o700);
            assert_eq!(file_mode & 0o777, 0o600);

            drop(first);
            singleton_lock(runtime.path())
                .unwrap_or_else(|error| panic!("released singleton lock failed: {error}"));
        }
    }

    #[cfg(test)]
    mod presentation_rpc_tests;
}
