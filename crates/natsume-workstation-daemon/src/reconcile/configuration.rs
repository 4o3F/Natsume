//! Applies negotiated inputs and static resource configuration in dependency order.

use std::sync::Arc;

use natsume_workstation_protocol::generated::{ClientInputState, RuntimeConfigActualState};
use tokio_util::sync::CancellationToken;

use super::{
    ReconcileOutcome, SnapshotError, SnapshotReconciler, ValidatedSnapshot, check_cancellation,
    gateway::GatewayMaterialState,
};

/// Configuration sampled before any target effects are applied.
pub(super) struct ConfigurationObservation {
    pub(super) gateway_before: GatewayMaterialState,
    pub(super) runtime: RuntimeConfigActualState,
    pub(super) origin_applied: bool,
    pub(super) binding_is_applied: bool,
}

pub(super) struct AppliedConfiguration {
    pub(super) input: ClientInputState,
    pub(super) gateway_material: ReconcileOutcome<GatewayMaterialState>,
    pub(super) runtime_actual: ReconcileOutcome<RuntimeConfigActualState>,
}

impl SnapshotReconciler {
    /// Persists inputs, then applies Gateway, Runtime and Binding in that order.
    pub(super) async fn apply_configuration(
        self: &Arc<Self>,
        snapshot: &ValidatedSnapshot,
        before: ConfigurationObservation,
        cancellation: &CancellationToken,
    ) -> Result<AppliedConfiguration, SnapshotError> {
        let gateway = snapshot.gateway_target.clone();
        let intent = snapshot.binding_intent.clone();
        let binding = snapshot
            .binding_target
            .bound
            .as_ref()
            .map(|bound| bound.context.clone());
        let origin = snapshot.runtime_origin.clone();
        let fence = cancellation.clone();
        self.storage(move |resources| {
            let cancellation = &fence;
            let ConfigurationObservation {
                gateway_before,
                runtime,
                origin_applied,
                binding_is_applied,
            } = before;
            let gateway_input = Some(resources.gateway.prepare_input(&gateway, cancellation)?);
            let binding_input = if let Some(binding_intent) = intent {
                resources
                    .binding_input
                    .current_input(cancellation, binding_intent)?
            } else {
                resources.binding_input.clear_intent(cancellation)?;
                None
            };
            check_cancellation(cancellation)?;
            let gateway_material = match gateway_before {
                GatewayMaterialState::RecoveryRequired => {
                    resources.gateway.reconcile(&gateway, cancellation)?
                }
                current => ReconcileOutcome::idle(current),
            };
            check_cancellation(cancellation)?;
            let runtime_actual = if origin_applied {
                ReconcileOutcome::idle(runtime)
            } else {
                resources.runtime.reconcile(&origin, cancellation)?
            };
            check_cancellation(cancellation)?;
            if !binding_is_applied {
                resources
                    .binding
                    .reconcile(binding.as_ref(), cancellation)?;
            }
            Ok(AppliedConfiguration {
                input: ClientInputState {
                    gateway_credential: gateway_input,
                    binding: binding_input,
                },
                gateway_material,
                runtime_actual,
            })
        })
        .await
    }
}
