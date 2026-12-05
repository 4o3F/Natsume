use axum::http::StatusCode;

use crate::{
    component::{
        contest::ContestError,
        photo::{
            AcceptanceError, DeliveryError, EnrollmentError, InitializationError, PhotoError,
            ResultImportError, ValidationError,
        },
    },
    http::error::{ApiError, ApiErrorCode},
};

pub(in crate::http) fn map_error(error: impl Into<PhotoError>) -> ApiError {
    match error.into() {
        PhotoError::Enrollment { source } => from_enrollment(source),
        PhotoError::Initialization { source } => from_initialization(source),
        PhotoError::Import { source } => from_import(source),
        PhotoError::Acceptance { source } => from_acceptance(source),
        PhotoError::Delivery { source } => from_delivery(source),
    }
}

fn from_delivery(error: DeliveryError) -> ApiError {
    match error {
        DeliveryError::Stopping | DeliveryError::Interrupted | DeliveryError::Busy => {
            ApiError::unavailable("photo_delivery_unavailable")
        }
        DeliveryError::NotFound => ApiError::not_found("photo_not_found"),
        DeliveryError::Invalid => ApiError::invalid_request("photo_delivery_request"),
        DeliveryError::Names => ApiError::conflict("photo_export_names"),
        DeliveryError::Limit => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Payload Too Large",
            ApiErrorCode::PayloadTooLarge,
            "photo_export_limit",
        ),
        DeliveryError::Persistence { ref source } if source.is_transient() => {
            ApiError::unavailable("photo_delivery_database_busy").report_from(error)
        }
        DeliveryError::Roster {
            source: ContestError::PersistenceFailed { ref source },
        } if source.is_transient() => {
            ApiError::unavailable("photo_delivery_database_busy").report_from(error)
        }
        error => ApiError::internal_error_from(error, "photo_delivery_failed"),
    }
}

fn from_acceptance(error: AcceptanceError) -> ApiError {
    match error {
        AcceptanceError::NotFound => ApiError::not_found("photo_import_not_found"),
        AcceptanceError::Conflict => ApiError::conflict("photo_acceptance_conflict"),
        AcceptanceError::Invalid => ApiError::invalid_request("photo_decision"),
        AcceptanceError::Authorization {
            source: ValidationError::Authorization | ValidationError::Signature { .. },
        } => ApiError::authorization_denied("photo_acceptance_source"),
        AcceptanceError::Persistence { ref source } if source.is_transient() => {
            ApiError::unavailable("photo_acceptance_database_busy").report_from(error)
        }
        AcceptanceError::Authorization {
            source: ValidationError::Persistence { ref source },
        } if source.is_transient() => {
            ApiError::unavailable("photo_acceptance_database_busy").report_from(error)
        }
        AcceptanceError::Roster {
            source: ContestError::PersistenceFailed { ref source },
        } if source.is_transient() => {
            ApiError::unavailable("photo_acceptance_database_busy").report_from(error)
        }
        error => ApiError::internal_error_from(error, "photo_acceptance_failed"),
    }
}

fn from_import(error: ResultImportError) -> ApiError {
    match error {
        ResultImportError::Busy => ApiError::unavailable("photo_upload_busy"),
        ResultImportError::NotFound => ApiError::not_found("photo_import_not_found"),
        ResultImportError::Limit => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Payload Too Large",
            ApiErrorCode::PayloadTooLarge,
            "photo_upload_limit",
        ),
        ResultImportError::Input { .. } | ResultImportError::Empty => {
            ApiError::invalid_request("photo_upload_input")
        }
        ResultImportError::Persistence { ref source } if source.is_transient() => {
            ApiError::unavailable("photo_upload_database_busy").report_from(error)
        }
        error => ApiError::internal_error_from(error, "photo_upload_failed"),
    }
}

fn from_enrollment(error: EnrollmentError) -> ApiError {
    match error {
        EnrollmentError::StatePoisoned { .. } => {
            ApiError::internal_error_from(error, "photo_pairing_state")
        }
        EnrollmentError::Authentication => {
            ApiError::authentication_failed("photo_credential_rejected")
        }
        EnrollmentError::NotFound => ApiError::not_found("photo_source_not_found"),
        EnrollmentError::Conflict => ApiError::conflict("photo_source_conflict"),
        EnrollmentError::InvalidName => ApiError::invalid_request("photo_source_name"),
        EnrollmentError::InvalidPairing => ApiError::invalid_request("photo_pairing_request"),
        EnrollmentError::RateLimited => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too Many Requests",
            ApiErrorCode::RateLimited,
            "photo_pairing_limit",
        ),
        EnrollmentError::Persistence { ref source } if source.is_transient() => {
            ApiError::unavailable("photo_database_busy").report_from(error)
        }
        EnrollmentError::Persistence { .. } => {
            ApiError::internal_error_from(error, "photo_enrollment_persistence")
        }
        EnrollmentError::Entropy { .. } => {
            ApiError::internal_error_from(error, "photo_enrollment_entropy")
        }
    }
}

fn from_initialization(error: InitializationError) -> ApiError {
    match error {
        InitializationError::Roster { .. } | InitializationError::Logo { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_facts")
        }
        InitializationError::Enrollment { source } => from_enrollment(source),
        InitializationError::Unconfirmed => {
            ApiError::authorization_denied("photo_enrollment_unconfirmed")
        }
        InitializationError::NotFound => ApiError::not_found("photo_initialization_resource"),
        InitializationError::Conflict => ApiError::conflict("photo_initialization_conflict"),
        InitializationError::EmptyRoster => ApiError::conflict("photo_roster_empty"),
        InitializationError::Busy => ApiError::unavailable("photo_initialization_busy"),
        InitializationError::Limit => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Payload Too Large",
            ApiErrorCode::PayloadTooLarge,
            "photo_initialization_limit",
        ),
        InitializationError::Persistence { ref source } if source.is_transient() => {
            ApiError::unavailable("photo_database_busy").report_from(error)
        }
        InitializationError::Persistence { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_persistence")
        }
        InitializationError::InvalidRoster { .. } => {
            ApiError::conflict("photo_roster_invalid").report_from(error)
        }
        InitializationError::InvalidContract { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_contract")
        }
        InitializationError::Corrupt => {
            ApiError::internal_error_from(error, "photo_initialization_corrupt")
        }
        InitializationError::Worker { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_worker")
        }
        InitializationError::Io { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_io")
        }
        InitializationError::Json { .. } => {
            ApiError::internal_error_from(error, "photo_initialization_json")
        }
    }
}
