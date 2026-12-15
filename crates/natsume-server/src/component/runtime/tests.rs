use std::path::PathBuf;

use diesel::{ExpressionMethods, RunQueryDsl};
use uuid::Uuid;

use crate::{
    db::{Database, DatabaseConfig, PersistenceError},
    diesel_schema::runtime_config,
};

use super::{RuntimeConfigComponent, RuntimeConfigError, is_canonical_https_origin};

#[tokio::test]
async fn accepts_only_exact_canonical_https_origins() {
    let fixture = Fixture::new().await;
    for origin in [
        "https://judge.example.test",
        "https://judge.example.test:8443",
        "https://192.0.2.10",
        "https://[2001:db8::1]:8443",
    ] {
        assert!(is_canonical_https_origin(origin));
        fixture.persist(1, origin).await;
        assert_eq!(fixture.materialize().await, origin);
        assert!(
            matches!(fixture.component.read_current().await, Ok(actual) if actual == Some(origin.to_owned()))
        );
    }
}

#[test]
fn rejects_invalid_or_noncanonical_origins() {
    for origin in [
        "http://judge.example.test",
        "https://user@judge.example.test",
        "https://user:password@judge.example.test",
        "https://judge.example.test/login",
        "https://judge.example.test?contest=1",
        "https://judge.example.test#fragment",
        "https://judge.example.test/",
        "https://JUDGE.example.test",
        "https://judge.example.test:443",
        "not a URL",
    ] {
        assert!(!is_canonical_https_origin(origin));
    }
}

#[tokio::test]
async fn missing_config_fails_closed() {
    let fixture = Fixture::new().await;
    assert!(matches!(fixture.component.read_current().await, Ok(actual) if actual.is_none()));
    assert!(matches!(
        fixture.component.materialize().await,
        Err(RuntimeConfigError::MissingConfiguration)
    ));
}

#[tokio::test]
async fn replacement_survives_component_rebuild() {
    let fixture = Fixture::new().await;
    fixture.persist(1, "https://first.example.test").await;
    fixture.persist(1, "https://second.example.test:8443").await;

    let rebuilt = RuntimeConfigComponent::new(fixture.database.clone());
    assert_eq!(
        rebuilt
            .materialize()
            .await
            .unwrap_or_else(|error| panic!("rebuilt materialization failed: {error}")),
        "https://second.example.test:8443"
    );
}

#[tokio::test]
async fn invalid_persisted_fact_fails_closed() {
    let fixture = Fixture::new().await;
    fixture.persist(1, "http://judge.example.test").await;
    assert!(matches!(
        fixture.component.materialize().await,
        Err(RuntimeConfigError::InvalidPersistedFacts { .. })
    ));
    assert!(matches!(
        fixture.component.read_current().await,
        Err(RuntimeConfigError::InvalidPersistedFacts { .. })
    ));
}

struct Fixture {
    path: PathBuf,
    database: Database,
    component: RuntimeConfigComponent,
}

