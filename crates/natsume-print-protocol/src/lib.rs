//! Platform-independent Print HTTP wire contracts.

pub mod paths;

mod client;
mod source;

pub use client::{
    AttemptReport, AttemptState, JobIdentity, PrintAttempt, PrintClaim, PrintClientIssued,
    PrintClientPair, PrintPrinter,
};
pub use source::{
    GenerationFailure, PrintAdmission, PrintDocument, PrintGenerationFailure, PrintRegistration,
    PrintRequest, PrintState,
};

use serde::{Deserialize, Deserializer};
use snafu::Snafu;
use uuid::{Uuid, Variant, Version};

/// Maximum PDF document size in bytes shared across Server, Source, and Print Client.
pub const DOCUMENT_LIMIT: usize = 8 * 1024 * 1024;

/// A wire job ID outside the positive `u32` range used by Windows spooler APIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Snafu)]
#[snafu(display("job ID is outside the valid positive u32 range"))]
pub struct JobIdRangeError;

/// Converts a wire `i64` job ID into a positive Windows `u32` job ID.
///
/// # Errors
/// Returns [`JobIdRangeError`] when `job_id` is zero, negative, or exceeds `u32::MAX`.
pub fn job_id_to_u32(job_id: i64) -> Result<u32, JobIdRangeError> {
    u32::try_from(job_id)
        .ok()
        .filter(|&id| id > 0)
        .ok_or(JobIdRangeError)
}

/// Requires a nullable JSON field to be explicitly present on the wire (as `null` or a value).
///
/// # Errors
/// Returns a deserialization error when the field is missing or fails to decode.
pub fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// Checks that `value` is a canonical lowercase hyphenated RFC 4122 `UUIDv7`.
#[must_use]
pub fn is_canonical_uuid_v7(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| {
        id.get_version() == Some(Version::SortRand)
            && id.get_variant() == Variant::RFC4122
            && id.hyphenated().to_string() == value
    })
}

/// Checks that `value` is a 64-character lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn is_lowercase_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests;
