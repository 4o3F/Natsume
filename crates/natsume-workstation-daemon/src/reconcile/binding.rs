use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use natsume_workstation_ipc::{
    GraphicalSession, SessionAgentLease, SessionPresentation, SessionScreenKind, SessionUiSnapshot,
};
use natsume_workstation_protocol::generated::{
    BindingAccessActualState, BindingAccessTarget, BindingArtifactState, BindingContext,
    BindingInput, BindingNegotiationIntent,
};
use natsume_workstation_protocol::is_valid_domjudge_username;
use serde::{Deserialize, Serialize};
use snafu::{ResultExt as _, ensure};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;
mod caller;
mod service;
pub(super) use service::DeviceService;
use zeroize::Zeroizing;

use crate::{
    atomic_write::{WritePolicy, atomic_write, durable_remove},
    canonical_uuid_v7,
};

use super::{
    DecodeBindingInputSnafu, InvalidBindingInputSnafu, ReadBindingInputSnafu, SnapshotError,
    caddy::{CaddyModeArtifact, CaddyObservation},
    check_cancellation, invalid_epoch,
    observability::{PlanContext, trace_eligibility},
};

const INPUT_FORMAT_VERSION: u32 = 1;
const SEAT_CODE_LENGTH_LIMIT: usize = 64;

/// Durable Client decision for the current Binding negotiation.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BindingInputArtifact {
    format_version: u32,
    negotiation_id: String,
    submission_epoch: u64,
    seat_code: String,
}

/// Complete non-secret Binding context shared by the assignment artifact and Caddy mode marker.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidatedBindingContext {
    pub(super) binding_id: String,
    pub(super) account_id: String,
    pub(super) seat_code: String,
    pub(super) domjudge_username: String,
    pub(super) credential_revision: u64,
}

impl ValidatedBindingContext {
    fn from_wire(context: BindingContext) -> Option<Self> {
        let BindingContext {
            binding_id,
            account_id,
            seat_code,
            domjudge_username,
            credential_revision,
        } = context;
        Self {
            binding_id,
            account_id,
            seat_code,
            domjudge_username,
            credential_revision,
        }
        .validate()
    }

    fn validate(self) -> Option<Self> {
        (canonical_uuid_v7(&self.binding_id).is_some()
            && canonical_uuid_v7(&self.account_id).is_some()
            && valid_text(&self.seat_code, SEAT_CODE_LENGTH_LIMIT)
            && is_valid_domjudge_username(&self.domjudge_username)
            && self.credential_revision > 0
            && self.credential_revision <= i64::MAX.cast_unsigned())
        .then_some(self)
    }

    fn into_wire(self) -> BindingContext {
        BindingContext {
            binding_id: self.binding_id,
            account_id: self.account_id,
            seat_code: self.seat_code,
            domjudge_username: self.domjudge_username,
            credential_revision: self.credential_revision,
        }
    }
}

/// Binding negotiation intent accepted at the complete Server snapshot boundary.
#[derive(Clone, PartialEq)]
pub(super) struct ValidatedBindingIntent {
    negotiation_id: String,
    evaluation: Option<ValidatedBindingEvaluation>,
}

/// Server evaluation paired with the accepted Binding negotiation.
#[derive(Clone, PartialEq)]
struct ValidatedBindingEvaluation {
    submission_epoch: u64,
    error_code: String,
}

/// Bound access material accepted at the complete Server snapshot boundary.
#[derive(PartialEq)]
pub(super) struct ValidatedBoundTarget {
    pub(super) context: ValidatedBindingContext,
    pub(super) password: Zeroizing<String>,
}

/// Binding target accepted at the complete Server snapshot boundary.
#[derive(PartialEq)]
pub(super) struct ValidatedBindingTarget {
    pub(super) bound: Option<ValidatedBoundTarget>,
}

pub(super) fn validate_intent(intent: BindingNegotiationIntent) -> Option<ValidatedBindingIntent> {
    canonical_uuid_v7(&intent.negotiation_id)?;
    let evaluation = match intent.evaluation {
        None => None,
        Some(evaluation) => {
            if invalid_epoch(evaluation.submission_epoch)
                || !matches!(
                    evaluation.error_code.as_str(),
                    "SEAT_NOT_FOUND" | "SEAT_UNMAPPED" | "SEAT_OCCUPIED"
                )
            {
                return None;
            }
            Some(ValidatedBindingEvaluation {
                submission_epoch: evaluation.submission_epoch,
                error_code: evaluation.error_code,
            })
        }
    };
    Some(ValidatedBindingIntent {
        negotiation_id: intent.negotiation_id,
        evaluation,
    })
}

pub(super) fn validate_target(target: BindingAccessTarget) -> Option<ValidatedBindingTarget> {
    let bound = match target.bound {
        None => None,
        Some(bound) => {
            super::presentation::validate_bound(&bound)?;
            let context = ValidatedBindingContext::from_wire(bound.context?)?;
            let password = String::from_utf8(bound.password?.value).ok()?;
            if !valid_password(&password) {
                return None;
            }
            Some(ValidatedBoundTarget {
                context,
                password: Zeroizing::new(password),
            })
        }
    };
    Some(ValidatedBindingTarget { bound })
}

/// Binding input shared by snapshot reconciliation and the local Session Agent service.
///
/// The current Intent is kept only in memory for stale Session Agent fencing. The accepted seat
/// and epoch are persisted before the corresponding [`BindingInput`] can be returned.
pub(super) struct BindingInputProvider {
    input_path: PathBuf,
    input_io: tokio::sync::Mutex<()>,
    state: Mutex<BindingInputState>,
    changed: Notify,
    registered: Mutex<Option<Registration>>,
}

/// In-memory Binding authority remains revocable during submission persistence.
struct BindingInputState {
    current_plan: Option<CancellationToken>,
    /// Context of the plan that currently owns `current_plan`.
    plan_context: Option<PlanContext>,
    eligible: bool,
    current_intent: Option<ValidatedBindingIntent>,
    ui_revision: watch::Sender<u64>,
    team: Option<natsume_workstation_ipc::WaitingTeam>,
    announcement: Option<natsume_workstation_ipc::WaitingAnnouncement>,
    rotation: natsume_workstation_ipc::WaitingRotation,
    logo_path: Option<String>,
    offline: bool,
}

impl BindingInputState {
    fn eligible_intent(&self) -> Option<&ValidatedBindingIntent> {
        self.current_intent.as_ref().filter(|_| {
            self.eligible
                && self
                    .current_plan
                    .as_ref()
                    .is_some_and(|plan| !plan.is_cancelled())
        })
    }

    fn advance_ui_revision(&mut self) {
        let ui_revision = (*self.ui_revision.borrow()).saturating_add(1);
        self.ui_revision.send_replace(ui_revision);
        tracing::info!(ui_revision, "session UI revision advanced");
    }
}

impl BindingInputProvider {
    pub(super) fn production() -> Self {
        Self {
            input_path: PathBuf::from("/var/lib/natsume/state/binding-input.json"),
            input_io: tokio::sync::Mutex::new(()),
            state: Mutex::new(BindingInputState {
                current_plan: None,
                plan_context: None,
                eligible: false,
                current_intent: None,
                ui_revision: watch::Sender::new(1),
                team: None,
                announcement: None,
                rotation: natsume_workstation_ipc::WaitingRotation::default(),
                logo_path: None,
                offline: true,
            }),
            changed: Notify::new(),
            registered: Mutex::new(None),
        }
    }

