use std::{
    net::IpAddr,
    sync::{Arc, Weak},
    time::Duration,
};

use natsume_workstation_protocol::generated::{
    ClientStateSnapshot, ServerActiveEnvelope, server_active_envelope,
};
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    time::{Instant, MissedTickBehavior},
};
use uuid::Uuid;

use crate::{
    component::device::{ControlAuthority, DeviceId},
    journal::event::{
        Event,
        payload::{LeaseAttached, LeaseReplaced, ReconcileRetry},
        types::{DisconnectReason, SessionId},
    },
};

use super::super::{DeviceControl, DispatchCause, DispatchMetadata, OutboundSnapshot, state};
use super::{
    TARGET_REFRESH_INTERVAL, TRANSIENT_FAILURE_LIMIT, TRANSIENT_RETRY_DELAY,
    lease::{
        ActorJournal, CurrentLease, DeviceConnectionState, DirtyMark, FenceReason, LeaseEnd,
        take_dirty,
    },
};

/// The complete set of events serialized by one Device actor in WP8.
///
/// Keeping attach, state reconciliation, and disconnect in the same mailbox makes
/// lease replacement atomic with respect to Client snapshots. The snapshot is boxed
/// only to keep mailbox events small; it adds no separate lifecycle.
pub(super) enum DeviceEvent {
    Shutdown {
        stopped: oneshot::Sender<()>,
    },
    /// Persists metadata only while its authenticated lease remains current.
    RecordNetworkAddresses {
        session_id: Uuid,
        authority: ControlAuthority,
        server_ip: IpAddr,
        client_ip: Option<IpAddr>,
    },
    /// Replaces any current lease and acknowledges when fencing is effective.
    ReplaceCurrentLease {
        control: Weak<DeviceControl>,
        outbound: mpsc::Sender<OutboundSnapshot>,
        replaced: oneshot::Sender<Uuid>,
    },
    /// Reconciles one complete snapshot if `session_id` is still current.
    ReconcileClientState {
        session_id: Uuid,
        snapshot: Box<ClientStateSnapshot>,
        received_at_unix_ms: i64,
    },
    /// Clears the current lease and acknowledges once its outbound path is closed.
    EvictCurrentLease {
        /// Explicit committed eviction reason and initiating context.
        end: LeaseEnd,
        evicted: oneshot::Sender<()>,
    },
    /// Checks for a fresh observation without cloning the full client state.
    IsActive {
        respond: oneshot::Sender<bool>,
    },
    /// Reads the current lease observation without introducing a durable projection.
    ReadConnectionState {
        respond: oneshot::Sender<DeviceConnectionState>,
    },
    /// Clears the lease only when the disconnect belongs to the current session.
    ClearLeaseIfCurrent {
        /// Identifies the lease being closed, not necessarily the current lease.
        session_id: Uuid,
        /// Explicit termination facts; a committed fence takes precedence.
        cause: LeaseEnd,
    },
}

