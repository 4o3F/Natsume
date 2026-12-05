use std::sync::Arc;

use crate::http::Routes;
use crate::http::middleware::audit::{RequestAudit, canonical_uuid};
use axum::Extension;

use axum::{
    Json,
    extract::{ConnectInfo, Request, State, rejection::JsonRejection},
    http::{StatusCode, header},
    middleware::{self as axum_middleware, Next},
    response::{IntoResponse as _, Response},
    routing::{delete, post},
};
use serde::Deserialize;

use super::{ApiError, PrintComponent, PrintError, PrintPathId, middleware};
use crate::tls::PeerAddress;

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintPrinterCreate {
    name: String,
}

#[derive(Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintClientPair {
    code: String,
}

pub(super) fn operator_routes() -> Routes<Arc<PrintComponent>> {
    vec![
        (
            "/print/printers",
            middleware::require_admin(post(create).get(list)),
        ),
        (
            "/print/printers/{printer_id}/pairing-code",
            middleware::require_admin(post(issue_code)),
        ),
        (
            "/print/printers/{printer_id}/binding",
            middleware::require_admin(delete(clear_binding)),
        ),
    ]
}

pub(super) fn public_routes(state: Arc<PrintComponent>) -> Routes<Arc<PrintComponent>> {
    vec![
        (
            "/print/client/pair",
            post(pair).route_layer(axum_middleware::from_fn_with_state(state, pairing_limit)),
        ),
        ("/print/client/confirmation", post(confirm)),
    ]
}

async fn pairing_limit(
    State(state): State<Arc<PrintComponent>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    // Only the TLS listener's socket-observed IP is trusted, never forwarded headers.
    let Some(ConnectInfo(PeerAddress(peer))) =
        request.extensions().get::<ConnectInfo<PeerAddress>>()
    else {
        return Err(ApiError::unavailable("print_pairing_peer_unavailable"));
    };
    state.admit_pairing(*peer)?;
    Ok(next.run(request).await)
}

async fn create(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<PrintComponent>>,
    body: Result<Json<PrintPrinterCreate>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("print_printer_json"));
    };
    let printer = state.create_printer(body.name).await?;
    if let Some(id) = canonical_uuid(&printer.printer_id) {
        audit.record_target(crate::journal::event::types::AuditTarget::Printer(id));
    }
    Ok(Json(printer).into_response())
}

async fn list(State(state): State<Arc<PrintComponent>>) -> Result<Response, ApiError> {
    Ok(Json(state.list_printers().await?).into_response())
}

async fn issue_code(
    State(state): State<Arc<PrintComponent>>,
    PrintPathId(id): PrintPathId,
) -> Result<Response, ApiError> {
    Ok(Json(state.issue_pairing_code(id).await?).into_response())
}

async fn clear_binding(
    State(state): State<Arc<PrintComponent>>,
    PrintPathId(id): PrintPathId,
) -> Result<StatusCode, ApiError> {
    state.clear_printer_binding(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pair(
    State(state): State<Arc<PrintComponent>>,
    body: Result<Json<PrintClientPair>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(body)) = body else {
        return Err(ApiError::invalid_request("print_pairing_json"));
    };
    Ok(Json(state.pair_client(&body.code).await?).into_response())
}

async fn confirm(
    State(state): State<Arc<PrintComponent>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    let token = authorization
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(token) = token.filter(|_| authorization.next().is_none()) else {
        return Err(PrintError::Authentication.into());
    };
    Ok(Json(state.confirm_client(token).await?).into_response())
}
