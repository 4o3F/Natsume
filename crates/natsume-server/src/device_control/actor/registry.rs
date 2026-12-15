use std::{
    collections::{HashMap, hash_map::Entry},
    future::Future,
    net::IpAddr,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use natsume_workstation_protocol::generated::ClientStateSnapshot;
use tokio::{
    sync::{Mutex, OwnedMutexGuard, mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::Instant,
};
use tracing::instrument::WithSubscriber as _;
use uuid::Uuid;

use crate::{
    component::device::{ControlAuthority, DeviceId},
    journal::{
        Journal, JournalContext,
        event::{Event, payload::ActorStopped, types::SessionId},
    },
};

use super::super::{DeviceControl, OutboundSnapshot};
use super::{
    MAILBOX_CAPACITY,
    lease::{
        ActorJournal, DeviceConnectionState, DirtyMark, EndSource, FenceReason, LeaseEnd,
        mark_dirty,
    },
    runtime::{DeviceEvent, run_actor},
};

/// Process-local directory of the single event consumer assigned to each Device.
///
/// Healthy entries live until permanent registry closure. Reattaching a Device reuses its actor and
/// replaces the actor's current connection lease instead of spawning competing
/// consumers for the same Device.
pub(in crate::device_control) struct DeviceRegistry {
    /// Directory and closure latch; insertion, identity checks and draining share this mutex.
    pub(super) state: Arc<Mutex<RegistryState>>,
    /// Journal dependency copied into each actor and its supervisor.
    pub(super) journal: Journal,
}

#[derive(Default)]
pub(super) struct RegistryState {
    /// Initially false; shutdown sets true permanently before draining, under the directory lock.
    pub(super) closed: bool,
    /// Current actor handles; registry inserts only while open, supervisors remove by identity.
    pub(super) handles: HashMap<DeviceId, DeviceHandle>,
    /// Owns all supervisors, including retired actors, until registry shutdown joins them.
    pub(super) supervisors: JoinSet<()>,
}

#[derive(Clone)]
pub(crate) struct LiveLeaseView {
    /// Weak directory view; querying never prolongs coordinator or actor lifetime.
    state: Weak<Mutex<RegistryState>>,
}

impl LiveLeaseView {
    pub(crate) async fn session(&self, device_id: DeviceId) -> Option<SessionId> {
        let state = self.state.upgrade()?;
        let state = state.lock().await;
        if state.closed {
            return None;
        }
        let handle = state.handles.get(&device_id)?;
        if handle.sender.is_closed() {
            return None;
        }
        *handle.events.current_session.borrow()
    }
}

impl DeviceRegistry {
    pub(in crate::device_control) fn live_view(&self) -> LiveLeaseView {
        LiveLeaseView {
            state: Arc::downgrade(&self.state),
        }
    }

    pub(in crate::device_control) fn new(journal: Journal) -> Self {
        Self {
            state: Arc::new(Mutex::new(RegistryState::default())),
            journal,
        }
    }

    pub(in crate::device_control) async fn shutdown(&self) {
        let handles = {
            let mut state = self.state.lock().await;
            state.closed = true;
            state
                .handles
                .drain()
                .map(|(_, handle)| handle)
                .collect::<Vec<_>>()
        };
        let mut stopped = JoinSet::new();
        for handle in handles {
            stopped.spawn(async move { handle.shutdown().await });
        }
        while let Some(result) = stopped.join_next().await {
            if let Err(source) = result {
                tracing::warn!(error = %crate::task::TaskFailure::from(source), "Device shutdown task failed");
            }
        }
        let mut supervisors = std::mem::take(&mut self.state.lock().await.supervisors);
        while let Some(result) = supervisors.join_next().await {
            if let Err(source) = result {
                tracing::warn!(error = %crate::task::TaskFailure::from(source), "Device supervisor task failed");
            }
        }
    }

    pub(in crate::device_control) async fn is_closed(&self) -> bool {
        self.state.lock().await.closed
    }

    pub(in crate::device_control) async fn get_or_spawn(
        &self,
        device_id: DeviceId,
    ) -> Option<DeviceHandle> {
        loop {
            let retired = {
                let mut state = self.state.lock().await;
                if state.closed {
                    return None;
                }
                while let Some(result) = state.supervisors.try_join_next() {
                    if let Err(source) = result {
                        tracing::warn!(error = %crate::task::TaskFailure::from(source), "Device supervisor task failed");
                    }
                }
                let RegistryState {
                    handles,
                    supervisors,
                    ..
                } = &mut *state;
                match handles.entry(device_id) {
                    Entry::Vacant(entry) => {
                        let handle = DeviceHandle::spawn_actor(
                            device_id,
                            Arc::downgrade(&self.state),
                            self.journal.clone(),
                            supervisors,
                        );
                        entry.insert(handle.clone());
                        return Some(handle);
                    }
                    Entry::Occupied(entry) if !entry.get().sender.is_closed() => {
                        return Some(entry.get().clone());
                    }
                    Entry::Occupied(entry) => entry.get().clone(),
                }
            };
            // Cleanup and respawn wait for the old fence's authority commit. A fresh
            // empty fence is safe because attach re-checks durable authority before and after replacement.
            let _fenced = retired.authority_fence.lock().await;
            let mut state = self.state.lock().await;
            if state.closed {
                return None;
            }
            if state
                .handles
                .get(&device_id)
                .is_some_and(|current| current.sender.same_channel(&retired.sender))
            {
                tracing::warn!(device_id = %device_id.as_text(), "Replacing closed Device actor mailbox");
                let handle = DeviceHandle::spawn_actor(
                    device_id,
                    Arc::downgrade(&self.state),
                    self.journal.clone(),
                    &mut state.supervisors,
                );
                state.handles.insert(device_id, handle.clone());
                return Some(handle);
            }
        }
    }

    pub(in crate::device_control) async fn lock_current_fence(
        &self,
        device_id: DeviceId,
    ) -> Option<(DeviceHandle, OwnedMutexGuard<Option<FenceReason>>)> {
        loop {
            let handle = match self.get(device_id).await {
                Some(handle) => handle,
                None => self.get_or_spawn(device_id).await?,
            };
            let fenced = Arc::clone(&handle.authority_fence).lock_owned().await;
            // Mutation, replacement and supervisor cleanup all lock fence before registry.
            // Rechecking identity closes the lookup gap; replacement and cleanup require
            // the same fence, while shutdown can only remove entries after permanent closure.
            let state = self.state.lock().await;
            if state.closed {
                return None;
            }
            if state
                .handles
                .get(&device_id)
                .is_some_and(|current| current.sender.same_channel(&handle.sender))
            {
                return Some((handle, fenced));
            }
        }
    }

    /// Returns an existing actor without allocating process-lifetime state.
    pub(in crate::device_control) async fn get(&self, device_id: DeviceId) -> Option<DeviceHandle> {
        self.state.lock().await.handles.get(&device_id).cloned()
    }

    pub(in crate::device_control) async fn dirty_one(&self, device_id: DeviceId) {
        let handle = self.state.lock().await.handles.get(&device_id).cloned();
        if let Some(handle) = handle {
            handle.dirty();
        }
    }

    pub(in crate::device_control) async fn dirty_many(&self, ids: &[DeviceId]) {
        let handles = {
            let state = self.state.lock().await;
            ids.iter()
                .filter_map(|id| state.handles.get(id).cloned())
                .collect::<Vec<_>>()
        };
        for handle in handles {
            handle.dirty();
        }
    }

    pub(in crate::device_control) async fn dirty_all(&self) {
        let handles = self
            .state
            .lock()
            .await
            .handles
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for handle in handles {
            handle.dirty();
        }
    }

    pub(in crate::device_control) async fn read_connection_state(
        &self,
        device_id: DeviceId,
    ) -> DeviceConnectionState {
        let handle = self.state.lock().await.handles.get(&device_id).cloned();
        match handle {
            Some(handle) => handle.read_connection_state().await,
            None => DeviceConnectionState::Offline,
        }
    }

    /// Reads current states concurrently without creating actors for unseen Devices.
    pub(in crate::device_control) async fn read_connection_states(
        &self,
        device_ids: &[DeviceId],
    ) -> HashMap<DeviceId, DeviceConnectionState> {
        let handles = {
            let state = self.state.lock().await;
            device_ids
                .iter()
                .filter_map(|device_id| {
                    state
                        .handles
                        .get(device_id)
                        .cloned()
                        .map(|handle| (*device_id, handle))
                })
                .collect::<Vec<_>>()
        };
        let mut states = device_ids
            .iter()
            .map(|device_id| (*device_id, DeviceConnectionState::Offline))
            .collect::<HashMap<_, _>>();
        let mut queries = JoinSet::new();
        for (device_id, handle) in handles {
            queries.spawn(async move { (device_id, handle.read_connection_state().await) });
        }
        for (device_id, state) in queries.join_all().await {
            states.insert(device_id, state);
        }
        states
    }

    pub(in crate::device_control) async fn active_device_ids(&self) -> Vec<DeviceId> {
        let handles = self
            .state
            .lock()
            .await
            .handles
            .iter()
            .map(|(id, handle)| (*id, handle.clone()))
            .collect::<Vec<_>>();
        let mut queries = JoinSet::new();
        for (device_id, handle) in handles {
            queries.spawn(async move { (device_id, handle.is_active().await) });
        }
        let mut ids = Vec::new();
        for (device_id, active) in queries.join_all().await {
            if active {
                ids.push(device_id);
            }
        }
        ids
    }
}

/// Cloneable mailbox handle for one Device actor.
///
/// The handle does not identify a connection by itself. Every connection-scoped
/// event also carries its session ID so that a stale handle cannot mutate or close
/// the current lease.
#[derive(Clone)]
pub(in crate::device_control) struct DeviceHandle {
    /// Bounded actor mailbox; closure means the actor has stopped consuming events.
    pub(super) sender: mpsc::Sender<DeviceEvent>,
    /// Coalescing target-refresh notifications sent by the coordinator, consumed by the actor.
    pub(super) dirty: watch::Sender<DirtyMark>,
    /// Initially false; handle shutdown sets true so the supervisor recognizes expected actor exit.
    pub(super) stopping: Arc<AtomicBool>,
    /// Excludes authority commits from in-flight component writes and fences queued work.
    pub(in crate::device_control) authority_fence: Arc<Mutex<Option<FenceReason>>>,
    /// Shared actor emission facts, including the current session retained for supervision.
    pub(super) events: ActorJournal,
}

impl DeviceHandle {
    /// Starts the sole event loop for a Device with a bounded mailbox.
    fn spawn_actor(
        device_id: DeviceId,
        registry: Weak<Mutex<RegistryState>>,
        journal: Journal,
        supervisors: &mut JoinSet<()>,
    ) -> Self {
        let (handle, supervisor) = Self::spawn_actor_with(
            device_id,
            registry,
            journal,
            move |fence, receiver, dirty, events| {
                run_actor(device_id, fence, receiver, dirty, events)
            },
        );
        supervisors.spawn(supervisor.with_current_subscriber());
        handle
    }

    pub(super) fn spawn_actor_with<F>(
        device_id: DeviceId,
        registry: Weak<Mutex<RegistryState>>,
        journal: Journal,
        run: impl FnOnce(
            Arc<Mutex<Option<FenceReason>>>,
            mpsc::Receiver<DeviceEvent>,
            watch::Receiver<DirtyMark>,
            ActorJournal,
        ) -> F,
    ) -> (Self, impl Future<Output = ()> + Send + 'static)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (sender, receiver) = mpsc::channel(MAILBOX_CAPACITY);
        let (dirty, dirty_receiver) = watch::channel(Arc::new(std::sync::Mutex::new(None)));
        let (current_session, _) = watch::channel(None);
        let handle = Self {
            sender,
            dirty,
            stopping: Arc::new(AtomicBool::new(false)),
            authority_fence: Arc::new(Mutex::new(None)),
            events: ActorJournal {
                journal,
                device_id,
                current_session,
                pending_end: Arc::new(std::sync::Mutex::new(None)),
            },
        };
        let actor = tokio::spawn(
            run(
                Arc::clone(&handle.authority_fence),
                receiver,
                dirty_receiver,
                handle.events.clone(),
            )
            .with_current_subscriber(),
        );
        let supervisor = supervise_actor(
            handle.events.clone(),
            registry,
            handle.sender.downgrade(),
            Arc::clone(&handle.authority_fence),
            Arc::clone(&handle.stopping),
            actor,
        );
        (handle, supervisor)
    }

    /// Replaces the current connection lease and waits until stale sessions are fenced.
    pub(in crate::device_control) async fn replace_current_lease(
        &self,
        control: Weak<DeviceControl>,
        outbound: mpsc::Sender<OutboundSnapshot>,
    ) -> Option<Uuid> {
        let (replaced, received) = oneshot::channel();
        self.sender
            .send(DeviceEvent::ReplaceCurrentLease {
                control,
                outbound,
                replaced,
            })
            .await
            .ok()?;
        received.await.ok()
    }

    /// Queues a complete Client snapshot for the named lease.
    ///
    /// Waiting for mailbox capacity applies backpressure to the WebSocket reader. Success means
    /// only that the snapshot was queued; the actor still owns validation and reconciliation.
    pub(in crate::device_control) async fn enqueue_client_state(
        &self,
        session_id: Uuid,
        snapshot: ClientStateSnapshot,
    ) -> Result<(), mpsc::error::SendError<()>> {
        let received_at_unix_ms = current_unix_ms().ok_or(mpsc::error::SendError(()))?;
        self.sender
            .send(DeviceEvent::ReconcileClientState {
                session_id,
                snapshot: Box::new(snapshot),
                received_at_unix_ms,
            })
            .await
            // SendError owns the rejected snapshot; never retain protocol contents in an error.
            .map_err(|_| mpsc::error::SendError(()))
    }

    /// Announces connection loss without allowing an old session to clear a newer
    /// lease. Failure to enqueue is terminal only for the already-closing caller.
    pub(in crate::device_control) async fn clear_lease_if_current(
        &self,
        session_id: Uuid,
        cause: super::super::ConnectionEnd,
    ) {
        self.end_lease_if_current(session_id, LeaseEnd::connection(cause))
            .await;
    }

    pub(in crate::device_control) async fn end_lease_if_current(
        &self,
        session_id: Uuid,
        cause: LeaseEnd,
    ) {
        self.events
            .observe_end(session_id, EndSource::Connection, &cause);
        let _ = self
            .sender
            .send(DeviceEvent::ClearLeaseIfCurrent { session_id, cause })
            .await;
    }

    pub(in crate::device_control) async fn record_network_addresses(
        &self,
        session_id: Uuid,
        authority: ControlAuthority,
        server_ip: IpAddr,
        client_ip: Option<IpAddr>,
    ) {
        let _ = self
            .sender
            .send(DeviceEvent::RecordNetworkAddresses {
                session_id,
                authority,
                server_ip,
                client_ip,
            })
            .await;
    }

    pub(super) fn dirty(&self) {
        mark_dirty(&self.dirty, Instant::now());
    }

    pub(in crate::device_control) async fn evict_current_lease(&self, end: LeaseEnd) {
        let session = *self.events.current_session.borrow();
        if let Some(session) = session {
            self.events
                .observe_end(session.value(), EndSource::Eviction, &end);
        }
        let (evicted, received) = oneshot::channel();
        if self
            .sender
            .send(DeviceEvent::EvictCurrentLease { evicted, end })
            .await
            .is_ok()
        {
            let _ = received.await;
        }
    }

    async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        let (stopped, received) = oneshot::channel();
        if self
            .sender
            .send(DeviceEvent::Shutdown { stopped })
            .await
            .is_ok()
        {
            let _ = received.await;
        }
    }

    async fn is_active(&self) -> bool {
        let (respond, received) = oneshot::channel();
        if self
            .sender
            .send(DeviceEvent::IsActive { respond })
            .await
            .is_err()
        {
            return false;
        }
        received.await == Ok(true)
    }

    async fn read_connection_state(&self) -> DeviceConnectionState {
        let (respond, received) = oneshot::channel();
        if self
            .sender
            .send(DeviceEvent::ReadConnectionState { respond })
            .await
            .is_err()
        {
            return DeviceConnectionState::Offline;
        }
        received.await.unwrap_or(DeviceConnectionState::Offline)
    }
}

async fn supervise_actor(
    events: ActorJournal,
    registry: Weak<Mutex<RegistryState>>,
    sender: mpsc::WeakSender<DeviceEvent>,
    authority_fence: Arc<Mutex<Option<FenceReason>>>,
    stopping: Arc<AtomicBool>,
    actor: JoinHandle<()>,
) {
    let result = actor.await;
    if result.is_ok() && (sender.strong_count() == 0 || stopping.load(Ordering::Acquire)) {
        return;
    }
    let device_id = events.device_id;
    let session_id = *events.current_session.borrow();
    let mut context = JournalContext::default().with_device(device_id);
    if let Some(session_id) = session_id {
        context = context.with_session(session_id);
    }
    events.journal.emit(
        Event::ActorStopped(ActorStopped {
            panicked: result.as_ref().is_err_and(tokio::task::JoinError::is_panic),
            session_id,
        }),
        context,
    );
    // JoinError can display a secret panic payload; report only the failure classification.
    tracing::error!(device_id = %device_id.as_text(), panicked = result.as_ref().is_err_and(tokio::task::JoinError::is_panic), "Device actor stopped unexpectedly");
    drop(result);
    let _fenced = authority_fence.lock().await;
    let Some(state) = registry.upgrade() else {
        return;
    };
    let Some(sender) = sender.upgrade() else {
        return;
    };
    let mut state = state.lock().await;
    if state
        .handles
        .get(&device_id)
        .is_some_and(|current| current.sender.same_channel(&sender))
    {
        state.handles.remove(&device_id);
    }
}

fn current_unix_ms() -> Option<i64> {
    let milliseconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    i64::try_from(milliseconds).ok()
}
