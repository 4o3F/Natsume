use crate::journal::JournalContext;
use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf, sync::Arc};

use diesel::{ExpressionMethods, QueryDsl, RunQueryDsl, connection::SimpleConnection as _};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    component::device::DeviceId,
    db::{Database, DatabaseConfig, PersistenceError},
    diesel_schema::{
        account_mappings, accounts, binding_negotiations, device_bindings, devices, organizations,
        seats, server_vault_records, teams,
    },
    vault::{self, VaultSession},
};

use super::{
    BindingComponent, BindingError, BindingEvaluationCode, BindingInput, BindingNegotiationId,
    BindingPassword, BindingProjection, BindingSubmissionEpoch, MaterializedBinding,
};

#[tokio::test]
async fn current_read_does_not_create_a_negotiation() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;

    assert!(matches!(
        fixture.component.read_current(device_id).await,
        Ok(None)
    ));
    assert_eq!(fixture.negotiation_count(device_id).await, 0);

    let materialized = fixture.materialize(device_id).await;
    let current = fixture
        .component
        .read_current(device_id)
        .await
        .unwrap_or_else(|error| panic!("Binding current read failed: {error}"))
        .unwrap_or_else(|| panic!("materialized Binding target was absent"));
    let BindingProjection::Unbound(current) = current else {
        panic!("unbound Device returned a bound projection");
    };
    assert_eq!(Some(&current), materialized.intent());
}

#[tokio::test]
async fn negotiation_fences_replay_conflict_and_stale_epochs() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;
    let negotiation_id = fixture.negotiation_id(device_id).await;

    fixture
        .ingest(device_id, negotiation_id, 2, "UNKNOWN")
        .await
        .unwrap_or_else(|error| panic!("first rejection failed: {error}"));
    fixture
        .assert_evaluation(
            device_id,
            negotiation_id,
            2,
            BindingEvaluationCode::NotFound,
        )
        .await;

    fixture
        .ingest(device_id, negotiation_id, 2, "UNKNOWN")
        .await
        .unwrap_or_else(|error| panic!("exact replay failed: {error}"));
    assert!(matches!(
        fixture
            .ingest(device_id, negotiation_id, 2, "DIFFERENT")
            .await,
        Err(BindingError::ConflictingSubmission)
    ));
    fixture
        .ingest(device_id, negotiation_id, 1, "STALE")
        .await
        .unwrap_or_else(|error| panic!("stale epoch was not ignored: {error}"));
    fixture
        .assert_evaluation(
            device_id,
            negotiation_id,
            2,
            BindingEvaluationCode::NotFound,
        )
        .await;

    fixture
        .ingest(device_id, BindingNegotiationId::new(), 3, "STALE-ID")
        .await
        .unwrap_or_else(|error| panic!("stale negotiation was not ignored: {error}"));
    fixture
        .assert_evaluation(
            device_id,
            negotiation_id,
            2,
            BindingEvaluationCode::NotFound,
        )
        .await;
    assert_eq!(fixture.negotiation_count(device_id).await, 1);
}

