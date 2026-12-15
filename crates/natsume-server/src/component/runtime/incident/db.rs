use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use diesel::{ExpressionMethods, OptionalExtension, QueryDsl, RunQueryDsl};
use natsume_workstation_protocol::{generated::IncidentBoard, incident};
use uuid::Uuid;

use super::{Incident, IncidentStatus, IncidentUpdate};
use crate::component::runtime::{IncidentCachePoisonedSnafu, RuntimeConfigError};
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

type UpdateRow = (String, String, i64, String, String, i64);

pub(super) fn history(tx: &mut Transaction<'_>) -> Result<Vec<Incident>, PersistenceError> {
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
        .load::<UpdateRow>(tx.connection())?;
    decode_incidents(rows)
}

fn decode_incidents(rows: Vec<UpdateRow>) -> Result<Vec<Incident>, PersistenceError> {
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

fn read_board(tx: &mut Transaction<'_>, revision: i64) -> Result<IncidentBoard, PersistenceError> {
    let sql_limit = |count| {
        i64::try_from(count).map_err(|source| PersistenceError::Integer {
            field: "incident board limit",
            source,
        })
    };
    // The timeline index locates the latest row without scanning an incident's history.
    let latest = updates::table
        .filter(updates::incident_id.eq(incidents::incident_id))
        .order(updates::revision.desc());
    let latest_status = latest.select(updates::status).single_value();
    let mut ids = incidents::table
        .filter(latest_status.ne("resolved"))
        .select(incidents::incident_id)
        .limit(sql_limit(incident::MAX_ACTIVE + 1)?)
        .load::<String>(tx.connection())?;
    if ids.len() > incident::MAX_ACTIVE {
        return Err(PersistenceError::invalid("active incident limit"));
    }
    ids.extend(
        incidents::table
            .filter(latest_status.eq("resolved"))
            .order(latest.select(updates::revision).single_value().desc())
            .select(incidents::incident_id)
            .limit(sql_limit(incident::MAX_RESOLVED)?)
            .load::<String>(tx.connection())?,
    );
    let mut rows = Vec::new();
    for id in ids {
        let recent = updates::table
            .inner_join(incidents::table)
            .filter(updates::incident_id.eq(id))
            .select((
                incidents::incident_id,
                incidents::title,
                updates::revision,
                updates::status,
                updates::message,
                updates::created_at_unix_ms,
            ))
            .order(updates::revision.desc())
            .limit(sql_limit(incident::MAX_UPDATES)?)
            .load::<UpdateRow>(tx.connection())?;
        rows.extend(recent);
    }
    rows.sort_unstable_by_key(|(_, _, revision, ..)| Reverse(*revision));
    Ok(IncidentBoard {
        revision,
        incidents: decode_incidents(rows)?
            .into_iter()
            .map(Incident::into_wire)
            .collect(),
        ..IncidentBoard::default()
    })
}

#[derive(Default)]
pub(in crate::component::runtime) struct BoardCache {
    revision: i64,
    board: Arc<OnceLock<Option<IncidentBoard>>>,
}

/// Readers of a revision share one rebuild. Older transactions cannot replace a newer slot.
pub(in crate::component::runtime) fn board(
    tx: &mut Transaction<'_>,
    cache: &Mutex<BoardCache>,
) -> Result<IncidentBoard, RuntimeConfigError> {
    let revision = revision(tx)?;
    loop {
        let slot = {
            let mut cached = cache
                .lock()
                .map_err(|_| IncidentCachePoisonedSnafu.build())?;
            if cached.revision > revision {
                drop(cached);
                return read_board(tx, revision).map_err(RuntimeConfigError::from);
            }
            if cached.revision < revision || matches!(cached.board.get(), Some(None)) {
                *cached = BoardCache {
                    revision,
                    board: Arc::default(),
                };
            }
            Arc::clone(&cached.board)
        };
        // Only the builder owns the source error. Waiting readers retry a failed slot.
        let mut failure = None;
        let board = slot.get_or_init(|| match read_board(tx, revision) {
            Ok(board) => Some(board),
            Err(error) => {
                failure = Some(error);
                None
            }
        });
        if let Some(board) = board {
            return Ok(board.clone());
        }
        if let Some(error) = failure {
            return Err(error.into());
        }
    }
}