impl Fixture {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "natsume-runtime-component-test-{}.sqlite3",
            Uuid::now_v7()
        ));
        let database = Database::connect_and_migrate(&DatabaseConfig::new(&path, true))
            .await
            .unwrap_or_else(|error| panic!("Runtime Config test database failed: {error:?}"));
        let component = RuntimeConfigComponent::new(database.clone());
        Self {
            path,
            database,
            component,
        }
    }

    async fn materialize(&self) -> String {
        self.component
            .materialize()
            .await
            .unwrap_or_else(|error| panic!("Runtime Config materialization failed: {error}"))
    }

    async fn persist(&self, singleton: i32, origin: &'static str) {
        self.database
            .write(move |transaction| {
                diesel::replace_into(runtime_config::table)
                    .values((
                        runtime_config::singleton.eq(singleton),
                        runtime_config::domjudge_origin.eq(origin),
                    ))
                    .execute(transaction.connection())
                    .map_err(PersistenceError::from)?;
                Ok::<(), PersistenceError>(())
            })
            .await
            .unwrap_or_else(|error| panic!("persisted Runtime Config fixture failed: {error:?}"));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn incident_board(
    runtime: &RuntimeConfigComponent,
) -> natsume_workstation_protocol::generated::IncidentBoard {
    runtime
        .workstation(None)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
        .incidents
}

#[tokio::test]
async fn workstation_does_not_decode_incidents_or_updates_outside_the_board()
-> Result<(), crate::test_error::TestError> {
    use crate::diesel_schema::{
        workstation_incident_updates as updates, workstation_incidents as incidents,
    };
    use diesel::QueryDsl as _;
    use natsume_workstation_protocol::incident::{MAX_RESOLVED, MAX_UPDATES};

    let fixture = Fixture::new().await;
    fixture.persist(1, "https://judge.example.test").await;
    let revision = fixture
        .database
        .write(|tx| {
            let mut revision = 0_i64;
            for index in 0..=MAX_RESOLVED {
                let id = Uuid::now_v7().to_string();
                diesel::insert_into(incidents::table)
                    .values((
                        incidents::incident_id.eq(&id),
                        incidents::title.eq("Incident"),
                    ))
                    .execute(tx.connection())?;
                for step in 0..=MAX_UPDATES {
                    revision += 1;
                    let status = if step == MAX_UPDATES {
                        "resolved"
                    } else {
                        "monitoring"
                    };
                    // Noncanonical messages are confined to the oldest incident or update.
                    let message = if index == 0 || step == 0 {
                        " invalid"
                    } else {
                        "Progress"
                    };
                    diesel::insert_into(updates::table)
                        .values((
                            updates::incident_id.eq(&id),
                            updates::revision.eq(revision),
                            updates::status.eq(status),
                            updates::message.eq(message),
                            updates::created_at_unix_ms.eq(revision),
                        ))
                        .execute(tx.connection())?;
                }
            }
            Ok::<_, PersistenceError>(revision)
        })
        .await?;
    let runtime = &fixture.component;
    // A bad visible update must fail the rebuild without caching the failure.
    let set_latest = |message: &'static str| {
        fixture.database.write(move |tx| {
            diesel::update(updates::table.find(revision))
                .set(updates::message.eq(message))
                .execute(tx.connection())
                .map_err(PersistenceError::from)
        })
    };
    set_latest(" invalid").await?;
    assert!(matches!(
        runtime.workstation(None).await,
        Err(RuntimeConfigError::InvalidPersistedFacts { .. })
    ));
    set_latest("Progress").await?;
    let board = incident_board(runtime).await;
    assert_eq!(board.incidents.len(), MAX_RESOLVED);
    assert!(
        board
            .incidents
            .iter()
            .all(|item| item.updates.len() == MAX_UPDATES)
    );
    assert!(
        matches!(runtime.incidents().await, Err(super::incident::IncidentError::Persistence { source }) if source.is_invalid_data())
    );
    Ok(())
}

#[tokio::test]
async fn a_slow_incident_rebuild_cannot_block_or_replace_a_newer_board()
-> Result<(), crate::test_error::TestError> {
    use super::incident::{CreateIncidentRequest, IncidentStatus, Publication};
    use diesel::{Connection as _, connection::InstrumentationEvent};
    use std::{sync::Arc, time::Duration};
    use tokio::time::timeout;

    let fixture = Fixture::new().await;
    fixture.persist(1, "https://judge.example.test").await;
    let runtime = &fixture.component;
    let publish = |revision| {
        runtime.publish_incident(Publication::Create(CreateIncidentRequest {
            revision,
            title: "Incident".into(),
            status: IncidentStatus::Investigating,
            message: "Investigating".into(),
        }))
    };
    assert!(publish(0).await.is_ok());
    let database = fixture.database.clone();
    let cache = Arc::clone(&runtime.incidents);
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let older = tokio::spawn(async move {
        database
            .read(move |tx| {
                let mut started = Some(started);
                tx.connection()
                    .set_instrumentation(move |event: InstrumentationEvent<'_>| {
                        if let InstrumentationEvent::StartQuery { query, .. } = event
                            && query.to_string().contains("workstation_incidents")
                            && let Some(started) = started.take()
                        {
                            let _ = started.send(());
                            assert!(resume.recv_timeout(Duration::from_secs(10)).is_ok());
                        }
                    });
                super::incident::db::board(tx, &cache)
            })
            .await
    });
    let bound = Duration::from_secs(3);
    timeout(bound, entered).await??;
    assert!(runtime.incidents.try_lock().is_ok());
    assert!(timeout(bound, publish(1)).await?.is_ok());
    let latest = timeout(bound, incident_board(runtime)).await?;
    assert_eq!(latest.revision, 2);
    assert!(release.send(()).is_ok());
    assert!(matches!(timeout(bound, older).await??, Ok(board) if board.revision == 1));

    // A cache hit for revision 2 must not read incident content again.
    for mut connection in fixture.database.test_exhaust_pool() {
        connection.set_instrumentation(|event: InstrumentationEvent<'_>| {
            if let InstrumentationEvent::StartQuery { query, .. } = event {
                assert!(!query.to_string().contains("workstation_incidents"));
            }
        });
    }
    assert_eq!(timeout(bound, incident_board(runtime)).await?, latest);
    Ok(())
}

