use std::sync::Arc;

use crate::http::Routes;
use crate::http::middleware::audit::RequestAudit;
use crate::journal::event::types::{AuditTarget, OperatorId};

mod dto;

use self::dto::SecretValue;
pub(crate) use self::dto::{
    OperatorAccountPath, OperatorAccountResponse, OperatorInvitationIssuedResponse,
    OperatorInvitationPath, OperatorInvitationResponse, OperatorPasswordChangeRequest,
    OperatorPasswordResetInspectionResponse, OperatorPasswordResetIssuedResponse,
    OperatorPasswordResetRequest, OperatorRegistrationInspectionResponse,
    OperatorRegistrationRequest, OperatorRoleRequest, OperatorTokenRequest,
};
use super::super::{cookie, error::ApiError, middleware};
use crate::component::operator::{OperatorComponent, OperatorError, OperatorIdentity};
use axum::{
    Extension, Json,
    extract::{FromRequest, Path, Request, State, rejection::JsonRejection},
    http::StatusCode,
    middleware::{self as axum_middleware, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use uuid::Uuid;

pub(crate) fn public_routes(state: Arc<OperatorComponent>) -> Routes<Arc<OperatorComponent>> {
    let logged_out = axum_middleware::from_fn_with_state(state, require_logged_out);
    vec![
        (
            "/operator/register/inspect",
            post(inspect_registration).route_layer(logged_out.clone()),
        ),
        (
            "/operator/register",
            post(register_operator).route_layer(logged_out.clone()),
        ),
        (
            "/operator/password/reset/inspect",
            post(inspect_password_reset).route_layer(logged_out.clone()),
        ),
        (
            "/operator/password/reset",
            post(reset_password).route_layer(logged_out),
        ),
    ]
}

pub(crate) fn operator_routes() -> Routes<Arc<OperatorComponent>> {
    vec![
        (
            "/operator/accounts",
            middleware::require_admin(get(list_accounts)),
        ),
        (
            "/operator/accounts/{operator_id}",
            middleware::require_admin(patch(update_account).delete(delete_account)),
        ),
        (
            "/operator/invitations",
            middleware::require_admin(get(list_invitations).post(create_invitation)),
        ),
        (
            "/operator/invitations/{invite_id}",
            middleware::require_admin(delete(revoke_invitation)),
        ),
        (
            "/operator/invitations/{invite_id}/actions/regenerate",
            middleware::require_admin(post(regenerate_invitation)),
        ),
        (
            "/operator/accounts/{operator_id}/password-resets",
            middleware::require_admin(post(create_password_reset)),
        ),
        ("/operator/password/change", post(change_password)),
    ]
}

async fn require_logged_out(
    State(state): State<Arc<OperatorComponent>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if let Ok(credential) = cookie::session_credential(request.headers()) {
        match state.authenticate_session(credential).await {
            Ok(identity) => {
                if let Some(audit) = request.extensions().get::<RequestAudit>() {
                    audit.record_actor(identity);
                }
                return Err(logout_required());
            }
            Err(OperatorError::SessionAuthenticationFailed) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(next.run(request).await)
}

fn parse_id(value: &str) -> Result<Uuid, ApiError> {
    let id = Uuid::parse_str(value)
        // Malformed request input is a domain rejection; parser detail is irrelevant.
        .map_err(|_| ApiError::invalid_request("operator_id_not_canonical_uuid_v7"))?;
    if id.get_version_num() != 7 || id.to_string() != value {
        return Err(ApiError::invalid_request(
            "operator_id_not_canonical_uuid_v7",
        ));
    }
    Ok(id)
}

fn now_ms() -> Result<i64, ApiError> {
    i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000)
        .map_err(|error| ApiError::internal_error_from(error, "operator_clock_invalid"))
}

fn clear_session(response: Response) -> Response {
    cookie::with_clearing_session_cookie(response).unwrap_or_else(|error| {
        ApiError::internal_error_from(&error, "operator_clearing_cookie_failed").into_response()
    })
}

pub(in crate::http) async fn list_accounts(
    State(state): State<Arc<OperatorComponent>>,
) -> Result<Response, ApiError> {
    let accounts = state.list_accounts().await?;
    Ok(Json(
        accounts
            .into_iter()
            .map(OperatorAccountResponse::from)
            .collect::<Vec<_>>(),
    )
    .into_response())
}

pub(in crate::http) async fn update_account(
    State(state): State<Arc<OperatorComponent>>,
    Path(path): Path<OperatorAccountPath>,
    request: Request,
) -> Result<StatusCode, ApiError> {
    let target = parse_id(&path.operator_id)?;
    let Ok(Json(request)) = Json::<OperatorRoleRequest>::from_request(request, &state).await else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    state.change_role(target, request.role.into()).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::http) async fn delete_account(
    State(state): State<Arc<OperatorComponent>>,
    Extension(actor): Extension<OperatorIdentity>,
    Path(path): Path<OperatorAccountPath>,
) -> Result<Response, ApiError> {
    let target = parse_id(&path.operator_id)?;
    state.delete_account(target).await?;
    Ok(if target == actor.operator_id() {
        clear_session(StatusCode::NO_CONTENT.into_response())
    } else {
        StatusCode::NO_CONTENT.into_response()
    })
}

pub(in crate::http) async fn list_invitations(
    State(state): State<Arc<OperatorComponent>>,
) -> Result<Response, ApiError> {
    let invitations = state.list_invitations().await?;
    let now = now_ms()?;
    Ok(Json(
        invitations
            .into_iter()
            .map(|invitation| OperatorInvitationResponse::new(&invitation, now))
            .collect::<Vec<_>>(),
    )
    .into_response())
}

pub(in crate::http) async fn create_invitation(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    Extension(actor): Extension<OperatorIdentity>,
    request: Result<Json<OperatorRoleRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    let issued = state
        .issue_invitation(actor.operator_id(), request.role.into())
        .await?;
    audit.record_target(AuditTarget::Invitation(issued.invitation.invitation_id));
    let now = now_ms()?;
    Ok((
        StatusCode::CREATED,
        Json(OperatorInvitationIssuedResponse {
            invitation: OperatorInvitationResponse::new(&issued.invitation, now),
            token: SecretValue::new(issued.token.expose()),
        }),
    )
        .into_response())
}

pub(in crate::http) async fn revoke_invitation(
    State(state): State<Arc<OperatorComponent>>,
    Path(path): Path<OperatorInvitationPath>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&path.invite_id)?;
    state.revoke_invitation(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::http) async fn regenerate_invitation(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    Extension(actor): Extension<OperatorIdentity>,
    Path(path): Path<OperatorInvitationPath>,
) -> Result<Response, ApiError> {
    let id = parse_id(&path.invite_id)?;
    let issued = state.regenerate_invitation(actor.operator_id(), id).await?;
    audit.record_target(AuditTarget::Invitation(issued.invitation.invitation_id));
    let now = now_ms()?;
    Ok((
        StatusCode::CREATED,
        Json(OperatorInvitationIssuedResponse {
            invitation: OperatorInvitationResponse::new(&issued.invitation, now),
            token: SecretValue::new(issued.token.expose()),
        }),
    )
        .into_response())
}

pub(in crate::http) async fn create_password_reset(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    Extension(actor): Extension<OperatorIdentity>,
    Path(path): Path<OperatorAccountPath>,
) -> Result<Response, ApiError> {
    let target = parse_id(&path.operator_id)?;
    let issued = state
        .issue_password_reset(actor.operator_id(), target, audit.context())
        .await?;
    audit.record_target(AuditTarget::PasswordReset(issued.reset.reset_id));
    Ok((
        StatusCode::CREATED,
        Json(OperatorPasswordResetIssuedResponse {
            operator_id: issued.reset.operator_id,
            reset_id: issued.reset.reset_id,
            username: issued.reset.username,
            expires_at_unix_ms: issued.reset.expires_at_unix_ms,
            token: SecretValue::new(issued.token.expose()),
        }),
    )
        .into_response())
}

pub(in crate::http) async fn inspect_registration(
    State(state): State<Arc<OperatorComponent>>,
    request: Result<Json<OperatorTokenRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    let invitation = state
        .inspect_invitation(request.token.into_string())
        .await?;
    Ok(Json(OperatorRegistrationInspectionResponse {
        role: invitation.role.into(),
    })
    .into_response())
}

pub(in crate::http) async fn register_operator(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    request: Result<Json<OperatorRegistrationRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    let identity = state
        .register(
            request.token.into_string(),
            request.username.clone(),
            request.password.into_string(),
            request.password_confirmation.into_string(),
            audit.context(),
        )
        .await?;
    audit.record_target(AuditTarget::Operator(OperatorId::from_committed_operator(
        identity.operator_id(),
    )));
    Ok((
        StatusCode::CREATED,
        Json(OperatorAccountResponse {
            operator_id: identity.operator_id(),
            username: request.username,
            role: identity.role().into(),
        }),
    )
        .into_response())
}

pub(in crate::http) async fn inspect_password_reset(
    State(state): State<Arc<OperatorComponent>>,
    request: Result<Json<OperatorTokenRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    let reset = state
        .inspect_password_reset(request.token.into_string())
        .await?;
    Ok(Json(OperatorPasswordResetInspectionResponse {
        username: reset.username,
    })
    .into_response())
}

pub(in crate::http) async fn reset_password(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    request: Result<Json<OperatorPasswordResetRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    let operator_id = state
        .consume_password_reset(
            request.token.into_string(),
            request.password.into_string(),
            request.password_confirmation.into_string(),
            audit.context(),
        )
        .await?;
    audit.record_target(AuditTarget::Operator(OperatorId::from_committed_operator(
        operator_id,
    )));
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::http) async fn change_password(
    Extension(audit): Extension<RequestAudit>,
    State(state): State<Arc<OperatorComponent>>,
    Extension(actor): Extension<OperatorIdentity>,
    request: Result<Json<OperatorPasswordChangeRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(request)) = request else {
        return Err(ApiError::invalid_request("operator_form_rejected"));
    };
    state
        .change_password(
            actor.operator_id(),
            request.current_password.into_string(),
            request.password.into_string(),
            request.password_confirmation.into_string(),
            audit.context(),
        )
        .await
        .map_err(map_password_change_error)?;
    Ok(clear_session(StatusCode::NO_CONTENT.into_response()))
}

/// Each arm names its own static discriminant, so the exhaustive match keeps
/// every typed failure mode distinguishable in logs without widening the
/// published `code`.
impl From<crate::component::operator::OperatorError> for ApiError {
    fn from(error: crate::component::operator::OperatorError) -> Self {
        use crate::component::operator::OperatorError;
        use crate::http::error::ApiErrorCode;
        match error {
            OperatorError::SignInBusy => Self::unavailable("operator_sign_in_busy"),
            OperatorError::CredentialsTooLong => {
                Self::invalid_request("operator_credentials_too_long")
            }
            OperatorError::AuthenticationFailed => {
                Self::authentication_failed("operator_authentication_failed")
            }
            OperatorError::SessionAuthenticationFailed => {
                Self::authentication_failed("operator_session_authentication_failed")
            }
            OperatorError::SessionCleanup { .. } => {
                Self::authentication_failed("operator_store_transaction_failed").report_from(error)
            }
            OperatorError::InvalidSessionCredential => {
                Self::authentication_failed("operator_invalid_session_credential")
            }
            OperatorError::AuthorizationDenied => {
                Self::authorization_denied("operator_authorization_denied")
            }
            OperatorError::PersistenceFailed { .. } => {
                Self::internal_error_from(error, "operator_persistence_failed")
            }
            OperatorError::PasswordTaskFailed { .. } => {
                Self::internal_error_from(error, "operator_password_task_failed")
            }
            OperatorError::PasswordVerificationFailed
            | OperatorError::PasswordVerification { .. } => {
                Self::internal_error_from(error, "operator_password_verification_failed")
            }
            OperatorError::InvalidPersistedIdentity { .. } => {
                Self::internal_error_from(error, "operator_invalid_persisted_identity")
            }
            OperatorError::InvalidPersistedRole => {
                Self::internal_error_from(error, "operator_invalid_persisted_role")
            }
            OperatorError::EntropyUnavailable { .. } => {
                Self::internal_error_from(error, "operator_entropy_unavailable")
            }
            OperatorError::InvalidHashingParameters { .. } => {
                Self::internal_error_from(error, "operator_invalid_hashing_parameters")
            }
            OperatorError::SaltEncodingFailed { .. } => {
                Self::internal_error_from(error, "operator_salt_encoding_failed")
            }
            OperatorError::PasswordHashingFailed { .. } => {
                Self::internal_error_from(error, "operator_password_hashing_failed")
            }
            OperatorError::EmptyLoginName => Self::invalid_request("operator_empty_login_name"),
            OperatorError::InvalidNewLoginName => {
                Self::invalid_request("operator_invalid_new_login_name")
            }
            OperatorError::InvalidNewPassword => {
                Self::invalid_request("operator_invalid_new_password")
            }
            OperatorError::PasswordMismatch => Self::invalid_request("operator_password_mismatch"),
            OperatorError::OperatorNotFound => Self::not_found("operator_not_found"),
            OperatorError::LoginNameConflict => Self::new(
                StatusCode::CONFLICT,
                "Conflict",
                ApiErrorCode::OperatorLoginNameConflict,
                "operator_login_name_conflict",
            ),
            OperatorError::LastAdmin => Self::new(
                StatusCode::CONFLICT,
                "Conflict",
                ApiErrorCode::OperatorLastAdmin,
                "operator_last_admin",
            ),
            OperatorError::LinkUnavailable => Self::new(
                StatusCode::GONE,
                "Gone",
                ApiErrorCode::OperatorLinkUnavailable,
                "operator_link_unavailable",
            ),
            OperatorError::CredentialChanged => Self::new(
                StatusCode::CONFLICT,
                "Conflict",
                ApiErrorCode::OperatorCredentialChanged,
                "operator_credential_changed",
            ),
        }
    }
}

pub(in crate::http) fn map_password_change_error(
    error: crate::component::operator::OperatorError,
) -> ApiError {
    use crate::component::operator::OperatorError;
    use crate::http::error::ApiErrorCode;
    match error {
        OperatorError::AuthenticationFailed => ApiError::new(
            StatusCode::BAD_REQUEST,
            "Bad Request",
            ApiErrorCode::OperatorCurrentPasswordInvalid,
            "operator_current_password_invalid",
        ),
        other => ApiError::from(other),
    }
}

pub(in crate::http) fn logout_required() -> ApiError {
    use crate::http::error::ApiErrorCode;
    ApiError::new(
        StatusCode::CONFLICT,
        "Conflict",
        ApiErrorCode::OperatorLogoutRequired,
        "operator_logout_required",
    )
}

#[cfg(test)]
mod tests;
