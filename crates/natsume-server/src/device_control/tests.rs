mod journal;
mod observability;
mod resource_usage;

use std::{collections::HashSet, fs, path::PathBuf, sync::Arc, time::Duration};

use diesel::{
    Connection as _, ExpressionMethods, QueryDsl, RunQueryDsl, connection::SimpleConnection,
};
use futures_util::{SinkExt as _, StreamExt as _};
use natsume_workstation_protocol::{
    CONTROL_ROUTE, CONTROL_SUBPROTOCOL, ControlSigningKey,
    generated::{
        ActualState, BindingAccessActualState, BindingArtifactState, ClientActiveEnvelope,
        ClientHandshakeEnvelope, ClientInputState, ClientProof, ClientStateSnapshot,
        EnrollmentAttempt, EnrollmentEvidenceQuality, EnrollmentReviewState, GatewayActualState,
        GatewayState, HomeActualState, HomeState, RuntimeConfigActualState, RuntimeConfigState,
        ServerActiveEnvelope, ServerHandshakeEnvelope, SessionControlActualState, SessionState,
        client_active_envelope, client_handshake_envelope, client_proof, server_active_envelope,
        server_handshake_envelope,
    },
};
use prost::Message as _;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message as ClientMessage, client::IntoClientRequest as _},
};
use uuid::Uuid;

use crate::{
    component::device::{
        ControlPublicKey, DeviceError, DeviceId, EnrollmentReviewDecision, EnrollmentStartOutcome,
        EvidenceQuality, LifecycleOutcome, MachineHardwareId, ValidatedEnrollmentEvidence,
    },
    component::session::ForegroundTarget,
    db::{Database, DatabaseConfig, PersistenceError},
    device_control::DeviceControl,
    diesel_schema::{
        binding_negotiations, device_home_targets, device_session_targets, gateway_credentials,
        runtime_config,
    },
    feature,
};

use super::actor::{
    DeviceConnectionState, DeviceHandle, DeviceRegistry, FenceKind, FenceReason, LeaseEnd,
    TARGET_REFRESH_INTERVAL, TRANSIENT_FAILURE_LIMIT, TRANSIENT_RETRY_DELAY,
};
use crate::journal::JournalContext;

pub(super) fn fixture_key(seed: u8) -> ControlSigningKey {
    ControlSigningKey::from_seed(&[seed; 32]).unwrap_or_else(|error| panic!("test key: {error}"))
}

const MACHINE_HARDWARE_ID: &str = "a9aa9d04-3ece-5567-8260-910930ff5e03";
const DOMJUDGE_ORIGIN: &str = "https://domjudge.example.test";

fn admission(control: &super::DeviceControl) -> crate::lifecycle::Admission {
    control
        .lifecycle
        .admit()
        .unwrap_or_else(|| panic!("admission closed"))
}

async fn wait_for_failed_actor(handle: &DeviceHandle) {
    timeout(Duration::from_secs(5), async {
        while handle
            .enqueue_client_state(Uuid::nil(), valid_snapshot())
            .await
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("actor mailbox did not close"));
}

async fn assert_supervised_reattach(fixture: &Fixture) {
    let control = fixture.runtime.device_control();
    let machine =
        MachineHardwareId::parse(MACHINE_HARDWARE_ID).unwrap_or_else(|| panic!("machine ID"));
    let authority = control
        .device
        .find_current_authority(machine)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)))
        .unwrap_or_else(|| panic!("authority"));
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) = control
        .attach_device_lease(&admission(control), machine, &authority, outbound)
        .await
        .unwrap_or_else(|error| panic!("attach admission: {error}"))
        .unwrap_or_else(|| panic!("reattach failed"));
    assert!(
        handle
            .enqueue_client_state(session, valid_snapshot())
            .await
            .is_ok()
    );
    assert_complete_target(
        timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("snapshot timeout"))
            .unwrap_or_else(|| panic!("lease closed")),
    );
}

#[tokio::test]
async fn supervision_reports_panics_without_payload_and_recovers_attachment() {
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };
    use tracing::instrument::WithSubscriber as _;

    let _guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    let device_id = async {
        let fixture = Fixture::new().await;
        let device_id = fixture.activate(&fixture_key(0x78)).await;
        let (_handle, supervisor) = super::actor::spawn_test_actor(
            &fixture.runtime.device_control().registry,
            device_id,
            async {
                panic!("actor_panic_secret_canary");
            },
        )
        .await
        .unwrap_or_else(|| panic!("registry closed"));
        timeout(
            Duration::from_secs(5),
            tokio::spawn(supervisor.with_current_subscriber()),
        )
        .await
        .unwrap_or_else(|_| panic!("supervisor timeout"))
        .unwrap_or_else(|error| panic!("supervisor: {error}"));
        assert!(
            fixture
                .runtime
                .device_control()
                .registry
                .get(device_id)
                .await
                .is_none()
        );
        assert_supervised_reattach(&fixture).await;
        device_id
    }
    .with_subscriber(captured.subscriber(LogLevel::Trace))
    .await;
    let events = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert_eq!(
        events.matches("Device actor stopped unexpectedly").count(),
        1
    );
    assert!(events.contains("ERROR"));
    assert!(events.contains("panicked=true"));
    assert!(events.contains(&device_id.as_text()));
    assert!(!events.contains("actor_panic_secret_canary"));
}

#[tokio::test]
async fn supervision_closed_entry_is_replaced_once_and_late_cleanup_preserves_replacement() {
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };
    use tracing::instrument::WithSubscriber as _;

    let _guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    async {
        let fixture = Fixture::new().await;
        let device_id = fixture.activate(&fixture_key(0x79)).await;
        let registry = &fixture.runtime.device_control().registry;
        let (stale, supervisor) = super::actor::spawn_test_actor(registry, device_id, async {
            panic!("late_actor_secret_canary");
        })
        .await
        .unwrap_or_else(|| panic!("registry closed"));
        wait_for_failed_actor(&stale).await;
        *stale.authority_fence.lock().await = Some(FenceReason {
            kind: FenceKind::Disabled,
            context: JournalContext::default(),
        });
        let (first, second) = tokio::join!(
            registry.get_or_spawn(device_id),
            registry.get_or_spawn(device_id)
        );
        let first = first.unwrap_or_else(|| panic!("first replacement"));
        let second = second.unwrap_or_else(|| panic!("second replacement"));
        assert!(Arc::ptr_eq(&first.authority_fence, &second.authority_fence));
        assert!(!Arc::ptr_eq(&first.authority_fence, &stale.authority_fence));
        assert!(first.authority_fence.lock().await.is_none());
        supervisor.await;
        let current = registry
            .get(device_id)
            .await
            .unwrap_or_else(|| panic!("late supervisor removed replacement"));
        assert!(Arc::ptr_eq(
            &current.authority_fence,
            &first.authority_fence
        ));
        assert_supervised_reattach(&fixture).await;
    }
    .with_subscriber(captured.subscriber(LogLevel::Trace))
    .await;
    let events = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert_eq!(
        events
            .matches("Replacing closed Device actor mailbox")
            .count(),
        1
    );
    assert_eq!(
        events.matches("Device actor stopped unexpectedly").count(),
        1
    );
    assert!(events.contains("WARN"));
    assert!(!events.contains("late_actor_secret_canary"));
}

#[tokio::test]
async fn supervision_unexpected_clean_exit_is_reported_and_removed() {
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };
    use tracing::instrument::WithSubscriber as _;

    let _guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    async {
        let registry =
            DeviceRegistry::new(crate::journal::JournalComponent::channel(32).0.emitter());
        let device_id = DeviceId::parse("01900000-0000-7000-8000-000000000001")
            .unwrap_or_else(|| panic!("device ID"));
        let (_handle, supervisor) = super::actor::spawn_test_actor(&registry, device_id, async {})
            .await
            .unwrap_or_else(|| panic!("registry closed"));
        timeout(Duration::from_secs(5), supervisor)
            .await
            .unwrap_or_else(|_| panic!("supervisor timeout"));
        assert!(registry.get(device_id).await.is_none());
    }
    .with_subscriber(captured.subscriber(LogLevel::Trace))
    .await;
    let events = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert_eq!(
        events.matches("Device actor stopped unexpectedly").count(),
        1
    );
    assert!(events.contains("panicked=false"));
}

#[tokio::test]
async fn supervision_respawn_waits_for_in_flight_disable_and_revoke_commits() {
    for revoke in [false, true] {
        assert_supervised_authority_commit(revoke).await;
    }
}

async fn assert_supervised_authority_commit(revoke: bool) {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x7a)).await;
    let control = fixture.runtime.device_control();
    let machine =
        MachineHardwareId::parse(MACHINE_HARDWARE_ID).unwrap_or_else(|| panic!("machine ID"));
    let authority = control
        .device
        .find_current_authority(machine)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)))
        .unwrap_or_else(|| panic!("authority"));
    let (fail, failed) = tokio::sync::oneshot::channel();
    let (stale, supervisor) = super::actor::spawn_test_actor(&control.registry, device_id, async {
        let _ = failed.await;
        panic!("fenced actor panic canary");
    })
    .await
    .unwrap_or_else(|| panic!("registry closed"));
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    let task_control = Arc::clone(fixture.runtime.device_control());
    let mutation = tokio::spawn(async move {
        if revoke {
            task_control
                .revoke_device(
                    &admission(&task_control),
                    device_id,
                    JournalContext::default(),
                )
                .await
        } else {
            task_control
                .disable_device(
                    &admission(&task_control),
                    device_id,
                    JournalContext::default(),
                )
                .await
        }
    });
    timeout(Duration::from_secs(2), async {
        while stale.authority_fence.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("authority mutation did not acquire its fence"));
    assert!(fail.send(()).is_ok());
    wait_for_failed_actor(&stale).await;
    tokio::pin!(supervisor);
    assert!(futures_util::poll!(&mut supervisor).is_pending());
    let respawn = control.registry.get_or_spawn(device_id);
    tokio::pin!(respawn);
    assert!(futures_util::poll!(&mut respawn).is_pending());
    assert!(control.registry.get(device_id).await.is_some());
    drop(lock);
    let outcome = timeout(Duration::from_secs(5), mutation)
        .await
        .unwrap_or_else(|_| panic!("mutation timeout"))
        .unwrap_or_else(|error| panic!("mutation task: {error}"));
    assert!(matches!(outcome, Ok(LifecycleOutcome::Changed)));
    supervisor.await;
    let replacement = timeout(Duration::from_secs(5), respawn)
        .await
        .unwrap_or_else(|_| panic!("respawn timeout"))
        .unwrap_or_else(|| panic!("registry closed"));
    assert!(!Arc::ptr_eq(
        &replacement.authority_fence,
        &stale.authority_fence
    ));
    assert!(replacement.authority_fence.lock().await.is_none());
    assert!(stale.authority_fence.lock().await.is_some());
    let (outbound, _outgoing) = mpsc::channel(1);
    assert!(
        control
            .attach_device_lease(&admission(control), machine, &authority, outbound)
            .await
            .unwrap_or_else(|error| panic!("attach admission: {error}"))
            .is_none()
    );
    let device = control
        .device
        .find_device(device_id)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)))
        .unwrap_or_else(|| panic!("device missing"));
    assert_eq!(
        device.state(),
        if revoke {
            crate::component::device::DeviceState::Revoked
        } else {
            crate::component::device::DeviceState::Disabled
        }
    );
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);
}

#[tokio::test]
async fn supervision_authority_mutation_relocks_replacement_after_lookup_race() {
    for supervised in [false, true] {
        for revoke in [false, true] {
            assert_replacement_fence_is_current(supervised, revoke).await;
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "keeps the deterministic fence identity race and its causal assertions together"
)]
async fn assert_replacement_fence_is_current(supervised: bool, revoke: bool) {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x7b)).await;
    let control = fixture.runtime.device_control();
    let accepted = admission(control);
    let (exit, exited) = tokio::sync::oneshot::channel();
    let (stale, supervisor) = super::actor::spawn_test_actor(&control.registry, device_id, async {
        let _ = exited.await;
    })
    .await
    .unwrap_or_else(|| panic!("registry closed"));
    let gate = Arc::clone(&stale.authority_fence).lock_owned().await;
    assert!(exit.send(()).is_ok());
    wait_for_failed_actor(&stale).await;
    tokio::pin!(supervisor);
    let mutation = super::application::mutate_authority_for_test(control, device_id, revoke);
    tokio::pin!(mutation);
    let gap = {
        let cleanup = async {
            if supervised {
                supervisor.as_mut().await;
            } else {
                let _ = control.registry.get_or_spawn(device_id).await;
            }
        };
        tokio::pin!(cleanup);
        assert!(futures_util::poll!(&mut cleanup).is_pending());
        let hold_lookup_gap = Arc::clone(&stale.authority_fence).lock_owned();
        tokio::pin!(hold_lookup_gap);
        assert!(futures_util::poll!(&mut hold_lookup_gap).is_pending());
        assert!(futures_util::poll!(&mut mutation).is_pending());
        drop(gate);
        cleanup.await;
        hold_lookup_gap.await
    };
    let machine =
        MachineHardwareId::parse(MACHINE_HARDWARE_ID).unwrap_or_else(|| panic!("machine"));
    let authority = control
        .device
        .find_current_authority(machine)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)))
        .unwrap_or_else(|| panic!("authority"));
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, attached) = control
        .attach_device_lease(&accepted, machine, &authority, outbound)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .unwrap_or_else(|| panic!("replacement attach"));
    assert!(
        attached
            .enqueue_client_state(session, valid_snapshot())
            .await
            .is_ok()
    );
    assert_complete_target(
        timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("snapshot timeout"))
            .unwrap_or_else(|| panic!("lease closed")),
    );
    let replacement = control
        .registry
        .get(device_id)
        .await
        .unwrap_or_else(|| panic!("replacement"));
    assert!(!Arc::ptr_eq(
        &replacement.authority_fence,
        &stale.authority_fence
    ));
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    drop(gap);
    assert!(futures_util::poll!(&mut mutation).is_pending());
    timeout(Duration::from_secs(2), async {
        while replacement.authority_fence.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("mutation locked a retired actor"));
    drop(lock);
    let result = timeout(Duration::from_secs(5), mutation)
        .await
        .unwrap_or_else(|_| panic!("mutation timeout"));
    assert!(matches!(result, Ok(LifecycleOutcome::Changed)));
    assert!(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("replacement lease survived mutation"))
            .is_none()
    );
    let refused = control
        .attach_device_lease(&accepted, machine, &authority, mpsc::channel(1).0)
        .await;
    assert!(matches!(refused, Ok(None)));
    if !supervised {
        supervisor.await;
    }
    journal::assert_terminal(
        &crate::journal::tests::drain_events(&mut recorded.receiver),
        session,
        &if revoke {
            crate::journal::event::types::DisconnectReason::Revoked
        } else {
            crate::journal::event::types::DisconnectReason::Disabled
        },
    );
}

