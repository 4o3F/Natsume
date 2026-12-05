//! Source admission wire contracts shared by Server and the `DOMjudge` wrapper.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintRegistration {
    pub request_id: String,
    pub account: String,
    /// Display only: at most 1024 UTF-8 bytes, without separators or controls.
    pub original_filename: String,
    pub source_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum GenerationFailure {
    CompileTimeout,
    CompileFailed,
    DocumentTooLarge,
    WrapperDeadline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintGenerationFailure {
    pub code: GenerationFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum PrintState {
    Preparing,
    GenerationFailed,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintDocument {
    pub sha256: String,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub bytes: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub pages: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintAdmission {
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub ready_sequence: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub ahead_tasks: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub ahead_pages: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub in_progress_tasks: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintRequest {
    pub request_id: String,
    pub account_id: String,
    pub account: String,
    pub team_name: String,
    pub seat_label: Option<String>,
    pub state: PrintState,
    pub document: Option<PrintDocument>,
    pub admission: Option<PrintAdmission>,
    pub generation_failure: Option<GenerationFailure>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrintRequestWire {
    request_id: String,
    account_id: String,
    account: String,
    team_name: String,
    #[serde(deserialize_with = "crate::required_option")]
    seat_label: Option<String>,
    state: PrintState,
    #[serde(deserialize_with = "crate::required_option")]
    document: Option<PrintDocument>,
    #[serde(deserialize_with = "crate::required_option")]
    admission: Option<PrintAdmission>,
    #[serde(deserialize_with = "crate::required_option")]
    generation_failure: Option<GenerationFailure>,
}

impl<'de> Deserialize<'de> for PrintRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = PrintRequestWire::deserialize(deserializer)?;
        Ok(Self {
            request_id: wire.request_id,
            account_id: wire.account_id,
            account: wire.account,
            team_name: wire.team_name,
            seat_label: wire.seat_label,
            state: wire.state,
            document: wire.document,
            admission: wire.admission,
            generation_failure: wire.generation_failure,
        })
    }
}
