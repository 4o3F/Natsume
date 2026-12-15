//! Photo-owned acceptance transactions include the current Contest roster check.
use super::{PhotoComponent, PhotoRoster, db, validation};
use crate::db::{Transaction, TransactionError};
use natsume_photo_protocol::{
    Sha256Digest, SourceId,
    results::{ResultId, SignedResults, SubmissionId, TeamResult},
};
use snafu::{OptionExt as _, ResultExt as _, Snafu, ensure};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Debug, Snafu)]
pub(crate) enum AcceptanceError {
    #[snafu(display("Photo roster could not be read"))]
    Roster {
        source: crate::component::contest::ContestError,
    },
    #[snafu(display("Photo import does not exist"))]
    NotFound,
    #[snafu(display("Photo result or expected revision conflicts"))]
    Conflict,
    #[snafu(display("Photo decision is invalid"))]
    Invalid,
    #[snafu(display("Photo acceptance persistence failed"))]
    Persistence { source: db::PersistenceError },
    #[snafu(display("Photo acceptance authorization failed"))]
    Authorization { source: validation::ValidationError },
    #[snafu(display("Photo saved manifest is invalid"))]
    Json { source: serde_json::Error },
    #[snafu(display("Photo saved manifest violates the result contract"))]
    Manifest {
        source: natsume_photo_protocol::results::ResultError,
    },
    #[snafu(display("Photo saved manifest is inconsistent"))]
    Corrupt,
}
impl From<crate::db::PersistenceError> for AcceptanceError {
    fn from(source: crate::db::PersistenceError) -> Self {
        Self::Persistence {
            source: source.into(),
        }
    }
}
type Result<T> = std::result::Result<T, AcceptanceError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SubmissionState {
    Active,
    PendingReview,
    NeedsAssociation,
    Rejected,
    Superseded,
}
impl SubmissionState {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PendingReview => "pending_review",
            Self::NeedsAssociation => "needs_association",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "pending_review" => Some(Self::PendingReview),
            "needs_association" => Some(Self::NeedsAssociation),
            "rejected" => Some(Self::Rejected),
            "superseded" => Some(Self::Superseded),
            _ => None,
        }
    }
}

pub(super) struct SavedResult {
    pub submission_id: SubmissionId,
    pub result_id: ResultId,
    pub account_id: String,
    pub account: String,
    pub image_sha256: Sha256Digest,
    pub assigned_account_id: Option<String>,
    pub state: SubmissionState,
    pub revision: i64,
}

impl SavedResult {
    fn effective_state(&self, roster: &PhotoRoster) -> SubmissionState {
        effective_state(
            self.state,
            &self.account_id,
            self.assigned_account_id.as_deref(),
            roster,
        )
    }
}

#[derive(Clone, serde::Serialize, specta::Type)]
pub(crate) struct CurrentPhoto {
    pub source_id: SourceId,
    pub submission_id: SubmissionId,
    #[specta(type = specta_typescript::Number)]
    pub revision: i64,
    pub image_sha256: Sha256Digest,
}
#[derive(serde::Serialize, specta::Type)]
pub(crate) struct PhotoPreviewEntry {
    pub submission_id: SubmissionId,
    pub result_id: ResultId,
    pub account_id: String,
    pub account: String,
    pub image_sha256: Sha256Digest,
    pub state: SubmissionState,
    #[specta(type = specta_typescript::Number)]
    pub submission_revision: i64,
    pub current: Option<CurrentPhoto>,
    pub active_account_id: Option<String>,
}
#[derive(serde::Serialize, specta::Type)]
pub(crate) struct ResultImportPreview {
    pub import_id: Uuid,
    pub committed: bool,
    pub entries: Vec<PhotoPreviewEntry>,
}

#[derive(Default, serde::Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PendingPhotoQuery {
    pub after_source_id: Option<SourceId>,
    pub after_submission_id: Option<SubmissionId>,
    pub limit: Option<u16>,
}

