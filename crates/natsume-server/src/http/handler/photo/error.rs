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

impl From<PhotoError> for ApiError {
    fn from(error: PhotoError) -> Self {
        match error {
            PhotoError::Enrollment { source } => Self::from(source),
            PhotoError::Initialization { source } => Self::from(source),
            PhotoError::Import { source } => Self::from(source),
            PhotoError::Acceptance { source } => Self::from(source),
            PhotoError::Delivery { source } => Self::from(source),
        }
    }
}

impl From<DeliveryError> for ApiError {
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::Stopping | DeliveryError::Interrupted | DeliveryError::Busy => {
                Self::unavailable("photo_delivery_unavailable")
            }
            DeliveryError::NotFound => Self::not_found("photo_not_found"),
            DeliveryError::Invalid => Self::invalid_request("photo_delivery_request"),
            DeliveryError::Names => Self::conflict("photo_export_names"),
            DeliveryError::Limit => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                ApiErrorCode::PayloadTooLarge,
                "photo_export_limit",
            ),
            DeliveryError::Persistence { ref source } if source.is_transient() => {
                Self::unavailable("photo_delivery_database_busy").report_from(error)
            }
            DeliveryError::Roster {
                source: ContestError::PersistenceFailed { ref source },
            } if source.is_transient() => {
                Self::unavailable("photo_delivery_database_busy").report_from(error)
            }
            error => Self::internal_error_from(error, "photo_delivery_failed"),
        }
    }
}

impl From<AcceptanceError> for ApiError {
    fn from(error: AcceptanceError) -> Self {
        match error {
            AcceptanceError::NotFound => Self::not_found("photo_import_not_found"),
            AcceptanceError::Conflict => Self::conflict("photo_acceptance_conflict"),
            AcceptanceError::Invalid => Self::invalid_request("photo_decision"),
            AcceptanceError::Authorization {
                source: ValidationError::Authorization | ValidationError::Signature { .. },
            } => Self::authorization_denied("photo_acceptance_source"),
            AcceptanceError::Persistence { ref source } if source.is_transient() => {
                Self::unavailable("photo_acceptance_database_busy").report_from(error)
            }
            AcceptanceError::Authorization {
                source: ValidationError::Persistence { ref source },
            } if source.is_transient() => {
                Self::unavailable("photo_acceptance_database_busy").report_from(error)
            }
            AcceptanceError::Roster {
                source: ContestError::PersistenceFailed { ref source },
            } if source.is_transient() => {
                Self::unavailable("photo_acceptance_database_busy").report_from(error)
            }
            error => Self::internal_error_from(error, "photo_acceptance_failed"),
        }
    }
}

impl From<ResultImportError> for ApiError {
    fn from(error: ResultImportError) -> Self {
        match error {
            ResultImportError::Busy => Self::unavailable("photo_upload_busy"),
            ResultImportError::NotFound => Self::not_found("photo_import_not_found"),
            ResultImportError::Limit => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                ApiErrorCode::PayloadTooLarge,
                "photo_upload_limit",
            ),
            ResultImportError::Input { .. } | ResultImportError::Empty => {
                Self::invalid_request("photo_upload_input")
            }
            ResultImportError::Persistence { ref source } if source.is_transient() => {
                Self::unavailable("photo_upload_database_busy").report_from(error)
            }
            error => Self::internal_error_from(error, "photo_upload_failed"),
        }
    }
}

impl From<EnrollmentError> for ApiError {
    fn from(error: EnrollmentError) -> Self {
        match error {
            EnrollmentError::StatePoisoned { .. } => {
                Self::internal_error_from(error, "photo_pairing_state")
            }
            EnrollmentError::Authentication => {
                Self::authentication_failed("photo_credential_rejected")
            }
            EnrollmentError::NotFound => Self::not_found("photo_source_not_found"),
            EnrollmentError::Conflict => Self::conflict("photo_source_conflict"),
            EnrollmentError::InvalidName => Self::invalid_request("photo_source_name"),
            EnrollmentError::InvalidPairing => Self::invalid_request("photo_pairing_request"),
            EnrollmentError::RateLimited => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Too Many Requests",
                ApiErrorCode::RateLimited,
                "photo_pairing_limit",
            ),
            EnrollmentError::Persistence { ref source } if source.is_transient() => {
                Self::unavailable("photo_database_busy").report_from(error)
            }
            EnrollmentError::Persistence { .. } => {
                Self::internal_error_from(error, "photo_enrollment_persistence")
            }
            EnrollmentError::Entropy { .. } => {
                Self::internal_error_from(error, "photo_enrollment_entropy")
            }
        }
    }
}

impl From<InitializationError> for ApiError {
    fn from(error: InitializationError) -> Self {
        match error {
            InitializationError::Roster { .. } | InitializationError::Logo { .. } => {
                Self::internal_error_from(error, "photo_initialization_facts")
            }
            InitializationError::Enrollment { source } => Self::from(source),
            InitializationError::Unconfirmed => {
                Self::authorization_denied("photo_enrollment_unconfirmed")
            }
            InitializationError::NotFound => Self::not_found("photo_initialization_resource"),
            InitializationError::Conflict => Self::conflict("photo_initialization_conflict"),
            InitializationError::EmptyRoster => Self::conflict("photo_roster_empty"),
            InitializationError::Busy => Self::unavailable("photo_initialization_busy"),
            InitializationError::Limit => Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                ApiErrorCode::PayloadTooLarge,
                "photo_initialization_limit",
            ),
            InitializationError::Persistence { ref source } if source.is_transient() => {
                Self::unavailable("photo_database_busy").report_from(error)
            }
            InitializationError::Persistence { .. } => {
                Self::internal_error_from(error, "photo_initialization_persistence")
            }
            InitializationError::InvalidRoster { .. } => {
                Self::conflict("photo_roster_invalid").report_from(error)
            }
            InitializationError::InvalidContract { .. } => {
                Self::internal_error_from(error, "photo_initialization_contract")
            }
            InitializationError::Corrupt => {
                Self::internal_error_from(error, "photo_initialization_corrupt")
            }
            InitializationError::Worker { .. } => {
                Self::internal_error_from(error, "photo_initialization_worker")
            }
            InitializationError::Io { .. } => {
                Self::internal_error_from(error, "photo_initialization_io")
            }
            InitializationError::Json { .. } => {
                Self::internal_error_from(error, "photo_initialization_json")
            }
        }
    }
}
