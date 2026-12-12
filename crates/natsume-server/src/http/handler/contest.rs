use std::sync::Arc;

use crate::{component::contest::ContestComponent, http::Routes};

use super::super::middleware;

pub(crate) mod account;
pub(crate) mod binding;
pub(crate) mod layout;
pub(crate) mod organization;
pub(crate) mod seat;

pub(crate) fn operator_routes() -> Routes<Arc<ContestComponent>> {
    [
        seat::operator_routes(),
        layout::operator_routes(),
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

impl From<crate::component::contest::ContestError> for crate::http::error::ApiError {
    fn from(error: crate::component::contest::ContestError) -> Self {
        use crate::component::contest::ContestError;
        match error {
            ContestError::PersistenceFailed { .. } => {
                Self::internal_error_from(error, "contest_persistence_failed")
            }
        }
    }
}

impl From<&crate::component::contest::ExportError> for crate::http::error::ApiError {
    fn from(error: &crate::component::contest::ExportError) -> Self {
        use crate::component::contest::ExportError;
        let response = match error {
            ExportError::Busy => Self::unavailable("roster_export_busy"),
            ExportError::IncompleteRoster => Self::conflict("roster_export_incomplete"),
            ExportError::LogoUnavailable => Self::not_found("organization_logo_unavailable"),
            ExportError::Persistence { .. } => {
                Self::internal_error_from(error, "roster_export_persistence")
            }
            ExportError::Vault { .. } | ExportError::CredentialText { .. } => {
                Self::internal_error_from(error, "roster_export_vault")
            }
            ExportError::LogoDirectory { .. } => {
                Self::internal_error_from(error, "organization_logo_directory")
            }
            ExportError::Logo { .. } => {
                Self::internal_error_from(error, "organization_logo_invalid")
            }
            ExportError::Archive
            | ExportError::ArchiveZip { .. }
            | ExportError::ArchiveIo { .. }
            | ExportError::ArchiveJson { .. } => {
                Self::internal_error_from(error, "roster_export_archive")
            }
            ExportError::Worker { .. } | ExportError::WorkerUnavailable { .. } => {
                Self::internal_error_from(error, "roster_export_worker")
            }
        };
        response.with_title(error.to_string())
    }
}
