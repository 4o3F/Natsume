use snafu::Snafu;
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Mutex, oneshot};
use uuid::{Uuid, Variant, Version};

use super::types::{
    ActivationError, ControlAuthority, ControlPublicKey, DeviceError, EvidenceQuality,
    MachineHardwareId,
};

/// The single terminal review result sent toward the connection that created it.
type EnrollmentResult = Result<EnrollmentReviewDecision, EnrollmentApprovalError>;
type EnrollmentReviewEntry = (
    ValidatedEnrollmentEvidence,
    oneshot::Sender<EnrollmentResult>,
);

/// Opaque handle for one connection-local Enrollment review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct EnrollmentReviewId(Uuid);

impl EnrollmentReviewId {
    fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let parsed = Uuid::parse_str(value).ok()?;
        if parsed.hyphenated().to_string() != value
            || parsed.get_version() != Some(Version::SortRand)
            || parsed.get_variant() != Variant::RFC4122
        {
            return None;
        }
        Some(Self(parsed))
    }

    pub(crate) fn as_text(self) -> String {
        self.0.hyphenated().to_string()
    }
}

/// Validated, non-secret facts shown during manual Enrollment review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValidatedEnrollmentEvidence {
    machine_hardware_id: MachineHardwareId,
    candidate_public_key: ControlPublicKey,
    evidence_quality: EvidenceQuality,
    daemon_version: String,
    agent_version: String,
}

impl ValidatedEnrollmentEvidence {
    pub(crate) fn new(
        machine_hardware_id: MachineHardwareId,
        candidate_public_key: ControlPublicKey,
        evidence_quality: EvidenceQuality,
        daemon_version: String,
        agent_version: String,
    ) -> Self {
        Self {
            machine_hardware_id,
            candidate_public_key,
            evidence_quality,
            daemon_version,
            agent_version,
        }
    }

    pub(crate) const fn machine_hardware_id(&self) -> MachineHardwareId {
        self.machine_hardware_id
    }

    pub(crate) const fn candidate_public_key(&self) -> &ControlPublicKey {
        &self.candidate_public_key
    }

    pub(crate) const fn evidence_quality(&self) -> EvidenceQuality {
        self.evidence_quality
    }

    pub(crate) fn daemon_version(&self) -> &str {
        &self.daemon_version
    }

    pub(crate) fn agent_version(&self) -> &str {
        &self.agent_version
    }
}

/// Read-only review projection returned to the operator boundary.
///
/// The identifier fences the terminal approve/remove operation; the evidence is a
/// display copy and cannot itself activate a Device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingEnrollmentReview {
    review_id: EnrollmentReviewId,
    evidence: ValidatedEnrollmentEvidence,
}

impl PendingEnrollmentReview {
    pub(crate) const fn review_id(&self) -> EnrollmentReviewId {
        self.review_id
    }

    pub(crate) const fn evidence(&self) -> &ValidatedEnrollmentEvidence {
        &self.evidence
    }
}

/// Result of admitting validated Enrollment evidence into the Device Component.
///
/// `Replay` is an exact match with the already-current authority and permits the
/// connection to repeat the activation/ready exchange without another review.
/// `Pending` owns a fresh review awaiting automatic or manual approval and a one-shot
/// receiver for that review's terminal decision. Dropping the sender cancels it.
pub(crate) enum EnrollmentStartOutcome {
    /// The same Machine Hardware ID and candidate key are already current.
    Replay(ControlAuthority),
    /// Automatic or administrator approval is required before the connection can continue.
    Pending(PendingEnrollmentReview, oneshot::Receiver<EnrollmentResult>),
}

/// Terminal decision delivered to the connection that owns a pending review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EnrollmentReviewDecision {
    Activated(ControlAuthority),
    Denied,
}

/// Successful activation commit awaiting its ordered post-commit notification.
///
/// Application coordination evicts any old lease before calling [`Self::complete`].
/// Dropping this value instead closes the waiting connection; the committed authority
/// remains recoverable through exact Enrollment replay.
pub(crate) struct EnrollmentApproval {
    pub(super) authority: ControlAuthority,
    pub(super) completion: oneshot::Sender<EnrollmentResult>,
}

impl EnrollmentApproval {
    pub(crate) fn authority(&self) -> ControlAuthority {
        self.authority.clone()
    }

    pub(crate) fn complete(self) {
        let _ = self
            .completion
            .send(Ok(EnrollmentReviewDecision::Activated(self.authority)));
    }
}