#[tokio::test]
async fn network_addresses_ignore_replaced_leases_and_survive_disconnect()
-> Result<(), crate::test_error::TestError> {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x76)).await;
    let control = fixture.runtime.device_control();
    let authority = control
        .device
        .find_current_authority(
            MachineHardwareId::parse(MACHINE_HARDWARE_ID)
                .ok_or(crate::test_error::TestError::missing("invalid machine"))?,
        )
        .await?
        .ok_or(crate::test_error::TestError::missing("missing authority"))?;
    let (outbound, _first_receiver) = mpsc::channel(1);
    let (old_session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let (outbound, _current_receiver) = mpsc::channel(1);
    let (session, _) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    handle
        .record_network_addresses(
            session,
            authority.clone(),
            "192.0.2.20".parse()?,
            Some("192.0.2.20".parse()?),
        )
        .await;
    handle
        .record_network_addresses(old_session, authority, "192.0.2.99".parse()?, None)
        .await;
    handle
        .clear_lease_if_current(old_session, super::ConnectionEnd::ClientClose)
        .await;
    assert!(matches!(
        control.registry.read_connection_state(device_id).await,
        DeviceConnectionState::AwaitingFreshState
    ));
    let saved = control
        .device
        .find_device(device_id)
        .await?
        .ok_or(crate::test_error::TestError::missing("missing Device"))?
        .network()
        .ok_or(crate::test_error::TestError::missing("missing network"))?;
    assert_eq!(saved.server_observed_ip.to_string(), "192.0.2.20");
    assert_eq!(saved.client_ip, Some(saved.server_observed_ip));
    handle
        .clear_lease_if_current(session, super::ConnectionEnd::ClientClose)
        .await;
    assert!(matches!(
        control.registry.read_connection_state(device_id).await,
        DeviceConnectionState::Offline
    ));
    assert_eq!(
        control
            .device
            .find_device(device_id)
            .await?
            .ok_or(crate::test_error::TestError::missing("missing Device"))?
            .network(),
        Some(saved)
    );
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert_eq!(records.iter().filter(|record| matches!(&record.event, crate::journal::event::Event::LeaseReplaced(event) if event.old.value() == old_session && event.new.value() == session)).count(), 1);
    assert!(!records.iter().any(|record| matches!(&record.event, crate::journal::event::Event::Disconnected(event) if event.session_id.value() == old_session)));
    journal::assert_terminal(
        &records,
        session,
        &crate::journal::event::types::DisconnectReason::ClientClose,
    );
    Ok(())
}

#[tokio::test]
async fn coordinator_survives_its_composition_and_leases_do_not_keep_it_alive() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x77)).await;
    // The fixture keeps database files alive, independently of this composition.
    // The whole assembly, including routes and the runtime owner, is released.
    let composition = Arc::new(
        feature::tests::ServerFixture::new(
            fixture.database.clone(),
            fixture.path.with_extension("print-documents"),
        )
        .build()
        .unwrap_or_else(|error| panic!("independent composition failed: {error}")),
    );
    let composition_lifetime = Arc::downgrade(&composition);
    let control = Arc::clone(composition.runtime.device_control());
    drop(composition);
    assert!(composition_lifetime.upgrade().is_none());

    let machine_hardware_id = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid"));
    let authority = control
        .device
        .find_current_authority(machine_hardware_id)
        .await
        .unwrap_or_else(|error| panic!("authority lookup failed: {error}"))
        .unwrap_or_else(|| panic!("the fixture authority is absent"));
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) = control
        .attach_device_lease(
            &admission(&control),
            machine_hardware_id,
            &authority,
            outbound,
        )
        .await
        .unwrap_or_else(|error| panic!("attach admission: {error}"))
        .unwrap_or_else(|| panic!("coordinator could not attach after releasing composition"));
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let snapshot = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("coordinator did not reconcile after releasing composition"))
        .unwrap_or_else(|| panic!("the current lease unexpectedly closed"));
    assert_complete_target(snapshot);
    assert!(matches!(
        control.registry.read_connection_state(device_id).await,
        DeviceConnectionState::Active { .. }
    ));

    let coordinator_lifetime = Arc::downgrade(&control);
    drop(control);
    assert!(coordinator_lifetime.upgrade().is_none());
    drop(handle);
    assert!(
        timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("the actor did not release its current lease"))
            .is_none()
    );
}

#[tokio::test]
async fn actor_rejects_stale_and_invalid_frames_before_component_writes() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x61)).await;

    let (outbound, mut first_outgoing) = mpsc::channel(1);
    let (first_session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let (outbound, _second_outgoing) = mpsc::channel(1);
    let (_second_session, _) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert!(first_outgoing.recv().await.is_none());

    assert!(
        handle
            .enqueue_client_state(first_session, valid_snapshot())
            .await
            .is_ok()
    );
    let (outbound, _third_outgoing) = mpsc::channel(1);
    let (third_session, _) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);

    assert!(
        handle
            .enqueue_client_state(
                third_session,
                ClientStateSnapshot {
                    incident_revision: 0,
                    environment: None,
                    input: None,
                    actual: None,
                },
            )
            .await
            .is_ok()
    );
    let (outbound, mut current_outgoing) = mpsc::channel(1);
    let (current_session, _) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);

    assert!(
        handle
            .enqueue_client_state(current_session, valid_snapshot())
            .await
            .is_ok()
    );
    let envelope = timeout(Duration::from_secs(5), current_outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("the actor did not materialize the valid first snapshot"))
        .unwrap_or_else(|| panic!("the actor closed the valid lease"));
    assert_complete_target(envelope);
    assert_eq!(fixture.component_row_counts().await, [1, 1, 1, 0]);
}

#[tokio::test]
async fn full_outbound_queue_terminates_the_current_lease() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x62)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    timeout(Duration::from_secs(5), async {
        while outgoing.len() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the first target did not fill the outbound queue"));
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );

    let (replacement_outbound, _replacement_outgoing) = mpsc::channel(1);
    let _ = replace_current_lease(
        fixture.runtime.device_control(),
        device_id,
        replacement_outbound,
    )
    .await;
    assert!(outgoing.recv().await.is_some());
    assert!(outgoing.recv().await.is_none());
    journal::assert_terminal(
        &crate::journal::tests::drain_events(&mut recorded.receiver),
        session_id,
        &crate::journal::event::types::DisconnectReason::OutboundBackpressure,
    );
}

#[tokio::test]
async fn failure_transient_client_state_keeps_the_lease_and_retries() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x81)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let failures = fixture.query_failures();
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    await_query_failure(&failures).await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::AwaitingFreshState
    ));
    assert!(!outgoing.is_closed());
    let failed_at = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
    drop(lock);

    let envelope = timeout(
        TRANSIENT_RETRY_DELAY + Duration::from_secs(2),
        outgoing.recv(),
    )
    .await
    .unwrap_or_else(|_| panic!("the pending snapshot was not retried"))
    .unwrap_or_else(|| panic!("the transient failure closed the lease"));
    assert_complete_target(envelope);
    let DeviceConnectionState::Active {
        received_at_unix_ms,
        ..
    } = fixture
        .runtime
        .device_control()
        .registry
        .read_connection_state(device_id)
        .await
    else {
        panic!("the retried snapshot did not become active");
    };
    assert!(i128::from(received_at_unix_ms) <= failed_at);
}

#[tokio::test]
async fn failure_invalid_csr_still_terminates_the_lease() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x82)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let mut snapshot = valid_snapshot();
    snapshot
        .input
        .as_mut()
        .unwrap_or_else(|| panic!("fixture input"))
        .gateway_credential = Some(
        natsume_workstation_protocol::generated::GatewayCredentialInput {
            credential_id: Uuid::now_v7().to_string(),
            gateway_csr_der: Some(vec![0xff]),
        },
    );
    handle
        .enqueue_client_state(session, snapshot)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    assert!(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("invalid CSR did not close the lease"))
            .is_none()
    );
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);
    journal::assert_terminal(
        &crate::journal::tests::drain_events(&mut recorded.receiver),
        session,
        &crate::journal::event::types::DisconnectReason::ClientFault,
    );
}

#[tokio::test]
async fn failure_transient_limit_is_shared_by_refresh_and_client_state() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x83)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("initial target timed out"))
            .unwrap_or_else(|| panic!("initial lease closed")),
    );
    let failures = fixture.query_failures();
    let _lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    fixture
        .runtime
        .device_control()
        .publish(crate::component::TargetChange::device(device_id))
        .await;
    await_query_failure(&failures).await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Active { .. }
    ));
    assert!(!outgoing.is_closed());

    for attempt in 2..=TRANSIENT_FAILURE_LIMIT {
        handle
            .enqueue_client_state(session, valid_snapshot())
            .await
            .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
        await_query_failure(&failures).await;
        let state = fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await;
        if attempt < TRANSIENT_FAILURE_LIMIT {
            assert!(matches!(state, DeviceConnectionState::Active { .. }));
            assert!(!outgoing.is_closed());
        } else {
            assert!(matches!(state, DeviceConnectionState::Offline));
        }
    }
    assert!(outgoing.recv().await.is_none());
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    let attempts = records
        .iter()
        .filter_map(|record| match &record.event {
            crate::journal::event::Event::ReconcileRetry(event) => Some(event.attempt),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts, vec![1, u32::from(TRANSIENT_FAILURE_LIMIT)]);
    journal::assert_terminal(
        &records,
        session,
        &crate::journal::event::types::DisconnectReason::TransientLimit,
    );
}

#[tokio::test]
async fn failure_fencing_evicts_a_lease_with_pending_transient_work() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x84)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let failures = fixture.query_failures();
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    await_query_failure(&failures).await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::AwaitingFreshState
    ));
    drop(lock);

    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .disable_device(
                &admission(fixture.runtime.device_control()),
                device_id,
                JournalContext::default()
            )
            .await,
        Ok(LifecycleOutcome::Changed)
    ));
    assert!(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("disable did not evict the pending lease"))
            .is_none()
    );
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Offline
    ));
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);
}

#[tokio::test]
async fn failure_newer_snapshot_replaces_pending_and_success_resets_the_limit() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let device_id = fixture.activate(&fixture_key(0x85)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let failures = fixture.query_failures();
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    for _ in 1..TRANSIENT_FAILURE_LIMIT {
        handle
            .enqueue_client_state(session, valid_snapshot())
            .await
            .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
        await_query_failure(&failures).await;
        assert!(matches!(
            fixture
                .runtime
                .device_control()
                .registry
                .read_connection_state(device_id)
                .await,
            DeviceConnectionState::AwaitingFreshState
        ));
    }
    drop(lock);
    let mut newer = valid_snapshot();
    newer
        .actual
        .as_mut()
        .unwrap_or_else(|| panic!("fixture Actual"))
        .runtime_config = Some(RuntimeConfigActualState {
        state: RuntimeConfigState::Applied.into(),
        applied_domjudge_origin: Some(DOMJUDGE_ORIGIN.to_owned()),
    });
    let (_, expected) = super::convergence::parse_actual(
        newer
            .actual
            .clone()
            .unwrap_or_else(|| panic!("fixture Actual")),
    )
    .unwrap_or_else(|| panic!("new fixture Actual must validate"));
    handle
        .enqueue_client_state(session, newer)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("new complete state waited for the retry timer"))
            .unwrap_or_else(|| panic!("new complete state closed the lease")),
    );
    assert!(
        matches!(fixture.runtime.device_control().registry.read_connection_state(device_id).await,
        DeviceConnectionState::Active { actual, .. } if *actual == expected)
    );

    let _lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    await_query_failure(&failures).await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Active { .. }
    ));
    assert!(!outgoing.is_closed());
    handle
        .evict_current_lease(LeaseEnd::local(
            crate::journal::event::types::DisconnectReason::ServerFault,
        ))
        .await;
    assert_eq!(
        journal::retry_attempts(&crate::journal::tests::drain_events(&mut recorded.receiver)),
        vec![1, 1]
    );
}

#[tokio::test]
async fn failure_transient_refresh_retries_without_a_pending_client_snapshot() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x86)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("initial target timed out"))
            .unwrap_or_else(|| panic!("initial lease closed")),
    );
    let failures = fixture.query_failures();
    let lock = crate::db::tests::test_lock_database(&fixture.path)
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    fixture
        .runtime
        .device_control()
        .publish(crate::component::TargetChange::device(device_id))
        .await;
    await_query_failure(&failures).await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Active { .. }
    ));
    assert!(!outgoing.is_closed());
    drop(lock);
    fixture
        .runtime
        .device_control()
        .session
        .set_foreground(device_id, ForegroundTarget::Contest)
        .await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    let envelope = timeout(
        TRANSIENT_RETRY_DELAY + Duration::from_secs(2),
        outgoing.recv(),
    )
    .await
    .unwrap_or_else(|_| panic!("refresh was not retried"))
    .unwrap_or_else(|| panic!("refresh failure closed the lease"));
    assert!(matches!(
        envelope.metadata.cause,
        super::DispatchCause::Retry
    ));
    assert!(envelope.metadata.queued.is_none());
    let Some(server_active_envelope::Body::ServerState(ref snapshot)) = envelope.envelope.body
    else {
        panic!("retry must return ServerState");
    };
    assert_eq!(
        snapshot
            .target
            .as_ref()
            .and_then(|target| target.session_control.as_ref())
            .map(|target| target.foreground_target),
        Some(natsume_workstation_protocol::generated::ForegroundTarget::Contest.into())
    );
    assert_complete_target(envelope);
}

