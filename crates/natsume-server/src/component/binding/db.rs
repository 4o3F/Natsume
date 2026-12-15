use diesel::{
    BoolExpressionMethods, ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl, dsl::exists,
};
use uuid::{Uuid, Variant, Version};

use crate::{
    component::{contest::ContestComponent, device::DeviceId},
    db::{PersistenceError, Transaction},
    diesel_schema::{
        binding_negotiations, device_bindings, workstation_replacements as replacements,
        workstation_spares as spares,
    },
};

type PersistedNegotiation = (String, Option<i64>, Option<String>, Option<String>);

pub(in crate::component::binding) struct PersistedNegotiationRow {
    pub(in crate::component::binding) negotiation_id: Uuid,
    pub(in crate::component::binding) rejected_submission: Option<PersistedRejectedSubmissionRow>,
}

pub(in crate::component::binding) struct PersistedRejectedSubmissionRow {
    pub(in crate::component::binding) submission_epoch: i64,
    pub(in crate::component::binding) seat_code: String,
    pub(in crate::component::binding) evaluation_error_code: String,
}

pub(in crate::component::binding) struct PersistedSubmissionSeatRow {
    /// Canonical seat code read from the seat row, returned with a committed binding.
    pub(in crate::component::binding) seat_code: String,
    pub(in crate::component::binding) seat_id: Uuid,
    pub(in crate::component::binding) mapped: bool,
    pub(in crate::component::binding) occupied: bool,
}

pub(in crate::component::binding) struct PersistedBoundTargetRow {
    pub(in crate::component::binding) context: PersistedBoundContextRow,
    pub(in crate::component::binding) nonce: Vec<u8>,
    pub(in crate::component::binding) ciphertext: Vec<u8>,
    pub(in crate::component::binding) presentation: super::BindingPresentation,
}

pub(in crate::component::binding) struct PersistedBoundContextRow {
    pub(in crate::component::binding) binding_id: Uuid,
    pub(in crate::component::binding) account_id: Uuid,
    pub(in crate::component::binding) seat_code: String,
    pub(in crate::component::binding) domjudge_username: String,
    pub(in crate::component::binding) credential_revision: i64,
}

