use crate::http::Routes;
use crate::http::middleware::audit::RequestAudit;

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use crate::component::{
    device::DeviceId,
    operator::OperatorIdentity,
    session::ForegroundTarget,
    target_submission::{
        BatchDetail, BatchSummary, TargetAction, TargetRejection, TargetScope,
        TargetSubmissionComponent, TargetSubmissionError, TargetSubmissionInput,
        TargetSubmissionRequest, TargetSubmissionResult,
    },
};

use super::{
    super::{error::ApiError, middleware},
    device::session::ForegroundTargetResponse,
};

pub(crate) fn operator_routes() -> Routes<TargetSubmissionState> {
    vec![
        (
            "/target-submissions",
            middleware::require_admin(post(submit_targets).get(recent_batches)),
        ),
        (
            "/target-submissions/{operation_id}",
            middleware::require_admin(get(batch_detail)),
        ),
    ]
}

#[derive(Clone)]
pub(crate) struct TargetSubmissionState {
    /// Shared target submission transactions and receipts.
    pub(crate) target_submission: Arc<TargetSubmissionComponent>,
    /// Shared coordinator for online scope and committed change publication.
    pub(crate) device_control: Arc<crate::device_control::DeviceControl>,
}

/// One durable, replayable Server target submission. No Client execution is awaited.
#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetSubmissionBody {
    operation_id: String,
    scope: TargetScopeBody,
    action: TargetActionBody,
}

#[derive(Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum TargetScopeBody {
    AllEnabled {},
    AllOnlineEnabled {},
    Devices { device_ids: Vec<String> },
}

#[derive(Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum TargetActionBody {
    SetForeground {
        foreground_target: ForegroundTargetResponse,
    },
    TerminateSession {},
    ResetHome {},
    PowerOff {},
}

impl TargetSubmissionBody {
    fn into_request(self) -> Option<TargetSubmissionInput> {
        let operation_id = Uuid::parse_str(&self.operation_id).ok()?;
        if operation_id.is_nil() || operation_id.hyphenated().to_string() != self.operation_id {
            return None;
        }
        let scope = match self.scope {
            TargetScopeBody::AllEnabled {} => TargetScope::AllEnabled,
            TargetScopeBody::AllOnlineEnabled {} => {
                return matches!(self.action, TargetActionBody::PowerOff {})
                    .then_some(TargetSubmissionInput::PowerOffAllOnline { operation_id });
            }
            TargetScopeBody::Devices { device_ids } => {
                if device_ids.is_empty() {
                    return None;
                }
                TargetScope::Devices(
                    device_ids
                        .iter()
                        .map(|id| DeviceId::parse(id))
                        .collect::<Option<_>>()?,
                )
            }
        };
        let action = match self.action {
            TargetActionBody::SetForeground { foreground_target } => {
                TargetAction::SetForeground(match foreground_target {
                    ForegroundTargetResponse::Waiting => ForegroundTarget::Waiting,
                    ForegroundTargetResponse::Contest => ForegroundTarget::Contest,
                })
            }
            TargetActionBody::TerminateSession {} => TargetAction::TerminateSession,
            TargetActionBody::ResetHome {} => TargetAction::ResetHome,
            TargetActionBody::PowerOff {} => return None,
        };
        Some(TargetSubmissionInput::Ready(TargetSubmissionRequest {
            operation_id,
            scope,
            action,
        }))
    }
}

#[derive(Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetSubmissionResponse {
    operation_id: String,
    results: Vec<DeviceSubmissionResponse>,
}

#[derive(Serialize, specta::Type)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DeviceSubmissionResponse {
    Submitted {
        device_id: String,
    },
    Rejected {
        device_id: String,
        code: TargetRejectionCode,
        message: &'static str,
    },
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TargetRejectionCode {
    DeviceNotFound,
    DeviceNotEnabled,
    InvalidDeviceState,
    InvalidTarget,
    EpochExhausted,
}

