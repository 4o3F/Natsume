//! Phase-specific Photo authentication; no Operator credential reaches a client.
use crate::component::photo::PhotoComponent;
use std::sync::Arc;
pub(crate) mod acceptance;
pub(crate) mod delivery;
mod error;
pub(crate) mod imports;

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{
        ConnectInfo, DefaultBodyLimit, FromRequest as _, Path, Request, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use serde::Deserialize;

use crate::http::middleware::audit::{RequestAudit, canonical_uuid};
use crate::{
    component::photo::{CredentialUse, PendingEnrollment, SourceState},
    http::{Routes, error::ApiError, middleware},
    journal::event::types::AuditTarget,
    tls::PeerAddress,
};

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhotoSourceCreate {
    name: String,
}
#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhotoSourceStateUpdate {
    state: SourceState,
}
#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhotoPairingCodeRequest {}
pub(crate) use natsume_photo_protocol::{
    PhotoConfirmation, PhotoInitializationComplete, PhotoPairRequest,
};

pub(crate) fn operator_routes() -> Routes<Arc<PhotoComponent>> {
    vec![
        (
            "/photo/sources",
            middleware::require_admin(post(create_source).get(list_sources)),
        ),
        (
            "/photo/sources/{source_id}/pairing-code",
            middleware::require_admin(post(issue_code)),
        ),
        (
            "/photo/sources/{source_id}/reset-enrollment",
            middleware::require_admin(post(reset_enrollment)),
        ),
        (
            "/photo/sources/{source_id}/state",
            middleware::require_admin(post(update_state)),
        ),
    ]
}

/// Publicly mounted, like Print confirmation. Every route except pairing
/// authenticates its Photo-only credential before accessing protected state.
pub(crate) fn enrollment_routes() -> Routes<Arc<PhotoComponent>> {
    vec![
        ("/photo/enrollment/pair", post(pair)),
        ("/photo/enrollment/confirm", post(confirm)),
        ("/photo/client/initialization", post(initialization)),
        ("/photo/client/resources/{sha256}", get(resource)),
        ("/photo/client/initialization/complete", post(complete)),
    ]
    .into_iter()
    .map(|(path, routes)| (path, routes.layer(DefaultBodyLimit::max(8192))))
    .collect()
}

fn bearer(headers: &HeaderMap) -> Result<&str, ApiError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let token = values
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    token
        .filter(|_| values.next().is_none())
        .ok_or_else(|| ApiError::authentication_failed("photo_missing_credential"))
}

async fn create_source(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<PhotoComponent>>,
    body: Result<Json<PhotoSourceCreate>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("photo_source_json"));
    };
    let source = state.create_source(body.name).await?;
    if let Some(id) = canonical_uuid(source.source_id.as_str()) {
        audit.record_target(AuditTarget::PhotoSource(id));
    }
    Ok((StatusCode::CREATED, Json(source)).into_response())
}
async fn list_sources(State(state): State<Arc<PhotoComponent>>) -> Result<Response, ApiError> {
    Ok(Json(state.list_sources().await?).into_response())
}
async fn issue_code(
    State(state): State<Arc<PhotoComponent>>,
    path: Result<Path<natsume_photo_protocol::SourceId>, PathRejection>,
    body: Result<Json<PhotoPairingCodeRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Path(id)) = path else {
        return Err(ApiError::invalid_request("photo_identifier"));
    };
    let Ok(Json(_body)) = body else {
        return Err(ApiError::invalid_request("photo_pairing_code_json"));
    };
    Ok(Json(state.issue_code(id, PendingEnrollment::Preserve).await?).into_response())
}
async fn reset_enrollment(
    State(state): State<Arc<PhotoComponent>>,
    path: Result<Path<natsume_photo_protocol::SourceId>, PathRejection>,
) -> Result<Response, ApiError> {
    let Ok(Path(id)) = path else {
        return Err(ApiError::invalid_request("photo_identifier"));
    };
    Ok(Json(state.issue_code(id, PendingEnrollment::Replace).await?).into_response())
}
async fn update_state(
    State(state): State<Arc<PhotoComponent>>,
    path: Result<Path<natsume_photo_protocol::SourceId>, PathRejection>,
    body: Result<Json<PhotoSourceStateUpdate>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Ok(Path(id)) = path else {
        return Err(ApiError::invalid_request("photo_identifier"));
    };
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("photo_source_state_json"));
    };
    state.set_state(id, body.state).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn pair(
    State(state): State<Arc<PhotoComponent>>,
    request: Request,
) -> Result<Response, ApiError> {
    let Some(ConnectInfo(PeerAddress(peer))) =
        request.extensions().get::<ConnectInfo<PeerAddress>>()
    else {
        return Err(ApiError::unavailable("photo_pairing_peer_unavailable"));
    };
    state.admit_pairing(*peer)?;
    let Ok(Json(body)) = Json::<PhotoPairRequest>::from_request(request, &state).await else {
        return Err(ApiError::invalid_request("photo_pairing_json"));
    };
    Ok((StatusCode::CREATED, Json(state.pair(body).await?)).into_response())
}
async fn mutation_token(
    state: &PhotoComponent,
    headers: &HeaderMap,
    purpose: CredentialUse,
) -> Result<String, ApiError> {
    let token = bearer(headers)?.to_owned();
    state.check_token(&token, purpose).await?;
    Ok(token)
}
async fn confirm(
    State(state): State<Arc<PhotoComponent>>,
    request: Request,
) -> Result<Response, ApiError> {
    let token = mutation_token(&state, request.headers(), CredentialUse::Initialization).await?;
    let Ok(Json(body)) = Json::<PhotoConfirmation>::from_request(request, &state).await else {
        return Err(ApiError::invalid_request("photo_confirmation_json"));
    };
    Ok(Json(state.confirm(&token, body).await?).into_response())
}
async fn initialization(
    State(state): State<Arc<PhotoComponent>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = bearer(&headers)?;
    let download = state.initialize(token).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::ETAG, format!("\"{}\"", download.sha256)),
        ],
        download.json,
    )
        .into_response())
}
async fn resource(
    State(state): State<Arc<PhotoComponent>>,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Ok(Path(hash)) = path else {
        return Err(ApiError::invalid_request("photo_resource_path"));
    };
    let token = bearer(&headers)?;
    let download = state.resource(token, &hash).await?;
    // Retain capacity until the response stream is consumed/dropped.
    let stream = futures_util::stream::unfold(
        (Some(download.bytes), download.permit),
        |(bytes, permit)| async move {
            bytes.map(|bytes| (Ok::<_, std::io::Error>(Bytes::from(bytes)), (None, permit)))
        },
    );
    Ok((
        [(header::CONTENT_TYPE, "image/png")],
        Body::from_stream(stream),
    )
        .into_response())
}
async fn complete(
    State(state): State<Arc<PhotoComponent>>,
    request: Request,
) -> Result<StatusCode, ApiError> {
    let token = mutation_token(&state, request.headers(), CredentialUse::Completion).await?;
    let Ok(Json(body)) = Json::<PhotoInitializationComplete>::from_request(request, &state).await
    else {
        return Err(ApiError::invalid_request("photo_completion_json"));
    };
    state.complete(&token, body).await?;
    Ok(StatusCode::NO_CONTENT)
}
