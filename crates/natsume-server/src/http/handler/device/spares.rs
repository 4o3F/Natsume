use super::{
    DevicePath,
    binding::{DeviceBindingState, binding_error},
    convergence::convergence_error,
    invalid_device_id, parse_device_id,
};
use crate::{
    component::{binding::Replacement, device::DeviceId},
    device_control::SpareStatus,
    http::{error::ApiError, middleware::audit::RequestAudit},
};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, specta::Type)]
pub(crate) struct SpareResponse {
    device_id: String,
    status: SpareStatus,
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpareRequest {
    reserved: bool,
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplacementRequest {
    previous_binding_id: String,
    spare_device_id: String,
    original_isolated: bool,
}

#[derive(Serialize, specta::Type)]
pub(crate) struct ReplacementResponse {
    replacement_binding_id: String,
    replayed: bool,
}

pub(super) async fn list(State(state): State<DeviceBindingState>) -> Response {
    match state.device_control.spare_statuses().await {
        Ok(rows) => Json(
            rows.into_iter()
                .map(|(id, status)| SpareResponse {
                    device_id: id.as_text(),
                    status,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => convergence_error(e).into_response(),
    }
}
pub(super) async fn set(
    State(state): State<DeviceBindingState>,
    Path(path): Path<DevicePath>,
    request: Result<Json<SpareRequest>, JsonRejection>,
) -> Response {
    let Some(id) = parse_device_id(&path) else {
        return invalid_device_id();
    };
    let Ok(Json(request)) = request else {
        return ApiError::invalid_request("invalid_spare_request").into_response();
    };
    match state.binding.set_spare(id, request.reserved).await {
        Ok(()) => {
            state
                .device_control
                .publish(crate::component::TargetChange::device(id))
                .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => binding_error(e).into_response(),
    }
}

pub(super) async fn replace(
    Extension(audit): Extension<RequestAudit>,
    Extension(admission): Extension<crate::lifecycle::Admission>,
    State(state): State<DeviceBindingState>,
    Path(path): Path<DevicePath>,
    request: Result<Json<ReplacementRequest>, JsonRejection>,
) -> Response {
    let Some(original) = parse_device_id(&path) else {
        return invalid_device_id();
    };
    let Ok(Json(request)) = request else {
        return ApiError::invalid_request("invalid_replacement_request").into_response();
    };
    let Some(spare) = DeviceId::parse(&request.spare_device_id).filter(|id| *id != original) else {
        return invalid_device_id();
    };
    let Some(previous) = Uuid::parse_str(&request.previous_binding_id)
        .ok()
        .filter(|id| id.to_string() == request.previous_binding_id && id.get_version_num() == 7)
    else {
        return ApiError::invalid_request("invalid_previous_binding").into_response();
    };
    if !request.original_isolated {
        return ApiError::conflict("original_isolation_required").into_response();
    }
    match state
        .device_control
        .replace_device(
            &admission,
            Replacement {
                original,
                previous,
                spare,
            },
            audit.context(),
        )
        .await
    {
        Ok((replacement_binding_id, changed)) => Json(ReplacementResponse {
            replacement_binding_id,
            replayed: !changed,
        })
        .into_response(),
        Err(e) => convergence_error(e).into_response(),
    }
}
