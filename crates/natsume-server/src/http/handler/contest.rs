use std::sync::Arc;

use crate::{component::contest::ContestComponent, http::Routes};

use super::super::middleware;

pub(crate) mod account;
pub(crate) mod binding;
pub(crate) mod organization;
pub(crate) mod seat;

pub(crate) fn operator_routes() -> Routes<Arc<ContestComponent>> {
    [
        seat::operator_routes(),
        account::operator_routes(),
        binding::operator_routes(),
        organization::operator_routes(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub(crate) fn public_routes() -> Routes<Arc<ContestComponent>> {
    organization::public_routes()
}

pub(in crate::http) fn map_error(
    error: crate::component::contest::ContestError,
) -> crate::http::error::ApiError {
    use crate::component::contest::ContestError;
    match error {
        ContestError::PersistenceFailed { .. } => {
            crate::http::error::ApiError::internal_error_from(error, "contest_persistence_failed")
        }
    }
}

pub(in crate::http) fn map_export_error(
    error: &crate::component::contest::ExportError,
) -> crate::http::error::ApiError {
    use crate::component::contest::ExportError;
    use crate::http::error::ApiError;
    let response = match error {
        ExportError::Busy => ApiError::unavailable("roster_export_busy"),
        ExportError::IncompleteRoster => ApiError::conflict("roster_export_incomplete"),
        ExportError::LogoUnavailable => ApiError::not_found("organization_logo_unavailable"),
        ExportError::Persistence { .. } => {
            ApiError::internal_error_from(error, "roster_export_persistence")
        }
        ExportError::Vault { .. } | ExportError::CredentialText { .. } => {
            ApiError::internal_error_from(error, "roster_export_vault")
        }
        ExportError::LogoDirectory { .. } => {
            ApiError::internal_error_from(error, "organization_logo_directory")
        }
        ExportError::Logo { .. } => {
            ApiError::internal_error_from(error, "organization_logo_invalid")
        }
        ExportError::Archive
        | ExportError::ArchiveZip { .. }
        | ExportError::ArchiveIo { .. }
        | ExportError::ArchiveJson { .. } => {
            ApiError::internal_error_from(error, "roster_export_archive")
        }
        ExportError::Worker { .. } | ExportError::WorkerUnavailable { .. } => {
            ApiError::internal_error_from(error, "roster_export_worker")
        }
    };
    response.with_title(error.to_string())
}
