use super::{ApiError, lifecycle::DeviceRecordState};
use crate::component::runtime::{WaitingError, WorkstationWaiting, WorkstationWaitingStatus};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
};

pub(super) async fn read(
    State(state): State<DeviceRecordState>,
) -> Result<Json<WorkstationWaitingStatus>, ApiError> {
    Ok(Json(state.device_control.waiting().await?))
}

pub(super) async fn replace(
    State(state): State<DeviceRecordState>,
    request: Result<Json<WorkstationWaiting>, JsonRejection>,
) -> Result<Json<WorkstationWaitingStatus>, ApiError> {
    let Json(next) = request.map_err(|_| ApiError::invalid_request("invalid_waiting_body"))?;
    Ok(Json(state.device_control.replace_waiting(next).await?))
}

impl From<WaitingError> for ApiError {
    fn from(error: WaitingError) -> Self {
        match error {
            WaitingError::Invalid => Self::invalid_request("invalid_waiting_text"),
            WaitingError::Conflict => Self::conflict("waiting_revision_changed"),
            WaitingError::Persistence { .. } => {
                Self::internal_error_from(error, "waiting_persistence")
            }
        }
    }
}
