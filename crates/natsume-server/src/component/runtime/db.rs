use diesel::{ExpressionMethods, QueryDsl, RunQueryDsl};

use super::WorkstationWaiting;
use crate::{
    db::{PersistenceError, Transaction},
    diesel_schema::{runtime_config, workstation_waiting as waiting},
};

pub(in crate::component::runtime) fn upsert(
    transaction: &mut Transaction<'_>,
    origin: &str,
) -> Result<(), PersistenceError> {
    diesel::insert_into(runtime_config::table)
        .values((
            runtime_config::singleton.eq(1),
            runtime_config::domjudge_origin.eq(origin),
        ))
        .on_conflict(runtime_config::singleton)
        .do_update()
        .set(runtime_config::domjudge_origin.eq(origin))
        .execute(transaction.connection())
        .map(|_| ())
        .map_err(PersistenceError::from)
}

pub(in crate::component::runtime) fn read_all(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<(i32, String)>, PersistenceError> {
    runtime_config::table
        .select((runtime_config::singleton, runtime_config::domjudge_origin))
        .load(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(super) fn read_waiting(
    tx: &mut Transaction<'_>,
) -> Result<WorkstationWaiting, PersistenceError> {
    use diesel::OptionalExtension as _;
    let row = waiting::table
        .find(1)
        .select((
            waiting::revision,
            waiting::contest_name,
            waiting::announcement_zh,
            waiting::announcement_en,
        ))
        .first::<(i64, String, String, String)>(tx.connection())
        .optional()?;
    Ok(row
        .map(
            |(revision, contest_name, announcement_zh, announcement_en)| WorkstationWaiting {
                revision,
                contest_name,
                announcement_zh,
                announcement_en,
            },
        )
        .unwrap_or_default())
}

pub(super) fn save_waiting(
    tx: &mut Transaction<'_>,
    value: &WorkstationWaiting,
) -> Result<(), PersistenceError> {
    let fields = (
        waiting::revision.eq(value.revision),
        waiting::contest_name.eq(&value.contest_name),
        waiting::announcement_zh.eq(&value.announcement_zh),
        waiting::announcement_en.eq(&value.announcement_en),
    );
    diesel::insert_into(waiting::table)
        .values((waiting::singleton.eq(1), fields))
        .on_conflict(waiting::singleton)
        .do_update()
        .set(fields)
        .execute(tx.connection())?;
    Ok(())
}
