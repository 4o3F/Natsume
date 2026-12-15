use std::{
    future::Future,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use tokio::{
    sync::{Barrier, Mutex, mpsc, oneshot, watch},
    time::Instant,
};
use tracing::instrument::WithSubscriber as _;
use uuid::Uuid;

use crate::{component::device::DeviceId, journal::event::Event};

use super::{
    DeviceHandle, DeviceRegistry, LeaseEnd, MAILBOX_CAPACITY, TARGET_REFRESH_INTERVAL,
    lease::{ActorJournal, mark_dirty, take_dirty},
    runtime::{DeviceEvent, run_actor, target_refresh_delay},
};

impl DeviceRegistry {
    pub(in crate::device_control) async fn spawn_actor_with_pending_eviction(
        &self,
        device_id: DeviceId,
        queries_queued: Arc<Barrier>,
    ) {
        let (handle, supervisor) = DeviceHandle::spawn_actor_with(
            device_id,
            Arc::downgrade(&self.state),
            self.journal.clone(),
            move |fence, receiver, dirty, events| async move {
                // Wait for ReadConnectionState to queue behind EvictCurrentLease on both actors.
                while receiver.len() < 2 {
                    tokio::task::yield_now().await;
                }
                queries_queued.wait().await;
                run_actor(device_id, fence, receiver, dirty, events).await;
            },
        );
        let (evicted, _) = oneshot::channel();
        let eviction = DeviceEvent::EvictCurrentLease {
            evicted,
            end: LeaseEnd::local(crate::journal::event::types::DisconnectReason::Disabled),
        };
        assert!(handle.sender.try_send(eviction).is_ok());
        let mut state = self.state.lock().await;
        state.handles.insert(device_id, handle);
        state.supervisors.spawn(supervisor);
    }
}

pub(in crate::device_control) async fn spawn_test_actor(
    registry: &DeviceRegistry,
    device_id: DeviceId,
    future: impl Future<Output = ()> + Send + 'static,
) -> Option<(DeviceHandle, impl Future<Output = ()> + Send + 'static)> {
    let mut state = registry.state.lock().await;
    if state.closed {
        return None;
    }
    let (handle, supervisor) = DeviceHandle::spawn_actor_with(
        device_id,
        Arc::downgrade(&registry.state),
        registry.journal.clone(),
        move |_fence, receiver, dirty, _events| async move {
            let _receiver = receiver;
            let _dirty = dirty;
            future.await;
        },
    );
    state.handles.insert(device_id, handle.clone());
    Some((handle, supervisor))
}

pub(in crate::device_control) async fn spawn_panicking_actor(
    registry: &DeviceRegistry,
    device_id: DeviceId,
    trigger: oneshot::Receiver<()>,
) -> Option<(DeviceHandle, impl Future<Output = ()> + Send + 'static)> {
    let mut state = registry.state.lock().await;
    if state.closed {
        return None;
    }
    let (handle, supervisor) = DeviceHandle::spawn_actor_with(
        device_id,
        Arc::downgrade(&registry.state),
        registry.journal.clone(),
        move |fence, receiver, dirty, events| async move {
            tokio::select! {
                () = run_actor(device_id, fence, receiver, dirty, events) => {},
                _ = trigger => panic!("actor-session-secret-canary"),
            }
        },
    );
    state.handles.insert(device_id, handle.clone());
    Some((handle, supervisor))
}

#[tokio::test]
async fn shutdown_waits_for_a_late_supervisor_even_after_actor_acknowledgement() {
    let (journal, mut receiver) = crate::journal::JournalComponent::channel(16);
    let registry = DeviceRegistry::new(journal.emitter());
    let device_id =
        DeviceId::parse(&Uuid::now_v7().to_string()).unwrap_or_else(|| panic!("device"));
    let (release, released) = oneshot::channel();
    let (entered, entering) = oneshot::channel();
    let (handle, supervisor) = DeviceHandle::spawn_actor_with(
        device_id,
        Arc::downgrade(&registry.state),
        journal.emitter(),
        move |_fence, mut receiver, _dirty, _events| async move {
            if let Some(DeviceEvent::Shutdown { stopped }) = receiver.recv().await {
                let _ = stopped.send(());
                let _ = entered.send(());
                let _ = released.await;
                panic!("supervisor-panic-canary");
            }
        },
    );
    {
        let mut state = registry.state.lock().await;
        state.handles.insert(device_id, handle);
        state.supervisors.spawn(supervisor);
    }
    let shutdown = registry.shutdown();
    tokio::pin!(shutdown);
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    tokio::select! {
        () = &mut shutdown => panic!("shutdown returned before supervision"),
        _ = entering => {},
    }
    assert!(
        futures_util::poll!(&mut shutdown).is_pending(),
        "supervisor must finish before journal closes"
    );
    let _ = release.send(());
    tokio::time::timeout(Duration::from_secs(3), shutdown)
        .await
        .unwrap_or_else(|error| panic!("shutdown: {error}"));
    assert!(
        crate::journal::tests::drain_events(&mut receiver)
            .iter()
            .any(|record| matches!(record.event, Event::ActorStopped(_)))
    );
}

#[tokio::test]
async fn supervision_normal_registry_shutdown_is_silent_and_does_not_keep_handles_alive() {
    use crate::{
        config::LogLevel,
        logging::tests::{CapturedLogs, SubscriberTestGuard},
    };

    let _guard = SubscriberTestGuard::acquire();
    let captured = CapturedLogs::default();
    async {
        let registry =
            DeviceRegistry::new(crate::journal::JournalComponent::channel(32).0.emitter());
        let device_id = DeviceId::parse("01900000-0000-7000-8000-000000000001")
            .unwrap_or_else(|| panic!("device ID"));
        let (handle, supervisor) = {
            let mut state = registry.state.lock().await;
            assert!(!state.closed);
            let (handle, supervisor) = DeviceHandle::spawn_actor_with(
                device_id,
                Arc::downgrade(&registry.state),
                registry.journal.clone(),
                move |fence, receiver, dirty, events| {
                    run_actor(device_id, fence, receiver, dirty, events)
                },
            );
            state.handles.insert(device_id, handle.clone());
            (handle, supervisor)
        };
        let sender = handle.sender.downgrade();
        drop(registry);
        drop(handle);
        tokio::time::timeout(Duration::from_secs(5), supervisor)
            .await
            .unwrap_or_else(|_| panic!("normal shutdown timeout"));
        assert_eq!(sender.strong_count(), 0);
    }
    .with_subscriber(captured.subscriber(LogLevel::Trace))
    .await;
    let events = captured.text().unwrap_or_else(|()| panic!("logs"));
    assert!(!events.contains("Device actor stopped unexpectedly"));
    assert!(!events.contains("Replacing closed Device actor mailbox"));
}

#[tokio::test]
async fn dirty_notification_is_independent_of_mailbox_capacity() {
    let (sender, _receiver) = mpsc::channel(MAILBOX_CAPACITY);
    for _ in 0..MAILBOX_CAPACITY {
        assert!(
            sender
                .try_send(DeviceEvent::ClearLeaseIfCurrent {
                    session_id: Uuid::nil(),
                    cause: LeaseEnd::connection(super::super::ConnectionEnd::ClientClose),
                })
                .is_ok()
        );
    }
    let (dirty, mut dirty_receiver) = watch::channel(Arc::new(std::sync::Mutex::new(None)));
    let handle = DeviceHandle {
        sender,
        dirty,
        stopping: Arc::new(AtomicBool::new(false)),
        authority_fence: Arc::new(Mutex::new(None)),
        events: ActorJournal {
            journal: crate::journal::JournalComponent::channel(32).0.emitter(),
            device_id: DeviceId::parse("01900000-0000-7000-8000-000000000001")
                .unwrap_or_else(|| panic!("device ID")),
            current_session: watch::channel(None).0,
            pending_end: Arc::new(std::sync::Mutex::new(None)),
        },
    };

    handle.dirty();

    assert!(dirty_receiver.changed().await.is_ok());
}

#[test]
fn target_refresh_phase_is_spread_within_one_interval() {
    let session_id = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000);
    assert_eq!(target_refresh_delay(&session_id), Duration::from_secs(1));
    let session_id = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_003b);
    assert_eq!(target_refresh_delay(&session_id), TARGET_REFRESH_INTERVAL);
}