    pub(super) fn annotate_plan(&self, fence: &CancellationToken, context: &PlanContext) {
        if let Ok(mut state) = self.state.lock()
            && state.current_plan.as_ref() == Some(fence)
        {
            state.plan_context = Some(context.clone());
        }
    }

    pub(super) fn begin_plan(&self, plan: &CancellationToken) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let plan_context = state.plan_context.take();
        state.current_plan = Some(plan.clone());
        let changed = state.eligible;
        if state.eligible {
            state.eligible = false;
            state.advance_ui_revision();
        }
        drop(state);
        if changed {
            trace_eligibility(plan_context.as_ref(), false, "target_replaced");
        }
        Ok(())
    }

    /// An unchanged Target may renew its task fence without hiding the same UI.
    /// Changed Targets and transport loss still revoke input through begin/end.
    pub(super) fn refresh_plan(&self, plan: &CancellationToken) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        if state
            .current_plan
            .as_ref()
            .is_none_or(CancellationToken::is_cancelled)
        {
            return Err(SnapshotError::Cancelled);
        }
        state.current_plan = Some(plan.clone());
        state.plan_context = None;
        Ok(())
    }

    pub(super) fn end_plan(&self) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let plan_context = state.plan_context.take();
        let changed = state.eligible;
        state.current_plan = None;
        if state.eligible {
            state.eligible = false;
            state.advance_ui_revision();
        }
        drop(state);
        if changed {
            trace_eligibility(plan_context.as_ref(), false, "lease_ended");
        }
        Ok(())
    }

    /// Observation may withdraw permission, including while a new plan is queued.
    pub(super) fn revoke_eligibility(&self, reason: &'static str) -> Result<bool, SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let changed = state.eligible;
        if changed {
            state.eligible = false;
            state.advance_ui_revision();
        }
        let plan_context = changed.then(|| state.plan_context.clone()).flatten();
        drop(state);
        if changed {
            trace_eligibility(plan_context.as_ref(), false, reason);
        }
        Ok(changed)
    }

    pub(super) fn clear_intent(&self, plan: &CancellationToken) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        require_current_plan(&state, plan)?;
        if state.current_intent.take().is_some() && state.eligible {
            state.advance_ui_revision();
        }
        Ok(())
    }

    fn ui_revision(&self) -> Result<u64, SnapshotError> {
        let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        Ok(*state.ui_revision.borrow())
    }

    fn lock_input(&self) -> tokio::sync::MutexGuard<'_, ()> {
        // A rename is visible before the parent directory has been synced.
        match self.input_io.try_lock() {
            Ok(guard) => guard,
            Err(_) => self.input_io.blocking_lock(),
        }
    }

    fn read_input(&self) -> Result<Option<BindingInputArtifact>, SnapshotError> {
        let _io = self.lock_input();
        read_input_artifact(&self.input_path)
    }

    #[cfg(test)]
    pub(super) fn submit(
        &self,
        negotiation_id: &str,
        submission_epoch: u64,
        seat_code: &str,
    ) -> Result<(), SnapshotError> {
        self.submit_if_current(negotiation_id, submission_epoch, seat_code, |_| true)
    }

    /// Only one submission can consume a given durable epoch.
    fn submit_if_current(
        &self,
        negotiation_id: &str,
        submission_epoch: u64,
        seat_code: &str,
        frame_is_current: impl FnOnce(u64) -> bool,
    ) -> Result<(), SnapshotError> {
        let _io = self.lock_input();
        let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let current = state
            .eligible_intent()
            .cloned()
            .ok_or(SnapshotError::StaleLocalInput)?;
        let plan = state.current_plan.clone();
        let revision = *state.ui_revision.borrow();
        drop(state);
        let persisted = read_input_artifact(&self.input_path)?
            .filter(|input| input.negotiation_id == current.negotiation_id);
        if current.negotiation_id != negotiation_id
            || next_submission_epoch(&current, persisted.as_ref())? != submission_epoch
            || !valid_text(seat_code, SEAT_CODE_LENGTH_LIMIT)
            || !frame_is_current(revision)
        {
            return Err(SnapshotError::StaleLocalInput);
        }
        let artifact = BindingInputArtifact {
            format_version: INPUT_FORMAT_VERSION,
            negotiation_id: negotiation_id.to_owned(),
            submission_epoch,
            seat_code: seat_code.to_owned(),
        };
        let encoded = serde_json::to_vec(&artifact).context(super::EncodeArtifactSnafu)?;
        let check = |state: &BindingInputState| {
            state.current_plan == plan
                && state.eligible_intent() == Some(&current)
                && *state.ui_revision.borrow() == revision
        };
        {
            let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
            if !check(&state) {
                return Err(SnapshotError::StaleLocalInput);
            }
        }
        atomic_write(&self.input_path, &encoded, 0o600, WritePolicy::Replace)
            .context(super::PersistArtifactSnafu)?;
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        if !check(&state) {
            return Err(SnapshotError::StaleLocalInput);
        }
        self.changed.notify_one();
        state.advance_ui_revision();
        Ok(())
    }

    pub(super) async fn waiting_ready(
        &self,
        connection: &zbus::Connection,
        session: &GraphicalSession,
    ) -> bool {
        self.live_agent(connection, session, true).await
    }

    pub(super) fn retire_waiting(
        &self,
        expected: Option<&GraphicalSession>,
    ) -> Result<(), SnapshotError> {
        self.revoke_eligibility("agent_retired")?;
        let mut registered = self
            .registered
            .lock()
            .map_err(|_| SnapshotError::Artifact)?;
        if registered
            .as_ref()
            .is_some_and(|r| expected.is_none() || Some(&r.lease.session) == expected)
        {
            *registered = None;
        }
        Ok(())
    }

    /// UI eligibility is independent of a frame for the newly selected screen.
    /// Submit and maintenance still require the exact current revision's frame.
    pub(super) async fn waiting_agent_alive(
        &self,
        connection: &zbus::Connection,
        session: &GraphicalSession,
    ) -> bool {
        self.live_agent(connection, session, false).await
    }

    async fn live_agent(
        &self,
        connection: &zbus::Connection,
        session: &GraphicalSession,
        require_frame: bool,
    ) -> bool {
        let Some(owner) = self.agent_owner(session, require_frame) else {
            return false;
        };
        let Ok(bus) = zbus::fdo::DBusProxy::new(connection).await else {
            return false;
        };
        let Ok(name) = zbus::names::BusName::try_from(owner.as_str()) else {
            return false;
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), bus.name_has_owner(name))
            .await
            .is_ok_and(|result| result.unwrap_or(false))
            && self.agent_owner(session, require_frame).as_deref() == Some(owner.as_str())
    }

    fn agent_owner(&self, session: &GraphicalSession, require_frame: bool) -> Option<String> {
        let registered = self.registered.lock().ok()?;
        let revision = self.ui_revision().ok()?;
        registered
            .as_ref()
            .filter(|r| {
                r.lease.session == *session
                    && r.lease.expires_at_unix_ms > unix_time_ms()
                    && (!require_frame
                        || r.presentation
                            .as_ref()
                            .is_some_and(|p| p.ui_revision == revision))
            })
            .map(|r| r.caller.sender.clone())
    }

    pub(super) async fn changed(&self) {
        self.changed.notified().await;
    }

    pub(super) fn set_eligible(
        &self,
        plan: &CancellationToken,
        eligible: bool,
    ) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        require_current_plan(&state, plan)?;
        let changed = state.eligible != eligible;
        if changed {
            state.eligible = eligible;
            state.advance_ui_revision();
        }
        let plan_context = changed.then(|| state.plan_context.clone()).flatten();
        drop(state);
        if changed {
            trace_eligibility(
                plan_context.as_ref(),
                eligible,
                if eligible {
                    "requirements_satisfied"
                } else {
                    "requirements_unsatisfied"
                },
            );
        }
        Ok(())
    }

    pub(super) fn current_input(
        &self,
        plan: &CancellationToken,
        intent: ValidatedBindingIntent,
    ) -> Result<Option<BindingInput>, SnapshotError> {
        let persisted = self
            .read_input()?
            .filter(|input| input.negotiation_id == intent.negotiation_id);
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        require_current_plan(&state, plan)?;
        if state.current_intent.as_ref() != Some(&intent) {
            state.current_intent = Some(intent);
            if state.eligible {
                state.advance_ui_revision();
            }
        }
        Ok(persisted.map(BindingInputArtifact::into_wire))
    }

    pub(super) fn observed_input(&self) -> Result<Option<BindingInput>, SnapshotError> {
        let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let Some(intent) = state.current_intent.clone() else {
            return Ok(None);
        };
        drop(state);
        Ok(self
            .read_input()?
            .filter(|input| input.negotiation_id == intent.negotiation_id)
            .map(BindingInputArtifact::into_wire))
    }

    pub(super) fn set_display(
        &self,
        team: Option<natsume_workstation_ipc::WaitingTeam>,
        logo_path: Option<String>,
        offline: bool,
        logo_repaired: bool,
        announcement: Option<natsume_workstation_ipc::WaitingAnnouncement>,
        rotation: natsume_workstation_ipc::WaitingRotation,
    ) -> Result<(), SnapshotError> {
        let mut state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let notice_changed = state.announcement != announcement || state.rotation != rotation;
        state.rotation = rotation;
        state.announcement = announcement;
        if logo_repaired
            || state.team != team
            || state.logo_path != logo_path
            || state.offline != offline
        {
            state.team = team;
            state.logo_path = logo_path;
            state.offline = offline;
            state.advance_ui_revision();
            self.changed.notify_one();
        } else if notice_changed && !state.eligible {
            state.advance_ui_revision();
        }
        Ok(())
    }

    fn ui_snapshot(&self, session: GraphicalSession) -> Result<SessionUiSnapshot, SnapshotError> {
        let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        let Some(intent) = state.eligible_intent().cloned() else {
            return Ok(SessionUiSnapshot {
                agent_lease_id: String::new(),
                session,
                ui_revision: *state.ui_revision.borrow(),
                screen: SessionScreenKind::Waiting,
                announcement: state.announcement.clone(),
                rotation: state.rotation.clone(),
                team: state.team.clone(),
                logo_path: state.logo_path.clone(),
                offline: state.offline,
                binding_error_code: None,
                negotiation_id: None,
                submission_epoch: None,
            });
        };
        let revision = *state.ui_revision.borrow();
        drop(state);
        let persisted = self
            .read_input()?
            .filter(|input| input.negotiation_id == intent.negotiation_id);
        let state = self.state.lock().map_err(|_| SnapshotError::Artifact)?;
        if *state.ui_revision.borrow() != revision || state.eligible_intent() != Some(&intent) {
            return Err(SnapshotError::StaleLocalInput);
        }
        let rejected = intent.evaluation.as_ref().is_some_and(|evaluation| {
            persisted
                .as_ref()
                .is_some_and(|input| input.submission_epoch == evaluation.submission_epoch)
        });
        let pending = persisted.is_some() && !rejected;
        let next_epoch = next_submission_epoch(&intent, persisted.as_ref())?;
        Ok(SessionUiSnapshot {
            agent_lease_id: String::new(),
            session,
            ui_revision: *state.ui_revision.borrow(),
            team: state.team.clone(),
            logo_path: state.logo_path.clone(),
            offline: state.offline,
            announcement: None,
            rotation: natsume_workstation_ipc::WaitingRotation::default(),
            screen: if pending {
                SessionScreenKind::BindingPending
            } else {
                SessionScreenKind::BindingPrompt
            },
            binding_error_code: intent
                .evaluation
                .as_ref()
                .filter(|_| rejected)
                .map(|evaluation| evaluation.error_code.clone()),
            negotiation_id: (!pending).then(|| intent.negotiation_id.clone()),
            submission_epoch: (!pending).then_some(next_epoch),
        })
    }
}

