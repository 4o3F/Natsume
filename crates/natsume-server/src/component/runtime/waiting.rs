use super::{RuntimeConfigComponent, db};
use crate::db::{PersistenceError, TransactionError};

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkstationWaiting {
    #[specta(type = specta_typescript::Number)]
    pub(super) revision: i64,
    pub(crate) contest_name: String,
    pub(crate) announcement_zh: String,
    pub(crate) announcement_en: String,
}

#[derive(Debug, snafu::Snafu)]
pub(crate) enum WaitingError {
    #[snafu(display("Invalid waiting screen text"))]
    Invalid,
    #[snafu(display("Waiting screen revision changed"))]
    Conflict,
    #[snafu(display("Waiting screen persistence failed"))]
    Persistence { source: PersistenceError },
}

impl From<PersistenceError> for WaitingError {
    fn from(source: PersistenceError) -> Self {
        Self::Persistence { source }
    }
}

impl RuntimeConfigComponent {
    pub(crate) async fn waiting(&self) -> Result<WorkstationWaiting, WaitingError> {
        self.database
            .read(db::read_waiting)
            .await
            .map_err(|error| WaitingError::from(error.into_error()))
    }

    pub(crate) async fn replace_waiting(
        &self,
        mut next: WorkstationWaiting,
    ) -> Result<(WorkstationWaiting, bool), WaitingError> {
        for (text, limit) in [
            (&mut next.contest_name, 128),
            (&mut next.announcement_zh, 500),
            (&mut next.announcement_en, 500),
        ] {
            if text.chars().any(char::is_control) || text.chars().count() > limit {
                return Err(WaitingError::Invalid);
            }
            *text = text.trim().to_owned();
        }
        self.database
            .write(move |tx| {
                let current = db::read_waiting(tx)?;
                if current.revision != next.revision {
                    return Err(WaitingError::Conflict);
                }
                if current == next {
                    return Ok((current, false));
                }
                next.revision = next.revision.checked_add(1).ok_or(WaitingError::Invalid)?;
                db::save_waiting(tx, &next)?;
                Ok((next, true))
            })
            .await
            .map_err(TransactionError::into_error)
    }
}