#[derive(serde::Serialize, specta::Type)]
pub(crate) struct PendingPhoto {
    pub source_id: SourceId,
    pub submission_id: SubmissionId,
    pub import_id: Uuid,
    pub account_id: String,
    pub account: String,
    pub assigned_account_id: Option<String>,
    pub image_sha256: Sha256Digest,
    pub state: SubmissionState,
    #[specta(type = specta_typescript::Number)]
    pub revision: i64,
}

#[derive(serde::Serialize, specta::Type)]
pub(crate) struct PendingPhotoCursor {
    pub after_source_id: SourceId,
    pub after_submission_id: SubmissionId,
}

#[derive(serde::Serialize, specta::Type)]
pub(crate) struct PendingPhotoPage {
    pub entries: Vec<PendingPhoto>,
    pub next: Option<PendingPhotoCursor>,
}

#[derive(serde::Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExpectedPhoto {
    pub source_id: SourceId,
    pub submission_id: SubmissionId,
}
#[derive(serde::Deserialize, specta::Type)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PhotoAction {
    Reject,
    Activate {
        account_id: String,
        expected_current: Option<ExpectedPhoto>,
    },
}
#[derive(serde::Deserialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhotoDecision {
    pub submission_id: SubmissionId,
    #[specta(type = specta_typescript::Number)]
    pub expected_submission_revision: i64,
    pub action: PhotoAction,
}

fn load_verified_manifest(tx: &mut Transaction<'_>, id: Uuid) -> Result<(bool, SignedResults)> {
    let stored = db::jobs::load_manifest(tx, id)
        .context(PersistenceSnafu)?
        .context(NotFoundSnafu)?;
    ensure!(
        matches!(
            stored.state,
            super::imports::ResultImportState::Ready | super::imports::ResultImportState::Committed
        ),
        ConflictSnafu
    );
    let json = stored.json.context(CorruptSnafu)?;
    ensure!(
        json.len() <= natsume_photo_protocol::MANIFEST_LIMIT,
        CorruptSnafu
    );
    let signed: SignedResults = serde_json::from_str(&json).context(JsonSnafu)?;
    // signing_bytes validates the manifest before canonicalizing it.
    let hash = Sha256Digest::of(&signed.manifest.signing_bytes().context(ManifestSnafu)?);
    let images: BTreeSet<_> = signed
        .manifest
        .results
        .iter()
        .map(TeamResult::image_entry)
        .collect();
    ensure!(
        stored.manifest_id.as_deref() == Some(signed.manifest.manifest_id.as_str())
            && stored.sha256.as_deref() == Some(hash.as_str())
            && usize::try_from(stored.verified_images) == Ok(images.len()),
        CorruptSnafu
    );
    Ok((
        stored.state == super::imports::ResultImportState::Committed,
        signed,
    ))
}

// One pair of bulk queries per review snapshot, independent of team count.
struct ReviewFacts {
    saved: HashMap<SubmissionId, SavedResult>,
    results: HashMap<ResultId, SubmissionId>,
    current: HashMap<String, CurrentPhoto>,
}
impl ReviewFacts {
    fn load(tx: &mut Transaction<'_>, signed: &SignedResults) -> Result<Self> {
        let saved = db::acceptance::saved_submissions(tx, signed).context(PersistenceSnafu)?;
        let targets: BTreeSet<_> = signed
            .manifest
            .results
            .iter()
            .map(|image| image.account_id.as_str())
            .chain(
                saved
                    .iter()
                    .filter_map(|row| row.assigned_account_id.as_deref()),
            )
            .collect();
        let current = db::acceptance::current_assignments(tx, targets.into_iter().collect())
            .context(PersistenceSnafu)?;
        let results = saved
            .iter()
            .map(|row| (row.result_id.clone(), row.submission_id.clone()))
            .collect();
        Ok(Self {
            saved: saved
                .into_iter()
                .map(|row| (row.submission_id.clone(), row))
                .collect(),
            results,
            current,
        })
    }

