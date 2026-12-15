use super::{
    AuthorizationSnafu, ConflictSnafu, CorruptSnafu, InterruptedSnafu, JsonSnafu, PersistenceSnafu,
    Result, SignatureSnafu, SnapshotContractSnafu, SnapshotJsonSnafu, StorageSnafu,
    ValidationError, WorkerSnafu, archive::Package,
};
use crate::{
    component::photo::{
        PhotoComponent, db, imports::ResultImportFailure, results_storage::ResultsStorageError,
    },
    db::TransactionError,
};
use natsume_photo_protocol::{
    PhotoInitialization, Sha256Digest,
    results::{ResultContext, SignedResults},
};
use snafu::{OptionExt as _, ResultExt as _, ensure};
use std::{collections::BTreeMap, fs::File, sync::Arc, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

async fn retry_database<T, F>(stop: &CancellationToken, operation: impl Fn() -> F) -> Result<T>
where
    F: Future<Output = std::result::Result<T, TransactionError<ValidationError>>>,
{
    let retry = async {
        let mut delay = Duration::from_millis(50);
        let mut consecutive_failures = 0_u32;
        loop {
            ensure!(!stop.is_cancelled(), InterruptedSnafu);
            match operation().await.map_err(TransactionError::into_error) {
                Err(ValidationError::Persistence { source }) if source.is_transient() => {
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    tracing::warn!(consecutive_failures, error = %source, "Photo validation will retry");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(MAX_RETRY_DELAY);
                }
                result => return result,
            }
        }
    };
    // Let a completed write proceed to cleanup even if shutdown is also ready.
    tokio::select! {
        biased;
        result = retry => result,
        () = stop.cancelled() => InterruptedSnafu.fail(),
    }
}

impl PhotoComponent {
    pub(crate) async fn maintain_results(
        self: Arc<Self>,
        stop: CancellationToken,
        ready: oneshot::Sender<()>,
    ) -> Result<()> {
        match self.run_validation(&stop, ready).await {
            Err(ValidationError::Interrupted) => Ok(()),
            result => result,
        }
    }

    async fn run_validation(
        self: &Arc<Self>,
        stop: &CancellationToken,
        ready: oneshot::Sender<()>,
    ) -> Result<()> {
        let store = self.results.clone();
        let lease = tokio::task::spawn_blocking(move || store.worker_lease())
            .await
            .context(WorkerSnafu)?
            .context(StorageSnafu)?;
        let interrupted = retry_database(stop, || {
            self.database
                .read(|tx| db::jobs::interrupted_uploads(tx).context(PersistenceSnafu))
        })
        .await?;
        for id in interrupted {
            // An incomplete upload must be cleaned up before startup can release its slot.
            self.discard_upload(id, &lease).await?;
            self.record_failure(id, ResultImportFailure::Interrupted, stop)
                .await?;
        }
        let _ready = ready.send(());
        loop {
            let pending = retry_database(stop, || {
                self.database
                    .read(|tx| db::jobs::next_processing(tx).context(PersistenceSnafu))
            })
            .await;
            let (id, bytes) = match pending {
                Ok(Some(job)) => job,
                Ok(None) => {
                    tokio::select! {
                        () = stop.cancelled() => return Ok(()),
                        () = self.validation_wake.notified() => continue,
                    }
                }
                Err(ValidationError::Interrupted) => return Ok(()),
                Err(error) => {
                    // No job ID is available to record a failure against.
                    tracing::error!(%error, "Photo validation queue read failed");
                    tokio::select! {
                        () = stop.cancelled() => return Ok(()),
                        () = tokio::time::sleep(MAX_RETRY_DELAY) => continue,
                    }
                }
            };
            let this = self.clone();
            let owned_stop = stop.clone();
            let ownership = lease.clone();
            let dispatcher = tracing::dispatcher::get_default(Clone::clone);
            let result = tokio::task::spawn_blocking(move || {
                let _lease = ownership;
                tracing::dispatcher::with_default(&dispatcher, || {
                    this.validate(id, bytes, &owned_stop)
                })
            })
            .await
            .context(WorkerSnafu)
            .flatten();
            match result {
                Ok(()) => {}
                Err(ValidationError::Interrupted) => return Ok(()),
                Err(error) => {
                    let code = error.failure_code().unwrap_or(ResultImportFailure::Storage);
                    if code == ResultImportFailure::Storage {
                        tracing::error!(%id, %error, "Photo result validation failed");
                    } else {
                        tracing::warn!(%id, %error, "Photo result package rejected");
                    }
                    self.record_failure(id, code, stop).await?;
                }
            }
            if let Err(error) = self.discard_upload(id, &lease).await {
                tracing::error!(%id, %error, "Photo upload cleanup failed");
            }
        }
    }

    async fn record_failure(
        &self,
        id: Uuid,
        code: ResultImportFailure,
        stop: &CancellationToken,
    ) -> Result<()> {
        retry_database(stop, || {
            let stop = stop.clone();
            self.database.write(move |tx| {
                // A queued blocking write can acquire the lock after cancellation.
                ensure!(!stop.is_cancelled(), InterruptedSnafu);
                db::jobs::mark_failed(tx, id, code, None).context(PersistenceSnafu)
            })
        })
        .await
    }

    async fn discard_upload(&self, id: Uuid, lease: &Arc<File>) -> Result<()> {
        let store = self.results.clone();
        let ownership = lease.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = ownership;
            match store.remove_upload(id) {
                Err(ResultsStorageError::Io { source })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    Ok(())
                }
                result => result.context(StorageSnafu),
            }
        })
        .await
        .context(WorkerSnafu)?
    }

    fn validate(&self, id: Uuid, bytes: u64, stop: &CancellationToken) -> Result<()> {
        ensure!(!stop.is_cancelled(), InterruptedSnafu);
        let file = self.results.open_upload(id).context(StorageSnafu)?;
        let mut package = Package::open(file, bytes)?;
        let signed = package.signed.clone();
        let runtime = tokio::runtime::Handle::current();
        runtime.block_on(retry_database(stop, || {
            let authorization = signed.clone();
            self.database
                .read(move |tx| verify_package_signature(tx, &authorization))
        }))?;
        let mut stage = self.results.stage().context(StorageSnafu)?;
        let verification = package.images(&mut stage, stop);
        let images = match verification {
            Ok(images) => images,
            Err(error) => {
                stage.cleanup().context(StorageSnafu)?;
                return Err(error);
            }
        };
        let publication = (|| {
            for image in &images {
                ensure!(!stop.is_cancelled(), InterruptedSnafu);
                self.results.publish(&stage, image).context(StorageSnafu)?;
            }
            self.results.sync_objects().context(StorageSnafu)
        })();
        stage.cleanup().context(StorageSnafu)?;
        publication?;
        ensure!(!stop.is_cancelled(), InterruptedSnafu);
        let hash = Sha256Digest::of(&signed.manifest.signing_bytes().context(SignatureSnafu)?);
        let json = Arc::new(serde_json::to_string(signed.as_ref()).context(JsonSnafu)?);
        ensure!(
            json.len() <= natsume_photo_protocol::MANIFEST_LIMIT,
            super::ArchiveSnafu
        );
        let image_count = images.len();
        runtime.block_on(retry_database(stop, || {
            let signed = signed.clone();
            let json = json.clone();
            let hash = hash.clone();
            let stop = stop.clone();
            self.database.write(move |tx| {
                ensure!(!stop.is_cancelled(), InterruptedSnafu);
                verify_source_authorization(tx, &signed)?;
                ensure!(
                    !db::jobs::manifest_conflicts(tx, &signed, &hash).context(PersistenceSnafu)?,
                    ConflictSnafu
                );
                db::jobs::mark_ready(tx, id, &signed, &json, &hash, image_count)
                    .context(PersistenceSnafu)
            })
        }))
    }
}