#[test]
fn reconcile_faults_distinguish_client_transient_and_server_errors() {
    use super::state::{ReconcileError, ReconcileFault};
    use crate::component::{
        binding::BindingError, gateway::GatewayError, home::HomeError, power::PowerError,
        runtime::RuntimeConfigError, session::SessionControlError,
    };
    for error in [
        ReconcileError::GatewayIngest {
            source: GatewayError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::GatewayMaterialize {
            source: GatewayError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::BindingIngest {
            source: BindingError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::BindingMaterialize {
            source: BindingError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::RuntimeMaterialize {
            source: RuntimeConfigError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::SessionMaterialize {
            source: SessionControlError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::HomeMaterialize {
            source: HomeError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
        ReconcileError::PowerMaterialize {
            source: PowerError::PersistenceFailed {
                source: PersistenceError::WorkBudgetExhausted,
            },
        },
    ] {
        assert_eq!(error.fault(), ReconcileFault::ServerTransient);
    }
    for error in [
        ReconcileError::InvalidSnapshot,
        ReconcileError::GatewayIngest {
            source: GatewayError::InvalidCsr,
        },
        ReconcileError::GatewayIngest {
            source: GatewayError::ConflictingCsr,
        },
        ReconcileError::BindingIngest {
            source: BindingError::ConflictingSubmission,
        },
    ] {
        assert_eq!(error.fault(), ReconcileFault::Client);
    }
    for error in [
        ReconcileError::GatewayMaterialize {
            source: GatewayError::InvalidCsr,
        },
        ReconcileError::BindingMaterialize {
            source: BindingError::DeviceNotFound,
        },
        ReconcileError::HomeMaterialize {
            source: HomeError::EpochExhausted,
        },
        ReconcileError::SessionMaterialize {
            source: SessionControlError::InvalidPersistedFacts {
                source: PersistenceError::invalid("session"),
            },
        },
        ReconcileError::RuntimeMaterialize {
            source: RuntimeConfigError::PersistenceFailed {
                source: PersistenceError::from(diesel::result::Error::NotFound),
            },
        },
    ] {
        assert_eq!(error.fault(), ReconcileFault::Server);
    }
}

#[tokio::test]
async fn invalid_and_single_device_submissions_do_not_wait_for_an_unrelated_actor()
-> Result<(), crate::test_error::TestError> {
    use crate::{component::operator::tests::PasswordVerificationTestGuard, test_error::TestError};
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use serde_json::json;
    use tower::ServiceExt as _;

    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = Fixture::new().await;
    let device = fixture.activate(&fixture_key(0x77)).await;
    let credentials = json!({"login_name":"target-admin", "password":"target-password1!"});
    crate::http::tests::seed_operator(&fixture.database, "target-admin", "target-password1!")
        .await?;
    let login = fixture
        .application
        .clone()
        .oneshot(
            Request::post("/api/v2/session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(credentials.to_string()))?,
        )
        .await?;
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .ok_or(TestError::missing("session cookie"))?
        .to_str()?
        .split(';')
        .next()
        .ok_or(TestError::missing("session cookie"))?;
    let (release, released) = tokio::sync::oneshot::channel();
    let unrelated =
        DeviceId::parse(&Uuid::now_v7().to_string()).ok_or(TestError::missing("device"))?;
    let (_handle, supervisor) = super::actor::spawn_test_actor(
        &fixture.runtime.device_control().registry,
        unrelated,
        async move {
            let _ = released.await;
        },
    )
    .await
    .ok_or(TestError::missing("unrelated actor"))?;
    let submit = |operation_id: &str| {
        let payload = json!({
            "operation_id": operation_id,
            "scope": {"kind":"devices", "device_ids":[device.as_text()]},
            "action": {"kind":"reset_home"}
        });
        Request::post("/api/v2/target-submissions")
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
    };
    let invalid = fixture.application.clone().oneshot(submit("bad")?);
    let reset = fixture
        .application
        .clone()
        .oneshot(submit(&Uuid::now_v7().to_string())?);
    let bound = Duration::from_secs(3);
    let (invalid, reset) = tokio::join!(timeout(bound, invalid), timeout(bound, reset));
    release.send(())?;
    timeout(bound, supervisor).await?;
    assert!(
        invalid.is_ok() && reset.is_ok(),
        "timed out waiting for unrelated actor: invalid={}, reset_home={}",
        invalid.is_err(),
        reset.is_err()
    );
    assert_eq!(invalid??.status(), StatusCode::BAD_REQUEST);
    assert_eq!(reset??.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn cancelled_http_mutation_commits_and_publishes_the_complete_target()
-> Result<(), crate::test_error::TestError> {
    use crate::component::operator::{
        OperatorCredentials,
        tests::{PasswordVerificationTestGuard, test_insert_admin_account},
    };
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let _guard = PasswordVerificationTestGuard::acquire().await;
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x77)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    assert_complete_target(
        timeout(Duration::from_secs(5), outgoing.recv())
            .await?
            .ok_or(crate::test_error::TestError::missing("initial snapshot"))?,
    );

    let credentials = OperatorCredentials::new(
        "completion-admin".to_owned(),
        "completion-password1!".to_owned(),
        "completion-password1!".to_owned(),
    )?;
    test_insert_admin_account(
        &fixture.database,
        credentials.login_name(),
        &credentials.hash_password()?,
    )
    .await?;
    let application = fixture.application.clone();
    let login = application.clone().oneshot(Request::builder().method("POST").uri("/api/v2/session").header(header::CONTENT_TYPE, "application/json").body(Body::from(serde_json::json!({"login_name":"completion-admin", "password":"completion-password1!"}).to_string()))?).await?;
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .ok_or(crate::test_error::TestError::missing("cookie"))?
        .to_owned();

    let writing = Arc::new(Notify::new());
    for mut connection in fixture.database.test_exhaust_pool() {
        connection.set_instrumentation(WriteStarted(Arc::clone(&writing)));
    }
    let lock = crate::db::tests::test_lock_database(&fixture.path)?;
    let operation_id = Uuid::now_v7();
    let request = Request::builder().method("POST").uri("/api/v2/target-submissions").header(header::COOKIE, cookie).header(header::CONTENT_TYPE, "application/json").body(Body::from(serde_json::json!({"operation_id":operation_id, "scope":{"kind":"devices", "device_ids":[device_id.as_text()]}, "action":{"kind":"reset_home"}}).to_string()))?;
    let request_task = tokio::spawn(application.oneshot(request));
    timeout(Duration::from_secs(2), writing.notified()).await?;
    assert!(!request_task.is_finished());
    request_task.abort();
    assert!(request_task.await.is_err_and(|error| error.is_cancelled()));
    drop(lock);

    let envelope = timeout(Duration::from_secs(5), outgoing.recv())
        .await?
        .ok_or(crate::test_error::TestError::missing(
            "post-commit snapshot",
        ))?;
    assert_complete_target(envelope.envelope.clone());
    let Some(server_active_envelope::Body::ServerState(snapshot)) = envelope.envelope.body else {
        panic!("snapshot absent");
    };
    assert_eq!(
        snapshot
            .target
            .and_then(|target| target.home)
            .and_then(|home| home.reset_epoch),
        Some(1)
    );
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .home
            .read_current(device_id)
            .await
            .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error))),
        Some(1)
    );
    let receipts = fixture
        .database
        .read(move |tx| {
            use crate::diesel_schema::target_submission_receipts;
            target_submission_receipts::table
                .filter(target_submission_receipts::operation_id.eq(operation_id.to_string()))
                .count()
                .get_result::<i64>(tx.connection())
                .map_err(PersistenceError::from)
        })
        .await?;
    assert_eq!(receipts, 1);
    Ok(())
}

struct WriteStarted(Arc<Notify>);

impl diesel::connection::Instrumentation for WriteStarted {
    fn on_connection_event(&mut self, event: diesel::connection::InstrumentationEvent<'_>) {
        if let diesel::connection::InstrumentationEvent::StartQuery { query, .. } = event
            && query.to_string() == "BEGIN IMMEDIATE"
        {
            self.0.notify_one();
        }
    }
}

struct QueryFailures(Arc<Notify>);

impl diesel::connection::Instrumentation for QueryFailures {
    fn on_connection_event(&mut self, event: diesel::connection::InstrumentationEvent<'_>) {
        if matches!(
            event,
            diesel::connection::InstrumentationEvent::FinishQuery { error: Some(_), .. }
        ) {
            self.0.notify_one();
        }
    }
}

async fn await_query_failure(failures: &Notify) {
    timeout(Duration::from_secs(2), failures.notified())
        .await
        .unwrap_or_else(|_| panic!("the actor did not encounter the injected SQLite lock"));
}

#[tokio::test]
async fn publishing_and_withdrawing_waiting_text_preserves_the_control_target() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x61)).await;
    let control = fixture.runtime.device_control();
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) = replace_current_lease(control, device_id, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let mut next = async || {
        let packet = timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("target timeout"))
            .unwrap_or_else(|| panic!("lease closed"));
        let Some(server_active_envelope::Body::ServerState(snapshot)) = packet.envelope.body else {
            panic!("expected complete server state");
        };
        snapshot
    };
    let initial = next().await;
    assert!(initial.waiting.is_none());
    let mut config = control
        .waiting()
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .settings;
    config.announcement_zh = " 请稍候 ".into();
    let mut saved = control
        .replace_waiting(config)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .settings;
    let mut published = next().await;
    let epoch = published
        .waiting
        .as_ref()
        .map_or(0, |notice| notice.announcement_epoch_ms);
    assert!(epoch > 0);
    assert_eq!(
        published
            .waiting
            .take()
            .map(|notice| notice.announcement_zh)
            .as_deref(),
        Some("请稍候")
    );
    assert_eq!(published, initial);
    saved.photo_rotation_enabled = true;
    let mut saved = control
        .replace_waiting(saved)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .settings;
    let notice = next().await.waiting.unwrap_or_default();
    assert!(notice.photo_rotation_enabled);
    assert_eq!(notice.announcement_epoch_ms, epoch);
    saved.announcement_zh.clear();
    let mut saved = control
        .replace_waiting(saved)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .settings;
    assert!(
        next().await.waiting.is_some_and(
            |notice| notice.photo_rotation_enabled && notice.announcement_zh.is_empty()
        )
    );
    saved.photo_rotation_enabled = false;
    assert!(control.replace_waiting(saved).await.is_ok());
    assert_eq!(next().await, initial);
}

#[tokio::test]
async fn dirty_refreshes_the_complete_target_after_commit() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x63)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let _initial = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("the initial target was not emitted"))
        .unwrap_or_else(|| panic!("the active lease closed unexpectedly"));

    fixture
        .runtime
        .device_control()
        .session
        .set_foreground(device_id, ForegroundTarget::Contest)
        .await
        .unwrap_or_else(|error| panic!("Session Control mutation failed: {error:?}"));
    fixture
        .runtime
        .device_control()
        .publish(crate::component::TargetChange::device(device_id))
        .await;

    let refreshed = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("Dirty did not refresh the target"))
        .unwrap_or_else(|| panic!("Dirty closed the active lease"));
    assert!(matches!(
        refreshed.metadata.cause,
        super::DispatchCause::Dirty
    ));
    assert!(refreshed.metadata.queued.is_some());
    let Some(server_active_envelope::Body::ServerState(snapshot)) = refreshed.envelope.body else {
        panic!("Dirty did not emit ServerState");
    };
    assert_eq!(
        snapshot
            .target
            .and_then(|target| target.session_control)
            .map(|target| target.foreground_target),
        Some(natsume_workstation_protocol::generated::ForegroundTarget::Contest.into())
    );
}

#[tokio::test]
async fn periodic_refresh_recovers_the_current_target_without_dirty() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x73)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let _initial = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("the initial target was not emitted"))
        .unwrap_or_else(|| panic!("the active lease closed unexpectedly"));

    fixture
        .runtime
        .device_control()
        .session
        .set_foreground(device_id, ForegroundTarget::Contest)
        .await
        .unwrap_or_else(|error| panic!("Session Control mutation failed: {error:?}"));
    tokio::time::pause();
    tokio::time::advance(TARGET_REFRESH_INTERVAL).await;

    let refreshed = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("periodic refresh did not emit the current target"))
        .unwrap_or_else(|| panic!("periodic refresh closed the active lease"));
    assert!(matches!(
        refreshed.metadata.cause,
        super::DispatchCause::Refresh
    ));
    assert!(refreshed.metadata.queued.is_none());
    let Some(server_active_envelope::Body::ServerState(snapshot)) = refreshed.envelope.body else {
        panic!("periodic refresh did not emit ServerState");
    };
    assert_eq!(
        snapshot
            .target
            .and_then(|target| target.session_control)
            .map(|target| target.foreground_target),
        Some(natsume_workstation_protocol::generated::ForegroundTarget::Contest.into())
    );
}

#[tokio::test]
async fn connection_query_is_lease_scoped_and_evict_closes_the_outbound_path()
-> Result<(), crate::test_error::TestError> {
    use crate::component::target_submission::{
        TargetAction, TargetScope, TargetSubmissionInput, TargetSubmissionRequest,
    };

    let fixture = Fixture::new().await;
    let control = fixture.runtime.device_control();
    let device_id = fixture.activate(&fixture_key(0x64)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) = replace_current_lease(control, device_id, outbound).await;
    let bound = Duration::from_secs(5);

    assert!(matches!(
        control.registry.read_connection_state(device_id).await,
        DeviceConnectionState::AwaitingFreshState
    ));
    assert_eq!(timeout(bound, control.active_device_ids()).await?, []);
    let expected_actual = valid_snapshot()
        .actual
        .unwrap_or_else(|| panic!("the fixture Actual is absent"));
    let (_, expected_observation) = super::convergence::parse_actual(expected_actual.clone())
        .unwrap_or_else(|| panic!("the fixture Actual is valid"));
    assert!(
        handle
            .enqueue_client_state(
                session_id,
                ClientStateSnapshot {
                    incident_revision: 0,
                    environment: None,
                    input: Some(ClientInputState {
                        gateway_credential: None,
                        binding: None,
                    }),
                    actual: Some(expected_actual.clone()),
                },
            )
            .await
            .is_ok()
    );
    let _target = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("the initial target was not emitted"))
        .unwrap_or_else(|| panic!("the active lease closed unexpectedly"));
    match control.registry.read_connection_state(device_id).await {
        DeviceConnectionState::Active {
            actual,
            received_at_unix_ms,
        } => {
            assert_eq!(*actual, expected_observation);
            assert!(received_at_unix_ms > 0);
        }
        _ => panic!("the current fresh Actual was not reported"),
    }
    let operation_id = Uuid::now_v7();
    let input = TargetSubmissionInput::PowerOffAllOnline { operation_id };
    let earliest = crate::component::runtime::unix_ms() + 60_000;
    let shutdown = timeout(bound, control.prepare_target_submission(input)).await?;
    let latest = crate::component::runtime::unix_ms() + 60_000;
    assert!(matches!(
        shutdown,
        Ok(TargetSubmissionRequest {
            operation_id: id,
            scope: TargetScope::AllOnlineEnabled(ids),
            action: TargetAction::PowerOff { expires_at_unix_ms },
        }) if id == operation_id && ids == [device_id] && (earliest..=latest).contains(&expires_at_unix_ms)
    ));

    control
        .evict_current_lease(
            device_id,
            FenceReason {
                kind: FenceKind::ControlKeyReplaced,
                context: JournalContext::default(),
            },
        )
        .await;
    assert!(matches!(
        control.registry.read_connection_state(device_id).await,
        DeviceConnectionState::Offline
    ));
    assert_eq!(timeout(bound, control.active_device_ids()).await?, []);
    assert!(
        timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .unwrap_or_else(|_| panic!("Evict did not close the outbound path"))
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn authority_commit_fences_a_waiting_old_client_state_before_component_writes() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x6b)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    let gate = handle.authority_fence.lock().await;
    let task_control = Arc::clone(fixture.runtime.device_control());
    let disable = tokio::spawn(async move {
        task_control
            .disable_device(
                &admission(&task_control),
                device_id,
                JournalContext::default(),
            )
            .await
    });
    tokio::task::yield_now().await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    drop(gate);

    assert!(matches!(disable
            .await
            .unwrap_or_else(|error| panic!("disable task failed: {error}")), Ok(actual) if actual == LifecycleOutcome::Changed));
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);
    assert!(outgoing.recv().await.is_none());
}

