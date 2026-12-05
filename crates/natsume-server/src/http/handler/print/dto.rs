use serde::Serialize;

pub(crate) use natsume_print_protocol::{
    GenerationFailure, PrintAdmission, PrintDocument, PrintGenerationFailure, PrintRegistration,
    PrintRequest, PrintState,
};

use crate::component::print as domain;

#[derive(Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintSource {
    source_id: String,
    name: String,
    revoked: bool,
}

#[derive(Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintSourceIssued {
    source_id: String,
    name: String,
    revoked: bool,
    token: String,
}

impl From<domain::PrintSource> for PrintSource {
    fn from(value: domain::PrintSource) -> Self {
        Self {
            source_id: value.source_id,
            name: value.name,
            revoked: value.revoked,
        }
    }
}

impl From<domain::PrintSourceIssued> for PrintSourceIssued {
    fn from(value: domain::PrintSourceIssued) -> Self {
        Self {
            source_id: value.source_id,
            name: value.name,
            revoked: value.revoked,
            token: value.token,
        }
    }
}

impl From<PrintRegistration> for domain::PrintRegistration {
    fn from(value: PrintRegistration) -> Self {
        Self {
            request_id: value.request_id,
            account: value.account,
            original_filename: value.original_filename,
            source_sha256: value.source_sha256,
        }
    }
}

impl From<GenerationFailure> for domain::GenerationFailure {
    fn from(value: GenerationFailure) -> Self {
        match value {
            GenerationFailure::CompileTimeout => Self::CompileTimeout,
            GenerationFailure::CompileFailed => Self::CompileFailed,
            GenerationFailure::DocumentTooLarge => Self::DocumentTooLarge,
            GenerationFailure::WrapperDeadline => Self::WrapperDeadline,
        }
    }
}

impl From<domain::GenerationFailure> for GenerationFailure {
    fn from(value: domain::GenerationFailure) -> Self {
        match value {
            domain::GenerationFailure::CompileTimeout => Self::CompileTimeout,
            domain::GenerationFailure::CompileFailed => Self::CompileFailed,
            domain::GenerationFailure::DocumentTooLarge => Self::DocumentTooLarge,
            domain::GenerationFailure::WrapperDeadline => Self::WrapperDeadline,
        }
    }
}

impl From<PrintGenerationFailure> for domain::PrintGenerationFailure {
    fn from(value: PrintGenerationFailure) -> Self {
        Self {
            code: value.code.into(),
        }
    }
}

impl From<domain::PrintState> for PrintState {
    fn from(value: domain::PrintState) -> Self {
        match value {
            domain::PrintState::Preparing => Self::Preparing,
            domain::PrintState::GenerationFailed => Self::GenerationFailed,
            domain::PrintState::Ready => Self::Ready,
        }
    }
}

impl From<domain::PrintDocument> for PrintDocument {
    fn from(value: domain::PrintDocument) -> Self {
        Self {
            sha256: value.sha256,
            bytes: value.bytes,
            pages: value.pages,
        }
    }
}

impl From<domain::PrintAdmission> for PrintAdmission {
    fn from(value: domain::PrintAdmission) -> Self {
        Self {
            ready_sequence: value.ready_sequence,
            ahead_tasks: value.ahead_tasks,
            ahead_pages: value.ahead_pages,
            in_progress_tasks: value.in_progress_tasks,
        }
    }
}

impl From<domain::PrintRequest> for PrintRequest {
    fn from(value: domain::PrintRequest) -> Self {
        Self {
            request_id: value.request_id,
            account_id: value.account_id,
            account: value.account,
            team_name: value.team_name,
            seat_label: value.seat_label,
            state: value.state.into(),
            document: value.document.map(Into::into),
            admission: value.admission.map(Into::into),
            generation_failure: value.generation_failure.map(Into::into),
        }
    }
}
