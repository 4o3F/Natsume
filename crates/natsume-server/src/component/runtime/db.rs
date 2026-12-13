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
) -> Result<(WorkstationWaiting, i64), PersistenceError> {
    use diesel::OptionalExtension as _;
    let row = waiting::table
        .find(1)
        .select((
            waiting::revision,
            waiting::contest_name,
            waiting::announcement_zh,
            waiting::announcement_en,
            waiting::photo_rotation_enabled,
            waiting::announcement_epoch_ms,
        ))
        .first::<(i64, String, String, String, i32, i64)>(tx.connection())
        .optional()?;
    Ok(row
        .map(
            |(revision, contest_name, announcement_zh, announcement_en, enabled, epoch)| {
                (
                    WorkstationWaiting {
                        revision,
                        contest_name,
                        announcement_zh,
                        announcement_en,
                        photo_rotation_enabled: enabled != 0,
                    },
                    epoch,
                )
            },
        )
        .unwrap_or_default())
}

pub(super) fn save_waiting(
    tx: &mut Transaction<'_>,
    value: &WorkstationWaiting,
    epoch: i64,
) -> Result<(), PersistenceError> {
    let fields = (
        waiting::revision.eq(value.revision),
        waiting::contest_name.eq(&value.contest_name),
        waiting::announcement_zh.eq(&value.announcement_zh),
        waiting::announcement_en.eq(&value.announcement_en),
        waiting::photo_rotation_enabled.eq(i32::from(value.photo_rotation_enabled)),
        waiting::announcement_epoch_ms.eq(epoch),
    );
    diesel::insert_into(waiting::table)
        .values((waiting::singleton.eq(1), fields))
        .on_conflict(waiting::singleton)
        .do_update()
        .set(fields)
        .execute(tx.connection())?;
    Ok(())
}

pub(super) fn status(
    tx: &mut Transaction<'_>,
    settings: WorkstationWaiting,
) -> Result<super::WorkstationWaitingStatus, PersistenceError> {
    use crate::diesel_schema::{account_mappings, photo_submissions as photos, teams};
    use diesel::{JoinOnDsl as _, NullableExpressionMethods as _};
    let roster = teams::table
        .inner_join(account_mappings::table.on(teams::account_id.eq(account_mappings::account_id)));
    let team_count = roster.count().get_result(tx.connection())?;
    let photo_count = roster
        .inner_join(photos::table.on(photos::assigned_account_id.eq(teams::account_id.nullable())))
        .filter(photos::state.eq("active"))
        .count()
        .get_result(tx.connection())?;
    Ok(super::WorkstationWaitingStatus {
        settings,
        photo_count,
        team_count,
    })
}

pub(super) fn photo_digest(
    tx: &mut Transaction<'_>,
    account: &str,
) -> Result<Option<String>, PersistenceError> {
    use crate::diesel_schema::photo_submissions as photos;
    use diesel::OptionalExtension as _;
    Ok(photos::table
        .filter(photos::assigned_account_id.eq(account))
        .filter(photos::state.eq("active"))
        .select(photos::image_sha256)
        .first(tx.connection())
        .optional()?)
}
