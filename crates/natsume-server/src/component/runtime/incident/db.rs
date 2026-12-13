use std::collections::HashMap;

use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use natsume_workstation_protocol::{generated::IncidentBoard, incident};
use uuid::Uuid;

use super::{Incident, IncidentStatus, IncidentUpdate};
use crate::{
    db::{PersistenceError, Transaction},
    diesel_schema::{workstation_incident_updates as updates, workstation_incidents as incidents},
};

fn status(value: &str) -> Result<IncidentStatus, PersistenceError> {
    match value {
        "investigating" => Ok(IncidentStatus::Investigating),
        "identified" => Ok(IncidentStatus::Identified),
        "monitoring" => Ok(IncidentStatus::Monitoring),
        "resolved" => Ok(IncidentStatus::Resolved),
        _ => Err(PersistenceError::invalid("incident status")),
    }
}

pub(super) fn revision(tx: &mut Transaction<'_>) -> Result<i64, PersistenceError> {
    Ok(updates::table
        .select(updates::revision)
        .order(updates::revision.desc())
        .first::<i64>(tx.connection())
        .optional()?
        .unwrap_or_default())
}

pub(super) fn latest_status(
    tx: &mut Transaction<'_>,
    id: Uuid,
) -> Result<Option<IncidentStatus>, PersistenceError> {
    updates::table
        .filter(updates::incident_id.eq(id.to_string()))
        .select(updates::status)
        .order(updates::revision.desc())
        .first::<String>(tx.connection())
        .optional()?
        .as_deref()
        .map(status)
        .transpose()
}

pub(super) fn active_count(tx: &mut Transaction<'_>) -> Result<usize, PersistenceError> {
    let total = incidents::table
        .count()
        .get_result::<i64>(tx.connection())?;
    // A resolution is terminal and is inserted at most once per incident.
    let resolved = updates::table
        .filter(updates::status.eq("resolved"))
        .count()
        .get_result::<i64>(tx.connection())?;
    usize::try_from(total - resolved).map_err(|_| PersistenceError::invalid("active incidents"))
}

pub(super) fn create(
    tx: &mut Transaction<'_>,
    id: Uuid,
    title: &str,
) -> Result<(), PersistenceError> {
    diesel::insert_into(incidents::table)
        .values((
            incidents::incident_id.eq(id.to_string()),
            incidents::title.eq(title),
        ))
        .execute(tx.connection())?;
    Ok(())
}

pub(super) fn append(
    tx: &mut Transaction<'_>,
    id: Uuid,
    update: &IncidentUpdate,
) -> Result<(), PersistenceError> {
    diesel::insert_into(updates::table)
        .values((
            updates::incident_id.eq(id.to_string()),
            updates::revision.eq(update.revision),
            updates::status.eq(update.status.as_str()),
            updates::message.eq(&update.message),
            updates::created_at_unix_ms.eq(update.created_at_unix_ms),
        ))
        .execute(tx.connection())?;
    Ok(())
}

pub(super) fn history(tx: &mut Transaction<'_>) -> Result<Vec<Incident>, PersistenceError> {
    type Row = (String, String, i64, String, String, i64);
    let rows = updates::table
        .inner_join(incidents::table)
        .select((
            incidents::incident_id,
            incidents::title,
            updates::revision,
            updates::status,
            updates::message,
            updates::created_at_unix_ms,
        ))
        .order(updates::revision.desc())
        .load::<Row>(tx.connection())?;
    let mut positions = HashMap::new();
    let mut incidents = Vec::new();
    for (id, title, revision, state, message, created_at_unix_ms) in rows {
        let incident_id =
            Uuid::parse_str(&id).map_err(|_| PersistenceError::invalid("incident id"))?;
        if incident_id.get_version() != Some(uuid::Version::SortRand)
            || incident_id.get_variant() != uuid::Variant::RFC4122
            || incident_id.to_string() != id
            || !incident::valid_text(&title, incident::TITLE_BYTES)
            || !incident::valid_text(&message, incident::MESSAGE_BYTES)
        {
            return Err(PersistenceError::invalid("incident content"));
        }
        let index = *positions.entry(incident_id).or_insert_with(|| {
            incidents.push(Incident {
                incident_id,
                title,
                delivered_count: 0,
                updates: Vec::new(),
            });
            incidents.len() - 1
        });
        let status = status(&state)?;
        let updates = &mut incidents[index].updates;
        if status == IncidentStatus::Resolved && !updates.is_empty() {
            return Err(PersistenceError::invalid("incident resolution"));
        }
        updates.push(IncidentUpdate {
            revision,
            status,
            message,
            created_at_unix_ms,
        });
    }
    Ok(incidents)
}

/// All workstations share the same bounded projection for a committed revision.
pub(in crate::component::runtime) fn board(
    tx: &mut Transaction<'_>,
    cache: &std::sync::Mutex<IncidentBoard>,
) -> Result<IncidentBoard, PersistenceError> {
    let revision = revision(tx)?;
    let mut cached = cache
        .lock()
        .map_err(|_| PersistenceError::invalid("incident cache"))?;
    if cached.revision == revision {
        return Ok(cached.clone());
    }
    let mut resolved = 0;
    let mut active = 0;
    let mut board = IncidentBoard {
        revision,
        ..IncidentBoard::default()
    };
    for item in history(tx)? {
        if item.active_revision().is_some() {
            active += 1;
            if active > incident::MAX_ACTIVE {
                return Err(PersistenceError::invalid("active incident limit"));
            }
        } else {
            resolved += 1;
            if resolved > incident::MAX_RESOLVED {
                continue;
            }
        }
        board.incidents.push(item.into_wire());
    }
    if revision > cached.revision {
        cached.clone_from(&board);
    }
    Ok(board)
}