impl From<TargetSubmissionResult> for TargetSubmissionResponse {
    fn from(result: TargetSubmissionResult) -> Self {
        Self {
            operation_id: result.operation_id.hyphenated().to_string(),
            results: result
                .results
                .into_iter()
                .map(|row| {
                    let device_id = row.device_id.as_text();
                    let Some(rejection) = row.rejection else {
                        return DeviceSubmissionResponse::Submitted { device_id };
                    };
                    let (code, message) = match rejection {
                        TargetRejection::DeviceNotFound => {
                            (TargetRejectionCode::DeviceNotFound, "Device not found")
                        }
                        TargetRejection::DeviceNotEnabled => (
                            TargetRejectionCode::DeviceNotEnabled,
                            "Device is not enabled",
                        ),
                        TargetRejection::InvalidDeviceState => (
                            TargetRejectionCode::InvalidDeviceState,
                            "Device state is invalid",
                        ),
                        TargetRejection::InvalidTarget => (
                            TargetRejectionCode::InvalidTarget,
                            "Stored target is invalid",
                        ),
                        TargetRejection::EpochExhausted => (
                            TargetRejectionCode::EpochExhausted,
                            "Target epoch is exhausted",
                        ),
                    };
                    DeviceSubmissionResponse::Rejected {
                        device_id,
                        code,
                        message,
                    }
                })
                .collect(),
        }
    }
}

pub(in crate::http) async fn submit_targets(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<TargetSubmissionState>,
    Extension(identity): Extension<OperatorIdentity>,
    body: Result<Json<TargetSubmissionBody>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return ApiError::invalid_request("target_submission_body_rejected").into_response();
    };
    let Some(input) = body.into_request() else {
        return ApiError::invalid_request("target_submission_body_rejected").into_response();
    };
    let request = match state.device_control.prepare_target_submission(input).await {
        Ok(request) => request,
        Err(error) => {
            return ApiError::internal_error_from(error, "target_submission_clock_unavailable")
                .into_response();
        }
    };
    audit.record_operation(request.operation_id);
    match state
        .target_submission
        .submit(identity.operator_id(), request, audit.context())
        .await
    {
        Ok(outcome) => {
            for row in &outcome.result.results {
                audit.record_target(crate::journal::event::types::AuditTarget::Device(
                    row.device_id,
                ));
            }
            state.device_control.publish(outcome.change).await;
            Json(TargetSubmissionResponse::from(outcome.result)).into_response()
        }
        Err(TargetSubmissionError::OperationIdConflict) => {
            ApiError::conflict("target_submission_id_conflict").into_response()
        }
        Err(error @ TargetSubmissionError::InvalidPersistedFacts { .. }) => {
            ApiError::internal_error_from(error, "target_submission_invalid_persisted_facts")
                .into_response()
        }
        Err(error @ TargetSubmissionError::PersistenceFailed { .. }) => {
            ApiError::internal_error_from(error, "target_submission_persistence_failed")
                .into_response()
        }
    }
}

#[derive(Serialize, specta::Type)]
pub(crate) struct BatchDetailResponse {
    summary: Option<BatchSummary>,
    receipt: TargetSubmissionResponse,
    versions: Vec<BatchVersionResponse>,
}

#[derive(Serialize, specta::Type)]
pub(crate) struct BatchVersionResponse {
    device_id: String,
    submitted_version: String,
    current_version: Option<String>,
}

impl From<BatchDetail> for BatchDetailResponse {
    fn from(detail: BatchDetail) -> Self {
        Self {
            summary: detail.summary,
            receipt: detail.result.into(),
            versions: detail
                .versions
                .into_iter()
                .map(|(device_id, v)| BatchVersionResponse {
                    current_version: detail.current.get(&device_id).map(ToString::to_string),
                    submitted_version: v.to_string(),
                    device_id,
                })
                .collect(),
        }
    }
}

async fn recent_batches(
    State(state): State<TargetSubmissionState>,
    Extension(identity): Extension<OperatorIdentity>,
) -> Response {
    match state.target_submission.recent(identity.operator_id()).await {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => {
            ApiError::internal_error_from(error, "batch_history_unavailable").into_response()
        }
    }
}

async fn batch_detail(
    State(state): State<TargetSubmissionState>,
    Extension(identity): Extension<OperatorIdentity>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let Some(operation) = Uuid::parse_str(&id)
        .ok()
        .filter(|u| !u.is_nil() && u.to_string() == id)
    else {
        return ApiError::invalid_request("invalid_operation_id").into_response();
    };
    match state
        .target_submission
        .history(identity.operator_id(), operation)
        .await
    {
        Ok(Some(detail)) => Json(BatchDetailResponse::from(detail)).into_response(),
        Ok(None) => ApiError::not_found("batch_not_found").into_response(),
        Err(error) => {
            ApiError::internal_error_from(error, "batch_history_unavailable").into_response()
        }
    }
}

#[cfg(test)]
mod tests;
