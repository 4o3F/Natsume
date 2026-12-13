//! Current Photo assignments and image metadata, filtered against the current roster.
use super::super::{PhotoRoster, delivery::PhotoRecord};
use super::{PersistenceError, ValueSnafu};
use crate::{db::Transaction, diesel_schema::photo_submissions as submissions};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use snafu::ResultExt as _;

pub(in crate::component::photo) fn current_photos(
    tx: &mut Transaction<'_>,
    roster: &PhotoRoster,
    limit: Option<i64>,
) -> Result<Vec<PhotoRecord>, PersistenceError> {
    read(tx, None, roster, limit)
}

pub(in crate::component::photo) fn current_photo(
    tx: &mut Transaction<'_>,
    roster: &PhotoRoster,
    account_id: &str,
) -> Result<Option<PhotoRecord>, PersistenceError> {
    Ok(read(tx, Some(account_id), roster, Some(1))?.pop())
}

fn read(
    tx: &mut Transaction<'_>,
    exact: Option<&str>,
    roster: &PhotoRoster,
    limit: Option<i64>,
) -> Result<Vec<PhotoRecord>, PersistenceError> {
    type Row = (Option<String>, String, String, i64, String, String, i64);
    let mut query = submissions::table
        .filter(submissions::state.eq(super::super::acceptance::SubmissionState::Active.as_str()))
        .filter(submissions::assigned_account_id.eq_any(roster.ids()))
        .select((
            submissions::assigned_account_id,
            submissions::source_id,
            submissions::submission_id,
            submissions::revision,
            submissions::image_sha256,
            submissions::image_format,
            submissions::image_bytes,
        ))
        .order(submissions::assigned_account_id)
        .into_boxed();
    if let Some(limit) = limit {
        query = query.limit(limit);
    }
    if let Some(exact) = exact {
        query = query.filter(submissions::assigned_account_id.eq(exact));
    }
    query
        .load::<Row>(tx.connection())?
        .into_iter()
        .map(|(id, source, submission, revision, hash, format, bytes)| {
            let account_id =
                id.ok_or_else(|| PersistenceError::invalid("Photo assigned identity"))?;
            let account = roster
                .account(&account_id)
                .ok_or_else(|| PersistenceError::invalid("Photo assigned identity"))?
                .to_owned();
            Ok(PhotoRecord {
                account_id,
                account,
                source_id: source.parse().context(ValueSnafu {
                    field: "Photo source",
                })?,
                submission_id: submission.parse().context(ValueSnafu {
                    field: "Photo submission",
                })?,
                revision,
                image_sha256: hash.parse().context(ValueSnafu {
                    field: "Photo hash",
                })?,
                image_format: super::parse_format(&format)?,
                image_bytes: u64::try_from(bytes)
                    .map_err(|_| PersistenceError::invalid("Photo image bytes"))?,
            })
        })
        .collect()
}

pub(in crate::component::photo) fn waiting_photo(
    tx: &mut Transaction<'_>,
    device: crate::component::device::DeviceId,
    session: uuid::Uuid,
    signature: &[u8],
) -> Result<Option<PhotoRecord>, PersistenceError> {
    use crate::diesel_schema::{
        account_mappings, accounts, device_bindings, devices, teams, workstation_waiting,
    };
    use diesel::{JoinOnDsl as _, OptionalExtension as _, dsl::exists};
    let enabled = workstation_waiting::table
        .find(1)
        .filter(workstation_waiting::photo_rotation_enabled.eq(1));
    let current = device_bindings::table
        .inner_join(devices::table)
        .inner_join(
            account_mappings::table.on(account_mappings::seat_id.eq(device_bindings::seat_id)),
        )
        .inner_join(accounts::table.on(account_mappings::account_id.eq(accounts::account_id)))
        .inner_join(teams::table.on(teams::account_id.eq(accounts::account_id)))
        .filter(devices::device_id.eq(device.as_text()))
        .filter(devices::state.eq("enabled"))
        .filter(exists(enabled));
    let Some((binding, account, username)) = current
        .select((
            device_bindings::binding_id,
            accounts::account_id,
            accounts::domjudge_username,
        ))
        .first::<(String, String, String)>(tx.connection())
        .optional()?
    else {
        return Ok(None);
    };
    let Some(key) = crate::component::device::DeviceComponent::current_control_key(tx, &device)?
    else {
        return Ok(None);
    };
    let roster = PhotoRoster::single(account.clone(), username);
    let Some(photo) = current_photo(tx, &roster, &account)? else {
        return Ok(None);
    };
    let request = natsume_workstation_protocol::WaitingPreview {
        session: session.as_bytes(),
        device: &device.as_text(),
        binding: &binding,
        account: &account,
        digest: photo.image_sha256.as_str(),
    };
    Ok(request.verifies(key.as_bytes(), signature).then_some(photo))
}
