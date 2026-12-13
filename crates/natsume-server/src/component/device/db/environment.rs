use crate::{
    component::device::EnvironmentBaseline,
    db::{PersistenceError, Transaction},
    diesel_schema::workstation_environment as baseline,
};
use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};

pub(in crate::component::device) fn load(
    tx: &mut Transaction<'_>,
) -> Result<Option<EnvironmentBaseline>, PersistenceError> {
    baseline::table
        .find(1_i32)
        .select((
            baseline::source_device_id,
            baseline::saved_at_unix_ms,
            baseline::client_version,
            baseline::template_version,
        ))
        .first::<(String, i64, String, String)>(tx.connection())
        .optional()
        .map(|row| {
            row.map(
                |(source_device_id, saved_at_unix_ms, client_version, template_version)| {
                    EnvironmentBaseline {
                        source_device_id,
                        saved_at_unix_ms,
                        client_version,
                        template_version,
                    }
                },
            )
        })
        .map_err(PersistenceError::from)
}
pub(in crate::component::device) fn save(
    tx: &mut Transaction<'_>,
    value: &EnvironmentBaseline,
) -> Result<(), PersistenceError> {
    let fields = (
        baseline::source_device_id.eq(&value.source_device_id),
        baseline::saved_at_unix_ms.eq(value.saved_at_unix_ms),
        baseline::client_version.eq(&value.client_version),
        baseline::template_version.eq(&value.template_version),
    );
    let count = diesel::insert_into(baseline::table)
        .values((baseline::singleton.eq(1_i32), fields))
        .on_conflict(baseline::singleton)
        .do_update()
        .set(fields)
        .execute(tx.connection())
        .map_err(PersistenceError::from)?;
    if count != 1 {
        return Err(PersistenceError::unexpected_row_count(1, count));
    }
    Ok(())
}
