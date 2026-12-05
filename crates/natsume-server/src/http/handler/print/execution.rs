use std::sync::Arc;

use crate::http::Routes;

use axum::{
    Extension, Json,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{StatusCode, header},
    response::{IntoResponse as _, Response},
    routing::{get, post, put},
};

use super::{ApiError, PrintComponent, PrintPathId, middleware};
use crate::component::print::{
    ClientIdentity,
    execution::{AttemptReport, JobIdentity, PrintClaim, PrintRequeue},
};

pub(super) fn client_routes() -> Routes<Arc<PrintComponent>> {
    use natsume_print_protocol::paths::{
        CLIENT_ATTEMPT_DOCUMENT_ROUTE, CLIENT_ATTEMPT_JOB_ROUTE, CLIENT_ATTEMPT_REPORTS_ROUTE,
        CLIENT_ATTEMPT_ROUTE, CLIENT_ATTEMPTS_CURRENT_ROUTE, CLIENT_CLAIMS_ROUTE,
    };
    vec![
        (CLIENT_CLAIMS_ROUTE, post(claim)),
        (CLIENT_ATTEMPTS_CURRENT_ROUTE, get(current)),
        (CLIENT_ATTEMPT_ROUTE, get(attempt)),
        (CLIENT_ATTEMPT_JOB_ROUTE, put(register_job)),
        (CLIENT_ATTEMPT_REPORTS_ROUTE, post(report)),
        (CLIENT_ATTEMPT_DOCUMENT_ROUTE, get(document)),
    ]
}

pub(super) fn operator_routes() -> Routes<Arc<PrintComponent>> {
    vec![
        (
            "/print/executions/{ready_sequence}/requeue",
            middleware::require_admin(post(requeue)),
        ),
        ("/print/executions", get(executions)),
    ]
}

async fn claim(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
    body: Result<Json<PrintClaim>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(input)) = body else {
        return Err(ApiError::invalid_request("print_claim_json"));
    };
    Ok(Json(state.claim(client, input).await?).into_response())
}

async fn current(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
) -> Result<Response, ApiError> {
    Ok(Json(state.current_attempt(client).await?).into_response())
}

async fn attempt(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
    PrintPathId(id): PrintPathId,
) -> Result<Response, ApiError> {
    Ok(Json(state.get_attempt(client, id).await?).into_response())
}

async fn register_job(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
    PrintPathId(id): PrintPathId,
    body: Result<Json<JobIdentity>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(job)) = body else {
        return Err(ApiError::invalid_request("print_job_json"));
    };
    Ok(Json(state.register_job(client, id, job).await?).into_response())
}

async fn report(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
    PrintPathId(id): PrintPathId,
    body: Result<Json<AttemptReport>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(report)) = body else {
        return Err(ApiError::invalid_request("print_report_json"));
    };
    Ok(Json(state.report_attempt(client, id, report).await?).into_response())
}

async fn document(
    State(state): State<Arc<PrintComponent>>,
    Extension(client): Extension<ClientIdentity>,
    PrintPathId(id): PrintPathId,
) -> Result<Response, ApiError> {
    let bytes = state.attempt_document(client, id).await?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

async fn requeue(
    State(state): State<Arc<PrintComponent>>,
    path: Result<Path<i64>, PathRejection>,
    body: Result<Json<PrintRequeue>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Ok(Path(sequence)) = path else {
        return Err(ApiError::invalid_request("print_execution_sequence"));
    };
    let Ok(Json(input)) = body else {
        return Err(ApiError::invalid_request("print_requeue_json"));
    };
    state.requeue(sequence, input).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn executions(State(state): State<Arc<PrintComponent>>) -> Result<Response, ApiError> {
    Ok(Json(state.list_executions().await?).into_response())
}
