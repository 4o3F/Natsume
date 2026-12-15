mod db;
pub(crate) mod incident;
mod waiting;

use std::sync::{Arc, Mutex};

use natsume_workstation_protocol::generated::IncidentBoard;
use snafu::Snafu;
use url::Url;
pub(crate) use waiting::{WaitingError, WorkstationWaiting, WorkstationWaitingStatus};

use crate::db::{Database, PersistenceError, Transaction, TransactionError};

pub(crate) fn unix_ms() -> i64 {
    i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000)
        .unwrap_or_default()
}

pub(crate) struct RuntimeConfigComponent {
    database: Database,
    incidents: Arc<Mutex<incident::db::BoardCache>>,
}

pub(crate) struct WorkstationConfig {
    pub(crate) origin: String,
    pub(crate) waiting: WorkstationWaiting,
    pub(crate) announcement_epoch_ms: i64,
    pub(crate) photo_digest: Option<String>,
    pub(crate) incidents: IncidentBoard,
}

impl RuntimeConfigComponent {
    pub(crate) fn new(database: Database) -> Self {
        Self {
            database,
            incidents: Arc::default(),
        }
    }

    /// Applies the validated deployment origin within the caller's transaction.
    pub(crate) fn apply_deployment_config(
        transaction: &mut Transaction<'_>,
        origin: &str,
    ) -> Result<(), RuntimeConfigError> {
        match db::read_all(transaction)?.as_slice() {
            [(1, current)] if current == origin => Ok(()),
            [] | [(1, _)] => db::upsert(transaction, origin).map_err(RuntimeConfigError::from),
            _ => Err(RuntimeConfigError::InvalidPersistedFacts {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            }),
        }
    }

    /// Reads the durable `DOMjudge` origin without requiring it to be configured.
    pub(crate) async fn read_current(&self) -> Result<Option<String>, RuntimeConfigError> {
        self.database
            .read(Self::origin)
            .await
            .map_err(TransactionError::into_error)
    }

    fn origin(transaction: &mut Transaction<'_>) -> Result<Option<String>, RuntimeConfigError> {
        let rows = db::read_all(transaction)?;
        match rows.as_slice() {
            [] => Ok(None),
            [(1, origin)] if is_canonical_https_origin(origin) => Ok(Some(origin.clone())),
            _ => Err(RuntimeConfigError::InvalidPersistedFacts {
                source: crate::db::PersistenceError::invalid("persisted facts"),
            }),
        }
    }

    pub(crate) async fn workstation(
        &self,
        account: Option<String>,
    ) -> Result<WorkstationConfig, RuntimeConfigError> {
        let cache = Arc::clone(&self.incidents);
        self.database
            .read(move |tx| {
                let origin = Self::origin(tx)?.ok_or(RuntimeConfigError::MissingConfiguration)?;
                let (settings, epoch) = db::read_waiting(tx)?;
                let digest = account
                    .filter(|_| settings.photo_rotation_enabled)
                    .map(|id| db::photo_digest(tx, &id))
                    .transpose()?
                    .flatten();
                Ok(WorkstationConfig {
                    origin,
                    waiting: settings,
                    announcement_epoch_ms: epoch,
                    photo_digest: digest,
                    incidents: incident::db::board(tx, &cache)?,
                })
            })
            .await
            .map_err(TransactionError::into_error)
    }

    #[cfg(test)]
    pub(crate) async fn materialize(&self) -> Result<String, RuntimeConfigError> {
        self.workstation(None).await.map(|config| config.origin)
    }
}

pub(crate) fn is_canonical_https_origin(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host().is_some()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.origin().ascii_serialization() == value
}

#[derive(Debug, Snafu)]
pub(crate) enum RuntimeConfigError {
    #[snafu(display("Runtime Config has not been configured"))]
    MissingConfiguration,
    #[snafu(display("workstation incident cache is poisoned"))]
    IncidentCachePoisoned,
    #[snafu(display("persisted Runtime Config facts are invalid"))]
    InvalidPersistedFacts { source: PersistenceError },
    #[snafu(display("Runtime Config persistence failed"))]
    PersistenceFailed { source: PersistenceError },
}

impl RuntimeConfigError {
    pub(crate) fn is_transient(&self) -> bool {
        matches!(self, Self::PersistenceFailed { source } if source.is_transient())
    }
}

impl From<PersistenceError> for RuntimeConfigError {
    fn from(source: PersistenceError) -> Self {
        match source {
            source if source.is_invalid_data() => Self::InvalidPersistedFacts { source },
            source => Self::PersistenceFailed { source },
        }
    }
}

#[cfg(test)]
mod tests;
