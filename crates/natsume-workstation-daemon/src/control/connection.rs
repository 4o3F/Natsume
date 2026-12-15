use std::{future::pending, sync::Arc};

use futures_util::StreamExt as _;
use natsume_workstation_ipc::diagnostics::{DiagnosticCode, DiagnosticStage, DiagnosticStatus};
use natsume_workstation_protocol::{
    CONTROL_SUBPROTOCOL,
    generated::{ClientStateSnapshot, EnrollmentEvidenceQuality},
};
use snafu::ResultExt as _;
use tokio::{
    net::TcpStream,
    time::{Duration, Instant},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::{
    diagnostics::Diagnostics,
    reconcile::{SnapshotError, SnapshotReconciler, observability::SnapshotSource},
};

use super::{ControlIdentity, ControlLoopError, enrollment::HandshakeOutcome};

mod environment;
mod framing;
mod plan;
#[cfg(test)]
mod tests;
mod transport;

pub(super) use framing::heartbeat_interval;

use framing::{ActiveInput, decode_active, send_changed_snapshot, send_heartbeat};
use plan::{
    CurrentPlan, LocalSnapshotTask, ObservationTask, PendingPlan, PresentationWrites, Publication,
    RetrySchedule, fence_plans, queue_latest_plan, start_observation, start_plan,
};
use transport::{ConnectionSettings, ReconnectBackoff, begin_attempt, duration_millis};

pub(super) const MAX_MESSAGE_BYTES: usize = 65_536;
const STABLE_ACTIVE_DURATION: Duration = Duration::from_mins(1);
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
pub(super) const SERVER_SILENCE_TIMEOUT: Duration = Duration::from_mins(1);
pub(super) const SEND_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[expect(
    clippy::too_many_lines,
    reason = "keep reconnect scheduling, fail-closed cleanup and diagnostic transitions together"
)]
pub(crate) async fn run(
    mut identity: ControlIdentity,
    machine_hardware_id: uuid::Uuid,
    evidence_quality: EnrollmentEvidenceQuality,
    snapshots: SnapshotReconciler,
    diagnostics: &mut Diagnostics,
) -> Result<(), ControlLoopError> {
    let snapshots = Arc::new(snapshots);
    snapshots
        .deactivate(None)
        .await
        .context(super::LocalDeactivationSnafu)?;
    diagnostics.set_stage(
        DiagnosticStage::ControlConfiguration,
        DiagnosticStatus::Starting,
    );
    let settings = ConnectionSettings::production(diagnostics)?;
    if let Some(scope) = settings.presentation_scope(&identity) {
        snapshots
            .configure_presentation(scope)
            .await
            .context(crate::reconcile::StorageWorkerSnafu)
            .flatten()
            .context(super::PresentationStorageSnafu)?;
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .use_preconfigured_tls((*settings.tls).clone())
        .build()
        .map_err(|_| ControlLoopError::Tls)?;
    let origin = settings.origin();
    let _logos = tokio_util::task::AbortOnDropHandle::new(
        snapshots.start_logo_downloads(client.clone(), origin.clone()),
    );
    let _retry_wakes = tokio_util::task::AbortOnDropHandle::new(snapshots.start_retry_wakes());
    diagnostics.complete(DiagnosticStage::ControlConfiguration);
    let mut backoff = ReconnectBackoff::new();
    let mut next_plan = 0;
    let mut first_attempt = true;
    loop {
        // One tracked local pass runs alongside backoff/connect/handshake. It
        // owns only already-persisted work and transfers to the Active pump,
        // where a received Target waits for it before starting new effects.
        let recovery = Arc::clone(&snapshots);
        let local = tokio::spawn(async move { recovery.recover_local().await });
        let attempt = async {
            backoff.wait(diagnostics).await?;
            if !first_attempt {
                backoff.advance();
            }
            begin_attempt(diagnostics, &identity);
            diagnostics.sample_network(settings.endpoint.ip);
            let started = Instant::now();
            let connected = settings.connect().await;
            let duration_ms = duration_millis(started.elapsed());
            let mut socket = match connected {
                Ok(socket) => socket,
                Err(failure) => {
                    diagnostics.update(|report| {
                        report.connection.attempt_duration_ms = Some(duration_ms);
                        report.connection.http_status = failure.http_status;
                    });
                    diagnostics.failure(failure.code, DiagnosticStatus::Retrying);
                    tracing::warn!(
                        expected_subprotocol = CONTROL_SUBPROTOCOL,
                        "Device control connection failed"
                    );
                    return Ok(None);
                }
            };
            let local_ip = socket
                .get_ref()
                .get_ref()
                .local_addr()
                .ok()
                .map(|address| address.ip().to_canonical());
            diagnostics.connected(duration_ms, local_ip);
            match super::enrollment::handshake(
                &mut socket,
                &mut identity,
                machine_hardware_id,
                evidence_quality,
                diagnostics,
            )
            .await?
            {
                HandshakeOutcome::Active(session_id) => Ok(Some((socket, session_id))),
                HandshakeOutcome::Retry => Ok(None),
            }
        };
        let attempt = tokio::select! {
            biased;
            () = snapshots.system_bus_closed() => Err(ControlLoopError::SystemBusClosed),
            result = attempt => result,
        };
        first_attempt = false;
        match attempt {
            Ok(Some((socket, session_id))) => {
                let scope = settings
                    .presentation_scope(&identity)
                    .ok_or(ControlLoopError::PresentationScope)?;
                let device = identity
                    .manifest
                    .device_id()
                    .ok_or(ControlLoopError::PresentationScope)?
                    .to_string();
                let initial_display = snapshots.configure_presentation(scope);
                diagnostics.reset_failures();
                diagnostics.set_stage(DiagnosticStage::Active, DiagnosticStatus::Active);
                let stop_downloads = tokio_util::sync::CancellationToken::new();
                let downloads = snapshots.download_photos(
                    &client,
                    &origin,
                    &stop_downloads,
                    |binding, account, digest| {
                        let preview = natsume_workstation_protocol::WaitingPreview {
                            session: &session_id,
                            device: &device,
                            binding,
                            account,
                            digest,
                        };
                        let signature = preview.sign(&identity.key)?;
                        Ok(format!(
                            "Natsume-Device {device}:{}",
                            hex::encode(signature)
                        ))
                    },
                );
                tokio::pin!(downloads);
                let stable = tokio::select! {
                    result = run_active(socket, session_id, Arc::clone(&snapshots), Some(local), Some(initial_display), &mut next_plan) => {
                        let stable = result?;
                        // Finish an in-flight disk operation before opening the next lease.
                        stop_downloads.cancel();
                        downloads.await;
                        stable
                    }
                    () = &mut downloads => {
                        snapshots.deactivate(None).await.context(super::LocalDeactivationSnafu)?;
                        false
                    }
                };
                // Evidence I/O follows the safety barrier, never precedes it.
                diagnostics.failure(
                    DiagnosticCode::ActiveConnectionEnded,
                    DiagnosticStatus::Retrying,
                );
                if stable {
                    backoff = ReconnectBackoff::new();
                }
            }
            result => {
                match local.await {
                    Ok(Ok(_)) => {}
                    Ok(Err(source @ SnapshotError::Caddy)) => {
                        return Err(source).context(super::LocalDeactivationSnafu);
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(error = %error, "Local maintenance will retry");
                    }
                    Err(_) => tracing::error!("Local maintenance task terminated unexpectedly"),
                }
                result?;
            }
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the active pump keeps deadline and single local-work scheduling visible"
)]
async fn run_active(
    mut socket: Socket,
    session_id: [u8; 16],
    snapshots: Arc<SnapshotReconciler>,
    initial_local_task: Option<LocalSnapshotTask>,
    initial_display: Option<Publication>,
    next_plan: &mut u64,
) -> Result<bool, ControlLoopError> {
    let mut last_received = None;
    let stable_at = Instant::now() + STABLE_ACTIVE_DURATION;
    let mut stable = Ok(false);
    let mut last_sent = None::<ClientStateSnapshot>;
    let environment = environment::sample().await;
    let mut incident_revision = 0;
    let mut publications = PresentationWrites::default();
    publications.running = initial_display;
    let (mut current, mut queued) = (None::<CurrentPlan>, None::<PendingPlan>);
    let mut observation = Some(match initial_local_task {
        Some(task) => ObservationTask {
            task,
            metadata: None,
        },
        None => start_observation(Arc::clone(&snapshots), None),
    });
    let mut retry = RetrySchedule::new();
    let mut retry_wakes = snapshots.retry_wakes();
    let mut local_change_pending = false;
    let mut awaiting_target = false;
    let mut snapshot_error = None::<SnapshotError>;
    let mut failed_task = None::<&'static str>;
    let mut maintenance = heartbeat_interval();
    let mut server_deadline = Instant::now() + SERVER_SILENCE_TIMEOUT;
    loop {
        let publishing = publications.running.is_some();
        let idle = current.is_none() && queued.is_none() && observation.is_none();
        let plan_finished = async {
            match current.as_mut() {
                Some(plan) => (&mut plan.task).await,
                None => pending().await,
            }
        };
        let observation_finished = async {
            match observation.as_mut() {
                Some(task) => (&mut task.task).await,
                None => pending().await,
            }
        };
        tokio::select! {
            biased;
            () = snapshots.system_bus_closed() => {
                stable = Err(ControlLoopError::SystemBusClosed);
                break;
            }
            () = tokio::time::sleep_until(server_deadline) => {
                break;
            }
            _ = maintenance.tick() => {
                if !send_heartbeat(&mut socket, session_id).await {
                    break;
                }
                if current.is_some() || queued.is_some() {
                    local_change_pending = true;
                } else if observation.is_none() {
                    observation = Some(start_observation(Arc::clone(&snapshots), retry.target.clone()));
                }
            }
            () = async {
                match retry.deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => pending().await,
                }
            }, if idle && !publishing => {
                retry.deadline = None;
                let Some(target) = retry.target.as_ref() else { break; };
                let fence = tokio_util::sync::CancellationToken::new();
                if let Err(error) = snapshots.refresh_plan(&fence) {
                    snapshot_error = Some(error);
                    break;
                }
                current = Some(start_plan(Arc::clone(&snapshots), PendingPlan { fence, target: target.clone(), queued_at: Instant::now() }, next_plan, &mut retry_wakes));
            }
            Ok(()) = retry_wakes.changed(), if idle && retry.deadline.is_some() => {
                retry.wake(Instant::now());
            }
            result = publications.completed(&snapshots) => {
                incident_revision = match result {
                    Ok(revision) => revision,
                    Err(error) => {
                        snapshot_error = Some(error);
                        break;
                    }
                };
                if publications.running.is_some() {
                    continue;
                }
                if current.is_none() && observation.is_none() && let Some(next) = queued.take() {
                    current = Some(start_plan(Arc::clone(&snapshots), next, next_plan, &mut retry_wakes));
                } else if idle && let Some(sent) = last_sent.as_mut()
                    && sent.incident_revision != incident_revision
                {
                    // A display-only update needs no resource plan or retry reset.
                    sent.incident_revision = incident_revision;
                    if !framing::send_snapshot(&mut socket, session_id, sent).await {
                        break;
                    }
                }
            }
            message = socket.next() => {
                let received_at = Instant::now();
                match decode_active(message, session_id) {
                    ActiveInput::Target(target) => {
                        let update = match queue_latest_plan(
                            &snapshots,
                            current.as_ref(),
                            &mut queued,
                            &mut retry,
                            awaiting_target,
                            observation.is_some(),
                            *target,
                            &mut last_received,
                        ) {
                            Ok(update) => update,
                            Err(error) => {
                                snapshot_error = Some(error);
                                break;
                            }
                        };
                        publications.queue(&snapshots, update);
                        awaiting_target = false;
                    }
                    ActiveInput::Alive => {}
                    ActiveInput::Retry => {
                        break;
                    }
                }
                server_deadline = received_at + SERVER_SILENCE_TIMEOUT;
                // Only valid traffic after the stability threshold earns a reset.
                if received_at >= stable_at {
                    stable = Ok(true);
                }
            }
            result = plan_finished, if !publishing => {
                let Some(finished) = current.take() else {
                    break;
                };
                if matches!(result, Ok(Ok(_) | Err(SnapshotError::Cancelled)))
                    && let Some(next) = queued.take()
                {
                    current = Some(start_plan(Arc::clone(&snapshots), next, next_plan, &mut retry_wakes));
                    continue;
                }
                let outcome = match result {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) if queued.is_some() => {
                        tracing::warn!(
                            plan = finished.context.plan,
                            target_digest = %finished.context.target.target_digest,
                            %error,
                            "Superseded reconciliation plan failed"
                        );
                        break;
                    }
                    Ok(Err(error)) => {
                        snapshot_error = Some(error);
                        break;
                    }
                    Err(_) => {
                        failed_task = Some("reconciliation");
                        break;
                    }
                };
                retry.completed(finished.target, outcome.retry, outcome.progress);
                if local_change_pending {
                    local_change_pending = false;
                    observation = Some(start_observation(Arc::clone(&snapshots), retry.target.clone()));
                    continue;
                }
                let mut snapshot=outcome.actual;
                snapshot.incident_revision = incident_revision;
                snapshot.environment=Some(environment.clone());
                let Ok(sent) = send_changed_snapshot(&mut socket, session_id, &mut last_sent, snapshot, SnapshotSource::Plan(&finished.context)).await else {
                    break;
                };
                awaiting_target |= sent;
            }
            result = observation_finished, if !publishing => {
                let metadata = observation.take().and_then(|task| task.metadata);
                if let Some(next) = queued.take() {
                    current = Some(start_plan(Arc::clone(&snapshots), next, next_plan, &mut retry_wakes));
                    continue;
                }
                let mut snapshot = match result {
                    Ok(Ok(snapshot)) => snapshot,
                    Ok(Err(error)) => {
                        snapshot_error = Some(error);
                        break;
                    }
                    Err(_) => {
                        failed_task = Some("observation");
                        break;
                    }
                };
                if local_change_pending {
                    local_change_pending = false;
                    observation = Some(start_observation(Arc::clone(&snapshots), retry.target.clone()));
                    continue;
                }
                snapshot.incident_revision = incident_revision;
                snapshot.environment=Some(environment.clone());
                let Ok(sent) = send_changed_snapshot(&mut socket, session_id, &mut last_sent, snapshot, SnapshotSource::Observation(metadata.as_ref())).await else {
                    break;
                };
                awaiting_target |= sent;
            }
            () = snapshots.changed() => {
                if idle {
                    observation = Some(start_observation(Arc::clone(&snapshots), retry.target.clone()));
                } else {
                    local_change_pending = true;
                }
            }
        }
    }
    drop(socket);
    fence_plans(&snapshots, current, queued).await;
    if let Some(task) = observation {
        // The initial task can own a local Home/termination recovery. Closing
        // WSS does not cancel a Helper mutation; join it before reconnecting.
        let _ = task.task.await;
    }
    snapshots
        .deactivate(None)
        .await
        .context(super::LocalDeactivationSnafu)?;
    while publications.running.is_some() {
        if let Err(error) = publications.completed(&snapshots).await {
            snapshot_error = Some(error);
            break;
        }
    }
    snapshots.presentation_offline();
    if let Some(error) = snapshot_error {
        tracing::error!(error = %error, "Device active snapshot processing failed");
    } else if let Some(task) = failed_task {
        tracing::error!(task, "Device active snapshot task terminated unexpectedly");
    }
    stable
}
