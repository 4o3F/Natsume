use super::{BatchReport, ReplacementReport};
use crate::{
    db::{PersistenceError, Transaction},
    diesel_schema::{
        devices, workstation_batches as batches, workstation_replacements as replacements,
    },
};
use diesel::{ExpressionMethods, QueryDsl, RunQueryDsl};

type ReportRows = (Vec<String>, Vec<ReplacementReport>, i64, Vec<BatchReport>);

pub(super) fn read(
    tx: &mut Transaction<'_>,
    from: i64,
    to: i64,
) -> Result<ReportRows, PersistenceError> {
    let ids = devices::table
        .select(devices::device_id)
        .order(devices::device_id)
        .load::<String>(tx.connection())?;
    let replacement_rows = replacements::table
        .filter(replacements::replaced_at_unix_ms.ge(from))
        .filter(replacements::replaced_at_unix_ms.le(to))
        .order((
            replacements::replaced_at_unix_ms,
            replacements::previous_binding_id,
        ))
        .select((
            replacements::original_device_id,
            replacements::replacement_device_id,
            replacements::replaced_at_unix_ms,
        ))
        .load::<(String, String, Option<i64>)>(tx.connection())?;
    let replacement_rows = replacement_rows
        .into_iter()
        .map(|(original_device_id, replacement_device_id, at)| {
            Ok(ReplacementReport {
                original_device_id,
                replacement_device_id,
                replaced_at_unix_ms: at
                    .ok_or_else(|| PersistenceError::invalid("replacement timestamp"))?,
            })
        })
        .collect::<Result<Vec<_>, PersistenceError>>()?;
    let unknown = replacements::table
        .filter(replacements::replaced_at_unix_ms.is_null())
        .count()
        .get_result::<i64>(tx.connection())?;
    let batch_rows = batches::table
        .filter(batches::submitted_at_unix_ms.ge(from))
        .filter(batches::submitted_at_unix_ms.le(to))
        .order((batches::submitted_at_unix_ms, batches::operation_id))
        .select((
            batches::operation_id,
            batches::action,
            batches::submitted_at_unix_ms,
        ))
        .load::<(String, String, i64)>(tx.connection())?
        .into_iter()
        .map(|(operation_id, action, submitted_at_unix_ms)| BatchReport {
            operation_id,
            action,
            submitted_at_unix_ms,
            completed_at_unix_ms: None,
        })
        .collect();
    Ok((ids, replacement_rows, unknown, batch_rows))
}