#[tokio::test]
async fn accepted_binding_materializes_one_redacted_current_credential() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;
    let (account_id, _seat_id) = fixture
        .insert_mapped_seat("A-01", "team-alpha", b"password-canary")
        .await;
    let negotiation_id = fixture.negotiation_id(device_id).await;

    fixture
        .ingest(device_id, negotiation_id, 1, "A-01")
        .await
        .unwrap_or_else(|error| panic!("valid binding failed: {error}"));
    let bound = fixture.bound(device_id).await;
    assert_eq!(bound.context().account_id(), account_id);
    assert_eq!(bound.context().seat_code(), "A-01");
    assert_eq!(bound.context().domjudge_username(), "team-alpha");
    assert_eq!(bound.context().credential_revision(), 1);
    assert_eq!(bound.password().as_bytes(), b"password-canary");
    let debug = format!("{bound:?}");
    assert!(debug.contains("BindingPassword([REDACTED])"));
    assert!(!debug.contains("password-canary"));
    assert_eq!(fixture.binding_count(device_id).await, 1);
    assert_eq!(fixture.negotiation_count(device_id).await, 0);

    let account_id_text = account_id.hyphenated().to_string();
    fixture
        .database
        .write(move |transaction| {
            diesel::delete(
                server_vault_records::table
                    .filter(server_vault_records::account_id.eq(account_id_text)),
            )
            .execute(transaction.connection())
            .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .unwrap_or_else(|error| panic!("Vault removal fixture failed: {error:?}"));
    let projection = fixture
        .component
        .read_current(device_id)
        .await
        .unwrap_or_else(|error| panic!("redacted Binding read failed: {error}"))
        .unwrap_or_else(|| panic!("bound Binding projection was absent"));
    let BindingProjection::Bound(context) = projection else {
        panic!("bound Device returned an unbound projection");
    };
    assert_eq!(context.account_id(), account_id);
    assert_eq!(context.domjudge_username(), "team-alpha");
}

#[tokio::test]
async fn rejection_vocabulary_distinguishes_unmapped_and_occupied_seats() {
    let fixture = Fixture::new().await;
    let first_device = fixture.insert_device("enabled").await;
    let second_device = fixture.insert_device("enabled").await;
    fixture.insert_unmapped_seat("U-01").await;
    fixture
        .insert_mapped_seat("A-01", "team-alpha", b"password")
        .await;

    let first_negotiation = fixture.negotiation_id(first_device).await;
    fixture
        .ingest(first_device, first_negotiation, 1, "U-01")
        .await
        .unwrap_or_else(|error| panic!("unmapped rejection failed: {error}"));
    fixture
        .assert_evaluation(
            first_device,
            first_negotiation,
            1,
            BindingEvaluationCode::Unmapped,
        )
        .await;

    fixture
        .ingest(first_device, first_negotiation, 2, "A-01")
        .await
        .unwrap_or_else(|error| panic!("first occupancy failed: {error}"));
    let second_negotiation = fixture.negotiation_id(second_device).await;
    fixture
        .ingest(second_device, second_negotiation, 1, "A-01")
        .await
        .unwrap_or_else(|error| panic!("occupied rejection failed: {error}"));
    fixture
        .assert_evaluation(
            second_device,
            second_negotiation,
            1,
            BindingEvaluationCode::Occupied,
        )
        .await;
}

#[tokio::test]
async fn concurrent_acceptance_preserves_seat_and_device_occupancy() {
    let fixture = Fixture::new().await;
    let first_device = fixture.insert_device("enabled").await;
    let second_device = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat("A-01", "team-alpha", b"password")
        .await;
    let first_negotiation = fixture.negotiation_id(first_device).await;
    let second_negotiation = fixture.negotiation_id(second_device).await;

    let first = fixture.component.ingest(
        first_device,
        Some(input(first_negotiation, 1, "A-01")),
        JournalContext::default(),
    );
    let second = fixture.component.ingest(
        second_device,
        Some(input(second_negotiation, 1, "A-01")),
        JournalContext::default(),
    );
    let (first, second) = tokio::join!(first, second);
    assert!(first.is_ok());
    assert!(second.is_ok());

    let first = fixture.materialize(first_device).await;
    let second = fixture.materialize(second_device).await;
    let bound_count = usize::from(first.target().bound().is_some())
        + usize::from(second.target().bound().is_some());
    assert_eq!(bound_count, 1);
    let rejected = if first.target().bound().is_none() {
        first
    } else {
        second
    };
    assert_eq!(
        rejected
            .intent()
            .and_then(|intent| intent.evaluation())
            .map(|evaluation| evaluation.error_code()),
        Some(BindingEvaluationCode::Occupied)
    );
    assert_eq!(fixture.total_binding_count().await, 1);

    let third_device = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat("A-02", "team-beta", b"second-password")
        .await;
    fixture
        .insert_mapped_seat("A-03", "team-gamma", b"third-password")
        .await;
    let third_negotiation = fixture.negotiation_id(third_device).await;
    let first_seat = fixture.component.ingest(
        third_device,
        Some(input(third_negotiation, 1, "A-02")),
        JournalContext::default(),
    );
    let second_seat = fixture.component.ingest(
        third_device,
        Some(input(third_negotiation, 1, "A-03")),
        JournalContext::default(),
    );
    let (first_seat, second_seat) = tokio::join!(first_seat, second_seat);
    assert!(first_seat.is_ok());
    assert!(second_seat.is_ok());
    assert_eq!(fixture.binding_count(third_device).await, 1);
    assert_eq!(fixture.negotiation_count(third_device).await, 0);
    assert_eq!(fixture.total_binding_count().await, 2);
}

#[tokio::test]
async fn explicit_unbind_releases_occupancy_and_creates_one_new_negotiation() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat("A-01", "team-alpha", b"password")
        .await;
    let accepted_negotiation = fixture.negotiation_id(device_id).await;
    fixture
        .ingest(device_id, accepted_negotiation, 1, "A-01")
        .await
        .unwrap_or_else(|error| panic!("binding setup failed: {error}"));

    fixture
        .unbind(device_id)
        .await
        .unwrap_or_else(|error| panic!("unbind failed: {error}"));
    let replacement = fixture.negotiation_id(device_id).await;
    assert_ne!(replacement, accepted_negotiation);
    assert_eq!(fixture.binding_count(device_id).await, 0);

    fixture
        .unbind(device_id)
        .await
        .unwrap_or_else(|error| panic!("idempotent unbind failed: {error}"));
    assert_eq!(fixture.negotiation_id(device_id).await, replacement);
    assert_eq!(fixture.negotiation_count(device_id).await, 1);
}