#[tokio::test]
async fn cancelled_request_does_not_cancel_authority_fence_completion() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x6c)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (_session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    let gate = handle.authority_fence.lock().await;
    let admitted = admission(fixture.runtime.device_control());
    let mut disable = Box::pin(fixture.runtime.device_control().disable_device(
        &admitted,
        device_id,
        JournalContext::default(),
    ));
    assert!(futures_util::poll!(&mut disable).is_pending());
    drop(disable);
    drop(gate);

    timeout(Duration::from_secs(5), async {
        loop {
            let device = fixture
                .runtime
                .device_control()
                .device
                .find_device(device_id)
                .await
                .unwrap_or_else(|error| panic!("Device lookup failed: {error:?}"))
                .unwrap_or_else(|| panic!("the Device disappeared"));
            if device.state() == crate::component::device::DeviceState::Disabled {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("detached authority mutation did not complete"));
    assert!(outgoing.recv().await.is_none());
}

#[tokio::test]
async fn missing_lifecycle_mutations_do_not_create_an_actor() {
    let fixture = Fixture::new().await;
    let missing = DeviceId::parse("01900000-0000-7000-8000-000000000099")
        .unwrap_or_else(|| panic!("missing Device fixture ID is invalid"));

    assert!(
        fixture
            .runtime
            .device_control()
            .read_device_status(missing)
            .await
            .unwrap_or_else(|_| panic!("missing Device query failed"))
            .is_none()
    );
    fixture
        .runtime
        .device_control()
        .publish(crate::component::TargetChange::device(missing))
        .await;
    fixture
        .runtime
        .device_control()
        .publish(crate::component::TargetChange::all_connected())
        .await;
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .disable_device(
                &admission(fixture.runtime.device_control()),
                missing,
                JournalContext::default()
            )
            .await,
        Err(DeviceError::DeviceNotFound)
    ));
    assert!(
        fixture
            .runtime
            .device_control()
            .registry
            .get(missing)
            .await
            .is_none()
    );
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .revoke_device(
                &admission(fixture.runtime.device_control()),
                missing,
                JournalContext::default()
            )
            .await,
        Err(DeviceError::DeviceNotFound)
    ));
    assert!(
        fixture
            .runtime
            .device_control()
            .registry
            .get(missing)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn opposing_replacements_and_shutdown_complete_with_pending_evictions()
-> Result<(), crate::test_error::TestError> {
    use crate::component::binding::{BindingError, Replacement};

    let fixture = Fixture::new().await;
    let first = fixture.activate(&fixture_key(0x71)).await;
    let other_machine = MachineHardwareId::parse("a9aa9d04-3ece-5567-8260-910930ff5e04")
        .ok_or(crate::test_error::TestError::missing("second machine"))?;
    let second = fixture.activate_on(other_machine, &fixture_key(0x72)).await;
    let control = fixture.runtime.device_control();
    let queries_queued = Arc::new(tokio::sync::Barrier::new(3));
    for device_id in [first, second] {
        control
            .registry
            .spawn_actor_with_pending_eviction(device_id, Arc::clone(&queries_queued))
            .await;
    }

    let accepted = admission(control);
    let replace = |original, spare| {
        control.replace_device(
            &accepted,
            Replacement {
                original,
                previous: Uuid::now_v7(),
                spare,
            },
            JournalContext::default(),
        )
    };
    let replacements = async { tokio::join!(replace(first, second), replace(second, first)) };
    tokio::pin!(replacements);
    assert!(futures_util::poll!(&mut replacements).is_pending());
    timeout(Duration::from_secs(5), queries_queued.wait()).await?;
    let completed = timeout(Duration::from_secs(5), replacements).await;
    // Check shutdown even if the admitted replacements are still waiting for the actors.
    timeout(Duration::from_secs(3), control.shutdown()).await?;
    let (forward, reverse) = completed?;
    for result in [forward, reverse] {
        assert!(matches!(
            result,
            Err(super::DeviceConvergenceError::Binding {
                source: BindingError::DeviceNotEligible
            })
        ));
    }
    Ok(())
}

#[tokio::test]
async fn approval_uses_current_authority_instead_of_review_creation_state() {
    let fixture = Fixture::new().await;
    let control = fixture.runtime.device_control();
    let machine_hardware_id = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid"));
    let first_evidence = ValidatedEnrollmentEvidence::new(
        machine_hardware_id,
        ControlPublicKey::parse(fixture_key(0x6d).public_key())
            .unwrap_or_else(|| panic!("the first control key is valid")),
        EvidenceQuality::Strong,
        "2.0.0".to_owned(),
        "2.0.0".to_owned(),
    );
    let second_evidence = ValidatedEnrollmentEvidence::new(
        machine_hardware_id,
        ControlPublicKey::parse(fixture_key(0x6e).public_key())
            .unwrap_or_else(|| panic!("the second control key is valid")),
        EvidenceQuality::Strong,
        "2.0.0".to_owned(),
        "2.0.0".to_owned(),
    );
    let EnrollmentStartOutcome::Pending(first_review, first_activation) = control
        .device
        .start_enrollment(
            first_evidence,
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("first Enrollment start failed: {error:?}"))
    else {
        panic!("the first authority unexpectedly replayed");
    };
    let EnrollmentStartOutcome::Pending(second_review, second_activation) = control
        .device
        .start_enrollment(
            second_evidence,
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("second Enrollment start failed: {error:?}"))
    else {
        panic!("the second authority unexpectedly replayed");
    };
    let first_authority = fixture
        .runtime
        .device_control()
        .approve_enrollment(
            &admission(fixture.runtime.device_control()),
            first_review.review_id(),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("first approval failed: {error:?}"));
    assert!(
        matches!(first_activation.await, Ok(Ok(actual)) if actual == EnrollmentReviewDecision::Activated(first_authority.clone()))
    );

    let device_id = first_authority.device_id();
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;

    let gate = handle.authority_fence.lock().await;
    let task_control = Arc::clone(fixture.runtime.device_control());
    let approval = tokio::spawn(async move {
        task_control
            .approve_enrollment(
                &admission(&task_control),
                second_review.review_id(),
                JournalContext::default(),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    drop(gate);

    let authority = approval
        .await
        .unwrap_or_else(|error| panic!("approval task failed: {error}"))
        .unwrap_or_else(|error| panic!("replacement approval failed: {error:?}"));
    assert_eq!(authority.device_id(), device_id);
    assert_eq!(fixture.component_row_counts().await, [0, 0, 0, 0]);
    assert!(outgoing.recv().await.is_none());
    assert!(
        matches!(second_activation.await, Ok(Ok(actual)) if actual == EnrollmentReviewDecision::Activated(authority))
    );
}

#[tokio::test]
async fn replacement_attach_clears_actual_and_old_session_cannot_restore_it() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x65)).await;
    let (first_outbound, mut first_outgoing) = mpsc::channel(1);
    let (first_session, first_handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, first_outbound).await;
    assert!(
        first_handle
            .enqueue_client_state(first_session, valid_snapshot())
            .await
            .is_ok()
    );
    let _target = first_outgoing
        .recv()
        .await
        .unwrap_or_else(|| panic!("the initial lease closed unexpectedly"));
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Active { .. }
    ));

    let (replacement_outbound, _replacement_outgoing) = mpsc::channel(1);
    let (_replacement_session, _) = replace_current_lease(
        fixture.runtime.device_control(),
        device_id,
        replacement_outbound,
    )
    .await;
    assert!(first_outgoing.recv().await.is_none());
    assert!(
        first_handle
            .enqueue_client_state(first_session, valid_snapshot())
            .await
            .is_ok()
    );
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::AwaitingFreshState
    ));
}

#[tokio::test]
async fn authority_change_after_precheck_is_rejected_after_attach() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let machine_hardware_id = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid"));
    let device_id = fixture.activate(&fixture_key(0x66)).await;
    let authority = fixture
        .runtime
        .device_control()
        .device
        .find_current_authority(machine_hardware_id)
        .await
        .unwrap_or_else(|error| panic!("authority lookup failed: {error:?}"))
        .unwrap_or_else(|| panic!("the fixture authority was absent"));

    let (old_outbound, mut old_outgoing) = mpsc::channel(1);
    let (old_session, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, old_outbound).await;
    let gate = handle.authority_fence.lock().await;
    let prior_weak_count = Arc::weak_count(fixture.runtime.device_control());
    let task_control = Arc::clone(fixture.runtime.device_control());
    let (outbound, mut outgoing) = mpsc::channel(1);
    let attach = tokio::spawn(async move {
        task_control
            .attach_device_lease(
                &admission(&task_control),
                machine_hardware_id,
                &authority,
                outbound,
            )
            .await
            .unwrap_or_else(|error| panic!("attach admission: {error}"))
    });
    // Only a successful precheck creates the new lease's Weak. The held fence
    // keeps the actor from completing replacement while authority is changed.
    timeout(Duration::from_secs(5), async {
        while Arc::weak_count(fixture.runtime.device_control()) == prior_weak_count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("attach did not pass its authority precheck"));
    fixture
        .runtime
        .device_control()
        .device
        .disable(device_id, JournalContext::default())
        .await
        .unwrap_or_else(|error| panic!("Device disable failed: {error:?}"));
    drop(gate);
    assert!(
        timeout(Duration::from_secs(5), attach)
            .await
            .unwrap_or_else(|_| panic!("attach did not finish"))
            .unwrap_or_else(|error| panic!("attach task failed: {error}"))
            .is_none()
    );
    assert!(old_outgoing.recv().await.is_none());
    assert!(outgoing.recv().await.is_none());
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Offline
    ));
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    let replacement = records
        .iter()
        .find_map(|record| match &record.event {
            crate::journal::event::Event::LeaseReplaced(event)
                if event.old.value() == old_session =>
            {
                Some(event.new.value())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("replacement event"));
    journal::assert_terminal(
        &records,
        replacement,
        &crate::journal::event::types::DisconnectReason::Disabled,
    );
}

#[tokio::test]
async fn failed_authority_commits_leave_the_current_lease_unfenced() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x76)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    fixture
        .database
        .write(|transaction| {
            transaction
                .connection()
                .batch_execute(
                    "CREATE TRIGGER reject_lifecycle BEFORE UPDATE OF state ON devices
             BEGIN SELECT RAISE(ABORT, 'fixture commit rejected'); END;",
                )
                .map_err(PersistenceError::from)
        })
        .await
        .unwrap_or_else(|error| panic!("failure fixture: {error:?}"));

    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .disable_device(
                &admission(fixture.runtime.device_control()),
                device_id,
                JournalContext::default()
            )
            .await,
        Err(DeviceError::PersistenceFailed { .. })
    ));
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .revoke_device(
                &admission(fixture.runtime.device_control()),
                device_id,
                JournalContext::default()
            )
            .await,
        Err(DeviceError::PersistenceFailed { .. })
    ));
    assert!(handle.authority_fence.lock().await.is_none());
    assert!(!outgoing.is_closed());
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let snapshot = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("unfenced lease did not reconcile"))
        .unwrap_or_else(|| panic!("failed commit evicted the current lease"));
    assert_complete_target(snapshot);
}

#[tokio::test]
async fn approval_coordinator_evicts_the_old_lease_and_notifies() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x67)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    let _target = outgoing
        .recv()
        .await
        .unwrap_or_else(|| panic!("the old lease closed unexpectedly"));

    let replacement = ValidatedEnrollmentEvidence::new(
        MachineHardwareId::parse(MACHINE_HARDWARE_ID)
            .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid")),
        ControlPublicKey::parse(fixture_key(0x68).public_key())
            .unwrap_or_else(|| panic!("the replacement control key is valid")),
        EvidenceQuality::Strong,
        "2.0.0".to_owned(),
        "2.0.0".to_owned(),
    );
    let EnrollmentStartOutcome::Pending(review, mut activation) = fixture
        .runtime
        .device_control()
        .device
        .start_enrollment(
            replacement,
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("replacement Enrollment start failed: {error:?}"))
    else {
        panic!("the replacement authority unexpectedly replayed");
    };
    assert!(!outgoing.is_closed());
    assert!(matches!(
        activation.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));

    let authority = fixture
        .runtime
        .device_control()
        .approve_enrollment(
            &admission(fixture.runtime.device_control()),
            review.review_id(),
            JournalContext::default(),
        )
        .await;
    let authority =
        authority.unwrap_or_else(|error| panic!("replacement approval failed: {error:?}"));
    assert_eq!(authority.device_id(), device_id);
    assert!(outgoing.recv().await.is_none());
    assert!(
        matches!(activation.await, Ok(Ok(actual)) if actual == EnrollmentReviewDecision::Activated(authority))
    );
}

