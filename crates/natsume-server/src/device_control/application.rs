//! Device use cases; components retain their own mutation boundaries.

use snafu::{ResultExt as _, Snafu};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use tracing::{Instrument as _, instrument::WithSubscriber as _};
use uuid::Uuid;

use crate::component::device::{
    ControlAuthority, DeviceError, DeviceId, DeviceListFilter, EnrollmentApprovalError,
    EnrollmentApprovalMode, EnrollmentReviewId, LifecycleOutcome, MachineHardwareId,
};

use crate::component::runtime::incident::{IncidentError, IncidentOverview, Publication};
use crate::component::runtime::{WaitingError, WorkstationWaiting, WorkstationWaitingStatus};
use crate::component::target_submission::{
    TargetAction, TargetScope, TargetSubmissionInput, TargetSubmissionRequest,
};
use crate::journal::{JournalContext, event::types::DisconnectReason};

use super::{
    DeviceControl,
    actor::{DeviceConnectionState, DeviceHandle, FenceKind, FenceReason, LeaseEnd},
    convergence::{DeviceConvergenceError, DeviceStatus, DeviceTargets, build_convergence},
};

#[derive(Debug, Snafu)]
pub(crate) enum ShutdownDeadlineError {
    #[snafu(display("the server clock precedes the Unix epoch"))]
    BeforeEpoch { source: std::time::SystemTimeError },
    #[snafu(display("the shutdown deadline is outside the supported range"))]
    DeadlineOutOfRange { source: std::num::TryFromIntError },
}

impl DeviceControl {
    pub(crate) async fn prepare_target_submission(
        &self,
        input: TargetSubmissionInput,
    ) -> Result<TargetSubmissionRequest, ShutdownDeadlineError> {
        match input {
            TargetSubmissionInput::Ready(request) => Ok(request),
            TargetSubmissionInput::PowerOffAllOnline { operation_id } => {
                let devices = self.active_device_ids().await;
                // Waiting for actor replies must not consume the shutdown window.
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .context(BeforeEpochSnafu)?;
                let expires_at_unix_ms =
                    i64::try_from(now.as_millis() + 60_000).context(DeadlineOutOfRangeSnafu)?;
                Ok(TargetSubmissionRequest {
                    operation_id,
                    scope: TargetScope::AllOnlineEnabled(devices),
                    action: TargetAction::PowerOff { expires_at_unix_ms },
                })
            }
        }
    }

    pub(crate) async fn incidents(&self) -> Result<IncidentOverview, IncidentError> {
        let (mut overview, enabled) = self.runtime.incidents().await?;
        if overview
            .incidents
            .iter()
            .any(|item| item.active_revision().is_some())
        {
            let states = self.registry.read_connection_states(&enabled).await;
            for incident in &mut overview.incidents {
                if let Some(revision) = incident.active_revision() {
                    incident.delivered_count = states
                        .values()
                        .filter(|state| {
                            matches!(state, DeviceConnectionState::Active { actual, .. }
                            if actual.incident_revision >= revision)
                        })
                        .count();
                }
            }
        }
        Ok(overview)
    }

    pub(crate) async fn publish_incident(
        &self,
        publication: Publication,
    ) -> Result<Uuid, IncidentError> {
        let id = self.runtime.publish_incident(publication).await?;
        self.publish(crate::component::TargetChange::all_connected())
            .await;
        Ok(id)
    }

    pub(crate) async fn waiting(&self) -> Result<WorkstationWaitingStatus, WaitingError> {
        self.runtime.waiting().await
    }

    pub(crate) async fn replace_waiting(
        &self,
        next: WorkstationWaiting,
    ) -> Result<WorkstationWaitingStatus, WaitingError> {
        let (saved, changed) = self.runtime.replace_waiting(next).await?;
        if changed {
            self.publish(crate::component::TargetChange::all_connected())
                .await;
        }
        Ok(saved)
    }

    pub(crate) async fn refresh_waiting_photos(&self) {
        match self.waiting().await {
            Ok(status) if status.settings.photo_rotation_enabled => {
                self.publish(crate::component::TargetChange::all_connected())
                    .await;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(error = %error, "Waiting photo refresh settings read failed");
            }
        }
    }

    pub(crate) async fn active_device_ids(&self) -> Vec<DeviceId> {
        self.registry.active_device_ids().await
    }