#[tokio::test]
async fn ineligible_devices_and_invalid_persisted_evaluations_fail_closed() {
    let fixture = Fixture::new().await;
    let disabled = fixture.insert_device("disabled").await;
    assert!(matches!(
        fixture.component.materialize(disabled).await,
        Err(BindingError::DeviceNotEligible)
    ));
    assert_eq!(fixture.negotiation_count(disabled).await, 0);

    let enabled = fixture.insert_device("enabled").await;
    let negotiation_id = Uuid::now_v7();
    let device_id = enabled.as_text();
    fixture
        .database
        .write(move |transaction| {
            diesel::insert_into(binding_negotiations::table)
                .values((
                    binding_negotiations::device_id.eq(device_id),
                    binding_negotiations::negotiation_id
                        .eq(negotiation_id.hyphenated().to_string()),
                    binding_negotiations::submission_epoch.eq(Some(1_i64)),
                    binding_negotiations::seat_code.eq(Some("A-01")),
                    binding_negotiations::evaluation_error_code.eq(Some("SEAT_UNKNOWN")),
                ))
                .execute(transaction.connection())
                .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .unwrap_or_else(|error| panic!("invalid evaluation fixture failed: {error:?}"));
    assert!(matches!(
        fixture.component.materialize(enabled).await,
        Err(BindingError::InvalidPersistedFacts { .. })
    ));

    for invalid_password in [
        Vec::new(),
        vec![0xff],
        b"control\ncharacter".to_vec(),
        vec![b'x'; 513],
    ] {
        assert!(BindingPassword::new(Zeroizing::new(invalid_password)).is_err());
    }
}

#[tokio::test]
async fn unsupported_persisted_username_cannot_materialize_credentials() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat(
            "A-01",
            "{$NATSUME_UNSET_FOR_REVIEW:literal_changed}",
            b"password-canary",
        )
        .await;
    let negotiation_id = fixture.negotiation_id(device_id).await;
    fixture
        .ingest(device_id, negotiation_id, 1, "A-01")
        .await
        .unwrap_or_else(|error| panic!("legacy binding setup failed: {error}"));

    assert!(matches!(
        fixture.component.materialize(device_id).await,
        Err(BindingError::InvalidPersistedFacts { .. })
    ));
    assert!(matches!(
        fixture.component.read_current(device_id).await,
        Err(BindingError::InvalidPersistedFacts { .. })
    ));
    fixture
        .unbind(device_id)
        .await
        .unwrap_or_else(|error| panic!("invalid legacy binding must remain removable: {error}"));
    assert_eq!(fixture.binding_count(device_id).await, 0);
}

#[tokio::test]
async fn batch_read_rejects_a_device_with_both_bound_and_negotiating_facts() {
    let fixture = Fixture::new().await;
    let device_id = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat("A-01", "team-alpha", b"password")
        .await;
    let negotiation_id = fixture.negotiation_id(device_id).await;
    fixture
        .ingest(device_id, negotiation_id, 1, "A-01")
        .await
        .unwrap_or_else(|error| panic!("binding setup failed: {error}"));
    let device_id_text = device_id.as_text();
    fixture
        .database
        .write(move |transaction| {
            diesel::insert_into(binding_negotiations::table)
                .values((
                    binding_negotiations::device_id.eq(device_id_text),
                    binding_negotiations::negotiation_id
                        .eq(Uuid::now_v7().hyphenated().to_string()),
                ))
                .execute(transaction.connection())
                .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .unwrap_or_else(|error| panic!("invalid Binding fixture failed: {error:?}"));

    assert!(matches!(
        fixture.component.read_all_current().await,
        Err(BindingError::InvalidPersistedFacts { .. })
    ));
}

fn input(negotiation_id: BindingNegotiationId, epoch: u64, seat_code: &str) -> BindingInput {
    BindingInput::new(
        negotiation_id,
        BindingSubmissionEpoch::new(epoch)
            .unwrap_or_else(|| panic!("test epoch is outside the persisted range")),
        seat_code.to_owned(),
    )
}

struct Fixture {
    _runtime: crate::server_runtime::ServerRuntime,
    root: PathBuf,
    database: Database,
    vault: Arc<VaultSession>,
    component: BindingComponent,
    /// Captured component facts, without a database journal writer.
    events: tokio::sync::mpsc::Receiver<crate::journal::Envelope>,
    control: Arc<crate::device_control::DeviceControl>,
}

impl Fixture {
    async fn new() -> Self {
        let root = std::env::temp_dir().join(format!("natsume-binding-{}", Uuid::now_v7()));
        fs::create_dir(&root)
            .unwrap_or_else(|_| panic!("Binding fixture directory could not be created"));
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|_| panic!("Binding fixture permissions could not be set"));
        let key_path = root.join("master.key");
        vault::ensure_master_key(&key_path)
            .unwrap_or_else(|_| panic!("Binding fixture vault key could not be created"));
        let vault = Arc::new(
            vault::load(&key_path)
                .unwrap_or_else(|_| panic!("Binding fixture vault could not be loaded")),
        );
        let database =
            Database::connect_and_migrate(&DatabaseConfig::new(root.join("server.sqlite3"), true))
                .await
                .unwrap_or_else(|error| panic!("Binding fixture database failed: {error:?}"));
        let (journal, events) = crate::journal::JournalComponent::channel(crate::journal::CAPACITY);
        let component =
            BindingComponent::new(database.clone(), Arc::clone(&vault), journal.emitter());
        let crate::feature::LoadedServer { runtime, .. } =
            crate::feature::tests::ServerFixture::new(database.clone(), root.join("documents"))
                .build()
                .unwrap_or_else(|error| panic!("state: {error}"));
        let control = Arc::clone(runtime.device_control());
        Self {
            _runtime: runtime,
            root,
            database,
            vault,
            component,
            events,
            control,
        }
    }

    async fn unbind(&self, device_id: DeviceId) -> Result<(), BindingError> {
        let change = self
            .component
            .unbind(device_id, JournalContext::default())
            .await?;
        self.control.publish(change).await;
        Ok(())
    }

    async fn insert_device(&self, state: &'static str) -> DeviceId {
        let device_id = Uuid::now_v7();
        let machine_hardware_id = Uuid::new_v5(&Uuid::NAMESPACE_OID, device_id.as_bytes());
        let device_id_text = device_id.hyphenated().to_string();
        let typed_device_id = DeviceId::parse(&device_id_text)
            .unwrap_or_else(|| panic!("Binding fixture generated an invalid Device ID"));
        self.database
            .write(move |transaction| {
                diesel::insert_into(devices::table)
                    .values((
                        devices::device_id.eq(&device_id_text),
                        devices::machine_hardware_id
                            .eq(machine_hardware_id.hyphenated().to_string()),
                        devices::evidence_quality.eq("strong"),
                        devices::state.eq(state),
                        devices::created_at_unix_ms.eq(1_i64),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                Ok::<(), PersistenceError>(())
            })
            .await
            .unwrap_or_else(|error| panic!("Binding Device fixture failed: {error:?}"));
        typed_device_id
    }

    async fn insert_unmapped_seat(&self, seat_code: &'static str) -> Uuid {
        let seat_id = Uuid::now_v7();
        self.insert_seat(seat_id, seat_code).await;
        seat_id
    }

    async fn insert_mapped_seat(
        &self,
        seat_code: &'static str,
        domjudge_username: &'static str,
        password: &[u8],
    ) -> (Uuid, Uuid) {
        let seat_id = Uuid::now_v7();
        let account_id = Uuid::now_v7();
        let (nonce, ciphertext) = self
            .vault
            .seal(password)
            .unwrap_or_else(|_| panic!("Binding fixture credential could not be sealed"));
        let seat_id_text = seat_id.hyphenated().to_string();
        let account_id_text = account_id.hyphenated().to_string();
        self.database
            .write(move |transaction| {
                diesel::insert_into(seats::table)
                    .values((
                        seats::seat_id.eq(&seat_id_text),
                        seats::seat_code.eq(seat_code),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(accounts::table)
                    .values((
                        accounts::account_id.eq(&account_id_text),
                        accounts::domjudge_username.eq(domjudge_username),
                        accounts::credential_revision.eq(1_i64),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(organizations::table)
                    .values((
                        organizations::organization_id.eq(1_i64),
                        organizations::name_key.eq("示例大学"),
                        organizations::name_zh.eq("示例大学"),
                        organizations::name_en.eq("Example University"),
                        organizations::country.eq("CHN"),
                    ))
                    .on_conflict_do_nothing()
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(teams::table)
                    .values((
                        teams::account_id.eq(&account_id_text),
                        teams::organization_id.eq(1_i64),
                        teams::name_zh.eq("示例队伍"),
                        teams::name_en.eq("Example Team"),
                        teams::category.eq("official"),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(server_vault_records::table)
                    .values((
                        server_vault_records::account_id.eq(&account_id_text),
                        server_vault_records::nonce.eq(nonce.as_slice()),
                        server_vault_records::ciphertext.eq(ciphertext),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                diesel::insert_into(account_mappings::table)
                    .values((
                        account_mappings::seat_id.eq(seat_id_text),
                        account_mappings::account_id.eq(account_id_text),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                Ok::<(), PersistenceError>(())
            })
            .await
            .unwrap_or_else(|error| panic!("Binding Seat fixture failed: {error:?}"));
        (account_id, seat_id)
    }

    async fn insert_seat(&self, seat_id: Uuid, seat_code: &'static str) {
        self.database
            .write(move |transaction| {
                diesel::insert_into(seats::table)
                    .values((
                        seats::seat_id.eq(seat_id.hyphenated().to_string()),
                        seats::seat_code.eq(seat_code),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                Ok::<(), PersistenceError>(())
            })
            .await
            .unwrap_or_else(|error| panic!("unmapped Seat fixture failed: {error:?}"));
    }

    async fn ingest(
        &self,
        device_id: DeviceId,
        negotiation_id: BindingNegotiationId,
        epoch: u64,
        seat_code: &str,
    ) -> Result<(), BindingError> {
        self.component
            .ingest(
                device_id,
                Some(input(negotiation_id, epoch, seat_code)),
                JournalContext::default(),
            )
            .await
    }

    async fn materialize(&self, device_id: DeviceId) -> MaterializedBinding {
        self.component
            .materialize(device_id)
            .await
            .unwrap_or_else(|error| panic!("Binding materialization failed: {error}"))
    }

    async fn negotiation_id(&self, device_id: DeviceId) -> BindingNegotiationId {
        self.materialize(device_id)
            .await
            .intent()
            .unwrap_or_else(|| panic!("unbound Device has no Binding intent"))
            .negotiation_id()
    }

    async fn bound(&self, device_id: DeviceId) -> super::BoundTarget {
        let materialized = self.materialize(device_id).await;
        materialized
            .target
            .bound
            .unwrap_or_else(|| panic!("Device did not materialize a bound target"))
    }

    async fn assert_evaluation(
        &self,
        device_id: DeviceId,
        negotiation_id: BindingNegotiationId,
        epoch: u64,
        code: BindingEvaluationCode,
    ) {
        let materialized = self.materialize(device_id).await;
        let intent = materialized
            .intent()
            .unwrap_or_else(|| panic!("rejected Device lost its Binding intent"));
        let evaluation = intent
            .evaluation()
            .unwrap_or_else(|| panic!("rejected submission has no evaluation"));
        assert_eq!(intent.negotiation_id(), negotiation_id);
        assert_eq!(evaluation.submission_epoch().as_u64(), epoch);
        assert_eq!(evaluation.error_code(), code);
    }

    async fn negotiation_count(&self, device_id: DeviceId) -> i64 {
        let device_id = device_id.as_text();
        self.database
            .read(move |transaction| {
                binding_negotiations::table
                    .filter(binding_negotiations::device_id.eq(device_id))
                    .count()
                    .get_result::<i64>(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await
            .unwrap_or_else(|error| panic!("negotiation count failed: {error:?}"))
    }

    async fn binding_count(&self, device_id: DeviceId) -> i64 {
        let device_id = device_id.as_text();
        self.database
            .read(move |transaction| {
                device_bindings::table
                    .filter(device_bindings::device_id.eq(device_id))
                    .count()
                    .get_result::<i64>(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await
            .unwrap_or_else(|error| panic!("Device binding count failed: {error:?}"))
    }

    async fn total_binding_count(&self) -> i64 {
        self.database
            .read(move |transaction| {
                device_bindings::table
                    .count()
                    .get_result::<i64>(transaction.connection())
                    .map_err(PersistenceError::from)
            })
            .await
            .unwrap_or_else(|error| panic!("binding count failed: {error:?}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn bound_profile_refresh_preserves_credentials_and_missing_profile_fails_closed() {
    let fixture = Fixture::new().await;
    let device = fixture.insert_device("enabled").await;
    let (account, _) = fixture
        .insert_mapped_seat("A-01", "profile-team", b"fixture-password")
        .await;
    let negotiation = fixture.negotiation_id(device).await;
    fixture
        .ingest(device, negotiation, 1, "A-01")
        .await
        .unwrap_or_else(|e| panic!("bind: {e}"));
    let before = fixture.bound(device).await;
    assert_eq!(before.presentation().team_name_zh, "示例队伍");
    assert_eq!(before.presentation().organization_id, 1);
    fixture
        .database
        .write(move |tx| {
            diesel::update(teams::table.filter(teams::account_id.eq(account.to_string())))
                .set(teams::name_zh.eq("更新队名"))
                .execute(tx.connection())
                .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .unwrap_or_else(|e| panic!("rename: {e:?}"));
    let after = fixture.bound(device).await;
    assert_eq!(after.presentation().team_name_zh, "更新队名");
    assert_eq!(after.context(), before.context());
    assert_eq!(after.password().as_bytes(), before.password().as_bytes());
    fixture
        .database
        .write(move |tx| {
            diesel::delete(teams::table.filter(teams::account_id.eq(account.to_string())))
                .execute(tx.connection())
                .map_err(PersistenceError::from)?;
            Ok::<(), PersistenceError>(())
        })
        .await
        .unwrap_or_else(|e| panic!("remove profile: {e:?}"));
    assert!(fixture.component.materialize(device).await.is_err());
}

#[tokio::test]
async fn binding_events_use_committed_facts_and_noop_unbind_emits_nothing() {
    use crate::diesel_schema::seats;
    use crate::journal::{
        JournalContext, event::Event, event::types::SessionId, tests::drain_events,
    };
    let mut fixture = Fixture::new().await;
    let device = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat(
            "A-01",
            "attempted-login-secret-canary",
            b"password-secret-canary",
        )
        .await;
    let component = &fixture.component;
    let negotiation = component
        .materialize(device)
        .await
        .unwrap_or_else(|error| panic!("intent: {error}"))
        .intent()
        .unwrap_or_else(|| panic!("intent"))
        .negotiation_id();
    let context = JournalContext::default().with_session(SessionId::from_lease(Uuid::now_v7()));
    for seat_code in ["missing-seat", "missing-seat"] {
        component
            .ingest(
                device,
                Some(BindingInput::new(
                    negotiation,
                    BindingSubmissionEpoch::new(1).unwrap_or_else(|| panic!("epoch")),
                    seat_code.into(),
                )),
                context.clone(),
            )
            .await
            .unwrap_or_else(|error| panic!("rejected input: {error}"));
    }
    component
        .ingest(
            device,
            Some(BindingInput::new(
                negotiation,
                BindingSubmissionEpoch::new(2).unwrap_or_else(|| panic!("epoch")),
                "A-01".into(),
            )),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("bind: {error}"));
    fixture
        .database
        .write(|tx| {
            diesel::update(seats::table)
                .set(seats::seat_code.eq("A-renamed"))
                .execute(tx.connection())
                .map_err(PersistenceError::from)
        })
        .await
        .map_err(crate::db::TransactionError::into_error)
        .unwrap_or_else(|error| panic!("rename committed seat: {error}"));
    for _ in 0..2 {
        let change = component
            .unbind(device, JournalContext::default())
            .await
            .unwrap_or_else(|error| panic!("unbind: {error}"));
        fixture.control.publish(change).await;
    }
    let records = drain_events(&mut fixture.events);
    assert_eq!(records.len(), 3);
    assert!(
        matches!(&records[0].event, Event::BindingRejected(event) if event.code == crate::journal::event::types::BindingCode::NotFound)
    );
    assert!(
        matches!(&records[1].event, Event::BindingBound(event) if event.seat_code.as_str() == "A-01")
    );
    assert!(
        matches!(&records[2].event, Event::BindingUnbound(event) if event.seat_code.as_str() == "A-renamed")
    );
    for record in records {
        let details = record.details();
        for secret in [
            "attempted-login-secret-canary",
            "password-secret-canary",
            "token-secret-canary",
            "-----BEGIN CERTIFICATE-----",
            "-----BEGIN CERTIFICATE REQUEST-----",
        ] {
            assert!(!details.contains(secret));
        }
    }
}

#[tokio::test]
async fn failed_unbind_commit_emits_nothing_and_keeps_the_binding() {
    use crate::journal::{JournalContext, tests::drain_events};
    let mut fixture = Fixture::new().await;
    let device = fixture.insert_device("enabled").await;
    fixture
        .insert_mapped_seat(
            "A-01",
            "attempted-login-secret-canary",
            b"password-secret-canary",
        )
        .await;
    let component = &fixture.component;
    let negotiation = component
        .materialize(device)
        .await
        .unwrap_or_else(|error| panic!("intent: {error}"))
        .intent()
        .unwrap_or_else(|| panic!("intent"))
        .negotiation_id();
    component
        .ingest(
            device,
            Some(BindingInput::new(
                negotiation,
                BindingSubmissionEpoch::new(1).unwrap_or_else(|| panic!("epoch")),
                "A-01".into(),
            )),
            JournalContext::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("bind: {error}"));
    drain_events(&mut fixture.events);
    fixture.database.write(|tx| tx.connection().batch_execute("CREATE TRIGGER fail_unbind BEFORE DELETE ON device_bindings BEGIN SELECT RAISE(ABORT, 'unbind fault'); END;").map_err(PersistenceError::from)).await.map_err(crate::db::TransactionError::into_error).unwrap_or_else(|error| panic!("fault injection: {error}"));
    assert!(
        component
            .unbind(device, JournalContext::default())
            .await
            .is_err()
    );
    assert!(drain_events(&mut fixture.events).is_empty());
    assert!(
        fixture
            .database
            .read(move |tx| crate::diesel_schema::device_bindings::table
                .select(crate::diesel_schema::device_bindings::device_id)
                .filter(crate::diesel_schema::device_bindings::device_id.eq(device.as_text()))
                .first::<String>(tx.connection())
                .map_err(PersistenceError::from))
            .await
            .is_ok()
    );
}

impl Fixture {
    async fn original(&self, seat: &'static str, spare: DeviceId) -> super::Replacement {
        let original = self.insert_device("enabled").await;
        self.insert_mapped_seat(seat, seat, b"secret").await;
        self.ingest(original, self.negotiation_id(original).await, 1, seat)
            .await
            .unwrap_or_else(|e| panic!("bind: {e}"));
        let previous = self.bound(original).await.context().binding_id().value();
        super::Replacement {
            original,
            previous,
            spare,
        }
    }

    async fn prepare_spare(&self, id: DeviceId) -> super::SpareProof {
        use crate::component::{home::HomeComponent, session::SessionControlComponent};
        self.component
            .set_spare(id, true)
            .await
            .unwrap_or_else(|e| panic!("reserve: {e}"));
        let reset = self
            .database
            .write(move |tx| HomeComponent::reset_in_transaction(tx, &id))
            .await
            .unwrap_or_else(|e| panic!("reset: {e:?}"));
        SessionControlComponent::new(self.database.clone())
            .materialize(id)
            .await
            .unwrap_or_else(|e| panic!("session: {e}"));
        super::SpareProof {
            reset,
            terminate: None,
            negotiation: self.negotiation_id(id).await.value(),
        }
    }
}

#[tokio::test]
async fn spare_reservation_rejects_bound_or_disabled_and_fences_local_submissions() {
    let f = Fixture::new().await;
    let id = f.insert_device("enabled").await;
    let req = f.original("A-01", id).await;
    for invalid in [req.original, f.insert_device("disabled").await] {
        assert!(matches!(
            f.component.set_spare(invalid, true).await,
            Err(BindingError::DeviceNotEligible)
        ));
    }
    let proof = f.prepare_spare(id).await;
    assert!(f.component.set_spare(id, true).await.is_ok());
    assert_eq!(f.component.spares().await.ok(), Some(vec![(id, 0, false)]));
    let negotiation = BindingNegotiationId::from_uuid(proof.negotiation);
    f.insert_mapped_seat("A-02", "other", b"secret").await;
    assert!(f.ingest(id, negotiation, 1, "A-02").await.is_ok());
    assert_eq!(f.binding_count(id).await, 0);
    assert!(f.component.set_spare(id, false).await.is_ok());
    assert!(f.ingest(id, negotiation, 1, "A-02").await.is_ok());
    assert_eq!(f.binding_count(id).await, 0);
    assert!(f.component.set_spare(id, true).await.is_ok());
    assert_eq!(f.component.spares().await.ok(), Some(vec![(id, 1, false)]));
    assert!(matches!(
        f.component
            .replace_for_test(
                req,
                Some(super::SpareProof {
                    negotiation: f.negotiation_id(id).await.value(),
                    ..proof
                })
            )
            .await,
        Err(BindingError::DeviceNotEligible)
    ));
}

#[tokio::test]
async fn spare_race_preserves_loser_and_replays_original_receipt() {
    let f = Fixture::new().await;
    let id = f.insert_device("enabled").await;
    let proof = f.prepare_spare(id).await;
    let a = f.original("A-01", id).await;
    let b = f.original("B-01", id).await;
    let (left, right) = tokio::join!(
        f.component.replace_for_test(a, Some(proof)),
        f.component.replace_for_test(b, Some(proof))
    );
    let (winner, loser, binding) = match (left, right) {
        (Ok((binding, true)), Err(BindingError::DeviceNotEligible)) => (a, b, binding),
        (Err(BindingError::DeviceNotEligible), Ok((binding, true))) => (b, a, binding),
        other => panic!("unexpected race result: {other:?}"),
    };
    assert_eq!(f.binding_count(winner.original).await, 0);
    assert_eq!(f.negotiation_count(winner.original).await, 1);
    assert!(matches!(
        f.component.materialize(winner.original).await,
        Err(BindingError::DeviceNotEligible)
    ));
    assert_eq!(
        f.bound(loser.original).await.context().binding_id().value(),
        loser.previous
    );
    assert_eq!(f.bound(id).await.context().binding_id().as_text(), binding);
    assert_eq!(
        f.bound(id).await.context().seat_code(),
        if winner.original == a.original {
            "A-01"
        } else {
            "B-01"
        }
    );
    assert_eq!(f.component.spares().await.ok(), Some(vec![]));
    assert_eq!(
        f.component.replace_for_test(winner, None).await.ok(),
        Some((binding, false))
    );
    assert!(matches!(
        f.component
            .replace_for_test(
                super::Replacement {
                    spare: loser.original,
                    ..winner
                },
                None
            )
            .await,
        Err(BindingError::ConflictingSubmission)
    ));
}

#[tokio::test]
async fn spare_transfer_rejects_stale_facts_and_rolls_back_receipt_failure() {
    let f = Fixture::new().await;
    let id = f.insert_device("enabled").await;
    let proof = f.prepare_spare(id).await;
    let req = f.original("A-01", id).await;
    for invalid in [
        None,
        Some(super::SpareProof { reset: 2, ..proof }),
        Some(super::SpareProof {
            terminate: Some(1),
            ..proof
        }),
        Some(super::SpareProof {
            negotiation: Uuid::now_v7(),
            ..proof
        }),
    ] {
        assert!(matches!(
            f.component.replace_for_test(req, invalid).await,
            Err(BindingError::DeviceNotEligible)
        ));
    }
    f.database.write(|tx|tx.connection().batch_execute("CREATE TRIGGER fail_receipt BEFORE INSERT ON workstation_replacements BEGIN SELECT RAISE(ABORT, 'receipt fault'); END;").map_err(PersistenceError::from)).await.unwrap_or_else(|e|panic!("fault injection: {e:?}"));
    assert!(
        f.component
            .replace_for_test(req, Some(proof))
            .await
            .is_err()
    );
    assert_eq!(
        f.bound(req.original).await.context().binding_id().value(),
        req.previous
    );
    assert_eq!(f.negotiation_id(id).await.value(), proof.negotiation);
    assert_eq!(f.component.spares().await.ok(), Some(vec![(id, 0, false)]));
}

impl BindingComponent {
    async fn replace_for_test(
        &self,
        request: super::Replacement,
        proof: Option<super::SpareProof>,
    ) -> Result<(String, bool), BindingError> {
        self.replace(request, proof, JournalContext::default())
            .await
    }
}

#[tokio::test]
async fn spare_listing_and_replacement_reject_an_invalid_expired_shutdown()
-> Result<(), crate::test_error::TestError> {
    use crate::diesel_schema::device_power_targets as power;
    let f = Fixture::new().await;
    let id = f.insert_device("enabled").await;
    let proof = f.prepare_spare(id).await;
    let request = f.original("A-01", id).await;
    f.database
        .write(move |tx| {
            diesel::insert_into(power::table)
                .values((
                    power::device_id.eq(id.as_text()),
                    power::shutdown_epoch.eq(0_i64),
                    power::expires_at_unix_ms.eq(1_i64),
                ))
                .execute(tx.connection())
        })
        .await?;

    let listing = f.component.spares().await;
    let replacement = f.component.replace_for_test(request, Some(proof)).await;
    assert!(
        matches!(listing, Err(BindingError::InvalidPersistedFacts { .. }))
            && matches!(replacement, Err(BindingError::InvalidPersistedFacts { .. })),
        "listing = {listing:?}, replacement = {replacement:?}"
    );
    assert_eq!(
        f.bound(request.original)
            .await
            .context()
            .binding_id()
            .value(),
        request.previous
    );
    assert_eq!(f.negotiation_id(id).await.value(), proof.negotiation);
    Ok(())
}

#[tokio::test]
async fn spare_shutdown_blocks_checkout_until_deadline() {
    use crate::component::power::PowerControlComponent;
    let f = Fixture::new().await;
    let id = f.insert_device("enabled").await;
    let proof = f.prepare_spare(id).await;
    let req = f.original("A-01", id).await;
    for deadline in [i64::MAX, 1] {
        f.database
            .write(move |tx| {
                PowerControlComponent::request_shutdown_in_transaction(tx, &id, deadline)
            })
            .await
            .unwrap_or_else(|e| panic!("shutdown: {e:?}"));
        assert_eq!(
            f.component.spares().await.ok(),
            Some(vec![(id, 0, deadline == i64::MAX)])
        );
        assert_eq!(
            f.component.replace_for_test(req, Some(proof)).await.is_ok(),
            deadline == 1
        );
    }
}