#[tokio::test]
async fn registry_accepts_six_hundred_devices() {
    let registry = DeviceRegistry::new(crate::journal::JournalComponent::channel(32).0.emitter());
    let mut sessions = HashSet::new();
    let mut device_ids = Vec::with_capacity(601);
    let mut outgoing = Vec::with_capacity(600);

    timeout(Duration::from_secs(10), async {
        for _ in 0..600 {
            let device_id = DeviceId::parse(&Uuid::now_v7().hyphenated().to_string())
                .unwrap_or_else(|| panic!("a generated UUIDv7 was not a Device ID"));
            let (outbound, receiver) = mpsc::channel(1);
            let handle = registry
                .get_or_spawn(device_id)
                .await
                .unwrap_or_else(|| panic!("registry closed"));
            let session_id = handle
                .replace_current_lease(std::sync::Weak::new(), outbound)
                .await
                .unwrap_or_else(|| panic!("the actor rejected a lease replacement"));
            assert!(sessions.insert(session_id));
            device_ids.push(device_id);
            outgoing.push(receiver);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the registry did not accept 600 Devices in time"));
    assert_eq!(sessions.len(), 600);

    let unseen = DeviceId::parse(&Uuid::now_v7().hyphenated().to_string())
        .unwrap_or_else(|| panic!("the unseen fixture ID was invalid"));
    device_ids.push(unseen);
    let states = timeout(
        Duration::from_secs(10),
        registry.read_connection_states(&device_ids),
    )
    .await
    .unwrap_or_else(|_| panic!("the registry did not read 600 states concurrently in time"));
    assert_eq!(states.len(), 601);
    assert!(matches!(
        states.get(&unseen),
        Some(DeviceConnectionState::Offline)
    ));
    assert!(device_ids[..600].iter().all(|device_id| matches!(
        states.get(device_id),
        Some(DeviceConnectionState::AwaitingFreshState)
    )));
}

#[tokio::test]
async fn batch_and_single_active_device_status_have_the_same_convergence() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x70)).await;
    fixture
        .runtime
        .device_control()
        .session
        .set_foreground(device_id, ForegroundTarget::Waiting)
        .await
        .unwrap_or_else(|error| panic!("Session target setup failed: {error}"));
    fixture
        .runtime
        .device_control()
        .session
        .terminate(device_id)
        .await
        .unwrap_or_else(|error| panic!("Session terminate setup failed: {error}"));
    fixture
        .runtime
        .device_control()
        .home
        .reset(device_id)
        .await
        .unwrap_or_else(|error| panic!("Home target setup failed: {error}"));
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session_id, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session_id, valid_snapshot())
            .await
            .is_ok()
    );
    timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("the initial target was not emitted"))
        .unwrap_or_else(|| panic!("the active lease closed unexpectedly"));

    let single = fixture
        .runtime
        .device_control()
        .read_device_status(device_id)
        .await
        .unwrap_or_else(|_| panic!("single Device status failed"))
        .unwrap_or_else(|| panic!("single Device status was absent"));
    let single_convergence = single.convergence;
    let mut batch = fixture
        .runtime
        .device_control()
        .read_device_statuses(crate::component::device::DeviceListFilter::All)
        .await
        .unwrap_or_else(|_| panic!("batch Device status failed"));
    assert_eq!(batch.len(), 1);
    let batch_status = batch
        .pop()
        .unwrap_or_else(|| panic!("batch Device status was absent"));
    let device = batch_status.device;
    let batch_convergence = batch_status.convergence;
    assert_eq!(device.device_id(), device_id);
    assert!(single_convergence == batch_convergence);
}

#[tokio::test]
async fn closed_window_allows_manual_enrollment_and_a_complete_target() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    let session_id = enroll(fixture, &mut socket).await;

    socket
        .send(ClientMessage::Ping(session_id.clone().into()))
        .await
        .unwrap_or_else(|error| panic!("heartbeat send failed: {error}"));
    match timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(ClientMessage::Pong(payload)))) if payload.as_ref() == session_id.as_slice() => {
        }
        result => panic!("Server did not answer the active heartbeat: {result:?}"),
    }

    socket
        .send(ClientMessage::Binary(
            ClientActiveEnvelope {
                session_id,
                body: Some(client_active_envelope::Body::ClientState(valid_snapshot())),
            }
            .encode_to_vec()
            .into(),
        ))
        .await
        .unwrap_or_else(|error| panic!("ClientState send failed: {error}"));
    let bytes = receive_binary(&mut socket).await;
    let active = ServerActiveEnvelope::decode(bytes.as_slice())
        .unwrap_or_else(|error| panic!("ServerActive decode failed: {error}"));
    assert_complete_target(active);

    let device_id = fixture
        .runtime
        .device_control()
        .device
        .find_current_authority(
            MachineHardwareId::parse(MACHINE_HARDWARE_ID)
                .unwrap_or_else(|| panic!("invalid machine")),
        )
        .await
        .unwrap_or_else(|error| panic!("authority: {error}"))
        .unwrap_or_else(|| panic!("missing authority"))
        .device_id();
    let network = fixture
        .runtime
        .device_control()
        .device
        .find_device(device_id)
        .await
        .unwrap_or_else(|error| panic!("Device: {error}"))
        .and_then(crate::component::device::DeviceProjection::network)
        .unwrap_or_else(|| panic!("missing addresses"));
    assert_eq!(network.server_observed_ip.to_string(), "127.0.0.1");
    assert_eq!(
        network.client_ip.map(|ip| ip.to_string()).as_deref(),
        Some("127.0.0.2")
    );

    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    journal::assert_admission_order(&records, journal::ExpectedApproval::Manual);
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn open_window_automatically_enrolls_without_operator_approval() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    fixture.runtime.device_control().provisioning.open_window();
    let (mut socket, server) = connect(fixture).await;
    submit_enrollment_proof(&mut socket).await;
    let (_, session_id) = finish_enrollment(&mut socket).await;
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await,
        []
    );
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .list_devices(crate::component::device::DeviceListFilter::All)
            .await
            .unwrap_or_else(|error| panic!("Device lookup failed: {error}"))
            .len(),
        1
    );
    send_active_heartbeat(&mut socket, &session_id).await;
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    journal::assert_admission_order(&records, journal::ExpectedApproval::Automatic);
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn automatic_approval_wait_does_not_block_pending_heartbeats() {
    let fixture = Fixture::new().await;
    fixture.runtime.device_control().provisioning.open_window();
    let approval = fixture
        .runtime
        .device_control()
        .enrollment_approval
        .lock()
        .await;
    let (mut socket, server) = connect(&fixture).await;
    submit_enrollment_proof(&mut socket).await;
    socket
        .send(ClientMessage::Ping(Vec::new().into()))
        .await
        .unwrap_or_else(|error| panic!("pending heartbeat send failed: {error}"));
    match timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(ClientMessage::Pong(payload)))) if payload.is_empty() => {}
        result => panic!("automatic approval blocked the pending heartbeat: {result:?}"),
    }
    drop(approval);
    let (_, session_id) = finish_enrollment(&mut socket).await;
    send_active_heartbeat(&mut socket, &session_id).await;
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn opening_window_approves_an_existing_review_on_the_same_connection() {
    let fixture = Fixture::new().await;
    let (mut socket, server) = connect(&fixture).await;
    submit_enrollment_proof(&mut socket).await;
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await
            .len(),
        1
    );
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .list_devices(crate::component::device::DeviceListFilter::All)
            .await
            .unwrap_or_else(|error| panic!("Device lookup failed: {error}")),
        []
    );

    fixture.runtime.device_control().provisioning.open_window();
    let (_, session_id) = finish_enrollment(&mut socket).await;
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await,
        []
    );
    send_active_heartbeat(&mut socket, &session_id).await;
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn closing_window_restores_manual_review_for_new_connections() {
    let fixture = Fixture::new().await;
    fixture.runtime.device_control().provisioning.open_window();
    fixture.runtime.device_control().provisioning.close_window();
    let (mut socket, server) = connect(&fixture).await;
    let session_id = enroll(&fixture, &mut socket).await;
    send_active_heartbeat(&mut socket, &session_id).await;
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn automatic_key_replacement_evicts_the_old_lease_before_activation_delivery() {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x72)).await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (_session_id, _handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    fixture.runtime.device_control().provisioning.open_window();
    let (mut socket, server) = connect(&fixture).await;
    submit_enrollment_proof(&mut socket).await;
    let (_, session_id) = finish_enrollment(&mut socket).await;
    assert!(matches!(
        outgoing.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
    let devices = fixture
        .runtime
        .device_control()
        .device
        .list_devices(crate::component::device::DeviceListFilter::All)
        .await
        .unwrap_or_else(|error| panic!("Device lookup failed: {error}"));
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device_id(), device_id);
    send_active_heartbeat(&mut socket, &session_id).await;
    drop(socket);
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn exact_active_heartbeat_refreshes_the_client_deadline() {
    let session_id = Uuid::now_v7();
    let deadline =
        tokio::time::sleep_until(tokio::time::Instant::now() + super::CLIENT_SILENCE_TIMEOUT);
    tokio::pin!(deadline);
    tokio::time::advance(Duration::from_secs(1)).await;

    assert!(super::refresh_active_client_deadline(
        deadline.as_mut(),
        session_id.as_bytes(),
        &session_id,
    ));
    assert_eq!(
        deadline.deadline(),
        tokio::time::Instant::now() + super::CLIENT_SILENCE_TIMEOUT
    );
    let refreshed = deadline.deadline();
    assert!(!super::refresh_active_client_deadline(
        deadline.as_mut(),
        &[0x52; 16],
        &session_id,
    ));
    assert_eq!(deadline.deadline(), refreshed);
}

#[tokio::test]
async fn silent_active_connection_becomes_offline_after_the_client_deadline() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    let session_id = enroll(fixture, &mut socket).await;
    send_active_heartbeat(&mut socket, &session_id).await;
    let machine_hardware_id = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid"));
    let device_id = fixture
        .runtime
        .device_control()
        .device
        .find_current_authority(machine_hardware_id)
        .await
        .unwrap_or_else(|error| panic!("authority lookup failed: {error:?}"))
        .unwrap_or_else(|| panic!("the enrolled authority is absent"))
        .device_id();

    tokio::time::pause();
    tokio::time::advance(super::CLIENT_SILENCE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        if matches!(
            fixture
                .runtime
                .device_control()
                .registry
                .read_connection_state(device_id)
                .await,
            DeviceConnectionState::Offline
        ) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(device_id)
            .await,
        DeviceConnectionState::Offline
    ));

    journal::assert_terminal(
        &crate::journal::tests::drain_events(&mut recorded.receiver),
        Uuid::from_slice(&session_id).unwrap_or_else(|error| panic!("session ID: {error}")),
        &crate::journal::event::types::DisconnectReason::PingSilence,
    );
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn full_actor_mailbox_cannot_starve_the_client_deadline() {
    let fixture = Fixture::new().await;
    let (mut socket, server) = connect(&fixture).await;
    let session_id = enroll(&fixture, &mut socket).await;
    let machine_hardware_id = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid"));
    let device_id = fixture
        .runtime
        .device_control()
        .device
        .find_current_authority(machine_hardware_id)
        .await
        .unwrap_or_else(|error| panic!("authority lookup failed: {error:?}"))
        .unwrap_or_else(|| panic!("the enrolled authority is absent"))
        .device_id();
    let handle = fixture
        .runtime
        .device_control()
        .registry
        .get(device_id)
        .await
        .unwrap_or_else(|| panic!("the enrolled Device actor is absent"));
    let gate = handle.authority_fence.lock().await;

    tokio::time::pause();
    for _ in 0..16 {
        socket
            .send(ClientMessage::Binary(
                ClientActiveEnvelope {
                    session_id: session_id.clone(),
                    body: Some(client_active_envelope::Body::ClientState(valid_snapshot())),
                }
                .encode_to_vec()
                .into(),
            ))
            .await
            .unwrap_or_else(|error| panic!("ClientState send failed: {error}"));
    }
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }

    tokio::time::advance(super::CLIENT_SILENCE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    match timeout(Duration::from_secs(1), socket.next()).await {
        Ok(None | Some(Err(_) | Ok(ClientMessage::Close(_)))) => {}
        result => panic!("the saturated mailbox kept the silent connection open: {result:?}"),
    }

    drop(gate);
    server.abort();
}

#[tokio::test]
async fn enrollment_denial_is_delivered_to_the_originating_connection() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    submit_enrollment_proof(&mut socket).await;

    let reviews = fixture
        .runtime
        .device_control()
        .device
        .pending_enrollment_reviews()
        .await;
    assert_eq!(reviews.len(), 1);
    assert!(
        fixture
            .runtime
            .device_control()
            .device
            .deny_enrollment_review(reviews[0].review_id(), JournalContext::default())
            .await
    );
    let Some(server_handshake_envelope::Body::EnrollmentReviewStatus(status)) =
        receive_handshake(&mut socket).await.body
    else {
        panic!("Server did not deliver the Enrollment denial");
    };
    assert!(
        matches!(EnrollmentReviewState::try_from(status.state), Ok(actual) if actual == EnrollmentReviewState::Denied)
    );
    assert_eq!(status.error_code, "ENROLLMENT_DENIED");

    drop(socket);
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    let review_id =
        crate::journal::event::types::ReviewId::from_enrollment_review(reviews[0].review_id());
    assert!(records.iter().any(|record| matches!(&record.event, crate::journal::event::Event::EnrollmentDenied(event) if event.review_id == review_id)));
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(
                record.event,
                crate::journal::event::Event::EnrollmentDenied(_)
            ))
            .count(),
        1
    );
    assert!(!records.iter().any(|record| matches!(
        record.event,
        crate::journal::event::Event::ReviewCancelled(_)
    )));
    server.abort();
}

#[tokio::test]
async fn pending_enrollment_heartbeat_keeps_the_review_attached() {
    let fixture = Fixture::new().await;
    let (mut socket, server) = connect(&fixture).await;
    submit_enrollment_proof(&mut socket).await;

    let reviews = fixture
        .runtime
        .device_control()
        .device
        .pending_enrollment_reviews()
        .await;
    assert_eq!(reviews.len(), 1);
    socket
        .send(ClientMessage::Ping(Vec::new().into()))
        .await
        .unwrap_or_else(|error| panic!("pending heartbeat send failed: {error}"));
    match timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(ClientMessage::Pong(payload)))) if payload.is_empty() => {}
        result => panic!("Server did not answer the pending heartbeat: {result:?}"),
    }

    let after_heartbeat = fixture
        .runtime
        .device_control()
        .device
        .pending_enrollment_reviews()
        .await;
    assert_eq!(after_heartbeat.len(), 1);
    assert_eq!(after_heartbeat[0].review_id(), reviews[0].review_id());

    drop(socket);
    server.abort();
}

