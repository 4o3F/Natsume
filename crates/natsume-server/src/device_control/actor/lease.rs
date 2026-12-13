use std::sync::{Arc, Weak};

use natsume_workstation_protocol::generated::ClientStateSnapshot;
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};
use uuid::Uuid;

use crate::{
    component::device::DeviceId,
    journal::{
        Journal, JournalContext,
        event::{
            Event,
            payload::Disconnected,
            types::{DisconnectReason, SessionId},
        },
    },
};

use super::super::{DeviceControl, OutboundSnapshot, convergence::ObservedActualState};

pub(super) type DirtyMark = Arc<std::sync::Mutex<Option<Instant>>>;

pub(super) fn mark_dirty(sender: &watch::Sender<DirtyMark>, now: Instant) {
    let mark = Arc::clone(&sender.borrow());
    let mut pending = mark
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pending.get_or_insert(now);
    sender.send_replace(Arc::clone(&mark));
}

pub(super) fn take_dirty(receiver: &mut watch::Receiver<DirtyMark>) -> Option<Instant> {
    let mark = Arc::clone(&receiver.borrow());
    let mut pending = mark
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(receiver.borrow_and_update());
    pending.take()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::device_control) enum FenceKind {
    Disabled,
    Revoked,
    ControlKeyReplaced,
}

#[derive(Clone)]
pub(in crate::device_control) struct FenceReason {
    /// Committed authority change that invalidates the lease.
    pub(in crate::device_control) kind: FenceKind,
    /// Explicit initiating context attached to the committed lease invalidation.
    pub(in crate::device_control) context: JournalContext,
}

impl FenceKind {
    pub(in crate::device_control) fn reason(self) -> DisconnectReason {
        match self {
            Self::Disabled => DisconnectReason::Disabled,
            Self::Revoked => DisconnectReason::Revoked,
            Self::ControlKeyReplaced => DisconnectReason::ControlKeyReplaced,
        }
    }
}

#[derive(Clone)]
pub(in crate::device_control) struct LeaseEnd {
    /// Closed termination cause, without transport errors or protocol contents.
    pub(in crate::device_control) reason: DisconnectReason,
    /// Explicit initiating context; actor-local causes use the default context.
    pub(in crate::device_control) context: JournalContext,
}

impl LeaseEnd {
    pub(in crate::device_control) fn connection(cause: super::super::ConnectionEnd) -> Self {
        Self {
            reason: cause.reason(),
            context: JournalContext::default(),
        }
    }

    pub(in crate::device_control) fn local(reason: DisconnectReason) -> Self {
        Self {
            reason,
            context: JournalContext::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum EndSource {
    Connection,
    Eviction,
}

pub(super) struct PendingLeaseEnd {
    /// Exact lease whose caller has observed termination, checked again before using it.
    session_id: Uuid,
    /// Explicit eviction outranks a connection-side termination intent.
    source: EndSource,
    /// Closed cause and explicit initiator facts, never an error or protocol payload.
    end: LeaseEnd,
}

#[derive(Clone)]
pub(super) struct ActorJournal {
    /// Emit-only handle explicitly supplied by the device coordinator.
    pub(super) journal: Journal,
    /// Stable device identity attached to all actor and supervisor events.
    pub(super) device_id: DeviceId,
    /// Actor-updated current lease; retained on abnormal exit for the supervisor.
    pub(super) current_session: watch::Sender<Option<SessionId>>,
    /// Caller-observed termination retained while reconciliation awaits I/O; actor owns consumption.
    pub(super) pending_end: Arc<std::sync::Mutex<Option<PendingLeaseEnd>>>,
}

impl ActorJournal {
    pub(super) fn context(&self, session: Uuid) -> JournalContext {
        JournalContext::default()
            .with_device(self.device_id)
            .with_session(SessionId::from_lease(session))
    }

    pub(super) fn observe_end(&self, session_id: Uuid, source: EndSource, end: &LeaseEnd) {
        let current = self.current_session.borrow();
        if current
            .as_ref()
            .is_none_or(|current| current.value() != session_id)
        {
            return;
        }
        // Only a complete named value is replaced; poisoning cannot leave a partial intent.
        let mut pending = self
            .pending_end
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.as_ref().is_none_or(|pending| {
            pending.session_id != session_id
                || matches!(
                    (pending.source, source),
                    (EndSource::Connection, EndSource::Eviction)
                )
        }) {
            *pending = Some(PendingLeaseEnd {
                session_id,
                source,
                end: end.clone(),
            });
        }
    }

    pub(super) fn terminate_after_fault(
        &self,
        current: &mut Option<CurrentLease>,
        reason: DisconnectReason,
    ) {
        let Some(session_id) = current.as_ref().map(|lease| lease.session_id) else {
            return;
        };
        // Taking one complete value preserves validity even after lock poisoning.
        let pending = self
            .pending_end
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let end = pending
            .filter(|pending| pending.session_id == session_id)
            .map_or_else(|| LeaseEnd::local(reason), |pending| pending.end);
        self.terminate(current, None, end);
    }

    pub(super) fn terminate_fenced(&self, current: &mut Option<CurrentLease>, fence: &FenceReason) {
        self.terminate(
            current,
            None,
            LeaseEnd {
                reason: fence.kind.reason(),
                context: fence.context.clone(),
            },
        );
    }

    pub(super) fn terminate(
        &self,
        current: &mut Option<CurrentLease>,
        fence: Option<&FenceReason>,
        end: LeaseEnd,
    ) {
        if let Some(lease) = current.take() {
            let end = match fence {
                Some(fence) => LeaseEnd {
                    reason: fence.kind.reason(),
                    context: fence.context.clone(),
                },
                None => end,
            };
            let session_id = SessionId::from_lease(lease.session_id);
            self.journal.emit(
                Event::Disconnected(Disconnected {
                    session_id,
                    reason: end.reason,
                }),
                end.context
                    .with_device(self.device_id)
                    .with_session(session_id),
            );
            self.current_session.send_replace(None);
        }
    }
}

/// Current process-local connection state exposed to the Operator query path.
///
/// `Active` contains only the latest complete, valid Actual from the current lease.
/// It is cleared on attach, disconnect, or eviction and is never persisted.
#[derive(Clone, PartialEq)]
pub(in crate::device_control) enum DeviceConnectionState {
    Offline,
    AwaitingFreshState,
    Active {
        actual: Box<ObservedActualState>,
        received_at_unix_ms: i64,
    },
}

/// Connection-scoped capability to publish Server state for a Device.
///
/// Dropping this value closes its outbound channel. Replacement, terminal faults,
/// exhausted transient retries, outbound backpressure, and matching disconnect
/// terminate the lease and discard any pending complete snapshot.
pub(super) struct CurrentLease {
    pub(super) session_id: Uuid,
    pub(super) outbound: mpsc::Sender<OutboundSnapshot>,
    pub(super) observation: Option<(ObservedActualState, i64)>,
    /// Highest incident revision queued for this lease, starting from zero on reconnect.
    pub(super) offered_incident_revision: i64,
    pub(super) pending: Option<(Box<ClientStateSnapshot>, i64)>,
    pub(super) consecutive_failures: u8,
    pub(super) control: Weak<DeviceControl>,
}
