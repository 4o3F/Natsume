use crate::journal::{
    JournalContext,
    event::{
        Event,
        types::{LifecycleState, ReviewCancelCause, ReviewId},
    },
    tests::drain_events,
};
use std::{fs, path::PathBuf, sync::mpsc, time::Duration};

use diesel::{ExpressionMethods, QueryDsl, RunQueryDsl};
use uuid::Uuid;

use crate::{
    db::{Database, DatabaseConfig, PersistenceError, TransactionError},
    diesel_schema::{device_control_keys, devices},
};

use super::{
    ActivationError, ControlPublicKey, DeviceComponent, DeviceError, DeviceId, DeviceState,
    EnrollmentApprovalError, EnrollmentApprovalMode, EnrollmentStartOutcome, EvidenceQuality,
    LifecycleOutcome, MachineHardwareId, ValidatedEnrollmentEvidence, db,
};

const FIRST_MACHINE: &str = "a9aa9d04-3ece-5567-8260-910930ff5e03";
const SECOND_MACHINE: &str = "bbbbbbbb-bbbb-5bbb-8bbb-bbbbbbbbbbbb";

#[tokio::test]
async fn network_addresses_survive_restart_and_replace_the_complete_pair()
-> Result<(), crate::test_error::TestError> {
    let fixture = Fixture::new().await;
    let authority = activate(
        &fixture,
        machine(FIRST_MACHINE),
        key(0x15),
        EvidenceQuality::Strong,
    )
    .await?;
    let device_id = authority.device_id();
    assert!(
        fixture
            .component
            .find_device(device_id)
            .await?
            .ok_or(crate::test_error::TestError::missing("missing Device"))?
            .network()
            .is_none()
    );
    fixture
        .component
        .record_network_addresses(
            authority.clone(),
            "::ffff:192.0.2.10".parse()?,
            Some("2001:db8:0:0::1".parse()?),
        )
        .await?;
    let saved = fixture
        .component
        .find_device(device_id)
        .await?
        .ok_or(crate::test_error::TestError::missing("missing Device"))?
        .network()
        .ok_or(crate::test_error::TestError::missing("missing network"))?;
    assert_eq!(saved.server_observed_ip.to_string(), "192.0.2.10");
    assert_eq!(
        saved.client_ip.map(|ip| ip.to_string()).as_deref(),
        Some("2001:db8::1")
    );
    assert!(saved.observed_at_unix_ms > 0);

    let reopened = Database::connect_and_migrate(&DatabaseConfig::new(&fixture.path, true)).await?;
    let restarted = DeviceComponent::new(reopened, fixture.component.journal.clone());
    assert_eq!(
        restarted
            .find_device(device_id)
            .await?
            .ok_or(crate::test_error::TestError::missing("missing Device"))?
            .network(),
        Some(saved)
    );
    restarted
        .record_network_addresses(authority.clone(), "192.0.2.11".parse()?, None)
        .await?;
    let replaced = restarted
        .find_device(device_id)
        .await?
        .ok_or(crate::test_error::TestError::missing("missing Device"))?
        .network()
        .ok_or(crate::test_error::TestError::missing("missing network"))?;
    assert_eq!(replaced.server_observed_ip.to_string(), "192.0.2.11");
    assert_eq!(replaced.client_ip, None);
    assert!(replaced.observed_at_unix_ms >= saved.observed_at_unix_ms);

    activate(
        &fixture,
        machine(FIRST_MACHINE),
        key(0x16),
        EvidenceQuality::Strong,
    )
    .await?;
    restarted
        .record_network_addresses(authority, "192.0.2.99".parse()?, None)
        .await?;
    assert_eq!(
        restarted
            .find_device(device_id)
            .await?
            .ok_or(crate::test_error::TestError::missing("missing Device"))?
            .network(),
        Some(replaced)
    );
    let current = current_authority(&fixture, machine(FIRST_MACHINE)).await;
    restarted
        .disable(device_id, JournalContext::default())
        .await?;
    restarted
        .record_network_addresses(current, "192.0.2.98".parse()?, None)
        .await?;
    assert_eq!(
        restarted
            .find_device(device_id)
            .await?
            .ok_or(crate::test_error::TestError::missing("missing Device"))?
            .network(),
        Some(replaced)
    );
    Ok(())
}

