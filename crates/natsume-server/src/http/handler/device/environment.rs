use super::{
    ApiError, DevicePath, invalid_device_id, lifecycle::DeviceRecordState, parse_device_id,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    response::{IntoResponse, Response},
};

#[derive(serde::Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvironmentBaselineRequest {
    client_version: String,
    template_version: String,
}

pub(super) async fn list(State(state): State<DeviceRecordState>) -> Response {
    match state.device_control.environments().await {
        Ok(overview) => Json(overview).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

pub(super) async fn save(
    State(state): State<DeviceRecordState>,
    Path(path): Path<DevicePath>,
    request: Result<Json<EnvironmentBaselineRequest>, JsonRejection>,
) -> Response {
    let Some(id) = parse_device_id(&path) else {
        return invalid_device_id();
    };
    let Ok(Json(request)) = request else {
        return ApiError::invalid_request("invalid_environment_baseline").into_response();
    };
    match state
        .device_control
        .set_environment_baseline(id, request.client_version, request.template_version)
        .await
    {
        Ok(Some(baseline)) => Json(baseline).into_response(),
        Ok(None) => ApiError::conflict("environment_sample_unavailable_or_changed").into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