    /// Reads one durable Device and calculates its current convergence view.
    pub(crate) async fn read_device_status(
        &self,
        device_id: DeviceId,
    ) -> Result<Option<DeviceStatus>, DeviceConvergenceError> {
        let Some(device) = self
            .device
            .find_device(device_id)
            .await
            .map_err(|source| DeviceConvergenceError::Device { source })?
        else {
            return Ok(None);
        };
        let gateway = self
            .gateway
            .read_current(device_id)
            .await
            .map_err(|source| DeviceConvergenceError::Gateway { source })?;
        let binding = self
            .binding
            .read_current(device_id)
            .await
            .map_err(|source| DeviceConvergenceError::Binding { source })?;
        let runtime_config = self
            .runtime
            .read_current()
            .await
            .map_err(|source| DeviceConvergenceError::Runtime { source })?;
        let session_control = self
            .session
            .read_current(device_id)
            .await
            .map_err(|source| DeviceConvergenceError::Session { source })?;
        let home = self
            .home
            .read_current(device_id)
            .await
            .map_err(|source| DeviceConvergenceError::Home { source })?;
        let targets = DeviceTargets {
            gateway,
            binding,
            runtime_config,
            session_control,
            home,
        };
        let connection = self.registry.read_connection_state(device_id).await;
        Ok(Some(DeviceStatus {
            device,
            convergence: build_convergence(connection, targets),
        }))
    }

    /// Selects durable Devices before assembling their convergence views with fixed-count queries.
    pub(crate) async fn read_device_statuses(
        &self,
        filter: DeviceListFilter,
    ) -> Result<Vec<DeviceStatus>, DeviceConvergenceError> {
        let devices = self
            .device
            .list_devices(filter)
            .await
            .map_err(|source| DeviceConvergenceError::Device { source })?;
        self.statuses_for(devices).await
    }

    pub(super) async fn statuses_for(
        &self,
        devices: Vec<crate::component::device::DeviceProjection>,
    ) -> Result<Vec<DeviceStatus>, DeviceConvergenceError> {
        if devices.is_empty() {
            return Ok(Vec::new());
        }
        let device_ids = devices
            .iter()
            .map(|device| device.device_id())
            .collect::<Vec<_>>();
        let mut gateways = self
            .gateway
            .read_all_current()
            .await
            .map_err(|source| DeviceConvergenceError::Gateway { source })?;
        let mut bindings = self
            .binding
            .read_all_current()
            .await
            .map_err(|source| DeviceConvergenceError::Binding { source })?;
        let runtime_config = self
            .runtime
            .read_current()
            .await
            .map_err(|source| DeviceConvergenceError::Runtime { source })?;
        let mut sessions = self
            .session
            .read_all_current()
            .await
            .map_err(|source| DeviceConvergenceError::Session { source })?;
        let mut homes = self
            .home
            .read_all_current()
            .await
            .map_err(|source| DeviceConvergenceError::Home { source })?;
        let mut connections = self.registry.read_connection_states(&device_ids).await;

        Ok(devices
            .into_iter()
            .map(|device| {
                let device_id = device.device_id();
                let targets = DeviceTargets {
                    gateway: gateways.remove(&device_id),
                    binding: bindings.remove(&device_id),
                    runtime_config: runtime_config.clone(),
                    session_control: sessions.remove(&device_id),
                    home: homes.remove(&device_id).flatten(),
                };
                let connection = connections
                    .remove(&device_id)
                    .unwrap_or(DeviceConnectionState::Offline);
                DeviceStatus {
                    device,
                    convergence: build_convergence(connection, targets),
                }
            })
            .collect())
    }

    /// Completes disable, fencing, and eviction independently of request cancellation.
    pub(crate) async fn disable_device(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        device_id: DeviceId,
        context: JournalContext,
    ) -> Result<LifecycleOutcome, DeviceError> {
        let control = Arc::clone(self);
        admission
            .spawn(
                async move { control.disable_device_inner(device_id, context).await }
                    .in_current_span()
                    .with_current_subscriber(),
            )
            .await
            .map_err(lifecycle_task_failure)?
    }

    async fn disable_device_inner(
        &self,
        device_id: DeviceId,
        context: JournalContext,
    ) -> Result<LifecycleOutcome, DeviceError> {
        if self.registry.is_closed().await {
            return Err(DeviceError::ServerStopping);
        }
        if self.registry.get(device_id).await.is_none()
            && self.device.find_device(device_id).await?.is_none()
        {
            return Err(DeviceError::DeviceNotFound);
        }
        let (handle, mut fenced) = self
            .registry
            .lock_current_fence(device_id)
            .await
            .ok_or(DeviceError::ServerStopping)?;
        let outcome = self.device.disable(device_id, context.clone()).await?;
        if matches!(
            outcome,
            LifecycleOutcome::Changed | LifecycleOutcome::Unchanged
        ) {
            *fenced = Some(FenceReason {
                kind: FenceKind::Disabled,
                context: context.clone(),
            });
        }
        drop(fenced);
        if matches!(
            outcome,
            LifecycleOutcome::Changed | LifecycleOutcome::Unchanged
        ) {
            handle
                .evict_current_lease(LeaseEnd {
                    reason: DisconnectReason::Disabled,
                    context: context.clone(),
                })
                .await;
        }
        Ok(outcome)
    }