    // New/uncommitted input must not reuse either signed identity with other content.
    fn find_saved_submission(&self, image: &TeamResult) -> Result<Option<&SavedResult>> {
        let by_result = self.results.get(&image.result_id);
        if let Some(id) = by_result {
            ensure!(id == &image.submission_id, ConflictSnafu);
        }
        let row = self.saved.get(&image.submission_id);
        if let Some(row) = row {
            ensure!(
                row.result_id == image.result_id
                    && row.account_id == image.account_id
                    && row.account == image.account
                    && row.image_sha256 == image.image_sha256,
                ConflictSnafu
            );
        }
        Ok(row)
    }
}

fn initial_state(
    image: &TeamResult,
    roster: &PhotoRoster,
    current: Option<&CurrentPhoto>,
) -> SubmissionState {
    if !roster.contains(&image.account_id) {
        SubmissionState::NeedsAssociation
    } else if let Some(current) = current {
        if current.image_sha256 == image.image_sha256 {
            SubmissionState::Superseded
        } else {
            SubmissionState::PendingReview
        }
    } else {
        SubmissionState::Active
    }
}

fn effective_state(
    state: SubmissionState,
    original: &str,
    assigned: Option<&str>,
    roster: &PhotoRoster,
) -> SubmissionState {
    match state {
        SubmissionState::Active if !assigned.is_some_and(|id| roster.contains(id)) => {
            SubmissionState::NeedsAssociation
        }
        SubmissionState::PendingReview if !roster.contains(original) => {
            SubmissionState::NeedsAssociation
        }
        _ => state,
    }
}

impl PhotoComponent {
    fn pending_in(
        tx: &mut Transaction<'_>,
        query: PendingPhotoQuery,
        roster: &PhotoRoster,
    ) -> Result<PendingPhotoPage> {
        let limit = query.limit.unwrap_or(50);
        ensure!((1..=100).contains(&limit), InvalidSnafu);
        let after = match (query.after_source_id, query.after_submission_id) {
            (None, None) => None,
            (Some(source), Some(submission)) => Some((source, submission)),
            _ => return InvalidSnafu.fail(),
        };
        let mut entries = db::acceptance::pending(
            tx,
            after
                .as_ref()
                .map(|(source, submission)| (source, submission)),
            i64::from(limit) + 1,
            roster,
        )
        .context(PersistenceSnafu)?;
        let next = if entries.len() > usize::from(limit) {
            entries.pop();
            entries.last().map(|entry| PendingPhotoCursor {
                after_source_id: entry.source_id.clone(),
                after_submission_id: entry.submission_id.clone(),
            })
        } else {
            None
        };
        for entry in &mut entries {
            entry.state = effective_state(
                entry.state,
                &entry.account_id,
                entry.assigned_account_id.as_deref(),
                roster,
            );
        }
        Ok(PendingPhotoPage { entries, next })
    }

    fn preview_in(
        tx: &mut Transaction<'_>,
        id: Uuid,
        roster: &PhotoRoster,
    ) -> Result<ResultImportPreview> {
        let (committed, signed) = load_verified_manifest(tx, id)?;
        preview(tx, id, committed, &signed, roster)
    }

    fn commit_in(
        tx: &mut Transaction<'_>,
        id: Uuid,
        roster: &PhotoRoster,
    ) -> Result<ResultImportPreview> {
        let (committed, signed) = load_verified_manifest(tx, id)?;
        validation::verify_source_authorization(tx, &signed).context(AuthorizationSnafu)?;
        if !committed {
            let facts = ReviewFacts::load(tx, &signed)?;
            for image in &signed.manifest.results {
                if facts.find_saved_submission(image)?.is_some() {
                    continue;
                }
                let current = facts.current.get(&image.account_id);
                let state = initial_state(image, roster, current);
                let assigned = roster
                    .contains(&image.account_id)
                    .then_some(image.account_id.as_str());
                db::acceptance::insert(tx, id, &signed, image, state, assigned)
                    .context(PersistenceSnafu)?;
            }
            db::jobs::mark_committed(tx, id).context(PersistenceSnafu)?;
        }
        preview(tx, id, true, &signed, roster)
    }
}

