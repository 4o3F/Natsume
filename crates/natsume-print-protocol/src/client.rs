//! Print client pairing and execution wire contracts shared by Server and Print Client.

use serde::{Deserialize, Serialize};

use crate::{JobIdRangeError, job_id_to_u32};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintClientPair {
    pub code: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintClientIssued {
    pub printer_id: String,
    pub client_id: String,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintPrinter {
    pub printer_id: String,
    pub name: String,
    pub client_id: Option<String>,
    pub client_confirmed: bool,
    #[cfg_attr(
        feature = "typescript",
        specta(type = Option<specta_typescript::Number>)
    )]
    pub pairing_expires_at_unix_ms: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrintPrinterWire {
    printer_id: String,
    name: String,
    #[serde(deserialize_with = "crate::required_option")]
    client_id: Option<String>,
    client_confirmed: bool,
    #[serde(deserialize_with = "crate::required_option")]
    pairing_expires_at_unix_ms: Option<i64>,
}

impl<'de> Deserialize<'de> for PrintPrinter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = PrintPrinterWire::deserialize(deserializer)?;
        Ok(Self {
            printer_id: wire.printer_id,
            name: wire.name,
            client_id: wire.client_id,
            client_confirmed: wire.client_confirmed,
            pairing_expires_at_unix_ms: wire.pairing_expires_at_unix_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintClaim {
    pub request_id: String,
    pub queue_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    Preparing,
    Observing,
    Printed,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct PrintAttempt {
    pub attempt_id: String,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub ready_sequence: i64,
    pub printer_id: String,
    pub client_id: String,
    pub attempt_number: i32,
    pub queue_name: String,
    pub label: String,
    pub state: AttemptState,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub claimed_at_unix_ms: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub prepare_expires_at_unix_ms: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub lease_expires_at_unix_ms: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub last_contact_at_unix_ms: i64,
    #[cfg_attr(
        feature = "typescript",
        specta(type = Option<specta_typescript::Number>)
    )]
    pub last_observed_at_unix_ms: Option<i64>,
    #[cfg_attr(
        feature = "typescript",
        specta(type = Option<specta_typescript::Number>)
    )]
    pub job_id: Option<i64>,
    #[cfg_attr(
        feature = "typescript",
        specta(type = Option<specta_typescript::Number>)
    )]
    pub finished_at_unix_ms: Option<i64>,
    pub document_sha256: String,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub document_bytes: i64,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub document_pages: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrintAttemptWire {
    attempt_id: String,
    ready_sequence: i64,
    printer_id: String,
    client_id: String,
    attempt_number: i32,
    queue_name: String,
    label: String,
    state: AttemptState,
    claimed_at_unix_ms: i64,
    prepare_expires_at_unix_ms: i64,
    lease_expires_at_unix_ms: i64,
    last_contact_at_unix_ms: i64,
    #[serde(deserialize_with = "crate::required_option")]
    last_observed_at_unix_ms: Option<i64>,
    #[serde(deserialize_with = "crate::required_option")]
    job_id: Option<i64>,
    #[serde(deserialize_with = "crate::required_option")]
    finished_at_unix_ms: Option<i64>,
    document_sha256: String,
    document_bytes: i64,
    document_pages: i64,
}

impl<'de> Deserialize<'de> for PrintAttempt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = PrintAttemptWire::deserialize(deserializer)?;
        Ok(Self {
            attempt_id: wire.attempt_id,
            ready_sequence: wire.ready_sequence,
            printer_id: wire.printer_id,
            client_id: wire.client_id,
            attempt_number: wire.attempt_number,
            queue_name: wire.queue_name,
            label: wire.label,
            state: wire.state,
            claimed_at_unix_ms: wire.claimed_at_unix_ms,
            prepare_expires_at_unix_ms: wire.prepare_expires_at_unix_ms,
            lease_expires_at_unix_ms: wire.lease_expires_at_unix_ms,
            last_contact_at_unix_ms: wire.last_contact_at_unix_ms,
            last_observed_at_unix_ms: wire.last_observed_at_unix_ms,
            job_id: wire.job_id,
            finished_at_unix_ms: wire.finished_at_unix_ms,
            document_sha256: wire.document_sha256,
            document_bytes: wire.document_bytes,
            document_pages: wire.document_pages,
        })
    }
}

impl PrintAttempt {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(
            self.state,
            AttemptState::Preparing | AttemptState::Observing
        )
    }

    /// Converts the wire `job_id` (`Option<i64>`) into a positive Windows `u32` job ID.
    ///
    /// # Errors
    /// Returns [`JobIdRangeError`] if a present `job_id` is zero, negative, or exceeds `u32::MAX`.
    pub fn job_id_u32(&self) -> Result<Option<u32>, JobIdRangeError> {
        self.job_id.map(job_id_to_u32).transpose()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct JobIdentity {
    pub queue_name: String,
    #[cfg_attr(feature = "typescript", specta(type = specta_typescript::Number))]
    pub job_id: i64,
    pub label: String,
}

impl JobIdentity {
    #[must_use]
    pub fn from_u32(queue_name: String, job_id: u32, label: String) -> Self {
        Self {
            queue_name,
            job_id: i64::from(job_id),
            label,
        }
    }

    /// Converts the wire `job_id` (`i64`) into a positive Windows `u32` job ID.
    ///
    /// # Errors
    /// Returns [`JobIdRangeError`] if `job_id` is zero, negative, or exceeds `u32::MAX`.
    pub fn job_id_u32(&self) -> Result<u32, JobIdRangeError> {
        job_id_to_u32(self.job_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(specta::Type))]
#[serde(
    tag = "kind",
    content = "job",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum AttemptReport {
    Contact,
    Observed(JobIdentity),
    Printed(JobIdentity),
    Failed,
    Unknown,
}