    /// Completes revoke, fencing, and eviction independently of request cancellation.
    pub(crate) async fn revoke_device(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        device_id: DeviceId,
        context: JournalContext,
    ) -> Result<LifecycleOutcome, DeviceError> {
        let control = Arc::clone(self);
        admission
            .spawn(
                async move { control.revoke_device_inner(device_id, context).await }
                    .in_current_span()
                    .with_current_subscriber(),
            )
            .await
            .map_err(lifecycle_task_failure)?
    }

    async fn revoke_device_inner(
        &self,
        device_id: DeviceId,
        context: JournalContext,
    ) -> Result<LifecycleOutcome, DeviceError> {
        if self.registry.is_closed().await {
            return Err(DeviceError::ServerStopping);
        }
        if self.registry.get(device_id).await.is_none()
            && self.device.find_device(device_id).await?.is_none()
        {
            return Err(DeviceError::DeviceNotFound);
        }
        let (handle, mut fenced) = self
            .registry
            .lock_current_fence(device_id)
            .await
            .ok_or(DeviceError::ServerStopping)?;
        let outcome = self.device.revoke(device_id, context.clone()).await?;
        if matches!(
            outcome,
            LifecycleOutcome::Changed | LifecycleOutcome::Unchanged
        ) {
            *fenced = Some(FenceReason {
                kind: FenceKind::Revoked,
                context: context.clone(),
            });
        }
        drop(fenced);
        if matches!(
            outcome,
            LifecycleOutcome::Changed | LifecycleOutcome::Unchanged
        ) {
            handle
                .evict_current_lease(LeaseEnd {
                    reason: DisconnectReason::Revoked,
                    context: context.clone(),
                })
                .await;
        }
        Ok(outcome)
    }

    /// Completes approval, fencing, eviction, and notification independently of the request.
    pub(crate) async fn approve_enrollment(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        review_id: EnrollmentReviewId,
        context: JournalContext,
    ) -> Result<ControlAuthority, EnrollmentApprovalError> {
        self.approve_enrollment_with_reporting(
            admission,
            review_id,
            context,
            EnrollmentApprovalMode::Manual,
        )
        .await
    }

    pub(super) async fn automatically_approve_enrollment(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        review_id: EnrollmentReviewId,
        context: JournalContext,
    ) -> Result<ControlAuthority, EnrollmentApprovalError> {
        self.approve_enrollment_with_reporting(
            admission,
            review_id,
            context,
            EnrollmentApprovalMode::Automatic,
        )
        .await
    }

    async fn approve_enrollment_with_reporting(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        review_id: EnrollmentReviewId,
        context: JournalContext,
        mode: EnrollmentApprovalMode,
    ) -> Result<ControlAuthority, EnrollmentApprovalError> {
        let control = Arc::clone(self);
        let operation = async move {
            control.approve_enrollment_inner(review_id, context, mode).await.inspect_err(|error| {
                if mode.is_automatic() && !matches!(error, EnrollmentApprovalError::ReviewNotFound) {
                    tracing::warn!(error = %snafu::Report::from_error(error), "Device automatic enrollment approval failed");
                }
            })
        }.in_current_span().with_current_subscriber();
        admission
            .spawn(operation)
            .await
            .map_err(approval_task_failure)?
    }

    async fn approve_enrollment_inner(
        &self,
        review_id: EnrollmentReviewId,
        context: JournalContext,
        mode: EnrollmentApprovalMode,
    ) -> Result<ControlAuthority, EnrollmentApprovalError> {
        let _approval = self.enrollment_approval.lock().await;
        if self.registry.is_closed().await {
            return Err(EnrollmentApprovalError::ServerStopping);
        }
        let machine_hardware_id = self
            .device
            .enrollment_review_machine_hardware_id(review_id)
            .await?;
        let current_device_id = self
            .device
            .find_current_authority(machine_hardware_id)
            .await
            .map_err(|source| EnrollmentApprovalError::Authority {
                source: std::sync::Arc::new(source),
            })?
            .as_ref()
            .map(ControlAuthority::device_id);
        let (handle, mut fenced) = match current_device_id {
            Some(device_id) => {
                let (handle, fenced) = self
                    .registry
                    .lock_current_fence(device_id)
                    .await
                    .ok_or(EnrollmentApprovalError::ServerStopping)?;
                (Some(handle), Some(fenced))
            }
            None => (None, None),
        };
        let approval = self
            .device
            .approve_enrollment(review_id, mode, context.clone())
            .await?;
        let authority = approval.authority();
        if let Some(fenced) = fenced.as_mut() {
            **fenced = Some(FenceReason {
                kind: FenceKind::ControlKeyReplaced,
                context: context.clone(),
            });
        }
        let context = context.with_device(authority.device_id());
        drop(fenced);
        match handle {
            Some(handle) => {
                handle
                    .evict_current_lease(LeaseEnd {
                        reason: DisconnectReason::ControlKeyReplaced,
                        context,
                    })
                    .await;
            }
            None => {
                self.evict_current_lease(
                    authority.device_id(),
                    FenceReason {
                        kind: FenceKind::ControlKeyReplaced,
                        context,
                    },
                )
                .await;
            }
        }
        approval.complete();
        Ok(authority)
    }