pub(in crate::component::binding) fn device_has_binding(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<bool, PersistenceError> {
    diesel::select(exists(
        device_bindings::table.filter(device_bindings::device_id.eq(device_id.as_text())),
    ))
    .get_result::<bool>(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn find_negotiation(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<PersistedNegotiationRow>, PersistenceError> {
    binding_negotiations::table
        .select((
            binding_negotiations::negotiation_id,
            binding_negotiations::submission_epoch,
            binding_negotiations::seat_code,
            binding_negotiations::evaluation_error_code,
        ))
        .filter(binding_negotiations::device_id.eq(device_id.as_text()))
        .first::<PersistedNegotiation>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .map(parse_negotiation)
        .transpose()
}

pub(in crate::component::binding) fn list_negotiations(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<(String, PersistedNegotiationRow)>, PersistenceError> {
    binding_negotiations::table
        .select((
            binding_negotiations::device_id,
            binding_negotiations::negotiation_id,
            binding_negotiations::submission_epoch,
            binding_negotiations::seat_code,
            binding_negotiations::evaluation_error_code,
        ))
        .load::<(String, String, Option<i64>, Option<String>, Option<String>)>(
            transaction.connection(),
        )
        .map_err(PersistenceError::from)?
        .into_iter()
        .map(
            |(device_id, negotiation_id, submission_epoch, seat_code, evaluation_error_code)| {
                parse_negotiation((
                    negotiation_id,
                    submission_epoch,
                    seat_code,
                    evaluation_error_code,
                ))
                .map(|row| (device_id, row))
            },
        )
        .collect()
}

pub(in crate::component::binding) fn insert_negotiation(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    negotiation_id: Uuid,
) -> Result<usize, PersistenceError> {
    require_uuid_v7(negotiation_id)?;
    diesel::insert_into(binding_negotiations::table)
        .values((
            binding_negotiations::device_id.eq(device_id.as_text()),
            binding_negotiations::negotiation_id.eq(negotiation_id.hyphenated().to_string()),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn store_evaluation(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    negotiation_id: Uuid,
    submission_epoch: i64,
    seat_code: &str,
    evaluation_error_code: &str,
) -> Result<usize, PersistenceError> {
    require_uuid_v7(negotiation_id)?;
    if submission_epoch < 1 {
        return Err(PersistenceError::invalid("persisted value"));
    }
    diesel::update(
        binding_negotiations::table
            .filter(binding_negotiations::device_id.eq(device_id.as_text()))
            .filter(
                binding_negotiations::negotiation_id.eq(negotiation_id.hyphenated().to_string()),
            )
            .filter(
                binding_negotiations::submission_epoch
                    .is_null()
                    .or(binding_negotiations::submission_epoch.lt(submission_epoch)),
            ),
    )
    .set((
        binding_negotiations::submission_epoch.eq(Some(submission_epoch)),
        binding_negotiations::seat_code.eq(Some(seat_code)),
        binding_negotiations::evaluation_error_code.eq(Some(evaluation_error_code)),
    ))
    .execute(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn find_submission_seat(
    transaction: &mut Transaction<'_>,
    seat_code: &str,
) -> Result<Option<PersistedSubmissionSeatRow>, PersistenceError> {
    let Some(seat) = ContestComponent::find_seat_by_code(transaction, seat_code)? else {
        return Ok(None);
    };
    let occupied = diesel::select(exists(
        device_bindings::table
            .filter(device_bindings::seat_id.eq(seat.seat_id.hyphenated().to_string())),
    ))
    .get_result::<bool>(transaction.connection())
    .map_err(PersistenceError::from)?;
    Ok(Some(PersistedSubmissionSeatRow {
        seat_code: seat.seat_code,
        seat_id: seat.seat_id,
        mapped: seat.mapped,
        occupied,
    }))
}

pub(in crate::component::binding) fn delete_negotiation(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    negotiation_id: Uuid,
) -> Result<usize, PersistenceError> {
    require_uuid_v7(negotiation_id)?;
    diesel::delete(
        binding_negotiations::table
            .filter(binding_negotiations::device_id.eq(device_id.as_text()))
            .filter(
                binding_negotiations::negotiation_id.eq(negotiation_id.hyphenated().to_string()),
            ),
    )
    .execute(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn insert_binding(
    transaction: &mut Transaction<'_>,
    binding_id: Uuid,
    device_id: &DeviceId,
    seat_id: Uuid,
) -> Result<usize, PersistenceError> {
    require_uuid_v7(binding_id)?;
    require_uuid_v7(seat_id)?;
    diesel::insert_into(device_bindings::table)
        .values((
            device_bindings::binding_id.eq(binding_id.hyphenated().to_string()),
            device_bindings::device_id.eq(device_id.as_text()),
            device_bindings::seat_id.eq(seat_id.hyphenated().to_string()),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn find_bound_seat_code(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<String>, PersistenceError> {
    let Some(seat_id) = device_bindings::table
        .select(device_bindings::seat_id)
        .filter(device_bindings::device_id.eq(device_id.as_text()))
        .first::<String>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
    else {
        return Ok(None);
    };
    ContestComponent::find_seat_code_by_id(transaction, &seat_id)
}

pub(in crate::component::binding) fn delete_binding(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<usize, PersistenceError> {
    diesel::delete(
        device_bindings::table.filter(device_bindings::device_id.eq(device_id.as_text())),
    )
    .execute(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(in crate::component::binding) fn find_bound_target(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<PersistedBoundTargetRow>, PersistenceError> {
    let Some(context) = find_bound_context(transaction, device_id)? else {
        return Ok(None);
    };
    let facts = ContestComponent::require_account_target_facts(transaction, context.account_id)?;
    let presentation = super::BindingPresentation {
        organization_id: facts.organization_id,
        team_name_zh: facts.team_name_zh,
        team_name_en: facts.team_name_en,
        school_name_zh: facts.school_name_zh,
        school_name_en: facts.school_name_en,
    };
    Ok(Some(PersistedBoundTargetRow {
        context,
        nonce: facts.nonce,
        ciphertext: facts.ciphertext,
        presentation,
    }))
}

pub(in crate::component::binding) fn find_bound_context(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<PersistedBoundContextRow>, PersistenceError> {
    let Some((binding_id, seat_id)) = device_bindings::table
        .select((device_bindings::binding_id, device_bindings::seat_id))
        .filter(device_bindings::device_id.eq(device_id.as_text()))
        .first::<(String, String)>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
    else {
        return Ok(None);
    };
    let binding_id = canonical_uuid_v7(&binding_id)?;
    let seat_id = canonical_uuid_v7(&seat_id)?;
    let account = ContestComponent::require_bound_seat_account(transaction, seat_id)?;
    Ok(Some(PersistedBoundContextRow {
        binding_id,
        account_id: account.account_id,
        seat_code: account.seat_code,
        domjudge_username: account.domjudge_username,
        credential_revision: account.credential_revision,
    }))
}

pub(in crate::component::binding) fn list_bound_contexts(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<(String, PersistedBoundContextRow)>, PersistenceError> {
    let bindings = device_bindings::table
        .select((
            device_bindings::device_id,
            device_bindings::binding_id,
            device_bindings::seat_id,
        ))
        .load::<(String, String, String)>(transaction.connection())
        .map_err(PersistenceError::from)?;
    let mut parsed_bindings = Vec::with_capacity(bindings.len());
    let mut seat_ids = Vec::with_capacity(bindings.len());
    for (device_id, binding_id, seat_id) in bindings {
        let binding_id = canonical_uuid_v7(&binding_id)?;
        let seat_id = canonical_uuid_v7(&seat_id)?;
        seat_ids.push(seat_id);
        parsed_bindings.push((device_id, binding_id, seat_id));
    }
    let accounts = ContestComponent::list_bound_seat_accounts(transaction, &seat_ids)?;
    parsed_bindings
        .into_iter()
        .map(|(device_id, binding_id, seat_id)| {
            let account = accounts
                .get(&seat_id)
                .ok_or(PersistenceError::invalid("persisted value"))?;
            Ok((
                device_id,
                PersistedBoundContextRow {
                    binding_id,
                    account_id: account.account_id,
                    seat_code: account.seat_code.clone(),
                    domjudge_username: account.domjudge_username.clone(),
                    credential_revision: account.credential_revision,
                },
            ))
        })
        .collect()
}

fn parse_negotiation(
    (negotiation_id, submission_epoch, seat_code, evaluation_error_code): PersistedNegotiation,
) -> Result<PersistedNegotiationRow, PersistenceError> {
    let negotiation_id = canonical_uuid_v7(&negotiation_id)?;
    let rejected_submission = match (submission_epoch, seat_code, evaluation_error_code) {
        (None, None, None) => None,
        (Some(submission_epoch), Some(seat_code), Some(evaluation_error_code))
            if submission_epoch >= 1 =>
        {
            Some(PersistedRejectedSubmissionRow {
                submission_epoch,
                seat_code,
                evaluation_error_code,
            })
        }
        _ => return Err(PersistenceError::invalid("persisted value")),
    };
    Ok(PersistedNegotiationRow {
        negotiation_id,
        rejected_submission,
    })
}

fn canonical_uuid_v7(value: &str) -> Result<Uuid, PersistenceError> {
    let parsed = Uuid::parse_str(value).map_err(|source| PersistenceError::Uuid {
        field: "identifier",
        source,
    })?;
    require_uuid_v7(parsed)?;
    if parsed.hyphenated().to_string() != value {
        return Err(PersistenceError::invalid("persisted value"));
    }
    Ok(parsed)
}

fn require_uuid_v7(value: Uuid) -> Result<(), PersistenceError> {
    if value.get_version() == Some(Version::SortRand) && value.get_variant() == Variant::RFC4122 {
        Ok(())
    } else {
        Err(PersistenceError::invalid("persisted value"))
    }
}

pub(super) fn spare_baseline(
    tx: &mut Transaction<'_>,
    id: &DeviceId,
) -> Result<Option<i64>, PersistenceError> {
    spares::table
        .find(id.as_text())
        .select(spares::baseline_reset_epoch)
        .first(tx.connection())
        .optional()
        .map_err(PersistenceError::from)
}

pub(super) fn spares(
    tx: &mut Transaction<'_>,
    now: i64,
) -> Result<Vec<(DeviceId, i64, bool)>, PersistenceError> {
    use crate::component::power::PowerControlComponent;
    use crate::diesel_schema::device_power_targets as power;
    use diesel::{JoinOnDsl as _, NullableExpressionMethods as _};
    type Row = (String, i64, Option<i64>, Option<i64>);
    spares::table
        .left_join(power::table.on(power::device_id.eq(spares::device_id)))
        .select((
            spares::device_id,
            spares::baseline_reset_epoch,
            power::shutdown_epoch.nullable(),
            power::expires_at_unix_ms.nullable(),
        ))
        .order(spares::device_id)
        .load::<Row>(tx.connection())
        .map_err(PersistenceError::from)?
        .into_iter()
        .map(|(id, baseline, epoch, deadline)| {
            let id =
                DeviceId::parse(&id).ok_or_else(|| PersistenceError::invalid("spare device id"))?;
            let pending = PowerControlComponent::shutdown_pending_at((epoch, deadline), now)?;
            Ok((id, baseline, pending))
        })
        .collect()
}

pub(super) fn add_spare(
    tx: &mut Transaction<'_>,
    id: &DeviceId,
    baseline: i64,
) -> Result<usize, PersistenceError> {
    diesel::insert_into(spares::table)
        .values((
            spares::device_id.eq(id.as_text()),
            spares::baseline_reset_epoch.eq(baseline),
        ))
        .execute(tx.connection())
        .map_err(PersistenceError::from)
}
pub(super) fn remove_spare(
    tx: &mut Transaction<'_>,
    id: &DeviceId,
) -> Result<usize, PersistenceError> {
    diesel::delete(spares::table.find(id.as_text()))
        .execute(tx.connection())
        .map_err(PersistenceError::from)
}

pub(super) fn receipt(
    tx: &mut Transaction<'_>,
    previous: Uuid,
) -> Result<Option<(String, String, String)>, PersistenceError> {
    replacements::table
        .find(previous.to_string())
        .select((
            replacements::original_device_id,
            replacements::replacement_device_id,
            replacements::replacement_binding_id,
        ))
        .first(tx.connection())
        .optional()
        .map_err(PersistenceError::from)
}
pub(super) fn save_receipt(
    tx: &mut Transaction<'_>,
    request: super::Replacement,
    new_binding: Uuid,
    now: i64,
) -> Result<usize, PersistenceError> {
    diesel::insert_into(replacements::table)
        .values((
            replacements::previous_binding_id.eq(request.previous.to_string()),
            replacements::original_device_id.eq(request.original.as_text()),
            replacements::replacement_device_id.eq(request.spare.as_text()),
            replacements::replacement_binding_id.eq(new_binding.to_string()),
            replacements::replaced_at_unix_ms.eq(Some(now)),
        ))
        .execute(tx.connection())
        .map_err(PersistenceError::from)
}
