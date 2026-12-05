use std::fmt;

use natsume_workstation_protocol::is_valid_domjudge_username;
use snafu::Snafu;
use uuid::{Uuid, Variant, Version};
use zeroize::Zeroizing;

use crate::db::PersistenceError;

use super::db;

const PASSWORD_LENGTH_LIMIT: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BindingNegotiationId(Uuid);

impl BindingNegotiationId {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        canonical_uuid_v7(value).map(Self)
    }

    pub(super) fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub(super) const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    pub(super) const fn value(self) -> Uuid {
        self.0
    }

    pub(crate) fn as_text(self) -> String {
        self.0.hyphenated().to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BindingId(Uuid);

impl BindingId {
    pub(super) fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub(super) const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    pub(super) const fn value(self) -> Uuid {
        self.0
    }

    pub(crate) fn as_text(self) -> String {
        self.0.hyphenated().to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BindingSubmissionEpoch(i64);

impl BindingSubmissionEpoch {
    pub(crate) fn new(value: u64) -> Option<Self> {
        i64::try_from(value)
            .ok()
            .filter(|value| *value >= 1)
            .map(Self)
    }

    pub(super) const fn from_persisted(value: i64) -> Option<Self> {
        if value >= 1 { Some(Self(value)) } else { None }
    }

    pub(super) const fn value(self) -> i64 {
        self.0
    }

    pub(crate) const fn as_u64(self) -> u64 {
        self.0.cast_unsigned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingInput {
    pub(super) negotiation_id: BindingNegotiationId,
    pub(super) submission_epoch: BindingSubmissionEpoch,
    pub(super) seat_code: String,
}

impl BindingInput {
    pub(crate) fn new(
        negotiation_id: BindingNegotiationId,
        submission_epoch: BindingSubmissionEpoch,
        seat_code: String,
    ) -> Self {
        Self {
            negotiation_id,
            submission_epoch,
            seat_code,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingEvaluationCode {
    NotFound,
    Unmapped,
    Occupied,
}

impl BindingEvaluationCode {
    pub(super) fn from_error_code(value: &str) -> Option<Self> {
        match value {
            "SEAT_NOT_FOUND" => Some(Self::NotFound),
            "SEAT_UNMAPPED" => Some(Self::Unmapped),
            "SEAT_OCCUPIED" => Some(Self::Occupied),
            _ => None,
        }
    }

    pub(super) const fn as_persisted(self) -> &'static str {
        match self {
            Self::NotFound => "SEAT_NOT_FOUND",
            Self::Unmapped => "SEAT_UNMAPPED",
            Self::Occupied => "SEAT_OCCUPIED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RejectedSubmission {
    pub(super) submission_epoch: BindingSubmissionEpoch,
    pub(super) seat_code: String,
    pub(super) evaluation_code: BindingEvaluationCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NegotiationFact {
    pub(super) negotiation_id: BindingNegotiationId,
    pub(super) rejected_submission: Option<RejectedSubmission>,
}

impl NegotiationFact {
    pub(super) const fn new(negotiation_id: BindingNegotiationId) -> Self {
        Self {
            negotiation_id,
            rejected_submission: None,
        }
    }

    pub(super) fn from_persisted(row: &db::PersistedNegotiationRow) -> Result<Self, BindingError> {
        let rejected_submission = if let Some(submission) = row.rejected_submission.as_ref() {
            Some(RejectedSubmission {
                submission_epoch: BindingSubmissionEpoch::from_persisted(
                    submission.submission_epoch,
                )
                .ok_or(BindingError::InvalidPersistedFacts {
                    source: PersistenceError::invalid("persisted facts"),
                })?,
                seat_code: submission.seat_code.clone(),
                evaluation_code: BindingEvaluationCode::from_error_code(
                    &submission.evaluation_error_code,
                )
                .ok_or(BindingError::InvalidPersistedFacts {
                    source: PersistenceError::invalid("persisted facts"),
                })?,
            })
        } else {
            None
        };
        Ok(Self {
            negotiation_id: BindingNegotiationId::from_uuid(row.negotiation_id),
            rejected_submission,
        })
    }

    pub(super) fn into_intent(self) -> BindingNegotiationIntent {
        BindingNegotiationIntent {
            negotiation_id: self.negotiation_id,
            evaluation: self
                .rejected_submission
                .map(|submission| BindingEvaluation {
                    submission_epoch: submission.submission_epoch,
                    error_code: submission.evaluation_code,
                }),
        }
    }
}

pub(super) enum BindingFact {
    Unbound(NegotiationFact),
    Bound(db::PersistedBoundTargetRow),
}

/// Redacted durable Binding state shown by the Operator Panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BindingProjection {
    Unbound(BindingNegotiationIntent),
    Bound(BindingContext),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingNegotiationIntent {
    negotiation_id: BindingNegotiationId,
    evaluation: Option<BindingEvaluation>,
}

impl BindingNegotiationIntent {
    pub(crate) const fn negotiation_id(&self) -> BindingNegotiationId {
        self.negotiation_id
    }

    pub(crate) const fn evaluation(&self) -> Option<&BindingEvaluation> {
        self.evaluation.as_ref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BindingEvaluation {
    submission_epoch: BindingSubmissionEpoch,
    error_code: BindingEvaluationCode,
}

impl BindingEvaluation {
    pub(crate) const fn submission_epoch(self) -> BindingSubmissionEpoch {
        self.submission_epoch
    }

    pub(crate) const fn error_code(self) -> BindingEvaluationCode {
        self.error_code
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingContext {
    binding_id: BindingId,
    account_id: Uuid,
    seat_code: String,
    domjudge_username: String,
    credential_revision: u64,
}

impl BindingContext {
    pub(super) fn from_persisted(row: &db::PersistedBoundContextRow) -> Result<Self, BindingError> {
        let seat_code = &row.seat_code;
        let domjudge_username = &row.domjudge_username;
        if !valid_public_text(seat_code) || !is_valid_domjudge_username(domjudge_username) {
            return Err(BindingError::InvalidPersistedFacts {
                source: PersistenceError::invalid("persisted facts"),
            });
        }
        Ok(Self {
            binding_id: BindingId::from_uuid(row.binding_id),
            account_id: row.account_id,
            seat_code: seat_code.to_owned(),
            domjudge_username: domjudge_username.to_owned(),
            credential_revision: u64::try_from(row.credential_revision)
                .ok()
                .filter(|revision| *revision >= 1)
                .ok_or(BindingError::InvalidPersistedFacts {
                    source: PersistenceError::invalid("persisted facts"),
                })?,
        })
    }

    pub(crate) const fn binding_id(&self) -> BindingId {
        self.binding_id
    }

    pub(crate) const fn account_id(&self) -> Uuid {
        self.account_id
    }

    pub(crate) fn seat_code(&self) -> &str {
        &self.seat_code
    }

    pub(crate) fn domjudge_username(&self) -> &str {
        &self.domjudge_username
    }

    pub(crate) const fn credential_revision(&self) -> u64 {
        self.credential_revision
    }
}

pub(crate) struct BindingPassword(Zeroizing<Vec<u8>>);

impl BindingPassword {
    pub(super) fn new(value: Zeroizing<Vec<u8>>) -> Result<Self, BindingError> {
        let text = std::str::from_utf8(value.as_slice()).map_err(|source| {
            BindingError::InvalidPersistedFacts {
                source: PersistenceError::Utf8 {
                    field: "binding password",
                    source,
                },
            }
        })?;
        if text.is_empty()
            || text.len() > PASSWORD_LENGTH_LIMIT
            || text.chars().any(char::is_control)
        {
            return Err(BindingError::InvalidPersistedFacts {
                source: PersistenceError::invalid("persisted facts"),
            });
        }
        Ok(Self(value))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl fmt::Debug for BindingPassword {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("BindingPassword([REDACTED])")
    }
}

/// Display facts read in the same transaction as the binding and vault record.
#[derive(Debug)]
pub(crate) struct BindingPresentation {
    pub(crate) organization_id: i64,
    pub(crate) team_name_zh: String,
    pub(crate) team_name_en: String,
    pub(crate) school_name_zh: String,
    pub(crate) school_name_en: String,
}

pub(crate) struct BoundTarget {
    pub(super) context: BindingContext,
    pub(super) password: BindingPassword,
    pub(super) presentation: BindingPresentation,
}

impl BoundTarget {
    pub(crate) const fn presentation(&self) -> &BindingPresentation {
        &self.presentation
    }

    pub(crate) const fn context(&self) -> &BindingContext {
        &self.context
    }

    pub(crate) const fn password(&self) -> &BindingPassword {
        &self.password
    }
}

impl fmt::Debug for BoundTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BoundTarget")
            .field("context", &self.context)
            .field("password", &self.password)
            .field("presentation", &self.presentation)
            .finish()
    }
}

#[derive(Debug)]
pub(crate) struct BindingAccessTarget {
    pub(super) bound: Option<BoundTarget>,
}

impl BindingAccessTarget {
    pub(crate) const fn bound(&self) -> Option<&BoundTarget> {
        self.bound.as_ref()
    }
}

#[derive(Debug)]
pub(crate) struct MaterializedBinding {
    pub(super) intent: Option<BindingNegotiationIntent>,
    pub(super) target: BindingAccessTarget,
}

impl MaterializedBinding {
    pub(crate) const fn intent(&self) -> Option<&BindingNegotiationIntent> {
        self.intent.as_ref()
    }

    pub(crate) const fn target(&self) -> &BindingAccessTarget {
        &self.target
    }
}

fn canonical_uuid_v7(value: &str) -> Option<Uuid> {
    let parsed = Uuid::parse_str(value).ok()?;
    if parsed.hyphenated().to_string() != value
        || parsed.get_version() != Some(Version::SortRand)
        || parsed.get_variant() != Variant::RFC4122
    {
        return None;
    }
    Some(parsed)
}

fn valid_public_text(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}

#[derive(Debug, Snafu)]
pub(crate) enum BindingError {
    #[snafu(display("the Device does not exist"))]
    DeviceNotFound,
    #[snafu(display("the Device is not eligible for Binding"))]
    DeviceNotEligible,
    #[snafu(display("the Binding submission conflicts with the persisted submission epoch"))]
    ConflictingSubmission,
    #[snafu(display("persisted Binding facts are invalid"))]
    InvalidPersistedFacts { source: PersistenceError },
    #[snafu(display("Binding persistence failed"))]
    PersistenceFailed { source: PersistenceError },
    #[snafu(display("Binding credential decryption failed"))]
    VaultFailure { source: crate::vault::VaultError },
}

impl BindingError {
    pub(crate) fn is_transient(&self) -> bool {
        matches!(self, Self::PersistenceFailed { source } if source.is_transient())
    }
}

impl From<PersistenceError> for BindingError {
    fn from(source: PersistenceError) -> Self {
        match source {
            source if source.is_invalid_data() => Self::InvalidPersistedFacts { source },
            source => Self::PersistenceFailed { source },
        }
    }
}
