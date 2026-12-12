use diesel::{
    ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl, dsl::sql, sql_types::BigInt,
};

use crate::{
    component::{
        contest::{AccountFacts, BindingFacts, SeatFacts},
        device::DeviceId,
    },
    db::{PersistenceError, Transaction},
    diesel_schema::{accounts, device_bindings, seats},
};

pub(in crate::component::contest) fn list_seats(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<SeatFacts>, PersistenceError> {
    seats::table
        .select((seats::seat_id, seats::seat_code))
        .order(seats::seat_id)
        .load::<(String, String)>(transaction.connection())
        .map(|rows| {
            rows.into_iter()
                .map(|(seat_id, seat_code)| SeatFacts { seat_id, seat_code })
                .collect()
        })
        .map_err(PersistenceError::from)
}

pub(super) fn photo_roster(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<super::PhotoTeam>, PersistenceError> {
    use crate::diesel_schema::{account_mappings, organizations, teams};
    use diesel::JoinOnDsl as _;
    type Row = (String, String, i64, String, String, String, String);
    let rows: Vec<Row> = teams::table
        .inner_join(accounts::table)
        .inner_join(organizations::table)
        .inner_join(account_mappings::table.on(account_mappings::account_id.eq(teams::account_id)))
        .inner_join(seats::table.on(seats::seat_id.eq(account_mappings::seat_id)))
        .select((
            accounts::account_id,
            accounts::domjudge_username,
            teams::organization_id,
            organizations::name_zh,
            organizations::name_en,
            teams::name_zh,
            teams::name_en,
        ))
        .order(accounts::account_id)
        .load(transaction.connection())
        .map_err(PersistenceError::from)?;
    Ok(rows
        .into_iter()
        .map(
            |(
                account_id,
                account,
                organization_id,
                school_name_zh,
                school_name_en,
                team_name_zh,
                team_name_en,
            )| super::PhotoTeam {
                account_id,
                account,
                organization_id,
                school_name_zh,
                school_name_en,
                team_name_zh,
                team_name_en,
            },
        )
        .collect())
}

pub(in crate::component::contest) fn list_accounts(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<AccountFacts>, PersistenceError> {
    use crate::diesel_schema::{account_mappings, organizations, teams};
    use diesel::JoinOnDsl;
    let profiles = teams::table
        .inner_join(organizations::table)
        .inner_join(account_mappings::table.on(account_mappings::account_id.eq(teams::account_id)))
        .inner_join(seats::table.on(seats::seat_id.eq(account_mappings::seat_id)))
        .select((
            teams::account_id,
            seats::seat_id,
            seats::seat_code,
            teams::organization_id,
            teams::name_zh,
            teams::name_en,
            organizations::name_zh,
            organizations::name_en,
        ))
        .load::<(String, String, String, i64, String, String, String, String)>(
            transaction.connection(),
        )
        .map_err(PersistenceError::from)?;
    let mut profiles = profiles
        .into_iter()
        .map(
            |(
                account,
                seat_id,
                seat_code,
                organization_id,
                team_name_zh,
                team_name_en,
                school_name_zh,
                school_name_en,
            )| {
                (
                    account,
                    super::TeamDetails {
                        seat_id,
                        seat_code,
                        organization_id,
                        team_name_zh,
                        team_name_en,
                        school_name_zh,
                        school_name_en,
                    },
                )
            },
        )
        .collect::<std::collections::HashMap<_, _>>();
    accounts::table
        .select((
            accounts::account_id,
            accounts::domjudge_username,
            sql::<BigInt>("credential_revision"),
        ))
        .order(accounts::account_id)
        .load::<(String, String, i64)>(transaction.connection())
        .map(|rows| {
            rows.into_iter()
                .map(
                    |(account_id, domjudge_username, credential_revision)| AccountFacts {
                        team: profiles.remove(&account_id),
                        account_id,
                        domjudge_username,
                        credential_revision,
                    },
                )
                .collect()
        })
        .map_err(PersistenceError::from)
}

pub(in crate::component::contest) fn list_bindings(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<BindingFacts>, PersistenceError> {
    let rows = device_bindings::table
        .select((
            device_bindings::binding_id,
            device_bindings::seat_id,
            device_bindings::device_id,
        ))
        .order(device_bindings::seat_id)
        .load::<(String, String, String)>(transaction.connection())
        .map_err(PersistenceError::from)?;
    rows.into_iter()
        .map(|(binding_id, seat_id, device_id)| {
            let device_id =
                DeviceId::parse(&device_id).ok_or(PersistenceError::invalid("persisted value"))?;
            Ok(BindingFacts {
                binding: binding_id,
                seat: seat_id,
                device: device_id,
            })
        })
        .collect()
}

pub(super) fn find_organization(
    transaction: &mut Transaction<'_>,
    id: i64,
) -> Result<Option<super::OrganizationDetails>, PersistenceError> {
    use crate::diesel_schema::{organizations, teams};
    organizations::table
        .filter(organizations::organization_id.eq(id))
        .filter(diesel::dsl::exists(teams::table.filter(
            teams::organization_id.eq(organizations::organization_id),
        )))
        .select((
            organizations::organization_id,
            organizations::name_zh,
            organizations::name_en,
            organizations::country,
        ))
        .first::<(i64, String, String, String)>(transaction.connection())
        .optional()
        .map(|row| {
            row.map(
                |(organization_id, name_zh, name_en, country)| super::OrganizationDetails {
                    organization_id,
                    name_zh,
                    name_en,
                    country,
                },
            )
        })
        .map_err(PersistenceError::from)
}

pub(super) fn list_organizations(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<super::OrganizationDetails>, PersistenceError> {
    use crate::diesel_schema::{organizations, teams};
    let rows = organizations::table
        .filter(organizations::organization_id.eq_any(teams::table.select(teams::organization_id)))
        .select((
            organizations::organization_id,
            organizations::name_zh,
            organizations::name_en,
            organizations::country,
        ))
        .order(organizations::organization_id)
        .load::<(i64, String, String, String)>(transaction.connection())
        .map_err(PersistenceError::from)?;
    Ok(rows
        .into_iter()
        .map(
            |(organization_id, name_zh, name_en, country)| super::OrganizationDetails {
                organization_id,
                name_zh,
                name_en,
                country,
            },
        )
        .collect())
}

pub(super) fn export_roster(
    transaction: &mut Transaction<'_>,
) -> Result<super::roster::ExportRoster, PersistenceError> {
    use crate::diesel_schema::{account_mappings, server_vault_records, teams};
    use diesel::JoinOnDsl;
    let organizations = list_organizations(transaction)?;
    let count = accounts::table
        .count()
        .get_result::<i64>(transaction.connection())
        .map_err(PersistenceError::from)?;
    let rows = teams::table
        .inner_join(accounts::table)
        .inner_join(account_mappings::table.on(account_mappings::account_id.eq(teams::account_id)))
        .inner_join(seats::table.on(seats::seat_id.eq(account_mappings::seat_id)))
        .inner_join(
            server_vault_records::table.on(server_vault_records::account_id.eq(teams::account_id)),
        )
        .select((
            accounts::domjudge_username,
            seats::seat_code,
            teams::organization_id,
            teams::name_zh,
            teams::name_en,
            teams::category,
            server_vault_records::nonce,
            server_vault_records::ciphertext,
        ))
        .order(accounts::domjudge_username)
        .load::<(
            String,
            String,
            i64,
            String,
            String,
            String,
            Vec<u8>,
            Vec<u8>,
        )>(transaction.connection())
        .map_err(PersistenceError::from)?;
    if count
        != i64::try_from(rows.len()).map_err(|source| PersistenceError::Integer {
            field: "integer",
            source,
        })?
    {
        return Err(PersistenceError::invalid("persisted value"));
    }
    Ok(super::roster::ExportRoster {
        organizations,
        teams: rows
            .into_iter()
            .map(
                |(
                    account,
                    seat,
                    organization_id,
                    name_zh,
                    name_en,
                    category,
                    nonce,
                    ciphertext,
                )| super::roster::ExportTeam {
                    account,
                    seat,
                    organization_id,
                    name_zh,
                    name_en,
                    category,
                    nonce,
                    ciphertext,
                },
            )
            .collect(),
    })
}

pub(super) struct SeatLookupRow {
    pub(super) seat_id: uuid::Uuid,
    pub(super) seat_code: String,
    pub(super) mapped: bool,
}

pub(super) struct BoundSeatAccountRow {
    pub(super) seat_code: String,
    pub(super) account_id: uuid::Uuid,
    pub(super) domjudge_username: String,
    pub(super) credential_revision: i64,
}

pub(super) struct AccountTargetFactsRow {
    pub(super) nonce: Vec<u8>,
    pub(super) ciphertext: Vec<u8>,
    pub(super) organization_id: i64,
    pub(super) team_name_zh: String,
    pub(super) team_name_en: String,
    pub(super) school_name_zh: String,
    pub(super) school_name_en: String,
}

pub(super) struct PrintAccountRow {
    pub(super) account_id: String,
    pub(super) name_zh: String,
    pub(super) name_en: String,
    pub(super) seat_code: Option<String>,
}

fn canonical_uuid_v7(value: &str) -> Result<uuid::Uuid, PersistenceError> {
    let parsed = uuid::Uuid::parse_str(value).map_err(|source| PersistenceError::Uuid {
        field: "identifier",
        source,
    })?;
    if parsed.get_version() != Some(uuid::Version::SortRand)
        || parsed.get_variant() != uuid::Variant::RFC4122
        || parsed.hyphenated().to_string() != value
    {
        return Err(PersistenceError::invalid("persisted value"));
    }
    Ok(parsed)
}

pub(super) fn find_seat_by_code(
    transaction: &mut Transaction<'_>,
    seat_code: &str,
) -> Result<Option<SeatLookupRow>, PersistenceError> {
    use crate::diesel_schema::account_mappings;
    let Some((seat_id, committed_seat_code)) = seats::table
        .select((seats::seat_id, seats::seat_code))
        .filter(seats::seat_code.eq(seat_code))
        .first::<(String, String)>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
    else {
        return Ok(None);
    };
    let seat_id = canonical_uuid_v7(&seat_id)?;
    let account_id = account_mappings::table
        .select(account_mappings::account_id)
        .filter(account_mappings::seat_id.eq(seat_id.hyphenated().to_string()))
        .first::<String>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .map(|value| canonical_uuid_v7(&value))
        .transpose()?;
    Ok(Some(SeatLookupRow {
        seat_id,
        seat_code: committed_seat_code,
        mapped: account_id.is_some(),
    }))
}

pub(super) fn find_seat_code_by_id(
    transaction: &mut Transaction<'_>,
    seat_id: &str,
) -> Result<Option<String>, PersistenceError> {
    seats::table
        .select(seats::seat_code)
        .filter(seats::seat_id.eq(seat_id))
        .first::<String>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)
}

pub(super) fn require_bound_seat_account(
    transaction: &mut Transaction<'_>,
    seat_id: uuid::Uuid,
) -> Result<BoundSeatAccountRow, PersistenceError> {
    use crate::diesel_schema::account_mappings;
    let seat_id_text = seat_id.hyphenated().to_string();
    let seat_code = seats::table
        .select(seats::seat_code)
        .filter(seats::seat_id.eq(&seat_id_text))
        .first::<String>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .ok_or(PersistenceError::invalid("persisted value"))?;
    let account_id = account_mappings::table
        .select(account_mappings::account_id)
        .filter(account_mappings::seat_id.eq(&seat_id_text))
        .first::<String>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .ok_or(PersistenceError::invalid("persisted value"))?;
    let account_id = canonical_uuid_v7(&account_id)?;
    let (domjudge_username, credential_revision) = accounts::table
        .select((accounts::domjudge_username, accounts::credential_revision))
        .filter(accounts::account_id.eq(account_id.hyphenated().to_string()))
        .first::<(String, i64)>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .ok_or(PersistenceError::invalid("persisted value"))?;
    if credential_revision < 1 {
        return Err(PersistenceError::invalid("persisted value"));
    }
    Ok(BoundSeatAccountRow {
        seat_code,
        account_id,
        domjudge_username,
        credential_revision,
    })
}

pub(super) fn list_bound_seat_accounts(
    transaction: &mut Transaction<'_>,
    seat_ids: &[uuid::Uuid],
) -> Result<std::collections::HashMap<uuid::Uuid, BoundSeatAccountRow>, PersistenceError> {
    use crate::diesel_schema::account_mappings;
    use diesel::{JoinOnDsl, NullableExpressionMethods};
    const SQLITE_IN_CHUNK_SIZE: usize = 500;
    if seat_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let seat_id_texts: Vec<String> = seat_ids
        .iter()
        .map(|id| id.hyphenated().to_string())
        .collect();
    let mut mapped = std::collections::HashMap::with_capacity(seat_ids.len());
    for chunk in seat_id_texts.chunks(SQLITE_IN_CHUNK_SIZE) {
        let rows = seats::table
            .left_join(account_mappings::table.on(account_mappings::seat_id.eq(seats::seat_id)))
            .left_join(accounts::table.on(accounts::account_id.eq(account_mappings::account_id)))
            .filter(seats::seat_id.eq_any(chunk))
            .select((
                seats::seat_id,
                seats::seat_code,
                account_mappings::account_id.nullable(),
                accounts::domjudge_username.nullable(),
                accounts::credential_revision.nullable(),
            ))
            .load::<(String, String, Option<String>, Option<String>, Option<i64>)>(
                transaction.connection(),
            )
            .map_err(PersistenceError::from)?;
        for (seat_id, seat_code, account_id, domjudge_username, credential_revision) in rows {
            let seat_id = canonical_uuid_v7(&seat_id)?;
            let account_id = canonical_uuid_v7(
                account_id
                    .as_deref()
                    .ok_or(PersistenceError::invalid("persisted value"))?,
            )?;
            let domjudge_username =
                domjudge_username.ok_or(PersistenceError::invalid("persisted value"))?;
            let credential_revision =
                credential_revision.ok_or(PersistenceError::invalid("persisted value"))?;
            if credential_revision < 1 {
                return Err(PersistenceError::invalid("persisted value"));
            }
            mapped.insert(
                seat_id,
                BoundSeatAccountRow {
                    seat_code,
                    account_id,
                    domjudge_username,
                    credential_revision,
                },
            );
        }
    }
    for seat_id in seat_ids {
        if !mapped.contains_key(seat_id) {
            return Err(PersistenceError::invalid("persisted value"));
        }
    }
    Ok(mapped)
}

pub(super) fn require_account_target_facts(
    transaction: &mut Transaction<'_>,
    account_id: uuid::Uuid,
) -> Result<AccountTargetFactsRow, PersistenceError> {
    use crate::diesel_schema::{organizations, server_vault_records, teams};
    let account_id_text = account_id.hyphenated().to_string();
    let (nonce, ciphertext) = server_vault_records::table
        .select((
            server_vault_records::nonce,
            server_vault_records::ciphertext,
        ))
        .filter(server_vault_records::account_id.eq(&account_id_text))
        .first::<(Vec<u8>, Vec<u8>)>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .ok_or(PersistenceError::invalid("persisted value"))?;
    let (organization_id, team_name_zh, team_name_en, school_name_zh, school_name_en) =
        teams::table
            .inner_join(organizations::table)
            .filter(teams::account_id.eq(&account_id_text))
            .select((
                organizations::organization_id,
                teams::name_zh,
                teams::name_en,
                organizations::name_zh,
                organizations::name_en,
            ))
            .first::<(i64, String, String, String, String)>(transaction.connection())
            .optional()
            .map_err(PersistenceError::from)?
            .ok_or(PersistenceError::invalid("persisted value"))?;
    if organization_id < 1
        || (team_name_zh.is_empty() && team_name_en.is_empty())
        || (school_name_zh.is_empty() && school_name_en.is_empty())
        || [
            &team_name_zh,
            &team_name_en,
            &school_name_zh,
            &school_name_en,
        ]
        .iter()
        .any(|name| {
            name.len() > 1024 || name.trim() != name.as_str() || name.chars().any(char::is_control)
        })
    {
        return Err(PersistenceError::invalid("persisted value"));
    }
    Ok(AccountTargetFactsRow {
        nonce,
        ciphertext,
        organization_id,
        team_name_zh,
        team_name_en,
        school_name_zh,
        school_name_en,
    })
}

pub(super) fn find_print_account(
    transaction: &mut Transaction<'_>,
    domjudge_username: &str,
) -> Result<Option<PrintAccountRow>, PersistenceError> {
    use crate::diesel_schema::{account_mappings, teams};
    use diesel::{JoinOnDsl, NullableExpressionMethods};
    accounts::table
        .inner_join(teams::table)
        .left_join(
            account_mappings::table.on(account_mappings::account_id.eq(accounts::account_id)),
        )
        .left_join(seats::table.on(seats::seat_id.eq(account_mappings::seat_id)))
        .select((
            accounts::account_id,
            teams::name_zh,
            teams::name_en,
            seats::seat_code.nullable(),
        ))
        .filter(accounts::domjudge_username.eq(domjudge_username))
        .first::<(String, String, String, Option<String>)>(transaction.connection())
        .optional()
        .map(|row| {
            row.map(
                |(account_id, name_zh, name_en, seat_code)| PrintAccountRow {
                    account_id,
                    name_zh,
                    name_en,
                    seat_code,
                },
            )
        })
        .map_err(PersistenceError::from)
}

pub(super) fn account_matches_username(
    transaction: &mut Transaction<'_>,
    account_id: &str,
    domjudge_username: &str,
) -> Result<bool, PersistenceError> {
    use diesel::dsl::exists;
    diesel::select(exists(
        accounts::table
            .filter(accounts::account_id.eq(account_id))
            .filter(accounts::domjudge_username.eq(domjudge_username)),
    ))
    .get_result::<bool>(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(super) fn read_workstation_layout(
    transaction: &mut Transaction<'_>,
) -> Result<super::WorkstationLayout, PersistenceError> {
    use crate::diesel_schema::workstation_layout;
    let json = workstation_layout::table
        .filter(workstation_layout::singleton.eq(1))
        .select(workstation_layout::layout_json)
        .first::<String>(transaction.connection())
        .optional()?;
    json.map_or_else(
        || Ok(super::WorkstationLayout::default()),
        |json| {
            serde_json::from_str(&json).map_err(|source| PersistenceError::Json {
                field: "workstation layout",
                source,
            })
        },
    )
}

type LayoutObjects = (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
);

pub(super) fn layout_objects(
    transaction: &mut Transaction<'_>,
) -> Result<LayoutObjects, PersistenceError> {
    use crate::diesel_schema::devices;
    let seats = seats::table
        .select(seats::seat_id)
        .load::<String>(transaction.connection())?;
    let devices = devices::table
        .select(devices::device_id)
        .load::<String>(transaction.connection())?;
    Ok((seats.into_iter().collect(), devices.into_iter().collect()))
}

pub(super) fn write_workstation_layout(
    transaction: &mut Transaction<'_>,
    layout: &super::WorkstationLayout,
) -> Result<(), PersistenceError> {
    use crate::diesel_schema::workstation_layout;
    let json = serde_json::to_string(layout).map_err(|source| PersistenceError::Json {
        field: "workstation layout",
        source,
    })?;
    diesel::insert_into(workstation_layout::table)
        .values((
            workstation_layout::singleton.eq(1),
            workstation_layout::layout_json.eq(&json),
        ))
        .on_conflict(workstation_layout::singleton)
        .do_update()
        .set(workstation_layout::layout_json.eq(&json))
        .execute(transaction.connection())?;
    Ok(())
}