fn preview(
    tx: &mut Transaction<'_>,
    id: Uuid,
    committed: bool,
    signed: &SignedResults,
    roster: &PhotoRoster,
) -> Result<ResultImportPreview> {
    let facts = ReviewFacts::load(tx, signed)?;
    let mut entries = Vec::with_capacity(signed.manifest.results.len());
    for image in &signed.manifest.results {
        let saved = if committed {
            facts.saved.get(&image.submission_id)
        } else {
            facts.find_saved_submission(image)?
        };
        ensure!(!committed || saved.is_some(), CorruptSnafu);
        let target = saved
            .as_ref()
            .and_then(|saved| saved.assigned_account_id.as_deref())
            .unwrap_or(&image.account_id);
        let current = facts.current.get(target).cloned();
        let (state, submission_revision, active_account_id) = if let Some(saved) = saved {
            let state = saved.effective_state(roster);
            let assigned = if state == SubmissionState::Active {
                saved.assigned_account_id.clone()
            } else {
                None
            };
            (state, saved.revision, assigned)
        } else {
            (initial_state(image, roster, current.as_ref()), 0, None)
        };
        entries.push(PhotoPreviewEntry {
            submission_id: image.submission_id.clone(),
            result_id: image.result_id.clone(),
            account_id: image.account_id.clone(),
            account: image.account.clone(),
            image_sha256: image.image_sha256.clone(),
            state,
            submission_revision,
            current,
            active_account_id,
        });
    }
    Ok(ResultImportPreview {
        import_id: id,
        committed,
        entries,
    })
}

impl PhotoComponent {
    fn decide_in(
        tx: &mut Transaction<'_>,
        id: Uuid,
        decision: PhotoDecision,
        roster: &PhotoRoster,
    ) -> Result<ResultImportPreview> {
        ensure!(decision.expected_submission_revision > 0, InvalidSnafu);
        let (committed, signed) = load_verified_manifest(tx, id)?;
        validation::verify_source_authorization(tx, &signed).context(AuthorizationSnafu)?;
        ensure!(committed, ConflictSnafu);
        let image = signed
            .manifest
            .results
            .iter()
            .find(|image| image.submission_id == decision.submission_id)
            .context(NotFoundSnafu)?;
        let facts = ReviewFacts::load(tx, &signed)?;
        let saved = facts
            .saved
            .get(&image.submission_id)
            .context(CorruptSnafu)?;
        ensure!(
            saved.revision == decision.expected_submission_revision
                && matches!(
                    saved.effective_state(roster),
                    SubmissionState::PendingReview | SubmissionState::NeedsAssociation
                ),
            ConflictSnafu
        );
        let source = &signed.manifest.context.source_id;
        match decision.action {
            PhotoAction::Reject => db::acceptance::transition(
                tx,
                source,
                &saved.submission_id,
                saved.revision,
                SubmissionState::Rejected,
                None,
            )
            .context(PersistenceSnafu)?,
            PhotoAction::Activate {
                account_id,
                expected_current,
            } => {
                ensure!(roster.contains(&account_id), ConflictSnafu);
                ensure!(
                    !roster.contains(&image.account_id) || account_id == image.account_id,
                    ConflictSnafu
                );
                let current = db::acceptance::current(tx, &account_id).context(PersistenceSnafu)?;
                ensure!(
                    matches_current(current.as_ref(), expected_current.as_ref()),
                    ConflictSnafu
                );
                if let Some(old) = current.filter(|old| {
                    &old.source_id != source || old.submission_id != saved.submission_id
                }) {
                    db::acceptance::transition(
                        tx,
                        &old.source_id,
                        &old.submission_id,
                        old.revision,
                        SubmissionState::Superseded,
                        None,
                    )
                    .context(PersistenceSnafu)?;
                }
                db::acceptance::transition(
                    tx,
                    source,
                    &saved.submission_id,
                    saved.revision,
                    SubmissionState::Active,
                    Some(&account_id),
                )
                .context(PersistenceSnafu)?;
            }
        }
        preview(tx, id, true, &signed, roster)
    }
}

