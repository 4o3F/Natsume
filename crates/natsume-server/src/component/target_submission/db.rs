use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};

use crate::{
    db::{PersistenceError, Transaction},
    diesel_schema::target_submission_receipts as receipts,
};

pub(super) fn find(
    transaction: &mut Transaction<'_>,
    id: &str,
) -> Result<Option<(String, String, String)>, PersistenceError> {
    receipts::table
        .filter(receipts::operation_id.eq(id))
        .select((
            receipts::operator_id,
            receipts::request_json,
            receipts::results_json,
        ))
        .first(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)
}

pub(super) fn insert(
    transaction: &mut Transaction<'_>,
    id: &str,
    owner: &str,
    request: &str,
    results: &str,
) -> Result<(), PersistenceError> {
    let changed = diesel::insert_into(receipts::table)
        .values((
            receipts::operation_id.eq(id),
            receipts::operator_id.eq(owner),
            receipts::request_json.eq(request),
            receipts::results_json.eq(results),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)?;
    if changed != 1 {
        return Err(PersistenceError::unexpected_row_count(1, changed));
    }
    Ok(())
}

use super::{BatchAction, BatchSummary};
use crate::diesel_schema::{
    device_home_targets as homes, device_power_targets as powers,
    device_session_targets as sessions, workstation_batches as batches,
    workstation_foregrounds as fg,
};
use diesel::JoinOnDsl as _;
use std::collections::BTreeMap;

pub(super) fn versions(
    tx: &mut Transaction<'_>,
    action: BatchAction,
    ids: &[String],
) -> Result<BTreeMap<String, i64>, PersistenceError> {
    let mut values = BTreeMap::new();
    for chunk in ids.chunks(500) {
        let rows: Vec<(String, Option<i64>)> = match action {
            BatchAction::Waiting | BatchAction::Contest => sessions::table
                .left_join(fg::table.on(fg::device_id.eq(sessions::device_id)))
                .filter(sessions::device_id.eq_any(chunk))
                .select((
                    sessions::device_id,
                    diesel::NullableExpressionMethods::nullable(fg::revision),
                ))
                .load(tx.connection()),
            BatchAction::ResetHome => homes::table
                .filter(homes::device_id.eq_any(chunk))
                .select((homes::device_id, homes::reset_epoch))
                .load(tx.connection()),
            BatchAction::TerminateSession => sessions::table
                .filter(sessions::device_id.eq_any(chunk))
                .select((sessions::device_id, sessions::terminate_epoch))
                .load(tx.connection()),
            BatchAction::PowerOff => powers::table
                .filter(powers::device_id.eq_any(chunk))
                .select((powers::device_id, powers::shutdown_epoch))
                .load(tx.connection()),
        }
        .map_err(PersistenceError::from)?;
        for (id, version) in rows {
            let version = match (action, version) {
                (_, Some(n)) if n > 0 => n,
                (BatchAction::Waiting | BatchAction::Contest, None) => 0,
                _ => return Err(PersistenceError::invalid("batch target revision")),
            };
            values.insert(id, version);
        }
    }
    Ok(values)
}

pub(super) fn save_batch(
    tx: &mut Transaction<'_>,
    owner: &str,
    summary: &BatchSummary,
    versions: &str,
) -> Result<(), PersistenceError> {
    let count = diesel::insert_into(batches::table)
        .values((
            batches::operation_id.eq(&summary.operation_id),
            batches::operator_id.eq(owner),
            batches::submitted_at_unix_ms.eq(summary.submitted_at_unix_ms),
            batches::action.eq(summary.action.name()),
            batches::expires_at_unix_ms.eq(summary.expires_at_unix_ms),
            batches::versions_json.eq(versions),
        ))
        .execute(tx.connection())
        .map_err(PersistenceError::from)?;
    if count != 1 {
        return Err(PersistenceError::unexpected_row_count(1, count));
    }
    Ok(())
}
pub(super) fn recent(
    tx: &mut Transaction<'_>,
    owner: &str,
) -> Result<Vec<BatchSummary>, PersistenceError> {
    batches::table
        .filter(batches::operator_id.eq(owner))
        .order((
            batches::submitted_at_unix_ms.desc(),
            batches::operation_id.desc(),
        ))
        .limit(50)
        .select((
            batches::operation_id,
            batches::action,
            batches::submitted_at_unix_ms,
            batches::expires_at_unix_ms,
        ))
        .load::<(String, String, i64, Option<i64>)>(tx.connection())
        .map_err(PersistenceError::from)?
        .into_iter()
        .map(
            |(operation_id, action, submitted_at_unix_ms, expires_at_unix_ms)| {
                Ok(BatchSummary {
                    operation_id,
                    action: BatchAction::parse(&action)?,
                    submitted_at_unix_ms,
                    expires_at_unix_ms,
                })
            },
        )
        .collect()
}
pub(super) fn batch(
    tx: &mut Transaction<'_>,
    owner: &str,
    id: &str,
) -> Result<Option<(BatchSummary, String)>, PersistenceError> {
    let row = batches::table
        .find(id)
        .filter(batches::operator_id.eq(owner))
        .select((
            batches::action,
            batches::submitted_at_unix_ms,
            batches::expires_at_unix_ms,
            batches::versions_json,
        ))
        .first::<(String, i64, Option<i64>, String)>(tx.connection())
        .optional()
        .map_err(PersistenceError::from)?;
    row.map(|(action, submitted_at_unix_ms, expires_at_unix_ms, json)| {
        Ok((
            BatchSummary {
                operation_id: id.to_owned(),
                action: BatchAction::parse(&action)?,
                submitted_at_unix_ms,
                expires_at_unix_ms,
            },
            json,
        ))
    })
    .transpose()
}
