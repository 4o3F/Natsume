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
            // Read the full SQLite integer before checking for 0 or 1.
            waiting::photo_rotation_enabled.cast::<diesel::sql_types::BigInt>(),
            waiting::announcement_epoch_ms,
        ))
        .first::<(i64, String, String, String, i64, i64)>(tx.connection())
        .optional()?;
    let Some((revision, contest_name, announcement_zh, announcement_en, enabled, epoch)) = row
    else {
        return Ok(Default::default());
    };
    let settings = WorkstationWaiting {
        revision,
        contest_name,
        announcement_zh,
        announcement_en,
        photo_rotation_enabled: match enabled {
            0 => false,
            1 => true,
            _ => return Err(PersistenceError::invalid("waiting photo rotation flag")),
        },
    };
    if !settings.valid_text()
        || settings.contest_name.trim() != settings.contest_name
        || settings.announcement_zh.trim() != settings.announcement_zh
        || settings.announcement_en.trim() != settings.announcement_en
    {
        return Err(PersistenceError::invalid("waiting screen text"));
    }
    Ok((settings, epoch))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::{Database, DatabaseConfig},
        test_error::TestError,
    };

    async fn fixture() -> Result<(tempfile::TempDir, Database), TestError> {
        let dir = tempfile::tempdir()?;
        let database = Database::connect_and_migrate(&DatabaseConfig::new(
            dir.path().join("waiting.db"),
            true,
        ))
        .await?;
        Ok((dir, database))
    }

    #[tokio::test]
    async fn waiting_round_trips_trimmed_unicode_and_both_rotation_values() -> Result<(), TestError>
    {
        let (_dir, database) = fixture().await?;
        let component = crate::component::runtime::RuntimeConfigComponent::new(database.clone());
        let (mut current, _) = database.read(read_waiting).await?;
        assert_eq!(current, WorkstationWaiting::default());
        for enabled in [true, false] {
            current.contest_name = format!(" {} ", "赛".repeat(126));
            current.announcement_zh = "字".repeat(500);
            current.announcement_en = " test ".into();
            current.photo_rotation_enabled = enabled;
            let saved = component.replace_waiting(current).await;
            assert!(matches!(saved, Ok((_, true))), "{saved:?}");
            (current, _) = database.read(read_waiting).await?;
            assert_eq!(current.contest_name, "赛".repeat(126));
            assert_eq!(current.announcement_zh, "字".repeat(500));
            assert_eq!(current.announcement_en, "test");
            assert_eq!(current.photo_rotation_enabled, enabled);
        }
        Ok(())
    }

    #[tokio::test]
    async fn waiting_rejects_invalid_persisted_text() -> Result<(), TestError> {
        let (_dir, database) = fixture().await?;
        database
            .write(|tx| {
                for (name, zh, en) in [
                    ("赛".repeat(129), String::new(), String::new()),
                    (String::new(), "中".repeat(501), String::new()),
                    (String::new(), String::new(), "x".repeat(501)),
                    ("contest".into(), "公告\n内容".into(), String::new()),
                    (" padded ".into(), String::new(), String::new()),
                ] {
                    let settings = WorkstationWaiting {
                        revision: 1,
                        contest_name: name,
                        announcement_zh: zh,
                        announcement_en: en,
                        photo_rotation_enabled: false,
                    };
                    save_waiting(tx, &settings, 1)?;
                    assert!(read_waiting(tx).is_err_and(|error| error.is_invalid_data()));
                }
                Ok::<_, PersistenceError>(())
            })
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn waiting_rejects_corrupt_rotation_flag() -> Result<(), TestError> {
        use diesel::{
            connection::SimpleConnection as _,
            expression::IntoSql as _,
            sql_types::{BigInt, Integer},
        };
        let (_dir, database) = fixture().await?;
        database
            .write(|tx| {
                let settings = WorkstationWaiting {
                    revision: 1,
                    ..WorkstationWaiting::default()
                };
                save_waiting(tx, &settings, 1)?;
                // Simulate corruption that ordinary writes cannot introduce.
                tx.connection()
                    .batch_execute("PRAGMA ignore_check_constraints = ON")?;
                let truncated_to_zero = 1_i64 << 32;
                for flag in [2, truncated_to_zero, truncated_to_zero + 1] {
                    diesel::update(waiting::table.find(1))
                        .set(
                            waiting::photo_rotation_enabled
                                .eq(flag.into_sql::<BigInt>().fallible_cast::<Integer>()),
                        )
                        .execute(tx.connection())?;
                    assert!(
                        read_waiting(tx).is_err_and(|error| error.is_invalid_data()),
                        "flag = {flag}"
                    );
                }
                tx.connection()
                    .batch_execute("PRAGMA ignore_check_constraints = OFF")?;
                Ok::<_, PersistenceError>(())
            })
            .await?;
        Ok(())
    }
}
