use super::{
    DeviceComponent, DeviceSubmissionResult, ForegroundTarget, TargetAction,
    TargetSubmissionComponent, TargetSubmissionError, TargetSubmissionResult, db, decode_result,
};
use crate::db::{PersistenceError, Transaction, TransactionError};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BatchAction {
    Waiting,
    Contest,
    TerminateSession,
    ResetHome,
    PowerOff,
}

impl BatchAction {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Contest => "contest",
            Self::TerminateSession => "terminate_session",
            Self::ResetHome => "reset_home",
            Self::PowerOff => "power_off",
        }
    }
    pub(super) fn parse(value: &str) -> Result<Self, PersistenceError> {
        [
            Self::Waiting,
            Self::Contest,
            Self::TerminateSession,
            Self::ResetHome,
            Self::PowerOff,
        ]
        .into_iter()
        .find(|a| a.name() == value)
        .ok_or_else(|| PersistenceError::invalid("batch action"))
    }
}

#[derive(serde::Serialize, specta::Type)]
pub(crate) struct BatchSummary {
    pub(crate) operation_id: String,
    pub(crate) action: BatchAction,
    #[specta(type=specta_typescript::Number)]
    pub(crate) submitted_at_unix_ms: i64,
    #[specta(type=Option<specta_typescript::Number>)]
    pub(crate) expires_at_unix_ms: Option<i64>,
}

pub(crate) struct BatchDetail {
    pub(crate) summary: Option<BatchSummary>,
    pub(crate) result: TargetSubmissionResult,
    pub(crate) versions: BTreeMap<String, i64>,
    pub(crate) current: BTreeMap<String, i64>,
}

pub(super) fn record(
    tx: &mut Transaction<'_>,
    operation_id: &str,
    owner: &str,
    action: TargetAction,
    results: &[DeviceSubmissionResult],
) -> Result<(), TargetSubmissionError> {
    let (action, expires_at_unix_ms) = match action {
        TargetAction::SetForeground(ForegroundTarget::Waiting) => (BatchAction::Waiting, None),
        TargetAction::SetForeground(ForegroundTarget::Contest) => (BatchAction::Contest, None),
        TargetAction::TerminateSession => (BatchAction::TerminateSession, None),
        TargetAction::ResetHome => (BatchAction::ResetHome, None),
        TargetAction::PowerOff { expires_at_unix_ms } => {
            (BatchAction::PowerOff, Some(expires_at_unix_ms))
        }
    };
    let summary = BatchSummary {
        operation_id: operation_id.to_owned(),
        action,
        submitted_at_unix_ms: DeviceComponent::now_ms(tx)?,
        expires_at_unix_ms,
    };
    let ids: Vec<_> = results
        .iter()
        .filter(|r| r.rejection.is_none())
        .map(|r| r.device_id.as_text())
        .collect();
    let versions = db::versions(tx, action, &ids)?;
    if versions.len() != ids.len() {
        return Err(PersistenceError::invalid("missing batch target").into());
    }
    let json = serde_json::to_string(&versions).map_err(|source| PersistenceError::Json {
        field: "batch versions",
        source,
    })?;
    db::save_batch(tx, owner, &summary, &json)?;
    Ok(())
}

impl TargetSubmissionComponent {
    pub(crate) async fn recent(
        &self,
        owner: Uuid,
    ) -> Result<Vec<BatchSummary>, TargetSubmissionError> {
        self.database
            .read(move |tx| Ok(db::recent(tx, &owner.to_string())?))
            .await
            .map_err(TransactionError::into_error)
    }

    pub(crate) async fn history(
        &self,
        owner: Uuid,
        operation: Uuid,
    ) -> Result<Option<BatchDetail>, TargetSubmissionError> {
        self.database
            .read(move |tx| {
                let id = operation.to_string();
                let Some((operator, _, rows)) = db::find(tx, &id)? else {
                    return Ok(None);
                };
                if owner.to_string() != operator {
                    return Ok(None);
                }
                let result = decode_result(operation, &rows)?;
                let Some((summary, json)) = db::batch(tx, &operator, &id)? else {
                    return Ok(Some(BatchDetail {
                        summary: None,
                        result,
                        versions: BTreeMap::new(),
                        current: BTreeMap::new(),
                    }));
                };
                let versions: BTreeMap<String, i64> =
                    serde_json::from_str(&json).map_err(|source| PersistenceError::Json {
                        field: "batch versions",
                        source,
                    })?;
                let ids: Vec<_> = result
                    .results
                    .iter()
                    .filter(|r| r.rejection.is_none())
                    .map(|r| r.device_id.as_text())
                    .collect();
                if ids.len() != versions.len()
                    || ids.iter().any(|id| versions.get(id).is_none_or(|v| *v < 0))
                {
                    return Err(PersistenceError::invalid("batch versions").into());
                }
                let current = db::versions(tx, summary.action, &ids)?;
                Ok(Some(BatchDetail {
                    summary: Some(summary),
                    result,
                    versions,
                    current,
                }))
            })
            .await
            .map_err(TransactionError::into_error)
    }
}
