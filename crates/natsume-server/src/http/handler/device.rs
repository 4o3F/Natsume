use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::component::device::DeviceId;

use super::super::error::ApiError;

pub(crate) mod binding;
pub(crate) mod convergence;
mod environment;
pub(crate) mod home;
mod incident;
pub(crate) mod lifecycle;
pub(crate) mod session;
mod spares;
mod waiting;

#[derive(Deserialize)]
pub(crate) struct DevicePath {
    /// Canonical lowercase hyphenated `UUIDv7` Device ID.
    device_id: String,
}

fn parse_device_id(path: &DevicePath) -> Option<DeviceId> {
    DeviceId::parse(&path.device_id)
}

fn invalid_device_id() -> Response {
    ApiError::invalid_request("device_id_not_canonical_uuid_v7").into_response()
}

impl From<&crate::component::device::DeviceError> for ApiError {
    fn from(error: &crate::component::device::DeviceError) -> Self {
        use crate::component::device::DeviceError;
        match error {
            DeviceError::ServerStopping => Self::unavailable("server_stopping"),
            DeviceError::DeviceNotFound => Self::not_found("device_not_found"),
            DeviceError::InvalidPersistedFacts { .. } => {
                Self::internal_error_from(error, "device_invalid_persisted_facts")
            }
            DeviceError::PersistenceFailed { .. } => {
                Self::internal_error_from(error, "device_persistence_failed")
            }
        }
    }
}

impl From<crate::component::device::DeviceError> for ApiError {
    fn from(error: crate::component::device::DeviceError) -> Self {
        Self::from(&error)
    }
}