fn require_current_plan(
    state: &BindingInputState,
    plan: &CancellationToken,
) -> Result<(), SnapshotError> {
    if !plan.is_cancelled() && state.current_plan.as_ref() == Some(plan) {
        Ok(())
    } else {
        Err(SnapshotError::Cancelled)
    }
}

fn next_submission_epoch(
    intent: &ValidatedBindingIntent,
    persisted: Option<&BindingInputArtifact>,
) -> Result<u64, SnapshotError> {
    let persisted_epoch = persisted.map_or(0, |input| input.submission_epoch);
    let evaluated_epoch = intent
        .evaluation
        .as_ref()
        .map_or(0, |value| value.submission_epoch);
    persisted_epoch
        .max(evaluated_epoch)
        .checked_add(1)
        .filter(|epoch| *epoch <= i64::MAX.cast_unsigned())
        .ok_or(SnapshotError::Artifact)
}

/// Binding access reconciler for the durable assignment and live Caddy credential state.
pub(super) struct BindingReconciler {
    assignment_path: PathBuf,
}

impl BindingReconciler {
    pub(super) fn production() -> Self {
        Self {
            assignment_path: PathBuf::from("/var/lib/natsume/state/binding-assignment.json"),
        }
    }

    pub(super) fn is_applied(&self, target: Option<&ValidatedBindingContext>) -> bool {
        match (target, read_assignment(&self.assignment_path)) {
            (None, AssignmentRead::Absent) => true,
            (Some(bound), AssignmentRead::Applied(context)) => &context == bound,
            _ => false,
        }
    }

    pub(super) fn reconcile(
        &self,
        target: Option<&ValidatedBindingContext>,
        cancellation: &CancellationToken,
    ) -> Result<(), SnapshotError> {
        check_cancellation(cancellation)?;
        let Some(bound) = target else {
            durable_remove(&self.assignment_path).map_err(|_| SnapshotError::Artifact)?;
            return Ok(());
        };
        if matches!(
            read_assignment(&self.assignment_path),
            AssignmentRead::Applied(context) if &context == bound
        ) {
            return Ok(());
        }
        let encoded = serde_json::to_vec(bound).context(super::EncodeArtifactSnafu)?;
        atomic_write(&self.assignment_path, &encoded, 0o600, WritePolicy::Replace)
            .context(super::PersistArtifactSnafu)
    }

    pub(super) fn observe(&self, caddy: &CaddyObservation) -> BindingAccessActualState {
        let context = match read_assignment(&self.assignment_path) {
            AssignmentRead::Absent => return absent_actual(),
            AssignmentRead::Failed => return failed_actual(),
            AssignmentRead::Applied(context) => context,
        };
        let loaded = match caddy.mode.as_ref() {
            Some(CaddyModeArtifact::Ready { binding, .. }) => binding == &context,
            Some(CaddyModeArtifact::Blocked { .. }) | None => false,
        };
        if loaded {
            BindingAccessActualState {
                assignment_state: BindingArtifactState::Applied.into(),
                credential_state: BindingArtifactState::Applied.into(),
                context: Some(context.into_wire()),
            }
        } else {
            partial_actual()
        }
    }
}