fn verify_package_signature(
    tx: &mut crate::db::Transaction<'_>,
    signed: &SignedResults,
) -> Result<()> {
    let context = &signed.manifest.context;
    verify_source_authorization(tx, signed)?;
    let snapshot = db::initialization(tx, &context.source_id)
        .context(PersistenceSnafu)?
        .context(AuthorizationSnafu)?;
    ensure!(
        Sha256Digest::of(snapshot.json.as_bytes()) == snapshot.hash,
        CorruptSnafu
    );
    let initialization: PhotoInitialization =
        serde_json::from_str(&snapshot.json).context(SnapshotJsonSnafu)?;
    initialization
        .validate(&context.source_id)
        .context(SnapshotContractSnafu)?;
    let expected = ResultContext {
        source_id: initialization.source_id,
        dataset_id: initialization.dataset_id,
        initialization_id: snapshot.id,
        initialization_sha256: snapshot.hash,
    };
    signed
        .verify(&expected, &signed.manifest.signing_public_key)
        .context(SignatureSnafu)?;
    let teams: BTreeMap<_, _> = initialization
        .teams
        .into_iter()
        .map(|team| (team.account_id, team.account))
        .collect();
    ensure!(
        signed
            .manifest
            .results
            .iter()
            .all(|result| teams.get(&result.account_id) == Some(&result.account)),
        AuthorizationSnafu
    );
    Ok(())
}

pub(in crate::component::photo) fn verify_source_authorization(
    tx: &mut crate::db::Transaction<'_>,
    signed: &SignedResults,
) -> Result<()> {
    ensure!(
        db::result_source_authorized(tx, signed).context(PersistenceSnafu)?,
        AuthorizationSnafu
    );
    Ok(())
}
