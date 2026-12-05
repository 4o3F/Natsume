use std::sync::Arc;

use crate::http::Routes;
use crate::http::middleware::audit::{RequestAudit, canonical_uuid};

mod dto;
mod execution;
mod printers;

pub(crate) use dto::{
    PrintGenerationFailure, PrintRegistration, PrintRequest, PrintSource, PrintSourceIssued,
};

use axum::{
    Extension, Json,
    body::Bytes,
    extract::{
        DefaultBodyLimit, FromRequestParts, Path, State,
        rejection::{BytesRejection, JsonRejection},
    },
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse as _, Response},
    routing::{delete, get, post, put},
};
use serde::Deserialize;

use super::super::{error::ApiError, middleware};
use crate::component::print::{
    DOCUMENT_LIMIT, PrintComponent, PrintError, SourceIdentity, canonical_id,
};

pub(crate) fn source_routes() -> Routes<Arc<PrintComponent>> {
    use natsume_print_protocol::paths::{
        REQUEST_DOCUMENT_ROUTE, REQUEST_GENERATION_FAILURE_ROUTE, REQUEST_ROUTE, REQUESTS_ROUTE,
    };
    vec![
        (REQUESTS_ROUTE, post(register)),
        (REQUEST_ROUTE, get(get_request)),
        (REQUEST_GENERATION_FAILURE_ROUTE, post(generation_failure)),
        (
            REQUEST_DOCUMENT_ROUTE,
            put(upload).layer(DefaultBodyLimit::max(DOCUMENT_LIMIT)),
        ),
    ]
}

pub(crate) fn operator_routes() -> Routes<Arc<PrintComponent>> {
    let mut routes = vec![
        ("/print/queue", get(list_queue)),
        (
            "/print/sources",
            middleware::require_admin(post(create_source).get(list_sources)),
        ),
        (
            "/print/sources/{source_id}",
            middleware::require_admin(delete(revoke_source)),
        ),
    ];
    routes.extend(printers::operator_routes());
    routes.extend(execution::operator_routes());
    routes
}

pub(crate) fn public_routes(state: Arc<PrintComponent>) -> Routes<Arc<PrintComponent>> {
    printers::public_routes(state)
}

pub(crate) fn client_routes() -> Routes<Arc<PrintComponent>> {
    execution::client_routes()
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintSourceCreate {
    name: String,
}

/// Canonical path IDs reject Axum decoding failures using the public error envelope.
pub(in crate::http) struct PrintPathId(String);
impl<S: Send + Sync> FromRequestParts<S> for PrintPathId {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(id) = Path::<String>::from_request_parts(parts, state)
            .await
            // Malformed request input is a domain rejection; parser detail is irrelevant.
            .map_err(|_| ApiError::invalid_request("print_path"))?;
        canonical_id(&id)?;
        Ok(Self(id))
    }
}

pub(in crate::http) async fn list_queue(
    State(state): State<Arc<PrintComponent>>,
) -> Result<Response, ApiError> {
    Ok(Json(state.list_queue().await?).into_response())
}

pub(in crate::http) async fn create_source(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<PrintComponent>>,
    body: Result<Json<PrintSourceCreate>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("print_json"));
    };
    let source = state.create_source(body.name).await?;
    if let Some(id) = canonical_uuid(&source.source_id) {
        audit.record_target(crate::journal::event::types::AuditTarget::PrintSource(id));
    }
    Ok(Json(PrintSourceIssued::from(source)).into_response())
}

pub(in crate::http) async fn list_sources(
    State(state): State<Arc<PrintComponent>>,
) -> Result<Response, ApiError> {
    let sources = state.list_sources().await?;
    Ok(Json(
        sources
            .into_iter()
            .map(PrintSource::from)
            .collect::<Vec<_>>(),
    )
    .into_response())
}

pub(in crate::http) async fn revoke_source(
    State(state): State<Arc<PrintComponent>>,
    PrintPathId(id): PrintPathId,
) -> Result<StatusCode, ApiError> {
    state.revoke_source(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::http) async fn register(
    State(state): State<Arc<PrintComponent>>,
    Extension(source): Extension<SourceIdentity>,
    body: Result<Json<PrintRegistration>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("print_json"));
    };
    let request = state.register(source, body.into()).await?;
    Ok(Json(PrintRequest::from(request)).into_response())
}

pub(in crate::http) async fn get_request(
    State(state): State<Arc<PrintComponent>>,
    Extension(source): Extension<SourceIdentity>,
    PrintPathId(id): PrintPathId,
) -> Result<Response, ApiError> {
    let request = state.get(source, id).await?;
    Ok(Json(PrintRequest::from(request)).into_response())
}

pub(in crate::http) async fn generation_failure(
    State(state): State<Arc<PrintComponent>>,
    Extension(source): Extension<SourceIdentity>,
    PrintPathId(id): PrintPathId,
    body: Result<Json<PrintGenerationFailure>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("print_json"));
    };
    let request = state.generation_failure(source, id, body.into()).await?;
    Ok(Json(PrintRequest::from(request)).into_response())
}

pub(in crate::http) async fn upload(
    State(state): State<Arc<PrintComponent>>,
    Extension(source): Extension<SourceIdentity>,
    PrintPathId(id): PrintPathId,
    headers: axum::http::HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        != Some("application/pdf")
    {
        return Err(ApiError::invalid_request("print_pdf_content_type"));
    }
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return Err(PrintError::TooLarge.into());
        }
        Err(_) => return Err(ApiError::invalid_request("print_pdf_body")),
    };
    let request = state.upload(source, id, bytes.to_vec()).await?;
    Ok(Json(PrintRequest::from(request)).into_response())
}

impl From<PrintError> for ApiError {
    fn from(error: PrintError) -> Self {
        use crate::http::error::ApiErrorCode;
        match error {
            PrintError::Invalid => Self::invalid_request("print_invalid"),
            PrintError::Authentication => Self::authentication_failed("print_authentication"),
            PrintError::NotFound => Self::not_found("print_not_found"),
            PrintError::Conflict => Self::conflict("print_conflict"),
            PrintError::TooLarge => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                ApiErrorCode::PayloadTooLarge,
                "print_document_too_large",
            ),
            PrintError::Persistence { .. }
            | PrintError::Storage { .. }
            | PrintError::Executor { .. }
            | PrintError::Entropy { .. }
            | PrintError::Expiry { .. }
            | PrintError::StatePoisoned { .. } => {
                Self::internal_error_from(error, "print_persistence")
            }
            PrintError::RateLimited => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Too Many Requests",
                ApiErrorCode::RateLimited,
                "print_pairing_rate_limit",
            ),
        }
    }
}