/// Single Device1 service backed directly by the current Binding input.
struct Registration {
    lease: SessionAgentLease,
    caller: caller::Caller,
    presentation: Option<SessionPresentation>,
}

impl Registration {
    fn matches(&self, caller: &caller::Caller, lease_id: &str, session: &GraphicalSession) -> bool {
        &self.caller == caller
            && registration_matches(Some(&self.lease), lease_id, session, unix_time_ms())
    }

    fn confirm(
        &mut self,
        presentation: SessionPresentation,
        current_revision: u64,
    ) -> zbus::fdo::Result<()> {
        self.presentation = None;
        let dimensions_valid = if presentation.first_frame_presented {
            presentation.fullscreen_width > 0 && presentation.fullscreen_height > 0
        } else {
            presentation.fullscreen_width == 0 && presentation.fullscreen_height == 0
        };
        if presentation.agent_lease_id != self.lease.lease_id
            || presentation.ui_revision != current_revision
            || !dimensions_valid
        {
            return Err(service_error("Session presentation is incomplete or stale"));
        }
        // RandR may briefly resize the monitor before resizing the window.
        // Withdraw readiness during that transition without replacing the lease.
        self.presentation = presentation.first_frame_presented.then_some(presentation);
        Ok(())
    }
}

impl BindingInputArtifact {
    fn into_wire(self) -> BindingInput {
        BindingInput {
            negotiation_id: self.negotiation_id,
            submission_epoch: self.submission_epoch,
            seat_code: self.seat_code,
        }
    }
}

fn read_input_artifact(path: &Path) -> Result<Option<BindingInputArtifact>, SnapshotError> {
    let encoded = match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result.context(ReadBindingInputSnafu)?,
    };
    let artifact = serde_json::from_slice::<BindingInputArtifact>(&encoded)
        .context(DecodeBindingInputSnafu)?;
    ensure!(
        artifact.format_version == INPUT_FORMAT_VERSION
            && canonical_uuid_v7(&artifact.negotiation_id).is_some()
            && !invalid_epoch(artifact.submission_epoch)
            && valid_text(&artifact.seat_code, SEAT_CODE_LENGTH_LIMIT),
        InvalidBindingInputSnafu
    );
    Ok(Some(artifact))
}

enum AssignmentRead {
    Absent,
    Applied(ValidatedBindingContext),
    Failed,
}

fn read_assignment(path: &Path) -> AssignmentRead {
    let encoded = match fs::read(path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return AssignmentRead::Absent;
        }
        Err(_) => return AssignmentRead::Failed,
    };
    let Some(context) = serde_json::from_slice::<ValidatedBindingContext>(&encoded)
        .ok()
        .and_then(ValidatedBindingContext::validate)
    else {
        return AssignmentRead::Failed;
    };
    AssignmentRead::Applied(context)
}

fn valid_text(value: &str, length_limit: usize) -> bool {
    !value.is_empty() && value.len() <= length_limit && !value.chars().any(char::is_control)
}

fn valid_password(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn registration_matches(
    registered: Option<&SessionAgentLease>,
    lease_id: &str,
    session: &GraphicalSession,
    now_unix_ms: i64,
) -> bool {
    registered.is_some_and(|registered| {
        registered.lease_id == lease_id
            && &registered.session == session
            && registered.expires_at_unix_ms > now_unix_ms
    })
}

fn service_error(message: &'static str) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(message.to_owned())
}

fn unix_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(i64::MAX)
}

fn absent_actual() -> BindingAccessActualState {
    BindingAccessActualState {
        assignment_state: BindingArtifactState::Absent.into(),
        credential_state: BindingArtifactState::Absent.into(),
        context: None,
    }
}

fn partial_actual() -> BindingAccessActualState {
    BindingAccessActualState {
        assignment_state: BindingArtifactState::Applied.into(),
        credential_state: BindingArtifactState::Failed.into(),
        context: None,
    }
}