#[tokio::test]
async fn poisoned_incident_cache_is_an_internal_failure() -> Result<(), crate::test_error::TestError>
{
    let fixture = Fixture::new().await;
    fixture.persist(1, "https://judge.example.test").await;
    let cache = std::sync::Arc::clone(&fixture.component.incidents);
    let poison = tokio::task::spawn_blocking(move || {
        if let Ok(_guard) = cache.lock() {
            panic!("poison incident cache");
        }
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), poison)
            .await?
            .is_err_and(|error| error.is_panic())
    );
    let error = fixture.component.workstation(None).await.err().ok_or(
        crate::test_error::TestError::missing("incident cache failure"),
    )?;
    assert!(matches!(error, RuntimeConfigError::IncidentCachePoisoned));
    Ok(())
}

#[tokio::test]
async fn incident_publications_are_atomic_and_fleet_history_is_bounded() {
    use super::incident::{
        CreateIncidentRequest, IncidentError, IncidentStatus, PostIncidentUpdateRequest,
        Publication,
    };
    use natsume_workstation_protocol::incident::{
        MAX_ACTIVE, MAX_RESOLVED, MAX_UPDATES, MESSAGE_BYTES, TITLE_BYTES,
    };
    let fixture = Fixture::new().await;
    fixture.persist(1, "https://judge.example.test").await;
    let runtime = &fixture.component;
    let create = |revision| {
        runtime.publish_incident(Publication::Create(CreateIncidentRequest {
            revision,
            title: "x".repeat(TITLE_BYTES),
            status: IncidentStatus::Investigating,
            message: "a".repeat(MESSAGE_BYTES),
        }))
    };
    let update = |id, revision, status| {
        runtime.publish_incident(Publication::Update(
            id,
            PostIncidentUpdateRequest {
                revision,
                status,
                message: "b".repeat(MESSAGE_BYTES),
            },
        ))
    };
    let (left, right) = tokio::join!(create(0), create(0));
    let mut first = match (left, right) {
        (Ok(id), Err(IncidentError::Conflict)) | (Err(IncidentError::Conflict), Ok(id)) => id,
        other => panic!("expected one concurrent publication: {other:?}"),
    };
    let mut revision = 1;
    for _ in 0..=MAX_RESOLVED {
        for _ in 0..MAX_UPDATES {
            assert!(
                update(first, revision, IncidentStatus::Monitoring)
                    .await
                    .is_ok()
            );
            revision += 1;
        }
        assert!(
            update(first, revision, IncidentStatus::Resolved)
                .await
                .is_ok()
        );
        revision += 1;
        first = create(revision)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        revision += 1;
    }
    for _ in 1..MAX_ACTIVE {
        assert!(create(revision).await.is_ok());
        revision += 1;
    }
    assert!(matches!(create(revision).await, Err(IncidentError::Limit)));
    let board = incident_board(runtime).await;
    assert_eq!(board.revision, revision);
    assert_eq!(board.incidents.len(), MAX_ACTIVE + MAX_RESOLVED);
    assert!(
        board
            .incidents
            .iter()
            .skip(MAX_ACTIVE)
            .all(|item| item.updates.len() == MAX_UPDATES && item.updates[0].status == "resolved")
    );
    assert!(
        update(first, revision, IncidentStatus::Resolved)
            .await
            .is_ok()
    );
    assert!(create(revision + 1).await.is_ok());
    let rebuilt = RuntimeConfigComponent::new(fixture.database.clone());
    let persisted = incident_board(&rebuilt).await;
    assert_eq!(persisted.revision, revision + 2);
    assert_eq!(persisted, incident_board(runtime).await);
    let (full, _) = rebuilt
        .incidents()
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(full.incidents.len(), MAX_ACTIVE + MAX_RESOLVED + 2);
    assert_eq!(
        full.incidents.last().map(|i| i.updates.len()),
        Some(MAX_UPDATES + 2)
    );
}