    pub(crate) async fn publish(&self, change: crate::component::TargetChange) {
        match change.into_scope() {
            crate::component::TargetScope::Device(device_id) => {
                self.registry.dirty_one(device_id).await;
            }
            crate::component::TargetScope::Devices(devices) => {
                self.registry.dirty_many(&devices).await;
            }
            crate::component::TargetScope::AllConnected => self.registry.dirty_all().await,
        }
    }

    /// Replaces the current lease and then closes the precheck-to-replacement authority race.
    pub(super) async fn attach_device_lease(
        self: &Arc<Self>,
        _admission: &crate::lifecycle::Admission,
        machine_hardware_id: MachineHardwareId,
        authority: &ControlAuthority,
        outbound: mpsc::Sender<super::OutboundSnapshot>,
    ) -> Result<Option<(Uuid, DeviceHandle)>, super::AdmissionUnavailable> {
        if self.registry.is_closed().await {
            return Err(super::AdmissionUnavailable::ServerStopping);
        }
        if self
            .device
            .find_current_authority(machine_hardware_id)
            .await
            .inspect_err(|error| tracing::warn!(error = %snafu::Report::from_error(error), "Device lease authority lookup failed"))
            .ok().flatten().as_ref()
            != Some(authority)
        {
            return Ok(None);
        }
        let handle = self
            .registry
            .get_or_spawn(authority.device_id())
            .await
            .ok_or(super::AdmissionUnavailable::ServerStopping)?;
        let Some(session_id) = handle
            .replace_current_lease(Arc::downgrade(self), outbound)
            .await
        else {
            return if self.registry.is_closed().await {
                Err(super::AdmissionUnavailable::ServerStopping)
            } else {
                Ok(None)
            };
        };
        let current = self.device.find_current_authority(machine_hardware_id).await
            .inspect_err(|error| tracing::warn!(error = %snafu::Report::from_error(error), "Device lease authority lookup failed"));
        if current.as_ref().ok().and_then(Option::as_ref) != Some(authority) {
            let reason = match current {
                Ok(Some(current)) => match current.device_state() {
                    crate::component::device::DeviceState::Disabled => DisconnectReason::Disabled,
                    crate::component::device::DeviceState::Revoked => DisconnectReason::Revoked,
                    crate::component::device::DeviceState::Enabled => {
                        DisconnectReason::ControlKeyReplaced
                    }
                },
                Ok(None) => DisconnectReason::ControlKeyReplaced,
                Err(_) => DisconnectReason::ServerFault,
            };
            handle
                .end_lease_if_current(session_id, LeaseEnd::local(reason))
                .await;
            return Ok(None);
        }
        if self.registry.is_closed().await {
            handle
                .end_lease_if_current(
                    session_id,
                    LeaseEnd::local(DisconnectReason::ServerShutdown),
                )
                .await;
            return Err(super::AdmissionUnavailable::ServerStopping);
        }
        Ok(Some((session_id, handle)))
    }
}

pub(super) fn lifecycle_task_failure(source: impl Into<crate::task::TaskFailure>) -> DeviceError {
    DeviceError::PersistenceFailed {
        source: crate::db::PersistenceError::Executor {
            source: source.into(),
        },
    }
}

fn approval_task_failure(source: impl Into<crate::task::TaskFailure>) -> EnrollmentApprovalError {
    EnrollmentApprovalError::Activation {
        source: Arc::new(
            crate::component::device::ActivationError::AuthorityPersistenceFailed {
                source: crate::db::PersistenceError::Executor {
                    source: source.into(),
                },
            },
        ),
    }
}

#[cfg(test)]
pub(super) async fn mutate_authority_for_test(
    control: &DeviceControl,
    device_id: DeviceId,
    revoke: bool,
) -> Result<LifecycleOutcome, DeviceError> {
    if revoke {
        control
            .revoke_device_inner(device_id, JournalContext::default())
            .await
    } else {
        control
            .disable_device_inner(device_id, JournalContext::default())
            .await
    }
}