fn failed_actual() -> BindingAccessActualState {
    BindingAccessActualState {
        assignment_state: BindingArtifactState::Failed.into(),
        credential_state: BindingArtifactState::Failed.into(),
        context: None,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        os::unix::fs::MetadataExt as _,
        sync::{Arc, Barrier},
    };

    use natsume_workstation_protocol::generated::{
        HomeActualState, HomeState, SessionControlActualState, SessionState,
    };
    use tempfile::TempDir;
    use uuid::Uuid;

    use super::*;

    fn tempdir() -> TempDir {
        TempDir::new().unwrap_or_else(|error| panic!("test directory must be created: {error}"))
    }

    pub(in crate::reconcile) fn input_provider(directory: &TempDir) -> BindingInputProvider {
        BindingInputProvider {
            input_path: directory.path().join("binding-input.json"),
            input_io: tokio::sync::Mutex::new(()),
            state: Mutex::new(BindingInputState {
                current_plan: None,
                plan_context: None,
                eligible: false,
                current_intent: None,
                ui_revision: watch::Sender::new(1),
                team: None,
                announcement: None,
                rotation: natsume_workstation_ipc::WaitingRotation::default(),
                logo_path: None,
                offline: true,
            }),
            changed: Notify::new(),
            registered: Mutex::new(None),
        }
    }

    pub(in crate::reconcile) fn confirm_fixture_frame(
        provider: &BindingInputProvider,
        sender: &str,
        session: GraphicalSession,
    ) {
        let snapshot = provider
            .ui_snapshot(session.clone())
            .unwrap_or_else(|e| panic!("UI: {e}"));
        let mut registered = provider
            .registered
            .lock()
            .unwrap_or_else(|e| panic!("Agent: {e}"));
        let registration = registered.get_or_insert_with(|| Registration {
            lease: SessionAgentLease {
                lease_id: "fixture-lease".to_owned(),
                session: session.clone(),
                expires_at_unix_ms: unix_time_ms() + 300_000,
            },
            caller: caller::tests::caller(sender),
            presentation: None,
        });
        if registration
            .presentation
            .as_ref()
            .is_none_or(|p| p.ui_revision != snapshot.ui_revision)
        {
            registration
                .confirm(
                    SessionPresentation {
                        agent_lease_id: "fixture-lease".to_owned(),
                        session,
                        ui_revision: snapshot.ui_revision,
                        first_frame_presented: true,
                        fullscreen_width: 1280,
                        fullscreen_height: 800,
                    },
                    snapshot.ui_revision,
                )
                .unwrap_or_else(|e| panic!("frame: {e}"));
            provider.changed.notify_one();
        }
    }

    pub(in crate::reconcile) fn fixture_snapshot(
        provider: &BindingInputProvider,
        session: GraphicalSession,
    ) -> Result<SessionUiSnapshot, SnapshotError> {
        provider.ui_snapshot(session)
    }

    pub(in crate::reconcile) fn fixture_presentation(
        provider: &BindingInputProvider,
    ) -> Option<SessionPresentation> {
        provider
            .registered
            .lock()
            .unwrap_or_else(|e| panic!("Agent: {e}"))
            .as_ref()
            .and_then(|registration| registration.presentation.clone())
    }

    pub(in crate::reconcile) fn clear_fixture_agent(provider: &BindingInputProvider) {
        *provider
            .registered
            .lock()
            .unwrap_or_else(|e| panic!("Agent: {e}")) = None;
    }

    pub(in crate::reconcile) fn withdraw_fixture_frame(provider: &BindingInputProvider) {
        let mut registered = provider
            .registered
            .lock()
            .unwrap_or_else(|e| panic!("Agent: {e}"));
        registered
            .as_mut()
            .unwrap_or_else(|| panic!("fixture Agent"))
            .presentation = None;
    }

    pub(in crate::reconcile) fn has_fixture_plan(provider: &BindingInputProvider) -> bool {
        provider
            .state
            .lock()
            .unwrap_or_else(|e| panic!("plan: {e}"))
            .current_plan
            .is_some()
    }

    pub(in crate::reconcile) fn reconciler(directory: &TempDir) -> BindingReconciler {
        BindingReconciler {
            assignment_path: directory.path().join("binding-assignment.json"),
        }
    }

    fn begin_plan(provider: &BindingInputProvider) -> CancellationToken {
        let plan = CancellationToken::new();
        provider
            .begin_plan(&plan)
            .unwrap_or_else(|error| panic!("plan must begin: {error}"));
        plan
    }

    fn validated_intent(negotiation_id: String) -> ValidatedBindingIntent {
        validate_intent(BindingNegotiationIntent {
            negotiation_id,
            evaluation: None,
        })
        .unwrap_or_else(|| panic!("test intent must validate"))
    }

    #[test]
    fn knowing_a_lease_does_not_allow_another_bus_connection_to_reuse_it() {
        let session = GraphicalSession {
            logind_session_id: "w1".to_owned(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        };
        let caller = caller::tests::caller(":1.8");
        let registration = Registration {
            lease: SessionAgentLease {
                lease_id: "lease".to_owned(),
                session: session.clone(),
                expires_at_unix_ms: unix_time_ms() + 15_000,
            },
            caller: caller.clone(),
            presentation: None,
        };
        assert!(registration.matches(&caller, "lease", &session));
        assert!(!registration.matches(&caller::tests::caller(":1.9"), "lease", &session));
    }

    #[test]
    fn resize_withdraws_the_frame_without_replacing_the_authenticated_lease() {
        let session = GraphicalSession {
            logind_session_id: "w1".to_owned(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        };
        let caller = caller::tests::caller(":1.8");
        let mut registration = Registration {
            lease: SessionAgentLease {
                lease_id: "lease".to_owned(),
                session: session.clone(),
                expires_at_unix_ms: unix_time_ms() + 15_000,
            },
            caller: caller.clone(),
            presentation: None,
        };
        let mut frame = SessionPresentation {
            agent_lease_id: "lease".to_owned(),
            session: session.clone(),
            ui_revision: 2,
            first_frame_presented: true,
            fullscreen_width: 1280,
            fullscreen_height: 800,
        };
        assert!(registration.confirm(frame.clone(), 2).is_ok());
        assert!(registration.presentation.is_some());
        let mut old_lease_frame = frame.clone();
        old_lease_frame.agent_lease_id = "previous-lease".into();
        assert!(registration.confirm(old_lease_frame, 2).is_err());
        assert!(registration.presentation.is_none());
        frame.first_frame_presented = false;
        frame.fullscreen_width = 0;
        frame.fullscreen_height = 0;
        assert!(registration.confirm(frame.clone(), 2).is_ok());
        assert!(registration.presentation.is_none());
        assert!(registration.matches(&caller, "lease", &session));
        frame.first_frame_presented = true;
        frame.fullscreen_width = 1920;
        frame.fullscreen_height = 1080;
        assert!(registration.confirm(frame.clone(), 2).is_ok());
        assert!(registration.presentation.is_some());
        assert!(registration.confirm(frame.clone(), 3).is_err());
        assert!(registration.presentation.is_none());
        frame.fullscreen_width = 0;
        assert!(registration.confirm(frame, 2).is_err());
        assert!(registration.presentation.is_none());
    }

    #[test]
    fn announcement_does_not_invalidate_a_binding_prompt() -> Result<(), SnapshotError> {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let plan = begin_plan(&provider);
        let session = GraphicalSession {
            logind_session_id: "w1".into(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".into(),
        };
        provider.set_display(
            None,
            None,
            false,
            false,
            None,
            natsume_workstation_ipc::WaitingRotation::default(),
        )?;
        provider.current_input(&plan, validated_intent(Uuid::now_v7().to_string()))?;
        provider.set_eligible(&plan, true)?;
        let prompt = provider.ui_snapshot(session.clone())?;
        assert_eq!(prompt.screen, SessionScreenKind::BindingPrompt);
        let notice = natsume_workstation_ipc::WaitingAnnouncement {
            incidents: Vec::new(),
            contest_name: "Final".into(),
            announcement_zh: String::new(),
            announcement_en: String::new(),
        };
        provider.set_display(
            None,
            None,
            false,
            false,
            Some(notice.clone()),
            natsume_workstation_ipc::WaitingRotation::default(),
        )?;
        assert_eq!(provider.ui_snapshot(session.clone())?, prompt);
        provider.set_eligible(&plan, false)?;
        assert_eq!(provider.ui_snapshot(session)?.announcement, Some(notice));
        Ok(())
    }

    #[test]
    fn binding_submission_is_persisted_before_it_is_returned() -> Result<(), SnapshotError> {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let negotiation_id = Uuid::now_v7().hyphenated().to_string();
        let plan = begin_plan(&provider);
        provider.current_input(&plan, validated_intent(negotiation_id.clone()))?;
        provider.set_eligible(&plan, true)?;

        provider.submit(&negotiation_id, 1, "A-01")?;
        let persisted =
            read_input_artifact(&provider.input_path)?.ok_or(SnapshotError::Artifact)?;

        assert_eq!(persisted.negotiation_id, negotiation_id);
        assert_eq!(persisted.submission_epoch, 1);
        assert_eq!(persisted.seat_code, "A-01");
        Ok(())
    }

    #[test]
    fn corrupt_binding_input_prevents_epoch_reuse() -> Result<(), SnapshotError> {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let plan = begin_plan(&provider);
        let intent = validated_intent(Uuid::now_v7().to_string());
        provider.current_input(&plan, intent.clone())?;
        provider.set_eligible(&plan, true)?;
        provider.submit(&intent.negotiation_id, 1, "A-01")?;

        let corrupt = br#"{"format_version":1,"#;
        assert!(fs::write(&provider.input_path, corrupt).is_ok());
        let prompt = provider.ui_snapshot(GraphicalSession {
            logind_session_id: "w1".into(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".into(),
        });
        let submission = provider.submit(&intent.negotiation_id, 1, "A-02");

        assert!(
            matches!(submission, Err(SnapshotError::DecodeBindingInput { .. })),
            "a different seat reused epoch 1: {submission:?}"
        );
        assert!(fs::read(&provider.input_path).is_ok_and(|bytes| bytes == corrupt));
        assert!(prompt.is_err(), "corrupt input must not offer a new epoch");
        assert!(provider.observed_input().is_err());
        assert!(provider.current_input(&plan, intent).is_err());
        Ok(())
    }

    #[test]
    fn only_missing_binding_input_is_absent() -> Result<(), SnapshotError> {
        let directory = tempdir();
        let path = directory.path().join("binding-input.json");
        assert!(read_input_artifact(&path)?.is_none());
        assert!(matches!(
            read_input_artifact(directory.path()),
            Err(SnapshotError::ReadBindingInput { source })
                if source.kind() == std::io::ErrorKind::IsADirectory
        ));

        let invalid = br#"{
            "format_version": 1,
            "negotiation_id": "01900000-0000-7000-8000-000000000001",
            "submission_epoch": 0,
            "seat_code": "A-01"
        }"#;
        assert!(fs::write(&path, invalid).is_ok());
        assert!(matches!(
            read_input_artifact(&path),
            Err(SnapshotError::InvalidBindingInput)
        ));
        Ok(())
    }

    #[test]
    fn binding_assignment_never_contains_password_material() {
        let context = ValidatedBindingContext {
            binding_id: Uuid::now_v7().hyphenated().to_string(),
            account_id: Uuid::now_v7().hyphenated().to_string(),
            seat_code: "A-01".to_owned(),
            domjudge_username: "team-alpha".to_owned(),
            credential_revision: 1,
        };
        let encoded = serde_json::to_string(&context)
            .unwrap_or_else(|error| panic!("assignment must encode: {error}"));

        assert_eq!(
            serde_json::from_str::<ValidatedBindingContext>(&encoded)
                .unwrap_or_else(|error| panic!("assignment must decode: {error}")),
            context
        );
        assert!(!encoded.contains("password"));
    }

    #[test]
    fn exact_binding_target_does_not_replace_the_assignment() {
        let directory = tempdir();
        let reconciler = BindingReconciler {
            assignment_path: directory.path().join("binding-assignment.json"),
        };
        let target = ValidatedBindingTarget {
            bound: Some(ValidatedBoundTarget {
                context: ValidatedBindingContext {
                    binding_id: Uuid::now_v7().hyphenated().to_string(),
                    account_id: Uuid::now_v7().hyphenated().to_string(),
                    seat_code: "A-01".to_owned(),
                    domjudge_username: "team-alpha".to_owned(),
                    credential_revision: 1,
                },
                password: Zeroizing::new("password".to_owned()),
            }),
        };
        reconciler
            .reconcile(
                target.bound.as_ref().map(|bound| &bound.context),
                &CancellationToken::new(),
            )
            .unwrap_or_else(|error| panic!("target must reconcile: {error}"));
        let inode = fs::metadata(&reconciler.assignment_path)
            .unwrap_or_else(|error| panic!("assignment metadata must load: {error}"))
            .ino();

        reconciler
            .reconcile(
                target.bound.as_ref().map(|bound| &bound.context),
                &CancellationToken::new(),
            )
            .unwrap_or_else(|error| panic!("target replay must reconcile: {error}"));

        assert_eq!(
            fs::metadata(&reconciler.assignment_path)
                .unwrap_or_else(|error| panic!("assignment metadata must reload: {error}"))
                .ino(),
            inode
        );
    }

    #[test]
    fn corrupt_binding_assignment_is_failed_not_absent() {
        let directory = tempdir();
        let path = directory.path().join("binding-assignment.json");
        fs::write(&path, b"not-json")
            .unwrap_or_else(|error| panic!("assignment fixture must be written: {error}"));
        let reconciler = BindingReconciler {
            assignment_path: path,
        };
        let caddy = CaddyObservation {
            mode: None,
            gateway_leaf_sha256: None,
        };

        let actual = reconciler.observe(&caddy);
        assert_eq!(
            actual.assignment_state,
            i32::from(BindingArtifactState::Failed)
        );
        assert_eq!(
            actual.credential_state,
            i32::from(BindingArtifactState::Failed)
        );
        assert!(actual.context.is_none());
    }

    #[test]
    fn binding_prompt_requires_local_eligibility() {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let plan = begin_plan(&provider);
        provider
            .current_input(
                &plan,
                validated_intent(Uuid::now_v7().hyphenated().to_string()),
            )
            .unwrap_or_else(|error| panic!("intent must be accepted: {error}"));
        let session = GraphicalSession {
            logind_session_id: "c2".to_owned(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        };

        let ineligible = provider
            .ui_snapshot(session.clone())
            .unwrap_or_else(|error| panic!("UI snapshot must be available: {error}"));
        provider
            .set_eligible(&plan, true)
            .unwrap_or_else(|error| panic!("prompt must be enabled: {error}"));
        let eligible = provider
            .ui_snapshot(session)
            .unwrap_or_else(|error| panic!("UI snapshot must be available: {error}"));

        assert_eq!(ineligible.screen, SessionScreenKind::Waiting);
        assert_eq!(eligible.screen, SessionScreenKind::BindingPrompt);
    }

    #[test]
    fn a_stalled_submission_read_does_not_block_plan_replacement() -> Result<(), SnapshotError> {
        use rustix::fs::{CWD, Mode, OFlags, mkfifoat, open};
        use std::time::{Duration, Instant};

        let directory = tempdir();
        let provider = Arc::new(input_provider(&directory));
        let negotiation = Uuid::now_v7().to_string();
        let plan = begin_plan(&provider);
        provider.current_input(&plan, validated_intent(negotiation.clone()))?;
        provider.set_eligible(&plan, true)?;
        assert!(mkfifoat(CWD, &provider.input_path, Mode::RUSR | Mode::WUSR).is_ok());
        let (finished, result) = std::sync::mpsc::channel();
        let reader = Arc::clone(&provider);
        let task = std::thread::spawn(move || {
            let _ = finished.send(reader.submit(&negotiation, 1, "A-01"));
        });
        let limit = Duration::from_secs(3);
        let deadline = Instant::now() + limit;
        let writer = loop {
            match open(
                &provider.input_path,
                OFlags::WRONLY | OFlags::NONBLOCK,
                Mode::empty(),
            ) {
                Ok(writer) => break writer,
                Err(rustix::io::Errno::NXIO) if Instant::now() < deadline => {
                    std::thread::yield_now();
                }
                Err(error) => panic!("submission did not open its input: {error}"),
            }
        };
        assert!(
            provider.state.try_lock().is_ok(),
            "submission holds plan authority during disk read"
        );
        provider.begin_plan(&CancellationToken::new())?;
        let old = BindingInputArtifact {
            format_version: INPUT_FORMAT_VERSION,
            negotiation_id: Uuid::now_v7().to_string(),
            submission_epoch: 1,
            seat_code: "A-02".to_owned(),
        };
        serde_json::to_writer(fs::File::from(writer), &old)
            .context(super::super::EncodeArtifactSnafu)?;
        assert!(matches!(
            result.recv_timeout(limit),
            Ok(Err(SnapshotError::StaleLocalInput))
        ));
        assert!(task.join().is_ok());
        assert!(!provider.input_path.is_file());
        Ok(())
    }

    #[test]
    fn duplicate_submission_epoch_has_one_durable_winner() -> Result<(), SnapshotError> {
        let directory = tempdir();
        let provider = Arc::new(input_provider(&directory));
        let negotiation_id = Uuid::now_v7().hyphenated().to_string();
        let plan = begin_plan(&provider);
        provider.current_input(&plan, validated_intent(negotiation_id.clone()))?;
        provider.set_eligible(&plan, true)?;

        let attempts = ["A-01", "A-02"].map(|seat_code| {
            let provider = Arc::clone(&provider);
            let negotiation_id = negotiation_id.clone();
            std::thread::spawn(move || provider.submit(&negotiation_id, 1, seat_code).is_ok())
        });
        let accepted = attempts
            .into_iter()
            .map(|attempt| {
                attempt
                    .join()
                    .unwrap_or_else(|_| panic!("submission thread must finish"))
            })
            .filter(|accepted| *accepted)
            .count();

        assert_eq!(accepted, 1);
        assert_eq!(
            read_input_artifact(&provider.input_path)?.map(|input| input.submission_epoch),
            Some(1)
        );
        Ok(())
    }

    #[tokio::test]
    async fn ui_changes_send_only_the_latest_revision_to_the_registered_agent() {
        use futures_util::StreamExt as _;
        use natsume_workstation_ipc::Device1Proxy;
        use tokio::time::{Duration, timeout};

        let directory = tempdir();
        let (_bus, address) = super::super::tests::private_bus(&directory)
            .await
            .unwrap_or_else(|error| panic!("private bus: {error}"));
        let server = zbus::connection::Builder::address(address.as_str())
            .build()
            .await
            .unwrap_or_else(|error| panic!("server: {error}"));
        let client = zbus::connection::Builder::address(address.as_str())
            .build()
            .await
            .unwrap_or_else(|error| panic!("client: {error}"));
        let provider = Arc::new(input_provider(&directory));
        DeviceService::start(&server, Arc::clone(&provider))
            .await
            .unwrap_or_else(|error| panic!("Device1: {error}"));
        let proxy = Device1Proxy::new(&client)
            .await
            .unwrap_or_else(|error| panic!("proxy: {error}"));
        let mut changes = proxy
            .receive_session_ui_changed()
            .await
            .unwrap_or_else(|error| panic!("subscription: {error}"));
        let owner = client
            .unique_name()
            .unwrap_or_else(|| panic!("client unique name"));
        let session = GraphicalSession {
            logind_session_id: "w1".into(),
            boot_id: Uuid::now_v7().to_string(),
        };
        confirm_fixture_frame(&provider, owner.as_str(), session.clone());
        // No yield between changes: the publisher should see only the newest revision.
        for offline in [false, false, true] {
            provider
                .set_display(
                    None,
                    None,
                    offline,
                    false,
                    None,
                    natsume_workstation_ipc::WaitingRotation::default(),
                )
                .unwrap_or_else(|error| panic!("display: {error}"));
        }
        let Ok(Some(signal)) = timeout(Duration::from_secs(2), changes.next()).await else {
            panic!("missing UI change signal");
        };
        let header = signal.message().header();
        assert_eq!(
            header.destination().map(zbus::names::BusName::as_str),
            Some(owner.as_str())
        );
        let revision = signal
            .args()
            .unwrap_or_else(|error| panic!("revision: {error}"))
            .ui_revision;
        assert_eq!(revision, 3);
        assert_eq!(
            revision,
            provider
                .ui_snapshot(session)
                .unwrap_or_else(|error| panic!("snapshot: {error}"))
                .ui_revision
        );
    }

    #[test]
    fn unchanged_plan_refresh_preserves_frame_and_changed_plan_revokes_input()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let plan = begin_plan(&provider);
        provider.current_input(&plan, validated_intent(Uuid::now_v7().to_string()))?;
        let session = GraphicalSession {
            logind_session_id: "w1".to_owned(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        };
        provider.set_eligible(&plan, true)?;
        confirm_fixture_frame(&provider, ":1.8", session.clone());
        let revision = provider.ui_snapshot(session.clone())?.ui_revision;
        let refreshed = CancellationToken::new();
        provider.refresh_plan(&refreshed)?;
        assert_eq!(provider.ui_snapshot(session.clone())?.ui_revision, revision);
        assert!(provider.agent_owner(&session, true).is_some());
        assert!(matches!(
            provider.set_eligible(&plan, true),
            Err(SnapshotError::Cancelled)
        ));
        provider.begin_plan(&CancellationToken::new())?;
        assert_eq!(
            provider.ui_snapshot(session.clone())?.screen,
            SessionScreenKind::Waiting
        );
        assert!(provider.agent_owner(&session, true).is_none());
        Ok(())
    }

    #[test]
    fn ineligible_binding_rejects_submission_without_writing() {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let negotiation_id = Uuid::now_v7().hyphenated().to_string();
        let plan = begin_plan(&provider);
        provider
            .current_input(&plan, validated_intent(negotiation_id.clone()))
            .unwrap_or_else(|error| panic!("intent must be accepted: {error}"));
        provider
            .set_eligible(&plan, true)
            .unwrap_or_else(|error| panic!("submission must be enabled: {error}"));
        provider
            .set_eligible(&plan, false)
            .unwrap_or_else(|error| panic!("submission must be disabled: {error}"));

        let result = provider.submit(&negotiation_id, 1, "A-01");

        assert!(matches!(result, Err(SnapshotError::StaleLocalInput)));
        assert!(!provider.input_path.exists());
    }

    #[test]
    fn replacement_plan_cannot_reopen_previous_binding_authority() {
        let directory = tempdir();
        let provider = input_provider(&directory);
        let negotiation_id = Uuid::now_v7().hyphenated().to_string();
        let previous = begin_plan(&provider);
        provider
            .current_input(&previous, validated_intent(negotiation_id.clone()))
            .unwrap_or_else(|error| panic!("intent must be accepted: {error}"));
        provider
            .set_eligible(&previous, true)
            .unwrap_or_else(|error| panic!("submission must be enabled: {error}"));

        let _current = begin_plan(&provider);
        let reopen = provider.set_eligible(&previous, true);
        let submission = provider.submit(&negotiation_id, 1, "A-01");

        assert!(matches!(reopen, Err(SnapshotError::Cancelled)));
        assert!(matches!(submission, Err(SnapshotError::StaleLocalInput)));
        assert!(!provider.input_path.exists());
    }

    #[test]
    fn terminate_replacement_rejects_a_queued_submission() {
        let directory = tempdir();
        let provider = Arc::new(input_provider(&directory));
        let negotiation_id = Uuid::now_v7().hyphenated().to_string();
        let previous = begin_plan(&provider);
        provider
            .current_input(&previous, validated_intent(negotiation_id.clone()))
            .unwrap_or_else(|error| panic!("intent must be accepted: {error}"));
        provider
            .set_eligible(&previous, true)
            .unwrap_or_else(|error| panic!("submission must be enabled: {error}"));

        let session_check_passed = Arc::new(Barrier::new(2));
        let continue_submission = Arc::new(Barrier::new(2));
        let queued = {
            let provider = Arc::clone(&provider);
            let negotiation_id = negotiation_id.clone();
            let session_check_passed = Arc::clone(&session_check_passed);
            let continue_submission = Arc::clone(&continue_submission);
            std::thread::spawn(move || {
                session_check_passed.wait();
                continue_submission.wait();
                provider.submit(&negotiation_id, 1, "A-01")
            })
        };
        session_check_passed.wait();

        let replacement = begin_plan(&provider);
        provider
            .current_input(&replacement, validated_intent(negotiation_id))
            .unwrap_or_else(|error| panic!("replacement intent must be accepted: {error}"));
        let eligible = super::super::local_access_is_allowed(
            &super::super::validate_server_snapshot(super::super::tests::snapshot())
                .unwrap_or_else(|error| panic!("fixture target: {error}")),
            &SessionControlActualState {
                contest_ready: true,
                waiting_ready: false,
                foreground: natsume_workstation_protocol::generated::SessionForeground::Contest
                    .into(),
                session_state: SessionState::None.into(),
                completed_terminate_epoch: Some(1),
            },
            &HomeActualState {
                state: HomeState::Steady.into(),
                completed_reset_epoch: None,
            },
        );
        provider
            .set_eligible(&replacement, eligible)
            .unwrap_or_else(|error| panic!("replacement eligibility must be set: {error}"));
        continue_submission.wait();

        let result = queued
            .join()
            .unwrap_or_else(|_| panic!("queued submission must finish"));
        assert!(matches!(result, Err(SnapshotError::StaleLocalInput)));
        assert!(!provider.input_path.exists());
    }

    #[test]
    fn expired_or_replaced_agent_lease_is_stale() {
        let session = GraphicalSession {
            logind_session_id: "c2".to_owned(),
            boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        };
        let registered = SessionAgentLease {
            lease_id: "current".to_owned(),
            session: session.clone(),
            expires_at_unix_ms: 10,
        };

        assert!(registration_matches(
            Some(&registered),
            "current",
            &session,
            9
        ));
        assert!(!registration_matches(
            Some(&registered),
            "current",
            &session,
            10
        ));
        assert!(!registration_matches(
            Some(&registered),
            "replaced",
            &session,
            9
        ));
        for stale in [
            GraphicalSession {
                logind_session_id: "replacement".to_owned(),
                ..session.clone()
            },
            GraphicalSession {
                boot_id: "550e8400-e29b-41d4-a716-446655440001".to_owned(),
                ..session.clone()
            },
        ] {
            assert!(!registration_matches(
                Some(&registered),
                "current",
                &stale,
                9
            ));
        }
    }

    #[test]
    fn domjudge_username_uses_the_import_contract_on_wire_and_disk() {
        let directory = tempdir();
        let assignment_path = directory.path().join("binding-assignment.json");
        let context = |username: String| BindingContext {
            binding_id: Uuid::now_v7().hyphenated().to_string(),
            account_id: Uuid::now_v7().hyphenated().to_string(),
            seat_code: "A-01".to_owned(),
            domjudge_username: username,
            credential_revision: 1,
        };

        for (username, accepted) in [
            ("Team_1.test+contest@example.org".to_owned(), true),
            ("u".repeat(64), true),
            ("u".repeat(65), false),
            (
                "{$NATSUME_UNSET_FOR_REVIEW:literal_changed}".to_owned(),
                false,
            ),
            ("{http.request.host}".to_owned(), false),
            ("team$1".to_owned(), false),
            ("team\\1".to_owned(), false),
            ("team\"1".to_owned(), false),
            ("team 1".to_owned(), false),
            ("队伍一".to_owned(), false),
        ] {
            let wire = context(username);
            let persisted = ValidatedBindingContext {
                binding_id: wire.binding_id.clone(),
                account_id: wire.account_id.clone(),
                seat_code: wire.seat_code.clone(),
                domjudge_username: wire.domjudge_username.clone(),
                credential_revision: wire.credential_revision,
            };
            let encoded = serde_json::to_vec(&persisted)
                .unwrap_or_else(|error| panic!("assignment must encode: {error}"));
            fs::write(&assignment_path, encoded)
                .unwrap_or_else(|error| panic!("assignment must be written: {error}"));
            assert_eq!(ValidatedBindingContext::from_wire(wire).is_some(), accepted);
            assert_eq!(
                matches!(
                    read_assignment(&assignment_path),
                    AssignmentRead::Applied(_)
                ),
                accepted
            );
        }
    }
    #[test]
    fn eligibility_events_follow_token_context_and_only_boolean_changes() {
        use crate::reconcile::observability::tests::{
            Capture, Value, assert_text, context, subscriber_guard,
        };
        let _guard = subscriber_guard();
        let capture = Capture::default();
        let _subscriber = tracing::subscriber::set_default(capture.subscriber());
        let directory = tempdir();
        let provider = input_provider(&directory);
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        let mut one = context();
        one.plan = 11;
        let mut two = context();
        two.plan = 22;
        provider
            .begin_plan(&first)
            .unwrap_or_else(|e| panic!("begin: {e}"));
        provider.annotate_plan(&first, &one);
        provider
            .set_eligible(&first, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider
            .set_eligible(&first, true)
            .unwrap_or_else(|e| panic!("repeat: {e}"));
        provider
            .begin_plan(&second)
            .unwrap_or_else(|e| panic!("replace: {e}"));
        provider.annotate_plan(&first, &one);
        assert!(provider.set_eligible(&first, true).is_err());
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("queued: {e}"));
        provider
            .revoke_eligibility("access_blocked")
            .unwrap_or_else(|e| panic!("revoke: {e}"));
        provider.annotate_plan(&second, &two);
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider
            .retire_waiting(None)
            .unwrap_or_else(|e| panic!("retire: {e}"));
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider
            .revoke_eligibility("waiting_unavailable")
            .unwrap_or_else(|e| panic!("waiting: {e}"));
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider
            .set_eligible(&second, false)
            .unwrap_or_else(|e| panic!("requirements: {e}"));
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider.end_plan().unwrap_or_else(|e| panic!("end: {e}"));
        provider
            .end_plan()
            .unwrap_or_else(|e| panic!("repeat end: {e}"));
        let records = capture.records("binding eligibility changed");
        let expected = [
            (Some(11), true, "requirements_satisfied"),
            (Some(11), false, "target_replaced"),
            (None, true, "requirements_satisfied"),
            (None, false, "access_blocked"),
            (Some(22), true, "requirements_satisfied"),
            (Some(22), false, "agent_retired"),
            (Some(22), true, "requirements_satisfied"),
            (Some(22), false, "waiting_unavailable"),
            (Some(22), true, "requirements_satisfied"),
            (Some(22), false, "requirements_unsatisfied"),
            (Some(22), true, "requirements_satisfied"),
            (Some(22), false, "lease_ended"),
        ];
        assert_eq!(records.len(), expected.len());
        for (record, (plan, eligible, reason)) in records.iter().zip(expected) {
            assert_eq!(
                record.fields.get("plan"),
                plan.map(Value::Unsigned).as_ref()
            );
            assert_eq!(
                record.fields.get("eligible"),
                Some(&Value::Boolean(eligible))
            );
            assert_text(record, "reason", reason);
            if plan.is_some() {
                assert_text(
                    record,
                    "target_digest",
                    if plan == Some(11) {
                        &one.target.target_digest
                    } else {
                        &two.target.target_digest
                    },
                );
            } else {
                assert!(!record.fields.contains_key("target_digest"));
            }
        }
    }

    #[test]
    fn refresh_clears_previous_context_until_new_owner_is_annotated() {
        use crate::reconcile::observability::tests::{
            Capture, assert_text, context, subscriber_guard,
        };
        let _guard = subscriber_guard();
        let capture = Capture::default();
        let _subscriber = tracing::subscriber::set_default(capture.subscriber());
        let directory = tempdir();
        let provider = input_provider(&directory);
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        provider
            .begin_plan(&first)
            .unwrap_or_else(|e| panic!("begin: {e}"));
        provider.annotate_plan(&first, &context());
        provider
            .set_eligible(&first, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        provider
            .refresh_plan(&second)
            .unwrap_or_else(|e| panic!("refresh: {e}"));
        provider
            .set_eligible(&second, false)
            .unwrap_or_else(|e| panic!("revoke: {e}"));
        let records = capture.records("binding eligibility changed");
        assert_eq!(records.len(), 2);
        assert_text(&records[1], "reason", "requirements_unsatisfied");
        assert!(!records[1].fields.contains_key("plan"));
        assert!(!records[1].fields.contains_key("target_digest"));
        let mut renewed = context();
        renewed.plan = 2;
        provider.annotate_plan(&second, &renewed);
        provider
            .set_eligible(&second, true)
            .unwrap_or_else(|e| panic!("grant: {e}"));
        let records = capture.records("binding eligibility changed");
        assert_eq!(records.len(), 3);
        assert_eq!(
            records[2].fields.get("plan"),
            Some(&crate::reconcile::observability::tests::Value::Unsigned(2))
        );
        assert_text(&records[2], "target_digest", &renewed.target.target_digest);
    }
}
