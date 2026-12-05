use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl, dsl::exists};
use std::net::IpAddr;

use crate::{
    db::{PersistenceError, Transaction},
    diesel_schema::devices,
};

use super::super::DeviceListFilter;
use super::super::types::{
    DeviceId, DeviceNetworkInfo, DeviceProjection, DeviceRecord, DeviceState, EvidenceQuality,
    MachineHardwareId,
};

type PersistedDevice = (String, String);
type PersistedDeviceProjection = (
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<i64>,
);

pub(in crate::component::device) fn exists_by_id(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<bool, PersistenceError> {
    diesel::select(exists(
        devices::table.filter(devices::device_id.eq(device_id.as_text())),
    ))
    .get_result::<bool>(transaction.connection())
    .map_err(PersistenceError::from)
}

pub(in crate::component::device) fn enabled_ids(
    transaction: &mut Transaction<'_>,
) -> Result<Vec<DeviceId>, PersistenceError> {
    devices::table
        .select(devices::device_id)
        .filter(devices::state.eq("enabled"))
        .order(devices::device_id)
        .load::<String>(transaction.connection())
        .map_err(PersistenceError::from)?
        .iter()
        .map(|id| DeviceId::parse(id).ok_or(PersistenceError::invalid("persisted value")))
        .collect()
}

pub(in crate::component::device) fn list(
    transaction: &mut Transaction<'_>,
    filter: DeviceListFilter,
) -> Result<Vec<DeviceProjection>, PersistenceError> {
    let query = devices::table
        .select((
            devices::device_id,
            devices::machine_hardware_id,
            devices::evidence_quality,
            devices::state,
            devices::created_at_unix_ms,
            devices::client_ip,
            devices::server_observed_ip,
            devices::ip_observed_at_unix_ms,
        ))
        .into_boxed();
    let query = match filter {
        DeviceListFilter::All => query,
        DeviceListFilter::States(states) => query.filter(
            devices::state.eq_any(
                states
                    .iter()
                    .map(|state| state.as_persisted())
                    .collect::<Vec<_>>(),
            ),
        ),
    };
    query
        .order(devices::device_id)
        .load::<PersistedDeviceProjection>(transaction.connection())
        .map_err(PersistenceError::from)?
        .iter()
        .map(parse_projection)
        .collect()
}

pub(in crate::component::device) fn find_projection(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<DeviceProjection>, PersistenceError> {
    devices::table
        .select((
            devices::device_id,
            devices::machine_hardware_id,
            devices::evidence_quality,
            devices::state,
            devices::created_at_unix_ms,
            devices::client_ip,
            devices::server_observed_ip,
            devices::ip_observed_at_unix_ms,
        ))
        .filter(devices::device_id.eq(device_id.as_text()))
        .first::<PersistedDeviceProjection>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .as_ref()
        .map(parse_projection)
        .transpose()
}

pub(in crate::component::device) fn find_by_id(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<Option<DeviceRecord>, PersistenceError> {
    devices::table
        .select((devices::device_id, devices::state))
        .filter(devices::device_id.eq(device_id.as_text()))
        .first::<PersistedDevice>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .map(|row| parse(&row))
        .transpose()
}

pub(in crate::component::device) fn find_non_revoked_by_machine(
    transaction: &mut Transaction<'_>,
    machine_hardware_id: &MachineHardwareId,
) -> Result<Option<DeviceRecord>, PersistenceError> {
    devices::table
        .select((devices::device_id, devices::state))
        .filter(devices::machine_hardware_id.eq(machine_hardware_id.as_text()))
        .filter(devices::state.ne(DeviceState::Revoked.as_persisted()))
        .first::<PersistedDevice>(transaction.connection())
        .optional()
        .map_err(PersistenceError::from)?
        .map(|row| parse(&row))
        .transpose()
}

pub(in crate::component::device) fn insert(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    machine_hardware_id: &MachineHardwareId,
    evidence_quality: EvidenceQuality,
    created_at_unix_ms: i64,
) -> Result<usize, PersistenceError> {
    diesel::insert_into(devices::table)
        .values((
            devices::device_id.eq(device_id.as_text()),
            devices::machine_hardware_id.eq(machine_hardware_id.as_text()),
            devices::evidence_quality.eq(evidence_quality.as_persisted()),
            devices::state.eq(DeviceState::Enabled.as_persisted()),
            devices::created_at_unix_ms.eq(created_at_unix_ms),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::device) fn update_evidence(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    next: EvidenceQuality,
) -> Result<usize, PersistenceError> {
    diesel::update(devices::table.filter(devices::device_id.eq(device_id.as_text())))
        .set(devices::evidence_quality.eq(next.as_persisted()))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

pub(in crate::component::device) fn update_state(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    next: DeviceState,
) -> Result<usize, PersistenceError> {
    diesel::update(devices::table.filter(devices::device_id.eq(device_id.as_text())))
        .set(devices::state.eq(next.as_persisted()))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}

fn parse(row: &PersistedDevice) -> Result<DeviceRecord, PersistenceError> {
    DeviceRecord::from_persisted(&row.0, &row.1)
}

fn parse_projection(row: &PersistedDeviceProjection) -> Result<DeviceProjection, PersistenceError> {
    DeviceProjection::from_persisted(
        &row.0,
        &row.1,
        &row.2,
        &row.3,
        row.4,
        DeviceNetworkInfo::from_persisted(row.5.as_deref(), row.6.as_deref(), row.7)?,
    )
}

pub(in crate::component::device) fn update_network_addresses(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    server_ip: IpAddr,
    client_ip: Option<IpAddr>,
    observed_at: i64,
) -> Result<usize, PersistenceError> {
    diesel::update(devices::table.filter(devices::device_id.eq(device_id.as_text())))
        .set((
            devices::client_ip.eq(client_ip.map(|ip| ip.to_canonical().to_string())),
            devices::server_observed_ip.eq(server_ip.to_canonical().to_string()),
            devices::ip_observed_at_unix_ms.eq(observed_at),
        ))
        .execute(transaction.connection())
        .map_err(PersistenceError::from)
}
