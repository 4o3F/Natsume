//! Thin administrator adapter for acceptance and optimistic decisions.
use crate::component::photo::PhotoComponent;
use crate::{
    component::photo::{PendingPhotoQuery, PhotoDecision},
    http::{
        Routes,
        error::ApiError,
        middleware::{self, audit::canonical_uuid},
    },
};
use axum::{
    Json,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use std::sync::Arc;

pub(crate) fn routes() -> Routes<Arc<PhotoComponent>> {
    vec![
        (
            "/photo/submissions",
            middleware::require_admin(get(pending)),
        ),
        (
            "/photo/imports/{import_id}/preview",
            middleware::require_admin(get(preview)),
        ),
        (
            "/photo/imports/{import_id}/commit",
            middleware::require_admin(post(commit)),
        ),
        (
            "/photo/imports/{import_id}/decisions",
            middleware::require_admin(post(decide)),
        ),
    ]
}

async fn pending(
    State(accept): State<Arc<PhotoComponent>>,
    query: Result<Query<PendingPhotoQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Ok(Query(query)) = query else {
        return Err(ApiError::invalid_request("photo_pending_query"));
    };
    Ok(Json(accept.pending(query).await?).into_response())
}

fn id(path: Result<Path<String>, PathRejection>) -> Option<uuid::Uuid> {
    let Path(raw) = path.ok()?;
    canonical_uuid(&raw)
}
async fn preview(
    State(accept): State<Arc<PhotoComponent>>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, ApiError> {
    let Some(id) = id(path) else {
        return Err(ApiError::invalid_request("photo_import_id"));
    };
    Ok(Json(accept.preview(id).await?).into_response())
}
async fn commit(
    State(accept): State<Arc<PhotoComponent>>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, ApiError> {
    let Some(id) = id(path) else {
        return Err(ApiError::invalid_request("photo_import_id"));
    };
    Ok(Json(accept.commit(id).await?).into_response())
}
async fn decide(
    State(accept): State<Arc<PhotoComponent>>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<PhotoDecision>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Some(id) = id(path) else {
        return Err(ApiError::invalid_request("photo_import_id"));
    };
    let Ok(Json(decision)) = body else {
        return Err(ApiError::invalid_request("photo_decision"));
    };
    Ok(Json(accept.decide(id, decision).await?).into_response())
}
