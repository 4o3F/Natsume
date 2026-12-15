use std::sync::Arc;

use natsume_workstation_ipc::WaitingTeam;
use natsume_workstation_protocol::generated::{
    ClientStateSnapshot, IncidentBoard, ServerStateSnapshot, WaitingAnnouncement,
};
use snafu::ResultExt as _;
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Duration, Instant},
};
use tracing::instrument::WithSubscriber as _;

use crate::reconcile::{
    ReconcileOutcome, SnapshotError, SnapshotReconciler, ValidatedSnapshot,
    observability::{PlanContext, TargetMetadata},
    validate_server_snapshot,
};

pub(super) type LocalSnapshotTask = JoinHandle<Result<ClientStateSnapshot, SnapshotError>>;

pub(super) struct PresentationUpdate {
    team: Option<WaitingTeam>,
    announcement: Option<WaitingAnnouncement>,
    incidents: Option<IncidentBoard>,
}

pub(super) type Publication = JoinHandle<Result<i64, SnapshotError>>;

/// Keep the latest full display, retaining an intervening unbind as a durable barrier.
#[derive(Default)]
pub(super) struct PresentationWrites {
    pub(super) running: Option<Publication>,
    unbind: Option<PresentationUpdate>,
    latest: Option<PresentationUpdate>,
}

impl PresentationWrites {
    pub(super) fn queue(&mut self, snapshots: &SnapshotReconciler, update: PresentationUpdate) {
        if update.team.is_none() {
            self.unbind = Some(update);
            self.latest = None;
        } else {
            self.latest = Some(update);
        }
        if self.running.is_none() {
            self.start_next(snapshots);
        }
    }

    fn start_next(&mut self, snapshots: &SnapshotReconciler) {
        self.running = self
            .unbind
            .take()
            .or_else(|| self.latest.take())
            .map(|update| {
                snapshots.accept_presentation(update.team, update.announcement, update.incidents)
            });
    }

    pub(super) async fn completed(
        &mut self,
        snapshots: &SnapshotReconciler,
    ) -> Result<i64, SnapshotError> {
        let Some(task) = self.running.as_mut() else {
            return std::future::pending().await;
        };
        let result = task.await;
        self.running = None;
        let revision = result.context(crate::reconcile::StorageWorkerSnafu)??;
        self.start_next(snapshots);
        Ok(revision)
    }
}

#[derive(Clone)]
pub(super) struct ObservedTarget {
    pub(super) state: Arc<ValidatedSnapshot>,
    pub(super) metadata: TargetMetadata,
}

pub(super) struct ObservationTask {
    pub(super) task: LocalSnapshotTask,
    pub(super) metadata: Option<TargetMetadata>,
}

/// The only target plan eligible to publish a result for the current lease.
///
/// Replacement closes this cooperative fence and waits for the task before the
/// next plan starts. In-flight external operations use their own fixed deadlines;
/// the fence only prevents the next resource effect from starting.
pub(super) struct CurrentPlan {
    pub(super) context: PlanContext,
    pub(super) fence: tokio_util::sync::CancellationToken,
    /// Retained validated target used to coalesce exact repeats without copying secrets.
    pub(super) target: ObservedTarget,
    pub(super) task: JoinHandle<Result<ReconcileOutcome<ClientStateSnapshot>, SnapshotError>>,
}

/// Latest validated target waiting for the canceled running plan to stop.
pub(super) struct PendingPlan {
    pub(super) queued_at: Instant,
    pub(super) fence: tokio_util::sync::CancellationToken,
    pub(super) target: ObservedTarget,
}

/// Retry authority belongs to the last completed plan in this active lease.
pub(super) struct RetrySchedule {
    pub(super) target: Option<ObservedTarget>,
    pub(super) deadline: Option<Instant>,
    pub(super) delay_ms: u32,
}

impl RetrySchedule {
    pub(super) fn new() -> Self {
        Self {
            target: None,
            deadline: None,
            delay_ms: 1_000,
        }
    }

    pub(super) fn wake(&mut self, now: Instant) {
        if let Some(deadline) = &mut self.deadline {
            let earlier = now + Duration::from_millis(75);
            if earlier < *deadline {
                *deadline = earlier;
                tracing::debug!("session event advanced retry");
            }
        }
    }

