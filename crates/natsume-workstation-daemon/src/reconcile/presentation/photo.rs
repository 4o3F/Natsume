//! Only the selected preview survives a restart. Each request is signed by the active control owner.
use super::{
    Cache, DelayReason, PersistArtifactSnafu, Presentation, SnapshotError, WireWaiting,
    normalize_image, random_delay,
};
use crate::atomic_write::{WritePolicy, atomic_write};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use snafu::{ResultExt as _, Snafu, ensure};
use std::{fs, path::PathBuf, time::Duration};

const MAX_PREVIEW_BYTES: usize = 6 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PhotoTarget {
    source: String,
    binding: String,
    account: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CachedPhoto {
    source: String,
    digest: String,
}

impl PhotoTarget {
    pub(super) fn from_wire(waiting: &WireWaiting, team: &super::WaitingTeam) -> Option<Self> {
        if !waiting.photo_rotation_enabled {
            return None;
        }
        let mut hash = [0; 32];
        hex::decode_to_slice(&waiting.photo_digest, &mut hash).ok()?;
        Some(Self {
            source: hex::encode(hash),
            binding: team.binding_id.clone(),
            account: team.account_id.clone(),
        })
    }
}

impl Presentation {
    pub(super) fn photo_path(&self, cache: &Cache) -> Option<PathBuf> {
        cache.team.as_ref()?;
        let photo = cache.photo.as_ref().filter(|_| cache.rotation_enabled)?;
        let mut hash = [0; 32];
        hex::decode_to_slice(&photo.digest, &mut hash).ok()?;
        Some(
            self.images
                .join("photos")
                .join(format!("{}.png", hex::encode(hash))),
        )
    }

    pub(super) fn valid_photo(&self, cache: &Cache) -> bool {
        let Some(path) = self.photo_path(cache) else {
            return false;
        };
        if !path
            .metadata()
            .is_ok_and(|meta| meta.len() <= super::MAX_IMAGE_BYTES as u64)
        {
            return false;
        }
        fs::read(path).is_ok_and(|bytes| {
            cache
                .photo
                .as_ref()
                .is_some_and(|p| p.digest == hex::encode(Sha256::digest(&bytes)))
        })
    }

    pub(super) fn clean_photos(&self, cache: &Cache) {
        let selected = self.photo_path(cache);
        if let Ok(entries) = fs::read_dir(self.images.join("photos")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if Some(&path) != selected.as_ref()
                    && path.extension().is_some_and(|ext| ext == "png")
                    && let Err(error) = fs::remove_file(path)
                {
                    tracing::warn!(%error,"Obsolete Waiting photo could not be removed");
                }
            }
        }
    }

    pub(super) fn pending_photo(&self) -> Option<(u64, PhotoTarget)> {
        let state = self.state.lock().ok()?;
        let target = state.photo_target.clone()?;
        let generation = state.generation;
        let cache = state.cache.clone();
        drop(state);
        if cache
            .photo
            .as_ref()
            .is_some_and(|p| p.source == target.source)
            && self.photo_path(&cache).is_some_and(|path| path.is_file())
        {
            return None;
        }
        Some((generation, target))
    }

    pub(super) fn install_photo(
        &self,
        generation: u64,
        target: &PhotoTarget,
        bytes: &[u8],
    ) -> Result<(), SnapshotError> {
        let state = self.state()?;
        if state.offline
            || state.generation != generation
            || state.photo_target.as_ref() != Some(target)
        {
            return Ok(());
        }
        let mut next = state.cache.clone();
        drop(state);
        let previous = self.photo_path(&next);
        next.photo = Some(CachedPhoto {
            source: target.source.clone(),
            digest: hex::encode(Sha256::digest(bytes)),
        });
        let path = self
            .photo_path(&next)
            .ok_or(SnapshotError::PresentationCache)?;
        let repaired = previous.as_ref() == Some(&path);
        atomic_write(&path, bytes, 0o644, WritePolicy::Replace).context(PersistArtifactSnafu)?;
        self.persist(&next)?;
        let mut state = self.state()?;
        if state.offline || state.generation != generation {
            return Ok(());
        }
        state.cache = next.clone();
        self.publish_display(&state, repaired)?;
        drop(state);
        self.clean_photos(&next);
        Ok(())
    }

    pub(in crate::reconcile) async fn run_photos(
        self: &std::sync::Arc<Self>,
        client: &reqwest::Client,
        origin: &str,
        stop: &tokio_util::sync::CancellationToken,
        authorize: impl Fn(
            &str,
            &str,
            &str,
        ) -> Result<String, natsume_workstation_protocol::ControlProofError>,
    ) {
        let mut changes = self.changed.subscribe();
        let mut retry = Duration::ZERO;
        while !stop.is_cancelled() {
            let presentation = self.clone();
            let pending =
                match tokio::task::spawn_blocking(move || presentation.pending_photo()).await {
                    Ok(pending) => pending,
                    Err(error) => {
                        tracing::warn!(%error, "Waiting photo inspection failed");
                        None
                    }
                };
            let delay = if pending.is_some() {
                retry + random_delay(DelayReason::Change)
            } else {
                random_delay(DelayReason::Periodic)
            };
            tokio::select! {
                () = stop.cancelled() => return,
                result = changes.changed() => {
                    if result.is_err() { return; }
                    retry = Duration::ZERO;
                    continue;
                }
                () = tokio::time::sleep(delay) => {}
            }
            let Some((generation, target)) = pending else {
                continue;
            };
            let proof = match authorize(&target.binding, &target.account, &target.source) {
                Ok(proof) => proof,
                Err(error) => {
                    tracing::warn!(%error, "Waiting preview signing failed");
                    retry = Duration::from_secs(5);
                    continue;
                }
            };
            let result = tokio::select! {
                () = stop.cancelled() => return,
                result = changes.changed() => {
                    if result.is_err() { return; }
                    retry = Duration::ZERO;
                    continue;
                }
                result = fetch_preview(client, origin, &proof) => result
            };
            retry = Duration::from_secs(5);
            match result {
                Ok(bytes) => {
                    let presentation = self.clone();
                    if let Err(error) = tokio::task::spawn_blocking(move || {
                        if let Ok(png) = normalize_image(&bytes) {
                            let _writer = presentation.writer.blocking_lock();
                            if let Err(error) =
                                presentation.install_photo(generation, &target, &png)
                            {
                                tracing::warn!(%error,"Waiting photo cache update failed");
                            }
                        } else {
                            tracing::warn!("Invalid Waiting preview");
                        }
                    })
                    .await
                    {
                        tracing::warn!(%error,"Waiting preview worker failed");
                    }
                }
                Err(error) => tracing::debug!(%error,"Waiting preview will retry"),
            }
        }
    }
}

#[derive(Debug, Snafu)]
enum PreviewError {
    #[snafu(display("Waiting preview transport failed"))]
    Transport { source: reqwest::Error },
    #[snafu(display("Waiting preview unavailable ({status})"))]
    Unavailable { status: reqwest::StatusCode },
    #[snafu(display("Waiting preview exceeds its size limit"))]
    Oversized,
}

async fn fetch_preview(
    client: &reqwest::Client,
    origin: &str,
    proof: &str,
) -> Result<Vec<u8>, PreviewError> {
    let mut response = client
        .get(format!("{origin}/api/v2/photo/waiting-preview"))
        .header(reqwest::header::AUTHORIZATION, proof)
        .send()
        .await
        .context(TransportSnafu)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        UnavailableSnafu {
            status: response.status()
        }
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context(TransportSnafu)? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_PREVIEW_BYTES,
            OversizedSnafu
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