#[tokio::test]
async fn silent_pending_enrollment_is_removed_after_the_connection_deadline() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    submit_enrollment_proof(&mut socket).await;
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await
            .len(),
        1
    );

    tokio::time::pause();
    tokio::time::advance(super::CLIENT_SILENCE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        if fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await
            .is_empty()
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await,
        []
    );

    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert_eq!(records.iter().filter(|record| matches!(&record.event, crate::journal::event::Event::ReviewCancelled(event) if event.cause == crate::journal::event::types::ReviewCancelCause::Timeout)).count(), 1);
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn handshake_capacity_rejects_before_upgrade_and_recovers_after_timeout() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let control = fixture.runtime.device_control();
    let held = Arc::clone(&control.handshakes)
        .acquire_many_owned(63)
        .await
        .unwrap_or_else(|error| panic!("handshake gate closed: {error}"));
    let (mut socket, server) = connect(fixture).await;
    receive_handshake(&mut socket).await;
    assert_eq!(control.handshakes.available_permits(), 0);
    let request = repeat_connection_request(&socket);
    let failure = connect_async(request.clone())
        .await
        .err()
        .unwrap_or_else(|| panic!("overload upgraded"));
    let tokio_tungstenite::tungstenite::Error::Http(response) = failure else {
        panic!("expected HTTP rejection")
    };
    assert_eq!(response.status(), 503);
    assert_eq!(response.headers()["retry-after"], "1");
    tokio::time::pause();
    tokio::time::advance(super::HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
    assert_closed(&mut socket).await;
    assert_eq!(control.handshakes.available_permits(), 1);
    let (mut replacement, _) = connect_async(request)
        .await
        .unwrap_or_else(|error| panic!("capacity not restored: {error}"));
    receive_handshake(&mut replacement).await;
    drop(replacement);
    drop(held);
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert!(records.iter().any(|record| matches!(&record.event, crate::journal::event::Event::AdmissionRejected(event) if event.stage == crate::journal::event::types::AdmissionStage::Capacity)));
    server.abort();
}

#[tokio::test]
async fn full_manual_review_capacity_does_not_block_resume_or_existing_control() {
    let fixture = Fixture::new().await;
    let signing_key = fixture_key(0x72);
    fixture.activate(&signing_key).await;
    let control = fixture.runtime.device_control();
    let held = Arc::clone(&control.handshakes)
        .acquire_many_owned(63)
        .await
        .unwrap_or_else(|error| panic!("handshake gate closed: {error}"));
    let (mut pending, server) = connect(&fixture).await;
    submit_enrollment_proof(&mut pending).await;
    assert_eq!(control.handshakes.available_permits(), 1);
    let evidence = ValidatedEnrollmentEvidence::new(
        MachineHardwareId::parse(MACHINE_HARDWARE_ID).unwrap_or_else(|| panic!("fixture HWID")),
        ControlPublicKey::parse(fixture_key(0x61).public_key())
            .unwrap_or_else(|| panic!("fixture key")),
        EvidenceQuality::Strong,
        "2.0.0".to_owned(),
        "2.0.0".to_owned(),
    );
    let mut reviews = Vec::new();
    for _ in 1..640 {
        reviews.push(
            fixture
                .runtime
                .device_control()
                .device
                .start_enrollment(
                    evidence.clone(),
                    std::net::IpAddr::from([127, 0, 0, 1]),
                    JournalContext::default(),
                )
                .await
                .unwrap_or_else(|error| panic!("review capacity too small: {error:?}")),
        );
    }
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .device
            .start_enrollment(
                evidence,
                std::net::IpAddr::from([127, 0, 0, 1]),
                JournalContext::default()
            )
            .await,
        Err(crate::component::device::EnrollmentStartError::ReviewCapacityReached)
    ));
    let request = repeat_connection_request(&pending);
    let (mut resumed, _) = connect_async(request)
        .await
        .unwrap_or_else(|error| panic!("Resume upgrade failed: {error}"));
    let Some(server_handshake_envelope::Body::ServerChallenge(challenge)) =
        receive_handshake(&mut resumed).await.body
    else {
        panic!("missing challenge")
    };
    let proof = signing_key
        .sign_client_proof(
            &challenge,
            ClientProof {
                client_ip: None,
                daemon_version: "2.0.0".to_owned(),
                agent_version: "2.0.0".to_owned(),
                machine_hardware_id: MACHINE_HARDWARE_ID.to_owned(),
                signature: Vec::new(),
                purpose: Some(client_proof::Purpose::Resume(
                    natsume_workstation_protocol::generated::ResumeSession::default(),
                )),
            },
        )
        .unwrap_or_else(|error| panic!("sign proof: {error}"));
    send_handshake(
        &mut resumed,
        ClientHandshakeEnvelope {
            body: Some(client_handshake_envelope::Body::ClientProof(proof)),
        },
    )
    .await;
    let Some(server_handshake_envelope::Body::SessionReady(ready)) =
        receive_handshake(&mut resumed).await.body
    else {
        panic!("Resume did not activate")
    };
    assert_eq!(control.handshakes.available_permits(), 1);
    // Saturate short handshakes as well; the established lease still answers.
    let last = control
        .try_reserve_handshake()
        .unwrap_or_else(|error| panic!("missing released slot: {error}"));
    send_active_heartbeat(&mut resumed, &ready.session_id).await;
    drop(last);
    drop(held);
    drop(pending);
    drop(resumed);
    drop(reviews);
    server.abort();
}

fn repeat_connection_request(
    socket: &TestSocket,
) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let MaybeTlsStream::Plain(stream) = socket.get_ref() else {
        panic!("expected fixture TCP stream")
    };
    let address = stream
        .peer_addr()
        .unwrap_or_else(|error| panic!("peer address: {error}"));
    let mut request = format!("ws://{address}{CONTROL_ROUTE}")
        .into_client_request()
        .unwrap_or_else(|error| panic!("request build: {error}"));
    request.headers_mut().insert(
        "sec-websocket-protocol",
        CONTROL_SUBPROTOCOL
            .parse()
            .unwrap_or_else(|error| panic!("protocol header: {error}")),
    );
    request
}

async fn assert_closed(socket: &mut TestSocket) {
    assert!(matches!(
        timeout(Duration::from_secs(5), socket.next()).await,
        Ok(None | Some(Err(_) | Ok(ClientMessage::Close(_))))
    ));
}

async fn send_active_heartbeat(socket: &mut TestSocket, session_id: &[u8]) {
    socket
        .send(ClientMessage::Ping(session_id.to_vec().into()))
        .await
        .unwrap_or_else(|error| panic!("active heartbeat send failed: {error}"));
    match timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(ClientMessage::Pong(payload)))) if payload.as_ref() == session_id => {}
        result => panic!("Server did not answer the active heartbeat: {result:?}"),
    }
}

async fn connect(fixture: &Fixture) -> (TestSocket, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|error| panic!("test listener failed: {error}"));
    let address = listener
        .local_addr()
        .unwrap_or_else(|error| panic!("test listener address failed: {error}"));
    let application = fixture.application.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            application.into_make_service_with_connect_info::<crate::tls::PeerAddress>(),
        )
        .await;
    });

    let mut request = format!("ws://{address}{CONTROL_ROUTE}")
        .into_client_request()
        .unwrap_or_else(|error| panic!("WebSocket request build failed: {error}"));
    request.headers_mut().insert(
        "sec-websocket-protocol",
        CONTROL_SUBPROTOCOL
            .parse()
            .unwrap_or_else(|error| panic!("subprotocol header failed: {error}")),
    );
    let (socket, response) = connect_async(request)
        .await
        .unwrap_or_else(|error| panic!("WebSocket connect failed: {error}"));
    assert_eq!(response.status(), 101);
    assert_eq!(
        response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok()),
        Some(CONTROL_SUBPROTOCOL)
    );
    (socket, server)
}

async fn enroll(fixture: &Fixture, socket: &mut TestSocket) -> Vec<u8> {
    submit_enrollment_proof(socket).await;

    let reviews = fixture
        .runtime
        .device_control()
        .device
        .pending_enrollment_reviews()
        .await;
    assert_eq!(reviews.len(), 1);
    let authority = fixture
        .runtime
        .device_control()
        .approve_enrollment(
            &admission(fixture.runtime.device_control()),
            reviews[0].review_id(),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("Enrollment approval failed: {error:?}"));
    let (device_id, session_id) = finish_enrollment(socket).await;
    assert_eq!(device_id, authority.device_id());
    session_id
}

async fn finish_enrollment(socket: &mut TestSocket) -> (DeviceId, Vec<u8>) {
    let Some(server_handshake_envelope::Body::EnrollmentActivated(enrollment_authority)) =
        receive_handshake(socket).await.body
    else {
        panic!("Server did not deliver the committed Enrollment authority");
    };
    let device_id = DeviceId::parse(&enrollment_authority.device_id)
        .unwrap_or_else(|| panic!("Server delivered an invalid Device ID"));
    send_handshake(
        socket,
        ClientHandshakeEnvelope {
            body: Some(client_handshake_envelope::Body::EnrollmentReady(
                enrollment_authority,
            )),
        },
    )
    .await;
    let Some(server_handshake_envelope::Body::SessionReady(ready)) =
        receive_handshake(socket).await.body
    else {
        panic!("Server did not establish the active session");
    };
    assert_eq!(ready.session_id.len(), 16);
    (device_id, ready.session_id)
}

async fn submit_enrollment_proof(socket: &mut TestSocket) {
    let Some(server_handshake_envelope::Body::ServerChallenge(challenge)) =
        receive_handshake(socket).await.body
    else {
        panic!("Server did not begin with a challenge");
    };
    let signing_key = fixture_key(0x63);
    let proof = signing_key
        .sign_client_proof(
            &challenge,
            ClientProof {
                client_ip: Some("127.0.0.2".to_owned()),
                daemon_version: "2.0.0".to_owned(),
                agent_version: "2.0.0".to_owned(),
                machine_hardware_id: MACHINE_HARDWARE_ID.to_owned(),
                signature: Vec::new(),
                purpose: Some(client_proof::Purpose::Enrollment(EnrollmentAttempt {
                    candidate_public_key: signing_key.public_key().to_vec(),
                    evidence_quality: EnrollmentEvidenceQuality::Strong.into(),
                })),
            },
        )
        .unwrap_or_else(|error| panic!("sign proof: {error}"));
    send_handshake(
        socket,
        ClientHandshakeEnvelope {
            body: Some(client_handshake_envelope::Body::ClientProof(proof)),
        },
    )
    .await;
    assert!(matches!(
        receive_handshake(socket).await.body,
        Some(server_handshake_envelope::Body::EnrollmentReviewStatus(_))
    ));
}

async fn replace_current_lease(
    control: &Arc<DeviceControl>,
    device_id: DeviceId,
    outbound: mpsc::Sender<super::OutboundSnapshot>,
) -> (Uuid, DeviceHandle) {
    let handle = control
        .registry
        .get_or_spawn(device_id)
        .await
        .unwrap_or_else(|| panic!("registry closed"));
    let session_id = handle
        .replace_current_lease(Arc::downgrade(control), outbound)
        .await
        .unwrap_or_else(|| panic!("the Device actor rejected a lease replacement"));
    (session_id, handle)
}

fn valid_snapshot() -> ClientStateSnapshot {
    ClientStateSnapshot {
        incident_revision: 0,
        environment: None,
        input: Some(ClientInputState {
            gateway_credential: None,
            binding: None,
        }),
        actual: Some(ActualState {
            gateway: Some(GatewayActualState {
                credential_id: None,
                state: GatewayState::Absent.into(),
                gateway_leaf_sha256: None,
            }),
            binding_access: Some(BindingAccessActualState {
                assignment_state: BindingArtifactState::Absent.into(),
                credential_state: BindingArtifactState::Absent.into(),
                context: None,
            }),
            runtime_config: Some(RuntimeConfigActualState {
                state: RuntimeConfigState::Absent.into(),
                applied_domjudge_origin: None,
            }),
            session_control: Some(SessionControlActualState {
                contest_ready: false,
                waiting_ready: false,
                foreground: natsume_workstation_protocol::generated::SessionForeground::Unknown
                    .into(),
                session_state: SessionState::None.into(),
                completed_terminate_epoch: None,
            }),
            home: Some(HomeActualState {
                state: HomeState::Steady.into(),
                completed_reset_epoch: None,
            }),
            power: Some(
                natsume_workstation_protocol::generated::PowerControlActualState {
                    state: natsume_workstation_protocol::generated::PowerState::Idle.into(),
                    attempted_shutdown_epoch: None,
                },
            ),
        }),
    }
}

impl From<super::OutboundSnapshot> for ServerActiveEnvelope {
    fn from(snapshot: super::OutboundSnapshot) -> Self {
        snapshot.envelope
    }
}

fn assert_complete_target(envelope: impl Into<ServerActiveEnvelope>) {
    let envelope = envelope.into();
    let Some(server_active_envelope::Body::ServerState(snapshot)) = envelope.body else {
        panic!("the Actor did not emit ServerState");
    };
    let intent = snapshot
        .intent
        .unwrap_or_else(|| panic!("Server intent was absent"));
    assert!(intent.gateway_credential.is_some());
    assert!(intent.binding.is_some());
    let target = snapshot
        .target
        .unwrap_or_else(|| panic!("concrete target was absent"));
    assert!(target.gateway.is_some());
    assert!(target.binding_access.is_some());
    assert!(target.runtime_config.is_some());
    assert!(target.session_control.is_some());
    assert!(target.home.is_some());
    assert!(target.power.is_some());
}

type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send_handshake(socket: &mut TestSocket, envelope: ClientHandshakeEnvelope) {
    socket
        .send(ClientMessage::Binary(envelope.encode_to_vec().into()))
        .await
        .unwrap_or_else(|error| panic!("Client handshake send failed: {error}"));
}

async fn receive_handshake(socket: &mut TestSocket) -> ServerHandshakeEnvelope {
    let bytes = receive_binary(socket).await;
    ServerHandshakeEnvelope::decode(bytes.as_slice())
        .unwrap_or_else(|error| panic!("Server handshake decode failed: {error}"))
}

