use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};

use crate::{
    component::device::DeviceId,
    db::{PersistenceError, Transaction},
    diesel_schema::device_session_targets,
};

pub(in crate::component::session) fn find_target(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<(String, Option<i64>)>, PersistenceError> {
    device_session_targets::table
        .select((
            device_session_targets::foreground_target,
            device_session_targets::terminate_epoch,
        ))
        .filter(device_session_targets::device_id.eq(device_id.as_text()))
        .first::<(String, Option<i64>)>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)
}

pub(in crate::component::session) fn list_targets(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<(String, String, Option<i64>)>, PersistenceError> {
    device_session_targets::table
        .select((
            device_session_targets::device_id,
            device_session_targets::foreground_target,
            device_session_targets::terminate_epoch,
        ))
        .load(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::session) fn insert_default_target(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<usize, PersistenceError> {
    diesel::insert_into(device_session_targets::table)
        .values((
            device_session_targets::device_id.eq(device_id.as_text()),
            device_session_targets::foreground_target.eq("waiting"),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::session) fn update_foreground_target(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    foreground_target: &str,
) -> Result<usize, PersistenceError> {
    use crate::diesel_schema::workstation_foregrounds as revisions;
    let changed = diesel::update(
        device_session_targets::table
            .filter(device_session_targets::device_id.eq(device_id.as_text())),
    )
    .set(device_session_targets::foreground_target.eq(foreground_target))
    .execute(transaction.connection())
    .map_err(PersistenceError::from)?;
    if changed == 1 {
        let count = diesel::insert_into(revisions::table)
            .values((
                revisions::device_id.eq(device_id.as_text()),
                revisions::revision.eq(1_i64),
            ))
            .on_conflict(revisions::device_id)
            .do_update()
            .set(revisions::revision.eq(revisions::revision + 1_i64))
            .execute(transaction.connection())
            .map_err(PersistenceError::from)?;
        if count != 1 {
            return Err(PersistenceError::unexpected_row_count(1, count));
        }
    }
    Ok(changed)
}

pub(in crate::component::session) fn update_terminate_epoch(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    terminate_epoch: i64,
) -> Result<usize, PersistenceError> {
    if terminate_epoch < 1 {
        return Err(PersistenceError::invalid("persisted value"));
    }
    diesel::update(
        device_session_targets::table
            .filter(device_session_targets::device_id.eq(device_id.as_text())),
    )
    .set(device_session_targets::terminate_epoch.eq(Some(terminate_epoch)))
    .execute(transaction.connection())
    .map_err(PersistenceError::from)
}