/// Serial Device event loop.
///
/// Stale snapshots are ignored before component calls. Client faults and permanent
/// Server faults close the lease. Transient persistence faults retain the newest
/// complete snapshot and retry after five seconds; three consecutive faults close
/// the lease. Success clears pending work and the shared failure counter. Authority
/// fencing and outbound backpressure still terminate the lease immediately.
#[expect(
    clippy::too_many_lines,
    reason = "the event loop keeps the complete lease transition order visible"
)]
pub(super) async fn run_actor(
    device_id: DeviceId,
    authority_fence: Arc<Mutex<Option<FenceReason>>>,
    mut receiver: mpsc::Receiver<DeviceEvent>,
    mut dirty: watch::Receiver<DirtyMark>,
    events: ActorJournal,
) {
    let mut current: Option<CurrentLease> = None;
    let mut refresh = tokio::time::interval_at(
        Instant::now() + TARGET_REFRESH_INTERVAL,
        TARGET_REFRESH_INTERVAL,
    );
    refresh.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let event = tokio::select! {
            event = receiver.recv() => event,
            changed = dirty.changed() => {
                if changed.is_err() {
                    break;
                }
                let dirty_since = take_dirty(&mut dirty);
                let fenced = authority_fence.lock().await;
                if let Some(reason) = fenced.as_ref() {
                    events.terminate_fenced(&mut current, reason);
                } else if current.as_ref().is_some_and(|lease| lease.consecutive_failures == 0) {
                    drop(fenced);
                    refresh_target(device_id, &authority_fence, &mut current, &mut refresh, &events, DispatchCause::Dirty, dirty_since).await;
                }
                continue;
            }
            _ = refresh.tick() => {
                let cause = if current.as_ref().is_some_and(|lease| lease.consecutive_failures != 0) {
                    DispatchCause::Retry
                } else {
                    DispatchCause::Refresh
                };
                refresh_target(device_id, &authority_fence, &mut current, &mut refresh, &events, cause, None).await;
                continue;
            }
        };
        let Some(event) = event else {
            break;
        };
        match event {
            DeviceEvent::Shutdown { stopped } => {
                let fence = authority_fence.lock().await;
                terminate_for_server_shutdown(&events, &mut current, fence.as_ref());
                let _ = stopped.send(());
                break;
            }
            DeviceEvent::RecordNetworkAddresses {
                session_id,
                authority,
                server_ip,
                client_ip,
            } => {
                let Some(control) = current
                    .as_ref()
                    .filter(|lease| lease.session_id == session_id)
                    .and_then(|lease| lease.control.upgrade())
                else {
                    continue;
                };
                let fenced = authority_fence.lock().await;
                if fenced.is_some() {
                    continue;
                }
                if let Err(error) = control
                    .device
                    .record_network_addresses(authority, server_ip, client_ip)
                    .await
                {
                    tracing::warn!(device_id = %device_id.as_text(), error = %snafu::Report::from_error(error), "Device connection addresses could not be saved");
                }
            }
            DeviceEvent::ReplaceCurrentLease {
                control,
                outbound,
                replaced,
            } => {
                let mut fence = authority_fence.lock().await;
                if let Some(reason) = fence.as_ref() {
                    events.terminate_fenced(&mut current, reason);
                }
                let previous = current.take();
                let session_id = Uuid::now_v7();
                let new = SessionId::from_lease(session_id);
                match previous {
                    Some(lease) => events.journal.emit(
                        Event::LeaseReplaced(LeaseReplaced {
                            old: SessionId::from_lease(lease.session_id),
                            new,
                        }),
                        events.context(session_id),
                    ),
                    None => events.journal.emit(
                        Event::LeaseAttached(LeaseAttached { session_id: new }),
                        events.context(session_id),
                    ),
                }
                *fence = None;
                drop(fence);
                events.current_session.send_replace(Some(new));
                refresh.reset_at(Instant::now() + target_refresh_delay(&session_id));
                current = Some(CurrentLease {
                    session_id,
                    outbound,
                    observation: None,
                    offered_incident_revision: 0,
                    pending: None,
                    consecutive_failures: 0,
                    control,
                });
                let _ = replaced.send(session_id);
            }
            DeviceEvent::ReconcileClientState {
                session_id,
                snapshot,
                received_at_unix_ms,
            } => {
                if let Some(lease) = current
                    .as_mut()
                    .filter(|lease| lease.session_id == session_id)
                {
                    lease.pending = Some((snapshot, received_at_unix_ms));
                    refresh_target(
                        device_id,
                        &authority_fence,
                        &mut current,
                        &mut refresh,
                        &events,
                        DispatchCause::ClientState,
                        None,
                    )
                    .await;
                }
            }
            DeviceEvent::EvictCurrentLease { evicted, end } => {
                let fence = authority_fence.lock().await;
                events.terminate(&mut current, fence.as_ref(), end);
                let _ = evicted.send(());
            }
            DeviceEvent::IsActive { respond } => {
                let active = current
                    .as_ref()
                    .is_some_and(|lease| lease.observation.is_some());
                let _ = respond.send(active);
            }
            DeviceEvent::ReadConnectionState { respond } => {
                let state = match current.as_ref() {
                    None => DeviceConnectionState::Offline,
                    Some(lease) => match lease.observation.as_ref() {
                        None => DeviceConnectionState::AwaitingFreshState,
                        Some((actual, received_at_unix_ms)) => DeviceConnectionState::Active {
                            actual: Box::new(actual.clone()),
                            received_at_unix_ms: *received_at_unix_ms,
                        },
                    },
                };
                let _ = respond.send(state);
            }
            DeviceEvent::ClearLeaseIfCurrent { session_id, cause } => {
                if current
                    .as_ref()
                    .is_some_and(|lease| lease.session_id == session_id)
                {
                    let fence = authority_fence.lock().await;
                    events.terminate(&mut current, fence.as_ref(), cause);
                }
            }
        }
    }
}

fn terminate_for_server_shutdown(
    events: &ActorJournal,
    current: &mut Option<CurrentLease>,
    fence: Option<&FenceReason>,
) {
    events.terminate(
        current,
        fence,
        LeaseEnd::local(DisconnectReason::ServerShutdown),
    );
}

pub(super) fn target_refresh_delay(session_id: &Uuid) -> Duration {
    Duration::from_secs(u64::from(session_id.as_bytes()[15] % 60) + 1)
}