async fn receive_binary(socket: &mut TestSocket) -> Vec<u8> {
    match timeout(Duration::from_secs(5), socket.next()).await {
        Ok(Some(Ok(ClientMessage::Binary(bytes)))) => bytes.to_vec(),
        result => panic!("Server did not send a binary WebSocket message: {result:?}"),
    }
}

#[tokio::test]
async fn shutdown_closes_all_registry_leases_including_awaiting_actual_and_rejects_admission() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let first = fixture.activate(&fixture_key(0x31)).await;
    let (outbound, mut active) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), first, outbound).await;
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("snapshot: {error}"));
    active
        .recv()
        .await
        .unwrap_or_else(|| panic!("initial target"));
    let second = DeviceId::parse("019a1000-0000-7000-8000-000000000002")
        .unwrap_or_else(|| panic!("device fixture"));
    let pending = fixture
        .runtime
        .device_control()
        .registry
        .get_or_spawn(second)
        .await
        .unwrap_or_else(|| panic!("registry closed"));
    let (outbound, mut awaiting) = mpsc::channel(1);
    let pending_session = pending
        .replace_current_lease(Arc::downgrade(fixture.runtime.device_control()), outbound)
        .await
        .unwrap_or_else(|| panic!("awaiting lease"));
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .registry
            .read_connection_state(second)
            .await,
        DeviceConnectionState::AwaitingFreshState
    ));
    let (mut pending_admission, server) = connect(fixture).await;
    submit_enrollment_proof(&mut pending_admission).await;
    let accepted = admission(fixture.runtime.device_control());
    fixture.lifecycle.begin_shutdown();
    assert!(matches!(
        fixture.runtime.device_control().try_reserve_handshake(),
        Err(super::AdmissionUnavailable::ServerStopping)
    ));
    let machine =
        MachineHardwareId::parse(MACHINE_HARDWARE_ID).unwrap_or_else(|| panic!("machine"));
    let authority = fixture
        .runtime
        .device_control()
        .device
        .find_current_authority(machine)
        .await
        .unwrap_or_else(|error| panic!("authority: {error}"))
        .unwrap_or_else(|| panic!("authority missing"));
    timeout(
        Duration::from_secs(3),
        fixture.runtime.device_control().shutdown(),
    )
    .await
    .unwrap_or_else(|error| panic!("shutdown: {error}"));
    assert_closed(&mut pending_admission).await;
    server.abort();
    assert!(matches!(
        fixture
            .runtime
            .device_control()
            .attach_device_lease(&accepted, machine, &authority, mpsc::channel(1).0)
            .await,
        Err(super::AdmissionUnavailable::ServerStopping)
    ));
    assert!(active.recv().await.is_none());
    assert!(awaiting.recv().await.is_none());
    for device in [first, second] {
        assert!(
            fixture
                .runtime
                .device_control()
                .registry
                .get(device)
                .await
                .is_none()
        );
    }
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    journal::assert_terminal(
        &records,
        session,
        &crate::journal::event::types::DisconnectReason::ServerShutdown,
    );
    journal::assert_terminal(
        &records,
        pending_session,
        &crate::journal::event::types::DisconnectReason::ServerShutdown,
    );
    assert!(
        !records
            .iter()
            .any(|record| matches!(record.event, crate::journal::event::Event::ActorStopped(_)))
    );
}

#[tokio::test]
async fn pending_enrollment_is_interrupted_by_shutdown_and_releases_its_admission()
-> Result<(), crate::test_error::TestError> {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    submit_enrollment_proof(&mut socket).await;
    fixture.lifecycle.begin_shutdown();
    assert!(matches!(
        connect_async(repeat_connection_request(&socket)).await,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status() == axum::http::StatusCode::SERVICE_UNAVAILABLE
    ));
    timeout(Duration::from_secs(2), fixture.lifecycle.wait()).await?;
    assert_closed(&mut socket).await;
    fixture.runtime.device_control().shutdown().await;
    server.abort();
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .device
            .pending_enrollment_reviews()
            .await,
        []
    );
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert_eq!(records.iter().filter(|record| matches!(&record.event, crate::journal::event::Event::ReviewCancelled(event) if event.cause == crate::journal::event::types::ReviewCancelCause::ServerStopping)).count(), 1);
    assert!(records.iter().any(|record| matches!(&record.event, crate::journal::event::Event::AdmissionRejected(event) if event.stage == crate::journal::event::types::AdmissionStage::ServerStopping)));
    Ok(())
}

#[tokio::test]
async fn stalled_proof_handshake_is_interrupted_and_releases_its_admission()
-> Result<(), crate::test_error::TestError> {
    let fixture = Fixture::new().await;
    let (mut socket, server) = connect(&fixture).await;
    assert!(matches!(
        receive_handshake(&mut socket).await.body,
        Some(server_handshake_envelope::Body::ServerChallenge(_))
    ));
    fixture.lifecycle.begin_shutdown();
    timeout(Duration::from_secs(2), fixture.lifecycle.wait()).await?;
    assert_closed(&mut socket).await;
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .handshakes
            .available_permits(),
        super::MAX_HANDSHAKES
    );
    fixture.runtime.device_control().shutdown().await;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn registry_drain_owns_an_attach_already_waiting_on_the_actor_fence()
