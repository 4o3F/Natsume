use std::borrow::Cow;

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

#[derive(Serialize, specta::Type)]
struct ErrorResponse {
    title: Cow<'static, str>,
    status: u16,
    code: &'static str,
}

/// Closed set emitted by the current HTTP API. This type belongs to the HTTP
/// adapter; it is not a domain error or a cross-transport registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::http) enum ApiErrorCode {
    AuthenticationFailed,
    AuthorizationDenied,
    InvalidRequest,
    PayloadTooLarge,
    RateLimited,
    ResourceConflict,
    ResourceNotFound,
    InternalError,
    ServiceUnavailable,
    InvalidIncident,
    IncidentRevisionChanged,
    IncidentLimitReached,
    IncidentResolved,
    IncidentNotFound,
    ImportCandidateInvalid,
    ImportCandidatePending,
    ImportCandidateUnavailable,
    ImportPreviewStale,
    ImportSeatOccupied,
    OperatorLoginNameConflict,
    OperatorLastAdmin,
    OperatorCredentialChanged,
    OperatorLinkUnavailable,
    OperatorCurrentPasswordInvalid,
    OperatorLogoutRequired,
}

impl ApiErrorCode {
    pub(in crate::http) const fn as_str(self) -> &'static str {
        match self {
            Self::AuthenticationFailed => "AUTHENTICATION_FAILED",
            Self::AuthorizationDenied => "AUTHORIZATION_DENIED",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::PayloadTooLarge => "PAYLOAD_TOO_LARGE",
            Self::RateLimited => "RATE_LIMITED",
            Self::ResourceConflict => "RESOURCE_CONFLICT",
            Self::ResourceNotFound => "RESOURCE_NOT_FOUND",
            Self::InternalError => "INTERNAL_ERROR",
            Self::ServiceUnavailable => "SERVICE_UNAVAILABLE",
            Self::InvalidIncident => "INVALID_INCIDENT",
            Self::IncidentRevisionChanged => "INCIDENT_REVISION_CHANGED",
            Self::IncidentLimitReached => "INCIDENT_LIMIT_REACHED",
            Self::IncidentResolved => "INCIDENT_RESOLVED",
            Self::IncidentNotFound => "INCIDENT_NOT_FOUND",
            Self::ImportCandidateInvalid => "IMPORT_CANDIDATE_INVALID",
            Self::ImportCandidatePending => "IMPORT_CANDIDATE_PENDING",
            Self::ImportCandidateUnavailable => "IMPORT_CANDIDATE_UNAVAILABLE",
            Self::ImportPreviewStale => "IMPORT_PREVIEW_STALE",
            Self::ImportSeatOccupied => "IMPORT_SEAT_OCCUPIED",
            Self::OperatorLoginNameConflict => "OPERATOR_LOGIN_NAME_CONFLICT",
            Self::OperatorLastAdmin => "OPERATOR_LAST_ADMIN",
            Self::OperatorCredentialChanged => "OPERATOR_CREDENTIAL_CHANGED",
            Self::OperatorLinkUnavailable => "OPERATOR_LINK_UNAVAILABLE",
            Self::OperatorCurrentPasswordInvalid => "OPERATOR_CURRENT_PASSWORD_INVALID",
            Self::OperatorLogoutRequired => "OPERATOR_LOGOUT_REQUIRED",
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::http) struct ApiErrorMetadata {
    /// Closed public API code selected by the HTTP adapter.
    pub(in crate::http) code: ApiErrorCode,
    /// Compile-time failure discriminant; excludes titles and source errors.
    pub(in crate::http) cause: &'static str,
}

pub(in crate::http) struct ApiError {
    status: StatusCode,
    title: Cow<'static, str>,
    code: ApiErrorCode,
    /// Compile-time constant discriminant of the internal failure mode. It is
    /// logged on the current request Span, never serialized or sent as a
    /// header.
    cause: &'static str,
    reported: bool,
}

impl ApiError {
    pub(in crate::http) fn new(
        status: StatusCode,
        title: &'static str,
        code: ApiErrorCode,
        cause: &'static str,
    ) -> Self {
        Self {
            status,
            title: Cow::Borrowed(title),
            code,
            cause,
            reported: false,
        }
    }

    pub(in crate::http) fn with_title(mut self, title: impl Into<Cow<'static, str>>) -> Self {
        self.title = title.into();
        self
    }

    pub(in crate::http) fn internal_error_from<E: std::error::Error>(
        error: E,
        cause: &'static str,
    ) -> Self {
        Self::internal_error(cause).report_from(error)
    }

    pub(in crate::http) fn report_from<E: std::error::Error>(mut self, error: E) -> Self {
        if self.status.is_server_error() && self.status != StatusCode::SERVICE_UNAVAILABLE {
            tracing::error!(code = self.code.as_str(), cause = self.cause, error = %snafu::Report::from_error(error), "HTTP request failed");
        } else {
            tracing::warn!(code = self.code.as_str(), cause = self.cause, error = %snafu::Report::from_error(error), "HTTP request rejected");
        }
        self.reported = true;
        self
    }

    pub(in crate::http) fn unavailable(cause: &'static str) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service Unavailable",
            ApiErrorCode::ServiceUnavailable,
            cause,
        )
    }

    pub(in crate::http) fn authentication_failed(cause: &'static str) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            ApiErrorCode::AuthenticationFailed,
            cause,
        )
    }

    pub(in crate::http) fn authorization_denied(cause: &'static str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "Forbidden",
            ApiErrorCode::AuthorizationDenied,
            cause,
        )
    }

    pub(in crate::http) fn invalid_request(cause: &'static str) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "Bad Request",
            ApiErrorCode::InvalidRequest,
            cause,
        )
    }

    pub(in crate::http) fn not_found(cause: &'static str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "Not Found",
            ApiErrorCode::ResourceNotFound,
            cause,
        )
    }

    pub(in crate::http) fn conflict(cause: &'static str) -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "Conflict",
            ApiErrorCode::ResourceConflict,
            cause,
        )
    }

    pub(in crate::http) fn internal_error(cause: &'static str) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            ApiErrorCode::InternalError,
            cause,
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let error_response = ErrorResponse {
            title: self.title,
            status: self.status.as_u16(),
            code: self.code.as_str(),
        };
        if !self.reported {
            if self.status.is_server_error() && self.status != StatusCode::SERVICE_UNAVAILABLE {
                tracing::error!(
                    code = self.code.as_str(),
                    cause = self.cause,
                    "HTTP request failed"
                );
            } else {
                tracing::warn!(
                    code = self.code.as_str(),
                    cause = self.cause,
                    "HTTP request rejected"
                );
            }
        }
        let mut response = (self.status, Json(error_response)).into_response();
        response.extensions_mut().insert(ApiErrorMetadata {
            code: self.code,
            cause: self.cause,
        });
        if self.status == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        if self.status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

#[cfg(test)]
mod tests;