async fn refresh_target(
    device_id: DeviceId,
    authority_fence: &Mutex<Option<FenceReason>>,
    current: &mut Option<CurrentLease>,
    refresh: &mut tokio::time::Interval,
    events: &ActorJournal,
    cause: DispatchCause,
    dirty_since: Option<Instant>,
) {
    let Some((session_id, outbound, control)) = current
        .as_ref()
        .filter(|lease| lease.observation.is_some() || lease.pending.is_some())
        .and_then(|lease| {
            lease
                .control
                .upgrade()
                .map(|control| (lease.session_id, lease.outbound.clone(), control))
        })
    else {
        return;
    };
    let fenced = authority_fence.lock().await;
    if let Some(reason) = fenced.as_ref() {
        events.terminate_fenced(current, reason);
        return;
    }
    let pending = current.as_mut().and_then(|lease| lease.pending.take());
    let reconcile_started = Instant::now();
    let result = match pending.as_ref() {
        Some((snapshot, received_at)) => {
            state::reconcile(&control, device_id, snapshot, events.context(session_id))
                .await
                .map(|(snapshot, actual)| (snapshot, Some((actual, *received_at))))
        }
        None => state::materialize(&control, device_id)
            .await
            .map(|snapshot| (snapshot, None)),
    };
    let reconcile_elapsed = reconcile_started.elapsed();
    let (materialized, observation) = match result {
        Ok(value) => value,
        Err(error) => {
            if let Some(lease) = current.as_mut() {
                lease.pending = pending;
            }
            reconcile_failed(device_id, error, current, refresh, events);
            return;
        }
    };
    let metadata = DispatchMetadata {
        device_id,
        cause,
        queued: dirty_since
            .map(|started| materialized.started_at.saturating_duration_since(started)),
        materialize: materialized.elapsed,
    };
    let target_digest = materialized
        .snapshot
        .target
        .as_ref()
        .map(natsume_workstation_protocol::target_digest);
    let offered = materialized
        .snapshot
        .incidents
        .as_ref()
        .map_or(0, |board| board.revision);
    let envelope = ServerActiveEnvelope {
        session_id: session_id.as_bytes().to_vec(),
        body: Some(server_active_envelope::Body::ServerState(
            materialized.snapshot,
        )),
    };
    if let Err(error) = outbound.try_send(OutboundSnapshot { envelope, metadata }) {
        let reason = match error {
            mpsc::error::TrySendError::Full(_) => DisconnectReason::OutboundBackpressure,
            mpsc::error::TrySendError::Closed(_) => DisconnectReason::OutboundClosed,
        };
        events.terminate_after_fault(current, reason);
    } else if let Some(lease) = current.as_mut() {
        if let Some(mut observation) = observation {
            // Never count a previous lease's receipt on its replacement's initial report.
            if !(0..=lease.offered_incident_revision).contains(&observation.0.incident_revision) {
                observation.0.incident_revision = 0;
            }
            let changed = observation.0.emit_journal_changes(
                lease.observation.as_ref().map(|previous| &previous.0),
                &events.journal,
                &events.context(session_id),
            );
            observation.0.trace_received(
                device_id,
                changed,
                reconcile_elapsed,
                target_digest.as_deref(),
            );
            lease.observation = Some(observation);
        }
        lease.offered_incident_revision = offered;
        if lease.consecutive_failures != 0 {
            refresh.reset_at(Instant::now() + TARGET_REFRESH_INTERVAL);
        }
        lease.consecutive_failures = 0;
    }
}

fn reconcile_failed(
    device_id: DeviceId,
    error: state::ReconcileError,
    current: &mut Option<CurrentLease>,
    refresh: &mut tokio::time::Interval,
    events: &ActorJournal,
) {
    let Some(lease) = current.as_mut() else {
        return;
    };
    match error.fault() {
        state::ReconcileFault::Client => {
            tracing::info!(device_id = %device_id.as_text(), error = %snafu::Report::from_error(error), "Device Client snapshot rejected");
            events.terminate_after_fault(current, DisconnectReason::ClientFault);
        }
        state::ReconcileFault::Server => {
            tracing::error!(device_id = %device_id.as_text(), error = %snafu::Report::from_error(error), "Device reconciliation failed");
            events.terminate_after_fault(current, DisconnectReason::ServerFault);
        }
        state::ReconcileFault::ServerTransient => {
            lease.consecutive_failures += 1;
            if lease.consecutive_failures == 1
                || lease.consecutive_failures == TRANSIENT_FAILURE_LIMIT
            {
                events.journal.emit(
                    Event::ReconcileRetry(ReconcileRetry {
                        attempt: u32::from(lease.consecutive_failures),
                    }),
                    events.context(lease.session_id),
                );
            }
            if lease.consecutive_failures >= TRANSIENT_FAILURE_LIMIT {
                tracing::error!(device_id = %device_id.as_text(), consecutive_failures = lease.consecutive_failures, error = %snafu::Report::from_error(error), "Device transient failure limit reached");
                events.terminate_after_fault(current, DisconnectReason::TransientLimit);
            } else {
                tracing::warn!(device_id = %device_id.as_text(), consecutive_failures = lease.consecutive_failures, error = %snafu::Report::from_error(error), "Device reconciliation will retry");
                refresh.reset_at(Instant::now() + TRANSIENT_RETRY_DELAY);
            }
        }
    }
}
