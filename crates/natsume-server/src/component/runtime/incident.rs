//! Contest-wide incident history. A single revision orders concurrent publications.
pub(super) mod db;

use natsume_workstation_protocol::{generated as wire, incident};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::RuntimeConfigComponent;
use crate::{
    component::device::{DeviceComponent, DeviceId},
    db::{PersistenceError, TransactionError},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IncidentStatus {
    Investigating,
    Identified,
    Monitoring,
    Resolved,
}

impl IncidentStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Investigating => "investigating",
            Self::Identified => "identified",
            Self::Monitoring => "monitoring",
            Self::Resolved => "resolved",
        }
    }
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateIncidentRequest {
    #[specta(type = specta_typescript::Number)]
    pub(crate) revision: i64,
    pub(crate) title: String,
    pub(crate) status: IncidentStatus,
    pub(crate) message: String,
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostIncidentUpdateRequest {
    #[specta(type = specta_typescript::Number)]
    pub(crate) revision: i64,
    pub(crate) status: IncidentStatus,
    pub(crate) message: String,
}

#[derive(Debug, Serialize, specta::Type)]
pub(crate) struct IncidentOverview {
    #[specta(type = specta_typescript::Number)]
    pub(crate) revision: i64,
    #[specta(type = specta_typescript::Number)]
    pub(crate) enabled_count: usize,
    pub(crate) incidents: Vec<Incident>,
}

#[derive(Debug, Serialize, specta::Type)]
pub(crate) struct Incident {
    #[expect(
        clippy::struct_field_names,
        reason = "Matches the incident_id field in the operator API and the control protocol"
    )]
    incident_id: Uuid,
    title: String,
    pub(super) updates: Vec<IncidentUpdate>,
    #[specta(type = specta_typescript::Number)]
    pub(crate) delivered_count: usize,
}

#[derive(Debug, Serialize, specta::Type)]
pub(super) struct IncidentUpdate {
    #[specta(type = specta_typescript::Number)]
    pub(crate) revision: i64,
    pub(crate) status: IncidentStatus,
    message: String,
    #[specta(type = specta_typescript::Number)]
    created_at_unix_ms: i64,
}

impl Incident {
    pub(crate) fn active_revision(&self) -> Option<i64> {
        self.updates
            .first()
            .filter(|update| update.status != IncidentStatus::Resolved)
            .map(|update| update.revision)
    }

    fn into_wire(self) -> wire::Incident {
        wire::Incident {
            incident_id: self.incident_id.to_string(),
            title: self.title,
            updates: self
                .updates
                .into_iter()
                .take(incident::MAX_UPDATES)
                .map(|update| wire::IncidentUpdate {
                    revision: update.revision,
                    status: update.status.as_str().to_owned(),
                    message: update.message,
                    created_at_unix_ms: update.created_at_unix_ms,
                })
                .collect(),
        }
    }
}

#[derive(Debug, snafu::Snafu)]
pub(crate) enum IncidentError {
    #[snafu(display("Invalid incident"))]
    Invalid,
    #[snafu(display("Incident revision changed"))]
    Conflict,
    #[snafu(display("Active incident limit reached"))]
    Limit,
    #[snafu(display("Incident already resolved"))]
    Resolved,
    #[snafu(display("Incident not found"))]
    NotFound,
    #[snafu(display("Incident persistence failed"))]
    Persistence { source: PersistenceError },
}

impl From<PersistenceError> for IncidentError {
    fn from(source: PersistenceError) -> Self {
        Self::Persistence { source }
    }
}

pub(crate) enum Publication {
    Create(CreateIncidentRequest),
    Update(Uuid, PostIncidentUpdateRequest),
}

fn clean(text: &str, limit: usize) -> Result<String, IncidentError> {
    incident::normalize(text, limit)
        .map(str::to_owned)
        .ok_or(IncidentError::Invalid)
}

impl RuntimeConfigComponent {
    pub(crate) async fn incidents(
        &self,
    ) -> Result<(IncidentOverview, Vec<DeviceId>), IncidentError> {
        self.database
            .read(|tx| {
                let ids = DeviceComponent::enabled_target_devices(tx)?;
                let overview = IncidentOverview {
                    revision: db::revision(tx)?,
                    enabled_count: ids.len(),
                    incidents: db::history(tx)?,
                };
                Ok((overview, ids))
            })
            .await
            .map_err(TransactionError::into_error)
    }

    pub(crate) async fn publish_incident(
        &self,
        publication: Publication,
    ) -> Result<Uuid, IncidentError> {
        let (id, title, update) = match publication {
            Publication::Create(request) => {
                if request.status == IncidentStatus::Resolved {
                    return Err(IncidentError::Invalid);
                }
                (
                    Uuid::now_v7(),
                    Some(clean(&request.title, incident::TITLE_BYTES)?),
                    PostIncidentUpdateRequest {
                        revision: request.revision,
                        status: request.status,
                        message: request.message,
                    },
                )
            }
            Publication::Update(id, request) => (id, None, request),
        };
        let message = clean(&update.message, incident::MESSAGE_BYTES)?;
        self.database
            .write(move |tx| {
                let current = db::revision(tx)?;
                if current != update.revision {
                    return Err(IncidentError::Conflict);
                }
                if let Some(title) = title {
                    if db::active_count(tx)? >= incident::MAX_ACTIVE {
                        return Err(IncidentError::Limit);
                    }
                    db::create(tx, id, &title)?;
                } else {
                    match db::latest_status(tx, id)? {
                        None => return Err(IncidentError::NotFound),
                        Some(IncidentStatus::Resolved) => return Err(IncidentError::Resolved),
                        Some(_) => {}
                    }
                }
                db::append(
                    tx,
                    id,
                    &IncidentUpdate {
                        revision: current + 1,
                        status: update.status,
                        message,
                        created_at_unix_ms: super::unix_ms(),
                    },
                )?;
                Ok(id)
            })
            .await
            .map_err(TransactionError::into_error)
    }
}
