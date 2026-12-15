use super::{BindingTarget, ConnectionState, ConvergenceStatus, SessionForeground};
use super::{
    DeviceControl, DeviceConvergenceError, DeviceStatus, GatewayState,
    actor::{FenceKind, FenceReason, LeaseEnd},
    application::lifecycle_task_failure,
};
use crate::component::{
    binding::{Replacement, SpareProof},
    device::DeviceState,
};
use crate::{
    component::device::{DeviceError, DeviceId, DeviceListFilter},
    journal::{JournalContext, event::types::DisconnectReason},
};
use std::{collections::HashMap, sync::Arc};
use tracing::{Instrument as _, instrument::WithSubscriber as _};
use uuid::Uuid;

#[derive(Clone, Copy, serde::Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SpareStatus {
    Disabled,
    Offline,
    AwaitingState,
    ShutdownPending,
    BindingUnavailable,
    ResetRequired,
    HomeNotReady,
    DesktopNotReady,
    GatewayNotReady,
    RuntimeNotReady,
    Ready,
}

fn spare_proof(status: &DeviceStatus, baseline: u64) -> Result<SpareProof, SpareStatus> {
    if status.device.state() != DeviceState::Enabled {
        return Err(SpareStatus::Disabled);
    }
    let c = &status.convergence;
    match c.connection_state {
        ConnectionState::Offline => return Err(SpareStatus::Offline),
        ConnectionState::AwaitingFreshState => return Err(SpareStatus::AwaitingState),
        ConnectionState::Active => {}
    }
    let Some(BindingTarget::Unbound { negotiation_id, .. }) = &c.binding.target else {
        return Err(SpareStatus::BindingUnavailable);
    };
    if c.binding.status != ConvergenceStatus::Converged {
        return Err(SpareStatus::BindingUnavailable);
    }
    let reset = c
        .home
        .target_reset_epoch
        .filter(|epoch| *epoch > baseline)
        .ok_or(SpareStatus::ResetRequired)?;
    if c.home.status != ConvergenceStatus::Converged {
        return Err(SpareStatus::HomeNotReady);
    }
    let session = c
        .session_control
        .actual
        .as_ref()
        .filter(|s| {
            s.foreground == SessionForeground::Waiting
                && s.waiting_ready
                && s.contest_ready
                && c.session_control.status == ConvergenceStatus::Converged
        })
        .ok_or(SpareStatus::DesktopNotReady)?;
    // An unbound workstation must serve the blocked gateway with its current certificate.
    if !blocked_with_current_certificate(&c.gateway) {
        return Err(SpareStatus::GatewayNotReady);
    }
    if c.runtime_config.status != ConvergenceStatus::Converged {
        return Err(SpareStatus::RuntimeNotReady);
    }
    Ok(SpareProof {
        reset,
        terminate: session.completed_terminate_epoch,
        negotiation: Uuid::parse_str(negotiation_id)
            .map_err(|_| SpareStatus::BindingUnavailable)?,
    })
}

impl DeviceControl {
    pub(crate) async fn spare_statuses(
        &self,
    ) -> Result<Vec<(DeviceId, SpareStatus)>, DeviceConvergenceError> {
        let spares = self
            .binding
            .spares()
            .await
            .map_err(|source| DeviceConvergenceError::Binding { source })?;
        if spares.is_empty() {
            return Ok(Vec::new());
        }
        let baselines: HashMap<_, _> = spares
            .into_iter()
            .map(|(id, baseline, pending)| (id, (baseline, pending)))
            .collect();
        let mut devices = self
            .device
            .list_devices(DeviceListFilter::All)
            .await
            .map_err(|source| DeviceConvergenceError::Device { source })?;
        devices.retain(|d| baselines.contains_key(&d.device_id()));
        Ok(self
            .statuses_for(devices)
            .await?
            .into_iter()
            .filter_map(|status| {
                let id = status.device.device_id();
                let &(baseline, pending) = baselines.get(&id)?;
                if pending {
                    return Some((id, SpareStatus::ShutdownPending));
                }
                Some((
                    id,
                    spare_proof(&status, baseline.cast_unsigned())
                        .err()
                        .unwrap_or(SpareStatus::Ready),
                ))
            })
            .collect())
    }

    pub(crate) async fn replace_device(
        self: &Arc<Self>,
        admission: &crate::lifecycle::Admission,
        request: Replacement,
        context: JournalContext,
    ) -> Result<(String, bool), DeviceConvergenceError> {
        let control = Arc::clone(self);
        admission
            .spawn(
                async move {
                    if control
                        .device
                        .find_device(request.original)
                        .await
                        .map_err(|source| DeviceConvergenceError::Device { source })?
                        .is_none()
                    {
                        return Err(DeviceConvergenceError::Device {
                            source: DeviceError::DeviceNotFound,
                        });
                    }
                    // The spare actor may need its own fence before it can reply.
                    // Holding the original's fence here can deadlock opposing replacements.
                    let proof = control
                        .read_device_status(request.spare)
                        .await?
                        .and_then(|status| spare_proof(&status, 0).ok());
                    let (handle, mut fence) = control
                        .registry
                        .lock_current_fence(request.original)
                        .await
                        .ok_or(DeviceConvergenceError::Device {
                            source: DeviceError::ServerStopping,
                        })?;
                    let result = control
                        .binding
                        .replace(request, proof, context.clone())
                        .await
                        .map_err(|source| DeviceConvergenceError::Binding { source })?;
                    if result.1 {
                        control
                            .device
                            .record_disabled(request.original, context.clone());
                        *fence = Some(FenceReason {
                            kind: FenceKind::Disabled,
                            context: context.clone(),
                        });
                        drop(fence);
                        handle
                            .evict_current_lease(LeaseEnd {
                                reason: DisconnectReason::Disabled,
                                context,
                            })
                            .await;
                        control.registry.dirty_one(request.spare).await;
                    }
                    Ok(result)
                }
                .in_current_span()
                .with_current_subscriber(),
            )
            .await
            .map_err(|source| DeviceConvergenceError::Device {
                source: lifecycle_task_failure(source),
            })?
    }
}

fn blocked_with_current_certificate(gateway: &super::GatewayConvergence) -> bool {
    let (Some(target), Some(actual)) = (&gateway.target, &gateway.actual) else {
        return false;
    };
    actual.state == GatewayState::Blocked
        && target.gateway_leaf_sha256.is_some()
        && actual.credential_id.as_deref() == Some(target.credential_id.as_str())
        && actual.gateway_leaf_sha256 == target.gateway_leaf_sha256
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_control::{GatewayActual, GatewayConvergence, GatewayTarget};
    #[test]
    fn spare_gateway_requires_blocked_mode_and_matching_credentials() {
        let mut gateway = GatewayConvergence {
            status: ConvergenceStatus::Reconciling,
            target: Some(GatewayTarget {
                credential_id: "current".into(),
                gateway_leaf_sha256: Some("leaf".into()),
            }),
            actual: Some(GatewayActual {
                credential_id: Some("current".into()),
                gateway_leaf_sha256: Some("leaf".into()),
                state: GatewayState::Blocked,
            }),
        };
        assert!(blocked_with_current_certificate(&gateway));
        for (state, credential, hash) in [
            (GatewayState::Ready, "current", "leaf"),
            (GatewayState::Blocked, "old", "leaf"),
            (GatewayState::Blocked, "current", "wrong"),
        ] {
            gateway.actual = Some(GatewayActual {
                credential_id: Some(credential.into()),
                gateway_leaf_sha256: Some(hash.into()),
                state,
            });
            assert!(!blocked_with_current_certificate(&gateway));
        }
    }
}