/// Failure to start a new pending Enrollment review.
#[derive(Debug, Snafu)]
#[snafu(module)]
pub(crate) enum EnrollmentStartError {
    /// The process already holds the maximum number of pending reviews.
    #[snafu(display("Enrollment review capacity is exhausted"))]
    ReviewCapacityReached,
    /// Current-authority lookup failed before replay classification.
    #[snafu(display("Enrollment authority lookup failed"))]
    Authority { source: DeviceError },
}

impl From<DeviceError> for EnrollmentStartError {
    fn from(error: DeviceError) -> Self {
        Self::Authority { source: error }
    }
}

/// Failure returned by an attempt to approve a pending Enrollment review.
#[derive(Debug, Clone, Snafu)]
#[snafu(module)]
pub(crate) enum EnrollmentApprovalError {
    /// Shutdown closed the registry before approval could acquire its authority fence.
    #[snafu(display("the Server is stopping"))]
    ServerStopping,
    /// The review never existed or another terminal action already claimed it.
    #[snafu(display("Enrollment review was not found"))]
    ReviewNotFound,
    /// Current-authority lookup failed before the review was claimed.
    #[snafu(display("Enrollment authority lookup failed"))]
    Authority { source: Arc<DeviceError> },
    /// Activation failed after the review was claimed; delivery to the connection was attempted.
    #[snafu(display("Enrollment activation failed"))]
    Activation { source: Arc<ActivationError> },
}

impl From<ActivationError> for EnrollmentApprovalError {
    fn from(error: ActivationError) -> Self {
        Self::Activation {
            source: Arc::new(error),
        }
    }
}

/// Process-local pending Enrollment reviews and their originating connections.
///
/// Each entry pairs immutable validated evidence with exactly one result sender.
/// Taking or removing an entry is terminal, so concurrent terminal actions have one
/// winner. A new process starts empty; committed authorities remain in the database
/// and are recovered through exact replay instead of restoring pending reviews.
pub(in crate::component::device) struct EnrollmentReviewRegistry {
    reviews: Mutex<HashMap<EnrollmentReviewId, EnrollmentReviewEntry>>,
}

const MAX_PENDING_REVIEWS: usize = 640;

impl EnrollmentReviewRegistry {
    pub(in crate::component::device) fn new() -> Self {
        Self {
            reviews: Mutex::new(HashMap::new()),
        }
    }

    /// Creates a new review and returns the receiver held by its originating
    /// connection.
    pub(in crate::component::device) async fn create(
        &self,
        evidence: ValidatedEnrollmentEvidence,
    ) -> Result<(PendingEnrollmentReview, oneshot::Receiver<EnrollmentResult>), EnrollmentStartError>
    {
        let mut reviews = self.reviews.lock().await;
        if reviews.len() >= MAX_PENDING_REVIEWS {
            return Err(EnrollmentStartError::ReviewCapacityReached);
        }
        let review_id = EnrollmentReviewId::new();
        let (sender, receiver) = oneshot::channel();
        reviews.insert(review_id, (evidence.clone(), sender));
        Ok((
            PendingEnrollmentReview {
                review_id,
                evidence,
            },
            receiver,
        ))
    }

    /// Returns display projections without exposing or consuming result senders.
    pub(in crate::component::device) async fn list(&self) -> Vec<PendingEnrollmentReview> {
        self.reviews
            .lock()
            .await
            .iter()
            .map(|(&review_id, (evidence, _))| PendingEnrollmentReview {
                review_id,
                evidence: evidence.clone(),
            })
            .collect()
    }

    pub(in crate::component::device) async fn machine_hardware_id(
        &self,
        review_id: EnrollmentReviewId,
    ) -> Option<MachineHardwareId> {
        self.reviews
            .lock()
            .await
            .get(&review_id)
            .map(|(evidence, _)| evidence.machine_hardware_id())
    }

    /// Atomically claims the review and its only result sender.
    pub(in crate::component::device) async fn take(
        &self,
        review_id: EnrollmentReviewId,
    ) -> Option<(
        ValidatedEnrollmentEvidence,
        oneshot::Sender<EnrollmentResult>,
    )> {
        self.reviews.lock().await.remove(&review_id)
    }