#[test]
fn dirty_marks_keep_the_first_timestamp_and_reset_without_a_notification() {
    let (sender, mut receiver) = watch::channel(Arc::new(std::sync::Mutex::new(None)));
    let first = Instant::now();
    mark_dirty(&sender, first);
    mark_dirty(&sender, first + Duration::from_millis(5));
    assert_eq!(take_dirty(&mut receiver), Some(first));
    assert!(
        !receiver
            .has_changed()
            .unwrap_or_else(|error| panic!("watch: {error}"))
    );
    let next = first + Duration::from_millis(10);
    mark_dirty(&sender, next);
    assert!(
        receiver
            .has_changed()
            .unwrap_or_else(|error| panic!("watch: {error}"))
    );
    assert_eq!(take_dirty(&mut receiver), Some(next));
    assert!(
        !receiver
            .has_changed()
            .unwrap_or_else(|error| panic!("watch: {error}"))
    );
}

#[test]
fn concurrent_dirty_mark_and_consumption_leave_no_unnotified_timestamp() {
    let (sender, mut receiver) = watch::channel(Arc::new(std::sync::Mutex::new(None)));
    for _ in 0..100 {
        let first = Instant::now();
        mark_dirty(&sender, first);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let producer = scope.spawn(|| {
                barrier.wait();
                mark_dirty(&sender, Instant::now());
            });
            barrier.wait();
            assert_eq!(take_dirty(&mut receiver), Some(first));
            producer
                .join()
                .unwrap_or_else(|_| panic!("dirty producer panicked"));
        });
        if receiver
            .has_changed()
            .unwrap_or_else(|error| panic!("watch: {error}"))
        {
            assert!(take_dirty(&mut receiver).is_some());
        }
        assert!(
            receiver
                .borrow()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
        );
        assert!(
            !receiver
                .has_changed()
                .unwrap_or_else(|error| panic!("watch: {error}"))
        );
    }
}