#[tokio::test]
async fn first_activation_is_atomic_and_exact_replay_is_a_no_op() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let candidate = key(0x11);
    let activated = activate(
        &fixture,
        machine,
        candidate.clone(),
        EvidenceQuality::Strong,
    )
    .await
    .unwrap_or_else(|error| panic!("first activation failed: {error}"));
    let device_id = activated.device_id();

    let current = current_authority(&fixture, machine).await;
    assert_eq!(current.device_id(), device_id);
    assert_eq!(current.control_public_key(), &candidate);
    assert_eq!(current.device_state(), DeviceState::Enabled);
    let replayed = activate(
        &fixture,
        machine,
        candidate.clone(),
        EvidenceQuality::Medium,
    )
    .await
    .unwrap_or_else(|error| panic!("exact authority replay failed: {error}"));
    assert_eq!(replayed, activated);

    let devices = fixture.device_rows().await;
    let keys = fixture.control_key_rows().await;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].2, "strong");
    assert_eq!(devices[0].3, "enabled");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].0, candidate.as_bytes());
    assert_eq!(keys[0].2, "current");
    assert!(keys[0].4.is_none());
}

#[tokio::test]
async fn operator_projection_lists_and_finds_only_valid_durable_fields() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let activated = activate(&fixture, machine, key(0x12), EvidenceQuality::Strong)
        .await
        .unwrap_or_else(|error| panic!("Device activation failed: {error}"));

    let devices = fixture
        .component
        .list_devices(crate::component::device::DeviceListFilter::All)
        .await
        .unwrap_or_else(|error| panic!("Device list failed: {error}"));
    assert_eq!(devices.len(), 1);
    let projection = devices[0];
    assert_eq!(projection.device_id(), activated.device_id());
    assert_eq!(projection.machine_hardware_id(), machine);
    assert_eq!(projection.evidence_quality(), EvidenceQuality::Strong);
    assert_eq!(projection.state(), DeviceState::Enabled);
    assert!(projection.created_at_unix_ms() > 0);
    assert!(
        matches!(fixture.component.find_device(activated.device_id()).await, Ok(actual) if actual == Some(projection))
    );
}

#[tokio::test]
async fn replacement_keeps_the_device_and_retires_the_old_key() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let old_key = key(0x21);
    let new_key = key(0x22);
    let activated = activate(&fixture, machine, old_key.clone(), EvidenceQuality::Strong)
        .await
        .unwrap_or_else(|error| panic!("first activation failed: {error}"));
    let device_id = activated.device_id();

    let replaced = activate(&fixture, machine, new_key.clone(), EvidenceQuality::Medium)
        .await
        .unwrap_or_else(|error| panic!("replacement activation failed: {error}"));
    assert_eq!(replaced.device_id(), device_id);
    assert_eq!(replaced.control_public_key(), &new_key);
    assert_eq!(
        current_authority(&fixture, machine)
            .await
            .control_public_key(),
        &new_key
    );
    let devices = fixture.device_rows().await;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].2, "medium");
    let keys = fixture.control_key_rows().await;
    assert_eq!(keys.len(), 2);
    let old = keys
        .iter()
        .find(|row| row.0.as_slice() == old_key.as_bytes())
        .unwrap_or_else(|| panic!("retired control key was not preserved"));
    let new = keys
        .iter()
        .find(|row| row.0.as_slice() == new_key.as_bytes())
        .unwrap_or_else(|| panic!("new current control key was not persisted"));
    assert_eq!(old.2, "retired");
    assert!(old.4.is_some());
    assert_eq!(new.2, "current");
    assert!(new.4.is_none());
}

