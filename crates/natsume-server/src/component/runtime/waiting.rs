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
    #[serde(default)]
    pub(crate) photo_rotation_enabled: bool,
}

impl WorkstationWaiting {
    pub(super) fn valid_text(&self) -> bool {
        [
            (&self.contest_name, 128),
            (&self.announcement_zh, 500),
            (&self.announcement_en, 500),
        ]
        .into_iter()
        .all(|(text, limit)| !text.chars().any(char::is_control) && text.chars().count() <= limit)
    }
}

#[derive(Debug, serde::Serialize, specta::Type)]
pub(crate) struct WorkstationWaitingStatus {
    #[serde(flatten)]
    pub(crate) settings: WorkstationWaiting,
    #[specta(type = specta_typescript::Number)]
    pub(crate) photo_count: i64,
    #[specta(type = specta_typescript::Number)]
    pub(crate) team_count: i64,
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
    pub(crate) async fn waiting(&self) -> Result<WorkstationWaitingStatus, WaitingError> {
        self.database
            .read(|tx| {
                let (settings, _) = db::read_waiting(tx)?;
                db::status(tx, settings)
            })
            .await
            .map_err(|error| WaitingError::from(error.into_error()))
    }

    pub(crate) async fn replace_waiting(
        &self,
        mut next: WorkstationWaiting,
    ) -> Result<(WorkstationWaitingStatus, bool), WaitingError> {
        if !next.valid_text() {
            return Err(WaitingError::Invalid);
        }
        for text in [
            &mut next.contest_name,
            &mut next.announcement_zh,
            &mut next.announcement_en,
        ] {
            *text = text.trim().to_owned();
        }
        self.database
            .write(move |tx| {
                let (current, epoch) = db::read_waiting(tx)?;
                if current.revision != next.revision {
                    return Err(WaitingError::Conflict);
                }
                if current == next {
                    return Ok((db::status(tx, current)?, false));
                }
                next.revision = next.revision.checked_add(1).ok_or(WaitingError::Invalid)?;
                let epoch = if current.contest_name == next.contest_name
                    && current.announcement_zh == next.announcement_zh
                    && current.announcement_en == next.announcement_en
                {
                    epoch
                } else {
                    super::unix_ms()
                };
                db::save_waiting(tx, &next, epoch)?;
                Ok((db::status(tx, next)?, true))
            })
            .await
            .map_err(TransactionError::into_error)
    }
}