fn matches_current(current: Option<&CurrentPhoto>, expected: Option<&ExpectedPhoto>) -> bool {
    match (current, expected) {
        (None, None) => true,
        (Some(current), Some(expected)) => {
            current.source_id == expected.source_id
                && current.submission_id == expected.submission_id
        }
        _ => false,
    }
}

impl PhotoComponent {
    pub(crate) async fn pending(&self, query: PendingPhotoQuery) -> Result<PendingPhotoPage> {
        self.database
            .read(move |tx| {
                let roster = super::load_roster(tx).context(RosterSnafu)?;
                Self::pending_in(tx, query, &roster)
            })
            .await
            .map_err(TransactionError::into_error)
    }

    pub(crate) async fn preview(&self, id: Uuid) -> Result<ResultImportPreview> {
        self.database
            .read(move |tx| {
                let roster = super::load_roster(tx).context(RosterSnafu)?;
                Self::preview_in(tx, id, &roster)
            })
            .await
            .map_err(TransactionError::into_error)
    }
    pub(crate) async fn commit(&self, id: Uuid) -> Result<ResultImportPreview> {
        self.database
            .write(move |tx| {
                let roster = super::load_roster(tx).context(RosterSnafu)?;
                Self::commit_in(tx, id, &roster)
            })
            .await
            .map_err(TransactionError::into_error)
    }
    pub(crate) async fn decide(
        &self,
        id: Uuid,
        decision: PhotoDecision,
    ) -> Result<ResultImportPreview> {
        self.database
            .write(move |tx| {
                let roster = super::load_roster(tx).context(RosterSnafu)?;
                Self::decide_in(tx, id, decision, &roster)
            })
            .await
            .map_err(TransactionError::into_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::{Database, DatabaseConfig},
        diesel_schema::{
            photo_import_jobs as jobs, photo_initializations as initializations,
            photo_sources as sources, photo_submissions,
        },
        test_error::TestError,
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use natsume_photo_protocol::results::{ManifestId, ResultError};

    type TestResult<T = ()> = std::result::Result<T, TestError>;

    const SIGNED: &str =
        include_str!("../../../../natsume-photo-protocol/tests/fixtures/results-v1.signed.json");

    async fn fixture() -> TestResult<(tempfile::TempDir, Database)> {
        let dir = tempfile::tempdir()?;
        let database =
            Database::connect_and_migrate(&DatabaseConfig::new(dir.path().join("photo.db"), true))
                .await?;
        Ok((dir, database))
    }

    fn ready_import(tx: &mut Transaction<'_>, signed: &SignedResults) -> TestResult<Uuid> {
        let manifest = &signed.manifest;
        let context = &manifest.context;
        diesel::insert_into(sources::table)
            .values((
                sources::source_id.eq(context.source_id.as_str()),
                sources::name.eq("Desk"),
                sources::state.eq("enabled"),
                sources::public_key.eq(manifest.signing_public_key.as_str()),
                sources::confirmed.eq(1),
                sources::created_at_unix_ms.eq(1_i64),
            ))
            .execute(tx.connection())?;
        diesel::insert_into(initializations::table)
            .values((
                initializations::initialization_id.eq(context.initialization_id.as_str()),
                initializations::source_id.eq(context.source_id.as_str()),
                initializations::manifest_json.eq("{}"),
                initializations::manifest_sha256.eq(context.initialization_sha256.as_str()),
                initializations::completed_at_unix_ms.eq(1_i64),
            ))
            .execute(tx.connection())?;
        let id = Uuid::now_v7();
        let hash = Sha256Digest::of(&manifest.signing_bytes()?);
        diesel::insert_into(jobs::table)
            .values((
                jobs::import_id.eq(id.to_string()),
                jobs::state.eq("ready"),
                jobs::manifest_id.eq(manifest.manifest_id.as_str()),
                jobs::manifest_sha256.eq(hash.as_str()),
                jobs::manifest_json.eq(serde_json::to_string_pretty(signed)?),
                jobs::verified_images.eq(1_i64),
                jobs::created_at_unix_ms.eq(1_i64),
                jobs::updated_at_unix_ms.eq(1_i64),
            ))
            .execute(tx.connection())?;
        Ok(id)
    }

    #[tokio::test]
    async fn damaged_manifest_cannot_be_previewed_or_committed() -> TestResult {
        let (_dir, database) = fixture().await?;
        database
            .write(|tx| {
                let signed: SignedResults = serde_json::from_str(SIGNED)?;
                let id = ready_import(tx, &signed)?;
                let roster = PhotoRoster::from(Vec::new());
                let mut empty = signed.clone();
                empty.manifest.results.clear();
                let mut changed = signed.clone();
                changed.manifest.results[0].account.push('x');
                let saved_id = &signed.manifest.manifest_id;
                for (case, envelope, manifest_id, images) in [
                    ("empty results", &empty, saved_id, 1_i64),
                    ("changed contents", &changed, saved_id, 1),
                    ("wrong ID", &signed, &ManifestId::generate(), 1),
                    ("wrong image count", &signed, saved_id, 2),
                ] {
                    diesel::update(jobs::table.find(id.to_string()))
                        .set((
                            jobs::manifest_json.eq(serde_json::to_string(envelope)?),
                            jobs::manifest_id.eq(manifest_id.as_str()),
                            jobs::verified_images.eq(images),
                        ))
                        .execute(tx.connection())?;
                    let preview = PhotoComponent::preview_in(tx, id, &roster);
                    let commit = PhotoComponent::commit_in(tx, id, &roster);
                    let state = jobs::table
                        .find(id.to_string())
                        .select(jobs::state)
                        .first::<String>(tx.connection())?;
                    assert_eq!(state, "ready", "{case}");
                    for result in [preview, commit] {
                        if envelope.manifest.results.is_empty() {
                            assert!(
                                matches!(
                                    result,
                                    Err(AcceptanceError::Manifest {
                                        source: ResultError::Count
                                    })
                                ),
                                "{case}"
                            );
                        } else {
                            assert!(matches!(result, Err(AcceptanceError::Corrupt)), "{case}");
                        }
                    }
                    assert_eq!(
                        photo_submissions::table
                            .count()
                            .get_result::<i64>(tx.connection())?,
                        0
                    );
                }
                Ok::<_, TestError>(())
            })
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn shared_image_counts_once_for_canonical_manifest_acceptance() -> TestResult {
        let (_dir, database) = fixture().await?;
        database
            .write(|tx| {
                let mut signed: SignedResults = serde_json::from_str(SIGNED)?;
                let second = TeamResult {
                    account_id: "account-B".into(),
                    account: "team-B".into(),
                    submission_id: SubmissionId::generate(),
                    result_id: ResultId::generate(),
                    ..signed.manifest.results[0].clone()
                };
                signed.manifest.results.push(second);
                let key = ed25519_dalek::SigningKey::from_bytes(&[17; 32]);
                signed.manifest.signing_public_key =
                    serde_json::from_value(hex::encode(key.verifying_key().to_bytes()).into())?;
                let signed = signed.manifest.sign(&key)?;
                let id = ready_import(tx, &signed)?;
                let roster = PhotoRoster::from(Vec::new());
                assert!(
                    PhotoComponent::preview_in(tx, id, &roster)
                        .is_ok_and(|preview| preview.entries.len() == 2)
                );
                assert!(
                    PhotoComponent::commit_in(tx, id, &roster)
                        .is_ok_and(|preview| preview.committed && preview.entries.len() == 2)
                );
                diesel::update(jobs::table.find(id.to_string()))
                    .set(jobs::manifest_sha256.eq(None::<String>))
                    .execute(tx.connection())?;
                assert!(matches!(
                    PhotoComponent::preview_in(tx, id, &roster),
                    Err(AcceptanceError::Corrupt)
                ));
                assert!(matches!(
                    PhotoComponent::commit_in(tx, id, &roster),
                    Err(AcceptanceError::Corrupt)
                ));
                Ok::<_, TestError>(())
            })
            .await?;
        Ok(())
    }
}