    pub(super) fn completed(&mut self, target: ObservedTarget, retry: bool, progress: bool) {
        self.target = Some(target);
        self.deadline = if retry {
            let jitter = getrandom::u32().unwrap_or(u32::MAX);
            let ceiling = if progress { 1_000 } else { self.delay_ms };
            let millis = ceiling / 2 + jitter % (ceiling / 2 + 1);
            if !progress {
                self.delay_ms = (self.delay_ms * 2).min(30_000);
            }
            Some(Instant::now() + Duration::from_millis(u64::from(millis)))
        } else {
            self.delay_ms = 1_000;
            None
        };
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit scheduling and observation state preserve pump ownership"
)]
pub(super) fn queue_latest_plan(
    snapshots: &SnapshotReconciler,
    current: Option<&CurrentPlan>,
    pending: &mut Option<PendingPlan>,
    retry: &mut RetrySchedule,
    awaiting_target: bool,
    observation_running: bool,
    target: ServerStateSnapshot,
    last_received: &mut Option<Instant>,
) -> Result<PresentationUpdate, SnapshotError> {
    let received_at = Instant::now();
    let metadata = TargetMetadata::new(
        target
            .target
            .as_ref()
            .ok_or(SnapshotError::InvalidServerSnapshot)?,
    );
    let mut target = target;
    let presentation = PresentationUpdate {
        team: crate::reconcile::snapshot_presentation(&target),
        announcement: target.waiting.take(),
        incidents: target.incidents.take(),
    };
    let target = Arc::new(validate_server_snapshot(target)?);
    let redundant = target_is_redundant(
        current.map(|plan| plan.target.state.as_ref()),
        pending.as_ref().map(|plan| plan.target.state.as_ref()),
        retry.target.as_ref().map(|target| target.state.as_ref()),
        awaiting_target && retry.deadline.is_none(),
        target.as_ref(),
    );
    let action = if redundant {
        "coalesced"
    } else if current.is_some() || pending.is_some() || observation_running {
        "queued"
    } else {
        "started"
    };
    metadata.trace_received(
        last_received.map(|previous| received_at.duration_since(previous)),
        action,
    );
    *last_received = Some(received_at);
    if redundant {
        return Ok(presentation);
    }
    let unchanged =
        retry.target.as_ref().map(|target| target.state.as_ref()) == Some(target.as_ref());
    let target = ObservedTarget {
        state: target,
        metadata,
    };
    *retry = RetrySchedule::new();
    let fence = tokio_util::sync::CancellationToken::new();
    if unchanged {
        snapshots.refresh_plan(&fence)?;
    } else {
        snapshots.begin_plan(&fence)?;
    }
    let latest = PendingPlan {
        fence,
        target,
        queued_at: received_at,
    };
    if let Some(current) = current {
        current.fence.cancel();
    }
    if let Some(replaced) = pending.replace(latest) {
        replaced.fence.cancel();
    }
    Ok(presentation)
}

pub(super) fn target_is_redundant(
    current: Option<&ValidatedSnapshot>,
    queued: Option<&ValidatedSnapshot>,
    previous: Option<&ValidatedSnapshot>,
    awaiting_target: bool,
    incoming: &ValidatedSnapshot,
) -> bool {
    queued.or(current).is_some_and(|target| target == incoming)
        || (queued.is_none() && current.is_none() && !awaiting_target && previous == Some(incoming))
}

pub(super) fn start_plan(
    snapshots: Arc<SnapshotReconciler>,
    pending: PendingPlan,
    next_plan: &mut u64,
    retry_wakes: &mut watch::Receiver<()>,
) -> CurrentPlan {
    drop(retry_wakes.borrow_and_update());
    let PendingPlan {
        fence,
        target,
        queued_at,
    } = pending;
    let task_fence = fence.clone();
    *next_plan += 1;
    let context = PlanContext {
        plan: *next_plan,
        target: target.metadata.clone(),
    };
    snapshots.annotate_plan(&fence, &context);
    let task_context = context.clone();
    let task_target = Arc::clone(&target.state);
    let task = tokio::spawn(
        async move {
            tracing::debug!(
                plan = task_context.plan,
                queue_us = u64::try_from(queued_at.elapsed().as_micros()).unwrap_or(u64::MAX),
                "reconcile started"
            );
            snapshots
                .reconcile(&task_target, task_fence, &task_context)
                .await
        }
        .with_current_subscriber(),
    );
    CurrentPlan {
        context,
        fence,
        target,
        task,
    }
}

pub(super) fn start_observation(
    snapshots: Arc<SnapshotReconciler>,
    target: Option<ObservedTarget>,
) -> ObservationTask {
    let metadata = target.as_ref().map(|target| target.metadata.clone());
    let task = tokio::spawn(
        async move {
            snapshots
                .observe(target.as_ref().map(|target| target.state.as_ref()))
                .await
        }
        .with_current_subscriber(),
    );
    ObservationTask { task, metadata }
}

pub(super) async fn fence_plans(
    snapshots: &SnapshotReconciler,
    current: Option<CurrentPlan>,
    pending: Option<PendingPlan>,
) {
    if snapshots.end_plan().is_err() {
        tracing::error!("Binding plan authority could not be revoked");
    }
    if let Some(pending) = pending {
        pending.fence.cancel();
    }
    if let Some(plan) = current {
        plan.fence.cancel();
        let _ = plan.task.await;
    }
}