#[tokio::test]
async fn a_key_already_owned_by_another_device_cannot_replace_authority() {
    let fixture = Fixture::new().await;
    let first_machine = machine(FIRST_MACHINE);
    let second_machine = machine(SECOND_MACHINE);
    let first_key = key(0x31);
    let second_key = key(0x32);
    activate(
        &fixture,
        first_machine,
        first_key.clone(),
        EvidenceQuality::Strong,
    )
    .await
    .unwrap_or_else(|error| panic!("first Device activation failed: {error}"));
    activate(
        &fixture,
        second_machine,
        second_key.clone(),
        EvidenceQuality::Strong,
    )
    .await
    .unwrap_or_else(|error| panic!("second Device activation failed: {error}"));

    assert!(matches!(
        activate(
            &fixture,
            first_machine,
            second_key.clone(),
            EvidenceQuality::Medium
        )
        .await,
        Err(ActivationError::CandidateKeyRejected)
    ));
    assert_eq!(
        current_authority(&fixture, first_machine)
            .await
            .control_public_key(),
        &first_key
    );
    assert_eq!(
        current_authority(&fixture, second_machine)
            .await
            .control_public_key(),
        &second_key
    );
}

#[tokio::test]
async fn disabled_authority_is_retained_and_revoke_is_terminal() {
    let mut fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let old_key = key(0x41);
    let activated = activate(&fixture, machine, old_key.clone(), EvidenceQuality::Strong)
        .await
        .unwrap_or_else(|error| panic!("first activation failed: {error}"));
    let device_id = activated.device_id();

    assert!(
        matches!(fixture.component.disable(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::Changed)
    );
    let disabled = current_authority(&fixture, machine).await;
    assert_eq!(disabled.control_public_key(), &old_key);
    assert_eq!(disabled.device_state(), DeviceState::Disabled);
    assert!(
        matches!(fixture.component.disable(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::Unchanged)
    );
    assert!(
        matches!(fixture.component.enable(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::Changed)
    );

    assert!(
        matches!(fixture.component.revoke(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::Changed)
    );
    assert!(
        matches!(fixture.component.find_current_authority(machine).await, Ok(actual) if actual.is_none())
    );
    assert!(
        matches!(fixture.component.enable(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::RejectedTerminal)
    );
    assert!(
        matches!(fixture.component.revoke(device_id, JournalContext::default()).await, Ok(actual) if actual == LifecycleOutcome::Unchanged)
    );
    assert!(matches!(
        activate(&fixture, machine, old_key, EvidenceQuality::Strong).await,
        Err(ActivationError::CandidateKeyRejected)
    ));

    let new_key = key(0x42);
    let new_authority = activate(&fixture, machine, new_key.clone(), EvidenceQuality::Medium)
        .await
        .unwrap_or_else(|error| panic!("replacement activation failed: {error}"));
    let new_device_id = new_authority.device_id();
    assert_ne!(new_device_id, device_id);
    assert_eq!(
        current_authority(&fixture, machine)
            .await
            .control_public_key(),
        &new_key
    );
    let devices = fixture.device_rows().await;
    assert_eq!(devices.len(), 2);
    assert_eq!(devices.iter().filter(|row| row.3 == "revoked").count(), 1);
    assert_eq!(devices.iter().filter(|row| row.3 == "enabled").count(), 1);
    let records = drain_events(&mut fixture.events);
    assert_eq!(records.len(), 3);
    assert!(
        matches!(&records[0].event, Event::LifecycleChanged(event) if event.to == LifecycleState::Disabled)
    );
    assert!(
        matches!(&records[1].event, Event::LifecycleChanged(event) if event.to == LifecycleState::Enabled)
    );
    assert!(
        matches!(&records[2].event, Event::LifecycleChanged(event) if event.to == LifecycleState::Revoked)
    );
    assert!(
        records
            .iter()
            .all(|record| record.device_id == Some(device_id))
    );
}

#[tokio::test]
async fn old_authority_remains_visible_until_replacement_commit() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let old_key = key(0x51);
    let new_key = key(0x52);
    activate(&fixture, machine, old_key.clone(), EvidenceQuality::Strong)
        .await
        .unwrap_or_else(|error| panic!("first activation failed: {error}"));

    let (retired_sender, retired_receiver) = tokio::sync::oneshot::channel();
    let (continue_sender, continue_receiver) = mpsc::channel();
    let writer_database = fixture.database.clone();
    let replacement = new_key.clone();
    let writer = tokio::spawn(async move {
        writer_database
            .write(move |transaction| -> Result<(), PersistenceError> {
                let device = db::find_non_revoked_by_machine(transaction, &machine)?
                    .ok_or(PersistenceError::invalid("persisted value"))?;
                let current = db::find_current_for_device(transaction, &device.device_id())?
                    .ok_or(PersistenceError::invalid("persisted value"))?;
                let now = db::current_unix_ms(transaction)?;
                if db::retire_current(transaction, &current, &device.device_id(), now)? != 1 {
                    return Err(PersistenceError::invalid("persisted value"));
                }
                retired_sender
                    .send(())
                    .unwrap_or_else(|()| panic!("test retirement notification failed"));
                continue_receiver
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|error| panic!("{}", snafu::Report::from_error(error)));
                if db::insert_current(transaction, &replacement, &device.device_id(), now)? != 1 {
                    return Err(PersistenceError::invalid("persisted value"));
                }
                Ok(())
            })
            .await
            .map_err(TransactionError::into_error)
    });

    retired_receiver
        .await
        .unwrap_or_else(|_| panic!("replacement transaction did not reach the commit barrier"));
    let during = fixture.component.find_current_authority(machine).await;
    continue_sender
        .send(())
        .unwrap_or_else(|_| panic!("replacement transaction stopped before commit"));
    writer
        .await
        .unwrap_or_else(|error| panic!("replacement task failed: {error}"))
        .unwrap_or_else(|error| panic!("replacement transaction failed: {error}"));

    assert_eq!(
        during
            .unwrap_or_else(|error| panic!("pre-commit authority read failed: {error}"))
            .unwrap_or_else(|| panic!("old authority disappeared before commit"))
            .control_public_key(),
        &old_key
    );
    assert_eq!(
        current_authority(&fixture, machine)
            .await
            .control_public_key(),
        &new_key
    );
}

#[tokio::test]
async fn invalid_persisted_lifecycle_fails_closed() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let device_id = "01900000-0000-7000-8000-000000000091".to_owned();
    let machine_text = machine.as_text();
    let public_key = key(0x61);
    let key_bytes = public_key.as_bytes().to_vec();
    fixture
        .database
        .write(move |transaction| {
            diesel::insert_into(devices::table)
                .values((
                    devices::device_id.eq(device_id),
                    devices::machine_hardware_id.eq(machine_text),
                    devices::evidence_quality.eq("strong"),
                    devices::state.eq("corrupt"),
                    devices::created_at_unix_ms.eq(1_i64),
                ))
                .execute(transaction.connection())
                .map_err(PersistenceError::from)?;
            diesel::insert_into(device_control_keys::table)
                .values((
                    device_control_keys::public_key.eq(key_bytes),
                    device_control_keys::device_id.eq("01900000-0000-7000-8000-000000000091"),
                    device_control_keys::status.eq("current"),
                    device_control_keys::activated_at_unix_ms.eq(1_i64),
                    device_control_keys::retired_at_unix_ms.eq(None::<i64>),
                ))
                .execute(transaction.connection())
                .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .map_err(TransactionError::into_error)
        .unwrap_or_else(|error| panic!("invalid persisted fixture failed: {error}"));

    assert!(matches!(
        fixture.component.find_current_authority(machine).await,
        Err(DeviceError::InvalidPersistedFacts { .. })
    ));
    assert!(matches!(
        fixture
            .component
            .list_devices(crate::component::device::DeviceListFilter::All)
            .await,
        Err(DeviceError::InvalidPersistedFacts { .. })
    ));
    assert!(matches!(
        fixture
            .component
            .find_device(
                DeviceId::parse("01900000-0000-7000-8000-000000000091")
                    .unwrap_or_else(|| panic!("invalid persisted fixture Device ID")),
            )
            .await,
        Err(DeviceError::InvalidPersistedFacts { .. })
    ));
}

#[tokio::test]
async fn lifecycle_mutation_rejects_an_unknown_device() {
    let fixture = Fixture::new().await;
    let missing = DeviceId::parse("01900000-0000-7000-8000-000000000099")
        .unwrap_or_else(|| panic!("missing Device fixture ID is invalid"));
    assert!(matches!(
        fixture
            .component
            .disable(missing, JournalContext::default())
            .await,
        Err(DeviceError::DeviceNotFound)
    ));
    assert!(matches!(
        fixture
            .component
            .revoke(missing, JournalContext::default())
            .await,
        Err(DeviceError::DeviceNotFound)
    ));
}

#[tokio::test]
async fn exact_replay_skips_review_but_a_new_candidate_waits() {
    let fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let current_key = key(0x71);
    let current = activate(
        &fixture,
        machine,
        current_key.clone(),
        EvidenceQuality::Strong,
    )
    .await
    .unwrap_or_else(|error| panic!("authority fixture activation failed: {error}"));

    let replay = fixture
        .component
        .start_enrollment(
            evidence(machine, current_key),
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await;
    assert!(matches!(
        replay,
        Ok(EnrollmentStartOutcome::Replay(authority)) if authority == current
    ));

    let pending = fixture
        .component
        .start_enrollment(
            evidence(machine, key(0x72)),
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await;
    assert!(matches!(pending, Ok(EnrollmentStartOutcome::Pending(_, _))));
    assert_eq!(
        fixture.component.pending_enrollment_reviews().await.len(),
        1
    );
}

#[tokio::test]
async fn approval_claims_the_review_once() {
    let mut fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let candidate = key(0x73);
    let pending = fixture
        .component
        .start_enrollment(
            evidence(machine, candidate.clone()),
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));
    let EnrollmentStartOutcome::Pending(pending, activation) = pending else {
        panic!("new authority candidate unexpectedly replayed");
    };

    assert_eq!(
        fixture.component.pending_enrollment_reviews().await.len(),
        1
    );
    assert!(
        matches!(fixture.component.find_current_authority(machine).await, Ok(actual) if actual.is_none())
    );

    let approval = fixture
        .component
        .approve_enrollment(
            pending.review_id(),
            EnrollmentApprovalMode::Manual,
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("fenced approval failed: {error:?}"));
    let activated = approval.authority();
    assert_eq!(activated.control_public_key(), &candidate);
    approval.complete();
    assert!(matches!(activation
            .await
            .unwrap_or_else(|error| panic!("activation notification failed: {error}")), Ok(actual) if actual == super::EnrollmentReviewDecision::Activated(activated.clone())));
    assert_eq!(fixture.component.pending_enrollment_reviews().await, []);
    assert!(matches!(
        fixture
            .component
            .approve_enrollment(
                pending.review_id(),
                EnrollmentApprovalMode::Manual,
                JournalContext::default()
            )
            .await,
        Err(EnrollmentApprovalError::ReviewNotFound)
    ));
    let records = drain_events(&mut fixture.events);
    assert_eq!(records.len(), 2);
    let review_id = ReviewId::from_enrollment_review(pending.review_id());
    assert!(
        matches!(&records[0].event, Event::ReviewCreated(event) if event.review_id == review_id && event.peer_ip == std::net::IpAddr::from([127, 0, 0, 1]))
    );
    assert!(
        matches!(&records[1].event, Event::EnrollmentApproved(event) if event.review_id == review_id && !event.automatic)
    );
    assert_eq!(records[1].device_id, Some(activated.device_id()));
}

#[tokio::test]
async fn pre_activation_disconnect_restarts_review_and_post_commit_disconnect_replays() {
    let mut fixture = Fixture::new().await;
    let machine = machine(FIRST_MACHINE);
    let candidate = evidence(machine, key(0x74));
    let peer_ip = std::net::IpAddr::from([127, 0, 0, 1]);
    let context = JournalContext::default();
    let first = fixture
        .component
        .start_enrollment(candidate.clone(), peer_ip, context.clone())
        .await
        .unwrap_or_else(|error| panic!("first review creation failed: {error:?}"));
    let EnrollmentStartOutcome::Pending(first, first_activation) = first else {
        panic!("new authority candidate unexpectedly replayed");
    };
    assert!(
        fixture
            .component
            .remove_enrollment_review(
                first.review_id(),
                ReviewCancelCause::ClientClose,
                context.clone()
            )
            .await
    );
    assert!(first_activation.await.is_err());
    assert!(matches!(
        fixture
            .component
            .approve_enrollment(
                first.review_id(),
                EnrollmentApprovalMode::Manual,
                context.clone()
            )
            .await,
        Err(EnrollmentApprovalError::ReviewNotFound)
    ));
    assert!(
        matches!(fixture.component.find_current_authority(machine).await, Ok(actual) if actual.is_none())
    );

    let second = fixture
        .component
        .start_enrollment(candidate.clone(), peer_ip, context.clone())
        .await
        .unwrap_or_else(|error| panic!("second review creation failed: {error:?}"));
    let EnrollmentStartOutcome::Pending(second, second_activation) = second else {
        panic!("uncommitted authority candidate unexpectedly replayed");
    };
    let approval = fixture
        .component
        .approve_enrollment(
            second.review_id(),
            EnrollmentApprovalMode::Manual,
            context.clone(),
        )
        .await
        .unwrap_or_else(|error| panic!("second review activation failed: {error:?}"));
    let activated = approval.authority();
    approval.complete();
    assert!(matches!(second_activation
            .await
            .unwrap_or_else(|error| panic!("activation notification failed: {error}")), Ok(actual) if actual == super::EnrollmentReviewDecision::Activated(activated.clone())));

    let replay = fixture
        .component
        .start_enrollment(candidate, peer_ip, context.clone())
        .await;
    assert!(matches!(
        replay,
        Ok(EnrollmentStartOutcome::Replay(authority)) if authority == activated
    ));
    assert_eq!(fixture.component.pending_enrollment_reviews().await, []);
    assert!(
        !fixture
            .component
            .remove_enrollment_review(
                first.review_id(),
                ReviewCancelCause::Timeout,
                context.clone()
            )
            .await
    );
    let records = drain_events(&mut fixture.events);
    assert_eq!(
        records
            .iter()
            .map(|record| record.event.kind())
            .collect::<Vec<_>>(),
        [
            "review_created",
            "review_cancelled",
            "review_created",
            "enrollment_approved"
        ]
    );
    assert!(
        matches!(&records[1].event, Event::ReviewCancelled(event) if event.review_id == ReviewId::from_enrollment_review(first.review_id()) && event.cause == ReviewCancelCause::ClientClose)
    );
}

#[tokio::test]
async fn denial_claims_the_review_and_notifies_only_its_connection() {
    let mut fixture = Fixture::new().await;
    let pending = fixture
        .component
        .start_enrollment(
            evidence(machine(FIRST_MACHINE), key(0x75)),
            std::net::IpAddr::from([127, 0, 0, 1]),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));
    let EnrollmentStartOutcome::Pending(review, decision) = pending else {
        panic!("new authority candidate unexpectedly replayed");
    };

    assert!(
        fixture
            .component
            .deny_enrollment_review(review.review_id(), JournalContext::default())
            .await
    );
    assert!(matches!(decision
            .await
            .unwrap_or_else(|error| panic!("denial notification failed: {error}")), Ok(actual) if actual == super::EnrollmentReviewDecision::Denied));
    assert!(
        !fixture
            .component
            .deny_enrollment_review(review.review_id(), JournalContext::default())
            .await
    );
    assert!(
        !fixture
            .component
            .remove_enrollment_review(
                review.review_id(),
                ReviewCancelCause::ClientClose,
                JournalContext::default()
            )
            .await
    );
    let records = drain_events(&mut fixture.events);
    assert_eq!(records.len(), 2);
    let review_id = ReviewId::from_enrollment_review(review.review_id());
    assert!(
        matches!(&records[0].event, Event::ReviewCreated(event) if event.review_id == review_id)
    );
    assert!(
        matches!(&records[1].event, Event::EnrollmentDenied(event) if event.review_id == review_id)
    );
}

async fn current_authority(
    fixture: &Fixture,
    machine_hardware_id: MachineHardwareId,
) -> super::ControlAuthority {
    fixture
        .component
        .find_current_authority(machine_hardware_id)
        .await
        .unwrap_or_else(|error| panic!("current authority lookup failed: {error}"))
        .unwrap_or_else(|| panic!("current authority was unexpectedly absent"))
}

async fn activate(
    fixture: &Fixture,
    machine_hardware_id: MachineHardwareId,
    candidate_public_key: ControlPublicKey,
    evidence_quality: EvidenceQuality,
) -> Result<super::ControlAuthority, ActivationError> {
    super::authority::activate(
        &fixture.database,
        machine_hardware_id,
        candidate_public_key,
        evidence_quality,
    )
    .await
}

fn machine(value: &str) -> MachineHardwareId {
    MachineHardwareId::parse(value)
        .unwrap_or_else(|| panic!("Machine Hardware ID fixture is invalid: {value}"))
}

fn key(seed: u8) -> ControlPublicKey {
    ControlPublicKey::parse(&[seed; natsume_workstation_protocol::CONTROL_PUBLIC_KEY_BYTES])
        .unwrap_or_else(|| panic!("the fixture control key is valid"))
}

fn evidence(
    machine_hardware_id: MachineHardwareId,
    candidate_public_key: ControlPublicKey,
) -> ValidatedEnrollmentEvidence {
    ValidatedEnrollmentEvidence::new(
        machine_hardware_id,
        candidate_public_key,
        EvidenceQuality::Strong,
        "2.0.0".to_owned(),
        "2.0.0".to_owned(),
    )
}

type PersistedDeviceRow = (String, String, String, String, i64);
type PersistedControlKeyRow = (Vec<u8>, String, String, i64, Option<i64>);

struct Fixture {
    path: PathBuf,
    database: Database,
    component: DeviceComponent,
    /// Captured review and lifecycle facts from this component instance.
    events: tokio::sync::mpsc::Receiver<crate::journal::Envelope>,
}

impl Fixture {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "natsume-device-authority-test-{}.sqlite3",
            Uuid::now_v7()
        ));
        let database = Database::connect_and_migrate(&DatabaseConfig::new(&path, true))
            .await
            .unwrap_or_else(|error| panic!("test database creation failed: {error:?}"));
        let (journal, events) = crate::journal::JournalComponent::channel(crate::journal::CAPACITY);
        let component = DeviceComponent::new(database.clone(), journal.emitter());
        Self {
            path,
            database,
            component,
            events,
        }
    }

    async fn device_rows(&self) -> Vec<PersistedDeviceRow> {
        self.database
            .read(|transaction| {
                devices::table
                    .select((
                        devices::device_id,
                        devices::machine_hardware_id,
                        devices::evidence_quality,
                        devices::state,
                        devices::created_at_unix_ms,
                    ))
                    .order(devices::device_id)
                    .load::<PersistedDeviceRow>(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await
            .map_err(TransactionError::into_error)
            .unwrap_or_else(|error| panic!("persisted Device rows could not be read: {error}"))
    }

    async fn control_key_rows(&self) -> Vec<PersistedControlKeyRow> {
        self.database
            .read(|transaction| {
                device_control_keys::table
                    .select((
                        device_control_keys::public_key,
                        device_control_keys::device_id,
                        device_control_keys::status,
                        device_control_keys::activated_at_unix_ms,
                        device_control_keys::retired_at_unix_ms,
                    ))
                    .order(device_control_keys::public_key)
                    .load::<PersistedControlKeyRow>(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await
            .map_err(TransactionError::into_error)
            .unwrap_or_else(|error| panic!("persisted control-key rows could not be read: {error}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for path in [
            self.path.clone(),
            PathBuf::from(format!("{}-wal", self.path.display())),
            PathBuf::from(format!("{}-shm", self.path.display())),
        ] {
            let _ = fs::remove_file(path);
        }
    }
}
