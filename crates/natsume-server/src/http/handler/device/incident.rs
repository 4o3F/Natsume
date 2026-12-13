use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};

use super::{ApiError, lifecycle::DeviceRecordState};
use crate::{
    component::runtime::incident::{
        CreateIncidentRequest, IncidentError, IncidentOverview, PostIncidentUpdateRequest,
        Publication,
    },
    http::{
        error::ApiErrorCode,
        middleware::audit::{RequestAudit, canonical_uuid},
    },
    journal::event::types::AuditTarget,
};

pub(super) async fn list(
    State(state): State<DeviceRecordState>,
) -> Result<Json<IncidentOverview>, ApiError> {
    Ok(Json(state.device_control.incidents().await?))
}

pub(super) async fn create(
    State(state): State<DeviceRecordState>,
    Extension(audit): Extension<RequestAudit>,
    request: Result<Json<CreateIncidentRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(body) = request.map_err(|_| IncidentError::Invalid)?;
    let id = state
        .device_control
        .publish_incident(Publication::Create(body))
        .await?;
    audit.record_target(AuditTarget::Incident(id));
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn update(
    State(state): State<DeviceRecordState>,
    Path(id): Path<String>,
    request: Result<Json<PostIncidentUpdateRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let id = canonical_uuid(&id).ok_or(IncidentError::Invalid)?;
    let Json(body) = request.map_err(|_| IncidentError::Invalid)?;
    state
        .device_control
        .publish_incident(Publication::Update(id, body))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

impl From<IncidentError> for ApiError {
    fn from(error: IncidentError) -> Self {
        match error {
            IncidentError::Invalid => Self::new(
                StatusCode::BAD_REQUEST,
                "Invalid incident",
                ApiErrorCode::InvalidIncident,
                "invalid_incident",
            ),
            IncidentError::Conflict => Self::new(
                StatusCode::CONFLICT,
                "Incident history has changed",
                ApiErrorCode::IncidentRevisionChanged,
                "incident_revision_changed",
            ),
            IncidentError::Limit => Self::new(
                StatusCode::CONFLICT,
                "Active incident limit reached",
                ApiErrorCode::IncidentLimitReached,
                "incident_limit_reached",
            ),
            IncidentError::Resolved => Self::new(
                StatusCode::CONFLICT,
                "Incident already resolved",
                ApiErrorCode::IncidentResolved,
                "incident_resolved",
            ),
            IncidentError::NotFound => Self::new(
                StatusCode::NOT_FOUND,
                "Incident not found",
                ApiErrorCode::IncidentNotFound,
                "incident_not_found",
            ),
            IncidentError::Persistence { .. } => {
                Self::internal_error_from(error, "incident_persistence")
            }
        }
    }
}
