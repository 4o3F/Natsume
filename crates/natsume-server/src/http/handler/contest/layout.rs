use std::sync::Arc;

use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, put},
};

use crate::{
    component::contest::{ContestComponent, LayoutError, WorkstationLayout},
    http::{Routes, error::ApiError},
};

pub(super) fn operator_routes() -> Routes<Arc<ContestComponent>> {
    vec![(
        "/workstation-layout",
        get(read).merge(super::middleware::require_admin(put(replace))),
    )]
}

pub(in crate::http) async fn read(
    State(state): State<Arc<ContestComponent>>,
) -> Result<Json<WorkstationLayout>, ApiError> {
    Ok(Json(state.workstation_layout().await?))
}

pub(in crate::http) async fn replace(
    State(state): State<Arc<ContestComponent>>,
    request: Result<Json<WorkstationLayout>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(layout) =
        request.map_err(|_| ApiError::invalid_request("workstation_layout_body_rejected"))?;
    state.replace_workstation_layout(layout).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl From<LayoutError> for ApiError {
    fn from(error: LayoutError) -> Self {
        match error {
            LayoutError::Invalid => Self::invalid_request("workstation_layout_invalid"),
            LayoutError::Persistence { .. } => {
                Self::internal_error_from(error, "workstation_layout_persistence")
            }
        }
    }
}