    /// Cancels a pending review; dropping its sender wakes the waiting connection.
    pub(in crate::component::device) async fn remove(&self, review_id: EnrollmentReviewId) -> bool {
        self.take(review_id).await.is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use uuid::Version;

    use super::{EnrollmentReviewRegistry, ValidatedEnrollmentEvidence};
    use crate::component::device::types::{ControlPublicKey, EvidenceQuality, MachineHardwareId};

    fn evidence(seed: u8) -> ValidatedEnrollmentEvidence {
        ValidatedEnrollmentEvidence::new(
            MachineHardwareId::parse("a9aa9d04-3ece-5567-8260-910930ff5e03")
                .unwrap_or_else(|| panic!("the fixture Machine Hardware ID is valid")),
            ControlPublicKey::parse(
                &[seed; natsume_workstation_protocol::CONTROL_PUBLIC_KEY_BYTES],
            )
            .unwrap_or_else(|| panic!("the fixture control key is valid")),
            EvidenceQuality::Strong,
            "2.0.0".to_owned(),
            "2.0.1".to_owned(),
        )
    }

    #[tokio::test]
    async fn concurrent_review_creation_is_bounded_and_removal_restores_capacity() {
        let registry = Arc::new(EnrollmentReviewRegistry::new());
        let mut creations = tokio::task::JoinSet::new();
        for _ in 0..super::MAX_PENDING_REVIEWS + 16 {
            let registry = Arc::clone(&registry);
            creations.spawn(async move { registry.create(evidence(1)).await });
        }
        let mut accepted = Vec::new();
        let mut rejected = 0;
        while let Some(result) = creations.join_next().await {
            match result.unwrap_or_else(|error| panic!("creation task failed: {error}")) {
                Ok(review) => accepted.push(review),
                Err(super::EnrollmentStartError::ReviewCapacityReached) => rejected += 1,
                Err(error) => panic!("unexpected creation failure: {error:?}"),
            }
        }
        assert_eq!(accepted.len(), super::MAX_PENDING_REVIEWS);
        assert_eq!(rejected, 16);
        let (review, activation) = accepted
            .pop()
            .unwrap_or_else(|| panic!("no accepted review"));
        assert!(registry.remove(review.review_id()).await);
        assert!(activation.await.is_err());
        assert!(registry.create(evidence(2)).await.is_ok());
        assert_eq!(registry.list().await.len(), super::MAX_PENDING_REVIEWS);
    }

    #[tokio::test]
    async fn create_lists_the_review_and_take_is_terminal() {
        let registry = EnrollmentReviewRegistry::new();
        let expected = evidence(7);
        let (created, activation) = registry
            .create(expected.clone())
            .await
            .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));

        assert_eq!(created.review_id.0.get_version(), Some(Version::SortRand));
        assert_eq!(created.evidence(), &expected);
        assert_eq!(
            registry.machine_hardware_id(created.review_id()).await,
            Some(expected.machine_hardware_id())
        );
        assert_eq!(registry.list().await, vec![created.clone()]);
        let (taken, sender) = registry
            .take(created.review_id())
            .await
            .unwrap_or_else(|| panic!("the review was not present"));
        assert_eq!(taken, expected);
        drop(sender);
        assert!(activation.await.is_err());
        assert!(registry.take(created.review_id()).await.is_none());
        assert_eq!(registry.list().await, []);
    }

    #[tokio::test]
    async fn remove_deletes_only_the_selected_review() {
        let registry = EnrollmentReviewRegistry::new();
        let (first, _) = registry
            .create(evidence(1))
            .await
            .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));
        let (second, _) = registry
            .create(evidence(2))
            .await
            .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));

        assert!(registry.remove(first.review_id()).await);
        assert!(!registry.remove(first.review_id()).await);
        assert_eq!(registry.list().await, vec![second]);
    }

    #[tokio::test]
    async fn concurrent_terminal_actions_have_one_winner() {
        let registry = Arc::new(EnrollmentReviewRegistry::new());
        let (review, _) = registry
            .create(evidence(9))
            .await
            .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));
        let review_id = review.review_id();

        let first_registry = Arc::clone(&registry);
        let first = tokio::spawn(async move { first_registry.take(review_id).await.is_some() });
        let second_registry = Arc::clone(&registry);
        let second = tokio::spawn(async move { second_registry.remove(review_id).await });

        let outcomes = [
            first
                .await
                .unwrap_or_else(|error| panic!("first action failed: {error}")),
            second
                .await
                .unwrap_or_else(|error| panic!("second action failed: {error}")),
        ];
        assert_eq!(outcomes.into_iter().filter(|won| *won).count(), 1);
        assert_eq!(registry.list().await, []);
    }

    #[tokio::test]
    async fn a_new_registry_has_no_old_process_reviews() {
        let old_registry = EnrollmentReviewRegistry::new();
        old_registry
            .create(evidence(4))
            .await
            .unwrap_or_else(|error| panic!("review creation failed: {error:?}"));
        assert_eq!(old_registry.list().await.len(), 1);

        assert_eq!(EnrollmentReviewRegistry::new().list().await, []);
    }
}