-> Result<(), crate::test_error::TestError> {
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x41)).await;
    let control = fixture.runtime.device_control();
    let accepted = admission(control);
    let machine = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .ok_or(crate::test_error::TestError::missing("machine"))?;
    let authority = control
        .device
        .find_current_authority(machine)
        .await?
        .ok_or(crate::test_error::TestError::missing("authority"))?;
    let (outbound, _old_receiver) = mpsc::channel(1);
    let (_, handle) =
        replace_current_lease(fixture.runtime.device_control(), device_id, outbound).await;
    let gate = handle.authority_fence.lock().await;
    let prior_weak_count = Arc::weak_count(control);
    let (outbound, mut receiver) = mpsc::channel(1);
    let attached = control.attach_device_lease(&accepted, machine, &authority, outbound);
    tokio::pin!(attached);
    assert!(futures_util::poll!(&mut attached).is_pending());
    timeout(Duration::from_secs(2), async {
        while Arc::weak_count(control) == prior_weak_count {
            assert!(futures_util::poll!(&mut attached).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let stopped = control.shutdown();
    tokio::pin!(stopped);
    assert!(futures_util::poll!(&mut stopped).is_pending());
    assert!(timeout(Duration::from_secs(2), control.registry.is_closed()).await?);
    drop(gate);
    timeout(Duration::from_secs(2), stopped).await?;
    assert!(matches!(
        timeout(Duration::from_secs(2), attached).await?,
        Err(super::AdmissionUnavailable::ServerStopping)
    ));
    assert!(
        timeout(Duration::from_secs(2), receiver.recv())
            .await?
            .is_none()
    );
    assert!(control.registry.get(device_id).await.is_none());
    assert!(control.registry.get_or_spawn(device_id).await.is_none());
    Ok(())
}

#[tokio::test]
async fn stale_respawn_and_fence_lookup_cannot_reopen_a_drained_registry()
-> Result<(), crate::test_error::TestError> {
    let registry = DeviceRegistry::new(crate::journal::JournalComponent::channel(32).0.emitter());
    let device_id = DeviceId::parse(&Uuid::now_v7().to_string())
        .ok_or(crate::test_error::TestError::missing("device"))?;
    let (exit, exited) = tokio::sync::oneshot::channel();
    let (stale, supervisor) = super::actor::spawn_test_actor(&registry, device_id, async {
        let _ = exited.await;
    })
    .await
    .ok_or(crate::test_error::TestError::missing("actor"))?;
    let gate = stale.authority_fence.lock().await;
    assert!(exit.send(()).is_ok());
    wait_for_failed_actor(&stale).await;
    let replacement = registry.get_or_spawn(device_id);
    tokio::pin!(replacement);
    assert!(futures_util::poll!(&mut replacement).is_pending());
    let fenced = registry.lock_current_fence(device_id);
    tokio::pin!(fenced);
    assert!(futures_util::poll!(&mut fenced).is_pending());
    timeout(Duration::from_secs(2), registry.shutdown()).await?;
    drop(gate);
    assert!(
        timeout(Duration::from_secs(2), replacement)
            .await?
            .is_none()
    );
    assert!(timeout(Duration::from_secs(2), fenced).await?.is_none());
    supervisor.await;
    assert!(registry.get(device_id).await.is_none());
    assert!(registry.get_or_spawn(device_id).await.is_none());
    assert!(
        super::actor::spawn_test_actor(&registry, device_id, async {})
            .await
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn closed_registry_cancels_mutations_before_business_commits()
-> Result<(), crate::test_error::TestError> {
    use crate::component::device::EnrollmentApprovalError;
    let fixture = Fixture::new().await;
    let device_id = fixture.activate(&fixture_key(0x42)).await;
    let control = fixture.runtime.device_control();
    let accepted = admission(control);
    let machine = MachineHardwareId::parse(MACHINE_HARDWARE_ID)
        .ok_or(crate::test_error::TestError::missing("machine"))?;
    let authority = control.device.find_current_authority(machine).await?;
    let evidence = ValidatedEnrollmentEvidence::new(
        machine,
        ControlPublicKey::parse(fixture_key(0x43).public_key())
            .ok_or(crate::test_error::TestError::missing("key"))?,
        EvidenceQuality::Strong,
        "2.0.0".into(),
        "2.0.0".into(),
    );
    let EnrollmentStartOutcome::Pending(review, mut activation) = control
        .device
        .start_enrollment(
            evidence,
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await?
    else {
        return Err(crate::test_error::TestError::missing("review"));
    };
    control.registry.shutdown().await;
    assert!(matches!(
        control
            .disable_device(&accepted, device_id, JournalContext::default())
            .await,
        Err(DeviceError::ServerStopping)
    ));
    assert!(matches!(
        control
            .revoke_device(&accepted, device_id, JournalContext::default())
            .await,
        Err(DeviceError::ServerStopping)
    ));
    assert!(matches!(
        control
            .approve_enrollment(&accepted, review.review_id(), JournalContext::default())
            .await,
        Err(EnrollmentApprovalError::ServerStopping)
    ));
    assert_eq!(
        control.device.find_current_authority(machine).await?,
        authority
    );
    assert!(
        matches!(control.device.find_device(device_id).await?, Some(device)
        if device.state() == crate::component::device::DeviceState::Enabled)
    );
    assert!(matches!(
        activation.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert!(
        control
            .device
            .pending_enrollment_reviews()
            .await
            .iter()
            .any(|pending| pending.review_id() == review.review_id())
    );
    Ok(())
}

#[tokio::test]
async fn saturated_journal_does_not_change_device_convergence() {
    let (component, _unconsumed) = crate::journal::JournalComponent::channel(1);
    let journal = component.emitter();
    let fixture = Fixture::with_journal(Some(component)).await;
    let first = fixture.activate(&fixture_key(0x32)).await;
    for attempt in 0..=9 {
        journal.emit(
            crate::journal::event::Event::ReconcileRetry(
                crate::journal::event::payload::ReconcileRetry { attempt },
            ),
            JournalContext::default(),
        );
    }
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), first, outbound).await;
    handle
        .enqueue_client_state(session, valid_snapshot())
        .await
        .unwrap_or_else(|error| panic!("snapshot: {error}"));
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .unwrap_or_else(|error| panic!("convergence: {error}"))
            .unwrap_or_else(|| panic!("lease")),
    );
    fixture
        .runtime
        .device_control()
        .registry
        .read_connection_state(first)
        .await;
    assert_eq!(
        fixture.journal.stats().categories.device.dropped,
        1 + 10 + 1 + 7,
        "one approval, ten explicit drops, one attachment, and seven Actual baselines"
    );
    fixture.runtime.device_control().shutdown().await;
}

#[tokio::test]
async fn exclusively_locked_journal_does_not_block_device_disconnect_and_reconnect()
-> Result<(), crate::test_error::TestError> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("journal.db");
    let component = crate::journal::JournalComponent::start(
        path.clone(),
        crate::config::JournalConfig {
            min_free_bytes: 1,
            ..crate::config::JournalConfig::default()
        },
    );
    crate::journal::tests::ready(&component).await?;
    crate::journal::tests::fast_busy(&component).await?;
    let journal = component.emitter();
    let fixture = Fixture::with_journal(Some(component)).await;
    let first = fixture.activate(&fixture_key(0x33)).await;
    let mut lock = diesel::sqlite::SqliteConnection::establish(
        path.to_str()
            .ok_or(crate::test_error::TestError::missing("path"))?,
    )?;
    // Let preceding journal writes finish before injecting contention. This
    // timeout affects only the lock holder; the writer still fails fast.
    lock.batch_execute("PRAGMA busy_timeout = 5000; BEGIN EXCLUSIVE")?;
    journal.emit(
        crate::journal::event::Event::ReviewCreated(
            crate::journal::event::payload::ReviewCreated {
                review_id: crate::journal::event::types::ReviewId::from_enrollment_review(
                    crate::component::device::EnrollmentReviewId::parse(
                        "019a1000-0000-7000-8000-000000000001",
                    )
                    .unwrap_or_else(|| panic!("review fixture")),
                ),
                peer_ip: std::net::IpAddr::from([127, 0, 0, 1]),
            },
        ),
        JournalContext::default(),
    );
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), first, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session, valid_snapshot())
            .await
            .is_ok()
    );
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await?
            .ok_or(crate::test_error::TestError::missing("target"))?,
    );
    handle
        .clear_lease_if_current(session, super::ConnectionEnd::ClientClose)
        .await;
    let (outbound, mut outgoing) = mpsc::channel(1);
    let (session, handle) =
        replace_current_lease(fixture.runtime.device_control(), first, outbound).await;
    assert!(
        handle
            .enqueue_client_state(session, valid_snapshot())
            .await
            .is_ok()
    );
    assert_complete_target(
        timeout(Duration::from_secs(2), outgoing.recv())
            .await?
            .ok_or(crate::test_error::TestError::missing("reconnected target"))?,
    );
    timeout(Duration::from_secs(3), async {
        while fixture.journal.stats().write_failed == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    drop(lock);
    fixture.runtime.device_control().shutdown().await;
    fixture.runtime.shutdown_journal().await;
    Ok(())
}

struct Fixture {
    path: PathBuf,
    database: Database,
    lifecycle: crate::lifecycle::ServerLifecycle,
    journal: crate::journal::Journal,
    runtime: crate::server_runtime::ServerRuntime,
    application: axum::Router,
    import: crate::feature::import::ImportFeature,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_journal(None).await
    }

    async fn with_journal(journal: Option<crate::journal::JournalComponent>) -> Self {
        let path = std::env::temp_dir().join(format!(
            "natsume-device-control-test-{}.sqlite3",
            Uuid::now_v7()
        ));
        let database = Database::connect_and_migrate(&DatabaseConfig::new(&path, true))
            .await
            .unwrap_or_else(|error| panic!("test database creation failed: {error:?}"));
        database
            .write(|transaction| {
                diesel::insert_into(runtime_config::table)
                    .values((
                        runtime_config::singleton.eq(1),
                        runtime_config::domjudge_origin.eq(DOMJUDGE_ORIGIN),
                    ))
                    .execute(transaction.connection())
                    .map(|_| ())
                    .map_err(PersistenceError::from)
            })
            .await
            .unwrap_or_else(|error| panic!("Runtime Config fixture failed: {error:?}"));
        let fixture = feature::tests::ServerFixture::new(
            database.clone(),
            path.with_extension("print-documents"),
        );
        let fixture = match journal {
            Some(journal) => fixture.journal(journal),
            None => fixture,
        };
        let features = fixture
            .build_with_features()
            .unwrap_or_else(|error| panic!("server fixture failed: {error}"));
        let loaded = features.loaded;
        let application =
            loaded.http_router(std::path::Path::new("/natsume-wss-test-unused-web-root"));
        let crate::feature::LoadedServer {
            runtime,
            lifecycle,
            journal,
            ..
        } = loaded;
        Self {
            path,
            database,
            lifecycle,
            journal,
            runtime,
            application,
            import: features.import,
        }
    }

    fn query_failures(&self) -> Arc<Notify> {
        let failures = Arc::new(Notify::new());
        for mut connection in self.database.test_exhaust_pool() {
            connection
                .batch_execute("PRAGMA busy_timeout = 0;")
                .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
            connection.set_instrumentation(QueryFailures(Arc::clone(&failures)));
        }
        failures
    }

    async fn activate(&self, signing_key: &ControlSigningKey) -> DeviceId {
        self.activate_on(
            MachineHardwareId::parse(MACHINE_HARDWARE_ID)
                .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid")),
            signing_key,
        )
        .await
    }

    async fn activate_on(
        &self,
        machine: MachineHardwareId,
        signing_key: &ControlSigningKey,
    ) -> DeviceId {
        let evidence = ValidatedEnrollmentEvidence::new(
            machine,
            ControlPublicKey::parse(signing_key.public_key())
                .unwrap_or_else(|| panic!("the fixture control key is valid")),
            EvidenceQuality::Strong,
            "2.0.0".to_owned(),
            "2.0.0".to_owned(),
        );
        let (review, activation) = match self
            .runtime
            .device_control()
            .device
            .start_enrollment(
                evidence,
                std::net::IpAddr::from([127, 0, 0, 1]),
                JournalContext::default(),
            )
            .await
            .unwrap_or_else(|error| panic!("Enrollment start failed: {error:?}"))
        {
            EnrollmentStartOutcome::Pending(review, activation) => (review, activation),
            EnrollmentStartOutcome::Replay(_) => panic!("a new fixture authority was replayed"),
        };
        let approval = self
            .runtime
            .device_control()
            .device
            .approve_enrollment(
                review.review_id(),
                crate::component::device::EnrollmentApprovalMode::Manual,
                JournalContext::default(),
            )
            .await
            .unwrap_or_else(|error| panic!("Enrollment approval failed: {error:?}"));
        let authority = approval.authority();
        approval.complete();
        assert!(
            matches!(activation.await, Ok(Ok(actual)) if actual == super::EnrollmentReviewDecision::Activated(authority.clone()))
        );
        authority.device_id()
    }

    async fn component_row_counts(&self) -> [i64; 4] {
        self.database
            .read(|transaction| {
                Ok::<_, diesel::result::Error>([
                    gateway_credentials::table
                        .count()
                        .get_result(transaction.connection())?,
                    binding_negotiations::table
                        .count()
                        .get_result(transaction.connection())?,
                    device_session_targets::table
                        .count()
                        .get_result(transaction.connection())?,
                    device_home_targets::table
                        .count()
                        .get_result(transaction.connection())?,
                ])
            })
            .await
            .unwrap_or_else(|error| panic!("component row count failed: {error:?}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _documents_result = fs::remove_dir_all(self.path.with_extension("print-documents"));
        for path in [
            self.path.clone(),
            PathBuf::from(format!("{}-wal", self.path.display())),
            PathBuf::from(format!("{}-shm", self.path.display())),
        ] {
            let _ = fs::remove_file(path);
        }
    }
}

#[tokio::test]
async fn old_or_mixed_control_protocols_are_rejected_before_handshake() {
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    let (mut socket, server) = connect(fixture).await;
    receive_handshake(&mut socket).await;
    let rejected = [
        "natsume.control",
        "natsume.control.v3",
        "natsume.control.v3, natsume.control.v4",
    ];
    for protocol in rejected {
        let mut request = repeat_connection_request(&socket);
        request.headers_mut().insert(
            "sec-websocket-protocol",
            protocol.parse().unwrap_or_else(|e| panic!("header: {e}")),
        );
        let error = connect_async(request)
            .await
            .err()
            .unwrap_or_else(|| panic!("old protocol was accepted"));
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("expected HTTP rejection");
        };
        assert_eq!(response.status(), 400);
        assert!(response.body().as_ref().is_some_and(|body| {
            String::from_utf8_lossy(body)
                == format!("incompatible_device_control_protocol: expected {CONTROL_SUBPROTOCOL}")
        }));
    }
    assert_eq!(
        fixture
            .runtime
            .device_control()
            .handshakes
            .available_permits(),
        63
    );
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert_eq!(records.iter().filter(|record| matches!(&record.event, crate::journal::event::Event::AdmissionRejected(event) if event.stage == crate::journal::event::types::AdmissionStage::ProtocolVersion)).count(), rejected.len());
    server.abort();
}

#[tokio::test]
async fn automatic_approval_failure_is_reported_once_when_activation_wins() {
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };
    let _guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    let _subscriber = tracing::subscriber::set_default(captured.subscriber(LogLevel::Trace));
    let mut recorded = journal::RecordedFixture::new().await;
    let fixture = &recorded.fixture;
    Database::connect_and_migrate(&DatabaseConfig::new(&fixture.path, false)).await
        .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error))).write(|tx| {
        tx.connection().batch_execute("CREATE TRIGGER reject_activation BEFORE INSERT ON devices BEGIN SELECT RAISE(ABORT, 'automatic activation evidence'); END;").map_err(PersistenceError::from)
    }).await.map_err(crate::db::TransactionError::into_error).unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
    fixture.runtime.device_control().provisioning.open_window();
    let (mut socket, server) = connect(fixture).await;
    submit_enrollment_proof(&mut socket).await;
    assert_closed(&mut socket).await;
    timeout(Duration::from_secs(2), async {
        loop {
            if captured
                .text()
                .unwrap_or_else(|()| panic!("logs"))
                .contains("Device automatic enrollment approval failed")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("automatic failure report lost"));
    let logs = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert_eq!(
        logs.matches("Device automatic enrollment approval failed")
            .count(),
        1
    );
    assert!(logs.contains("automatic activation evidence"));
    let records = crate::journal::tests::drain_events(&mut recorded.receiver);
    assert_eq!(records.iter().filter(|record| matches!(&record.event, crate::journal::event::Event::AdmissionRejected(event) if event.stage == crate::journal::event::types::AdmissionStage::Activation)).count(), 1);
    assert!(!records.iter().any(|record| matches!(
        record.event,
        crate::journal::event::Event::ActivationCommitted(_)
            | crate::journal::event::Event::EnrollmentApproved(_)
    )));
    drop(socket);
    server.abort();
}

#[tokio::test]
async fn environment_baseline_requires_a_live_complete_sample_and_survives_reconnect() {
    let fixture = Fixture::new().await;
    let id = fixture.activate(&fixture_key(0x64)).await;
    let control = fixture.runtime.device_control();
    let (outbound, mut outgoing) = mpsc::channel(2);
    let (session, handle) = replace_current_lease(control, id, outbound).await;
    let template = format!("sha256-{}", "a".repeat(64));
    let mut state = valid_snapshot();
    state.environment = Some(
        natsume_workstation_protocol::generated::WorkstationEnvironment {
            client_version: "2.13.1".into(),
            template_version: Some(template.clone()),
            sampled_at_unix_ms: 1234,
        },
    );
    assert!(handle.enqueue_client_state(session, state).await.is_ok());
    assert!(matches!(
        timeout(Duration::from_secs(5), outgoing.recv()).await,
        Ok(Some(_))
    ));
    assert!(matches!(
        control
            .set_environment_baseline(id, "old".into(), template.clone())
            .await,
        Ok(None)
    ));
    let saved = control
        .set_environment_baseline(id, "2.13.1".into(), template.clone())
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| panic!("baseline"));
    assert_eq!(saved.template_version, template);
    let overview = serde_json::to_value(
        control
            .environments()
            .await
            .unwrap_or_else(|e| panic!("{e}")),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(overview["devices"][0]["comparison"], "matches");
    let (next, _outgoing) = mpsc::channel(1);
    let _lease = replace_current_lease(control, id, next).await;
    let overview = serde_json::to_value(
        control
            .environments()
            .await
            .unwrap_or_else(|e| panic!("{e}")),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(overview["devices"][0]["comparison"], "unknown");
    assert_eq!(overview["baseline"]["template_version"], template);
    assert!(matches!(
        control
            .set_environment_baseline(id, "2.13.1".into(), template)
            .await,
        Ok(None)
    ));
}

pub(crate) async fn preview_lease(
    control: &Arc<DeviceControl>,
    device: DeviceId,
) -> (Uuid, impl Sized + use<>) {
    let (outbound, receiver) = mpsc::channel(1);
    let (session, _) = replace_current_lease(control, device, outbound).await;
    (session, receiver)
}

async fn next_incident_board(
    outgoing: &mut mpsc::Receiver<super::OutboundSnapshot>,
) -> (
    natsume_workstation_protocol::generated::ServerStateSnapshot,
    natsume_workstation_protocol::generated::IncidentBoard,
) {
    let packet = timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap_or_else(|_| panic!("incident refresh timeout"))
        .unwrap_or_else(|| panic!("incident lease closed"));
    let Some(server_active_envelope::Body::ServerState(mut snapshot)) = packet.envelope.body else {
        panic!("missing complete target");
    };
    let board = snapshot
        .incidents
        .take()
        .unwrap_or_else(|| panic!("missing incident board"));
    (snapshot, board)
}

#[tokio::test]
async fn incident_delivery_tracks_each_active_revision_on_the_current_lease() {
    use crate::component::runtime::incident::{
        CreateIncidentRequest, IncidentStatus, PostIncidentUpdateRequest, Publication,
    };
    let fixture = Fixture::new().await;
    let id = fixture.activate(&fixture_key(0x62)).await;
    let control = fixture.runtime.device_control();
    let (outbound, mut outgoing) = mpsc::channel(2);
    let (session, handle) = replace_current_lease(control, id, outbound).await;
    let report = async |revision| {
        let mut snapshot = valid_snapshot();
        snapshot.incident_revision = revision;
        assert!(handle.enqueue_client_state(session, snapshot).await.is_ok());
    };
    let deliveries = async || {
        let overview = control
            .incidents()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(overview.enabled_count, 1);
        overview
            .incidents
            .into_iter()
            .map(|item| item.delivered_count)
            .collect::<Vec<_>>()
    };
    let create = async |revision, title: &str| {
        control
            .publish_incident(Publication::Create(CreateIncidentRequest {
                revision,
                title: title.into(),
                status: IncidentStatus::Investigating,
                message: "Investigating".into(),
            }))
            .await
            .unwrap_or_else(|error| panic!("{error}"))
    };
    report(0).await;
    let (target, empty) = next_incident_board(&mut outgoing).await;
    assert_eq!(empty.revision, 0);
    assert_eq!(empty.incidents, []);
    let first = create(0, "Judging").await;
    let (unchanged, board) = next_incident_board(&mut outgoing).await;
    assert_eq!(target, unchanged);
    assert_eq!(board.revision, 1);
    assert_eq!(board.incidents[0].incident_id, first.to_string());
    assert_eq!(deliveries().await, [0]);
    report(1).await;
    assert_eq!(next_incident_board(&mut outgoing).await.1, board);
    assert_eq!(deliveries().await, [1]);
    create(1, "Network").await;
    let (_, multiple) = next_incident_board(&mut outgoing).await;
    assert_eq!(multiple.incidents.len(), 2);
    assert_eq!(deliveries().await, [0, 1]);
    report(2).await;
    next_incident_board(&mut outgoing).await;
    assert_eq!(deliveries().await, [1, 1]);
    assert!(
        control
            .publish_incident(Publication::Update(
                first,
                PostIncidentUpdateRequest {
                    revision: 2,
                    status: IncidentStatus::Identified,
                    message: "Please wait".into(),
                }
            ))
            .await
            .is_ok()
    );
    let (still_unchanged, updated) = next_incident_board(&mut outgoing).await;
    assert_eq!(still_unchanged, target);
    assert_eq!(updated.revision, 3);
    assert_eq!(updated.incidents[0].updates.len(), 2);
    assert_eq!(deliveries().await, [0, 1]);
    report(i64::MAX).await;
    next_incident_board(&mut outgoing).await;
    assert_eq!(deliveries().await, [0, 0]);
    report(3).await;
    next_incident_board(&mut outgoing).await;
    assert_eq!(deliveries().await, [1, 1]);
    let (sender, mut receiver) = mpsc::channel(1);
    let (replacement, handle) = replace_current_lease(control, id, sender).await;
    assert_eq!(deliveries().await, [0, 0]);
    let mut stale = valid_snapshot();
    stale.incident_revision = 3;
    for expected in [[0, 0], [1, 1]] {
        assert!(
            handle
                .enqueue_client_state(replacement, stale.clone())
                .await
                .is_ok()
        );
        assert!(matches!(
            timeout(Duration::from_secs(5), receiver.recv()).await,
            Ok(Some(_))
        ));
        assert_eq!(deliveries().await, expected);
    }
}
