#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use zbus::Type;

pub mod diagnostics;
mod machine_identity;
mod rotation;
pub use rotation::WaitingRotation;

pub use machine_identity::{
    HardwareIdentitySources, HardwareSourceStatus, MachineIdentityOutcome, MachineIdentityReport,
};

/// Aggregate quality of one Helper-derived Machine Hardware ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MachineIdentityQuality {
    Medium,
    Strong,
}

/// Complete successful machine identity decision returned by the root helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DerivedMachineIdentity {
    pub machine_hardware_id: String,
    pub quality: MachineIdentityQuality,
}

/// Closed failure classification for Helper-owned machine identity derivation.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.natsume.Privileged1.Error", impl_display = true)]
pub enum MachineIdentityError {
    #[zbus(error)]
    ZBus(zbus::Error),
    InsufficientSources(String),
    Unsupported(String),
}

/// Closed failure classification for fixed local Gateway, Home and Session capabilities.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.natsume.Privileged1.Error", impl_display = true)]
pub enum ResourceControlError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The operation may be retried after rechecking its durable progress and guards.
    Unavailable(String),
    /// A safety precondition or persisted state must be repaired before applying effects.
    Rejected(String),
}

/// Whether a hostname is valid for the fixed local Gateway capability.
/// Both the Daemon and Helper reject IP literals and noncanonical DNS input.
#[must_use]
pub fn is_canonical_gateway_hostname(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 253
        || value.ends_with('.')
        || value.parse::<std::net::IpAddr>().is_ok()
        || !value.bytes().any(|byte| byte.is_ascii_lowercase())
    {
        return false;
    }
    value.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
    })
}

/// Exact logind graphical-session identity captured within one boot.
///
/// Both fields must match before a privileged session effect is applied. A
/// replacement session is therefore never selected for an older target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GraphicalSession {
    pub logind_session_id: String,
    pub boot_id: String,
}

/// The only two roles accepted by privileged graphical-session operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SessionRole {
    Waiting,
    Contest,
}

/// Fixed systemd preparation unit for one managed graphical role.
#[must_use]
pub const fn preparation_unit(role: SessionRole) -> &'static str {
    match role {
        SessionRole::Waiting => "natsume-session-prepare@waiting.service",
        SessionRole::Contest => "natsume-session-prepare@contest.service",
    }
}

/// Lifecycle of one fixed role, independent of foreground and GNOME locking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GraphicalSessionState {
    None,
    Starting,
    Running,
    Terminating,
    Ambiguous,
    Error,
}

/// Actual seat0 foreground; these observation values are not remote targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SessionForeground {
    Unknown,
    Waiting,
    Contest,
    Greeter,
    Other,
    None,
}

/// Helper-owned observation of one role. Display evidence is always fresh.
///
/// Only Starting/Running/Terminating may carry an exact session identity.
/// A Running lifecycle does not imply desktop readiness or foreground ownership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GraphicalSessionObservation {
    pub state: GraphicalSessionState,
    pub session: Option<GraphicalSession>,
    pub desktop_ready: bool,
    pub locked_hint: bool,
}

/// The helper owns OS observations; the Daemon separately owns Agent UI leases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ManagedSessionsObservation {
    pub waiting: GraphicalSessionObservation,
    pub contest: GraphicalSessionObservation,
    pub foreground: SessionForeground,
}

/// Screen selected by the Daemon for the current graphical session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SessionScreenKind {
    Waiting,
    BindingPrompt,
    BindingPending,
}

/// Non-secret display data, with identity from the same complete bound target.
/// This is never an input to local access or binding eligibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct WaitingTeam {
    pub binding_id: String,
    pub account_id: String,
    pub seat_code: String,
    pub organization_id: String,
    pub team_name_zh: String,
    pub team_name_en: String,
    pub school_name_zh: String,
    pub school_name_en: String,
}

/// Online-only text for the Waiting screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WaitingAnnouncement {
    pub contest_name: String,
    pub announcement_zh: String,
    pub announcement_en: String,
    pub incidents: Vec<StatusIncident>,
}

/// Read-only contest desktop status. Offline text is historical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SystemStatus {
    pub online: bool,
    pub status: String,
    pub incidents: Vec<StatusIncident>,
}

/// A bounded, newest-first incident timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StatusIncident {
    pub incident_id: String,
    pub title: String,
    pub updates: Vec<StatusUpdate>,
}

/// One public update. Revision numbers are unique across the contest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StatusUpdate {
    pub revision: i64,
    pub status: String,
    pub message: String,
    pub created_at_unix_ms: i64,
}

/// Complete Session Agent presentation for one exact graphical session.
///
/// A Binding prompt is actionable only when both `negotiation_id` and
/// `submission_epoch` are present. These values come from the current Binding
/// intent; there is no Prompt Command or prompt nonce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionUiSnapshot {
    pub agent_lease_id: String,
    pub session: GraphicalSession,
    pub ui_revision: u64,
    pub screen: SessionScreenKind,
    pub team: Option<WaitingTeam>,
    pub announcement: Option<WaitingAnnouncement>,
    pub rotation: WaitingRotation,
    pub logo_path: Option<String>,
    pub offline: bool,
    pub binding_error_code: Option<String>,
    pub negotiation_id: Option<String>,
    pub submission_epoch: Option<u64>,
}

/// Short-lived ownership lease for the registered Session Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionAgentLease {
    pub lease_id: String,
    pub session: GraphicalSession,
    pub expires_at_unix_ms: i64,
}

/// Frame evidence for one exact UI revision and graphical session.
/// A false frame flag with zero dimensions withdraws presentation while retaining
/// the authenticated lease, for example during a monitor resize.
///
/// Device1 authenticates the caller connection and lease separately. A first
/// frame with nonzero fullscreen dimensions is necessary, not sufficient, for
/// `waiting_ready`: fresh Helper desktop/session observations are also required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionPresentation {
    pub agent_lease_id: String,
    pub session: GraphicalSession,
    pub ui_revision: u64,
    pub first_frame_presented: bool,
    pub fullscreen_width: u32,
    pub fullscreen_height: u32,
}

/// A user-confirmed Binding input for the exact current negotiation generation.
///
/// Repeating this value is a transport replay; only a newly displayed
/// `submission_epoch` represents a new user submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BindingSubmission {
    pub session: GraphicalSession,
    pub negotiation_id: String,
    pub submission_epoch: u64,
    pub seat_code: String,
}

/// Durable helper-side phase of one fixed contestant Home reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HomeResetPhase {
    Draining,
    Prepared,
    Applied,
    Verified,
    RecoveryRequired,
    InProgress,
}

/// Re-sampled helper-side progress for one Home reset epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HomeResetProgress {
    pub reset_epoch: u64,
    pub phase: HomeResetPhase,
}

/// Owner-only singleton path below the active graphical session's runtime directory.
pub const SESSION_AGENT_SINGLETON_RELATIVE_PATH: &str = "natsume/session-agent.lock";

/// Breaking Session Agent registration contract. Both peers must match.
pub const SESSION_AGENT_PROTOCOL_VERSION: u32 = 6;

pub const DEVICE1_SERVICE: &str = "org.natsume.Device1";
pub const DEVICE1_PATH: &str = "/org/natsume/Device1";
pub const PRIVILEGED1_SERVICE: &str = "org.natsume.Privileged1";
pub const PRIVILEGED1_PATH: &str = "/org/natsume/Privileged1";

pub const SYSTEM_STATUS_PATH: &str = "/org/natsume/SystemStatus1";

/// Public incident data only. The contest desktop has no Agent lease.
#[zbus::proxy(
    interface = "org.natsume.SystemStatus1",
    default_service = "org.natsume.Device1",
    default_path = "/org/natsume/SystemStatus1"
)]
pub trait SystemStatus1 {
    #[zbus(signal)]
    fn status_changed(&self) -> zbus::Result<()>;

    fn get_status(&self) -> zbus::Result<(SystemStatus,)>;
}

/// Typed Session Agent to Device Daemon IPC.
#[zbus::proxy(
    interface = "org.natsume.Device1",
    default_service = "org.natsume.Device1",
    default_path = "/org/natsume/Device1"
)]
pub trait Device1 {
    /// A hint for the registered Agent to fetch an authenticated snapshot.
    #[zbus(signal)]
    fn session_ui_changed(&self, ui_revision: u64) -> zbus::Result<()>;

    #[zbus(name = "RegisterSessionAgent")]
    fn register_session_agent(
        &self,
        protocol_version: u32,
        session: &GraphicalSession,
    ) -> zbus::Result<(SessionAgentLease, SessionUiSnapshot)>;

    #[zbus(name = "RenewSessionAgentLease")]
    fn renew_session_agent_lease(
        &self,
        lease_id: &str,
        session: &GraphicalSession,
    ) -> zbus::Result<SessionAgentLease>;

    #[zbus(name = "GetSessionUiSnapshot")]
    fn get_session_ui_snapshot(
        &self,
        lease_id: &str,
        session: &GraphicalSession,
    ) -> zbus::Result<SessionUiSnapshot>;

    #[zbus(name = "ConfirmSessionPresentation")]
    fn confirm_session_presentation(
        &self,
        lease_id: &str,
        presentation: &SessionPresentation,
    ) -> zbus::Result<()>;

    #[zbus(name = "SubmitBinding")]
    fn submit_binding(&self, lease_id: &str, submission: &BindingSubmission) -> zbus::Result<()>;
}

/// Closed root capabilities available only to the Device Daemon.
#[zbus::proxy(
    interface = "org.natsume.Privileged1",
    default_service = "org.natsume.Privileged1",
    default_path = "/org/natsume/Privileged1"
)]
pub trait Privileged1 {
    /// Applies the hostname parsed by the Device Daemon to fixed hosts and Firefox settings.
    /// The Helper validates the hostname but does not read deployment config.
    #[zbus(name = "ConfigureLocalGateway")]
    fn configure_local_gateway(&self, gateway_hostname: &str) -> Result<(), ResourceControlError>;

    #[zbus(name = "DeriveMachineIdentity")]
    fn derive_machine_identity(&self) -> Result<MachineIdentityReport, MachineIdentityError>;

    #[zbus(name = "HasHomeResetState")]
    fn has_home_reset_state(&self) -> Result<bool, ResourceControlError>;

    #[zbus(name = "QueryManagedSessions")]
    fn query_managed_sessions(&self) -> Result<ManagedSessionsObservation, ResourceControlError>;

    /// Validates the current Waiting session identity without a desktop probe.
    #[zbus(name = "ValidateWaitingSession")]
    fn validate_waiting_session(
        &self,
        session: &GraphicalSession,
    ) -> Result<bool, ResourceControlError>;

    /// Completes local boot preparation before the first business foreground.
    #[zbus(name = "PrepareBootSessions")]
    fn prepare_boot_sessions(
        &self,
        waiting: &GraphicalSession,
    ) -> Result<bool, ResourceControlError>;

    /// Starts or observes the fixed GDM preparation service; never replaces a live role.
    #[zbus(name = "PrepareSession")]
    fn prepare_session(
        &self,
        role: SessionRole,
    ) -> Result<GraphicalSessionObservation, ResourceControlError>;

    /// After sustained presentation failure, spends at most one captured waiting
    /// recovery attempt per boot. Replays resume that capture, never a replacement.
    /// True means its fixed GDM preparation still needs observation.
    #[zbus(name = "RecoverWaitingSession")]
    fn recover_waiting_session(
        &self,
        expected: &Option<GraphicalSession>,
    ) -> Result<bool, ResourceControlError>;

    /// Resumes only an existing captured waiting attempt; never spends a new budget.
    #[zbus(name = "ResumeWaitingRecovery")]
    fn resume_waiting_recovery(&self) -> Result<bool, ResourceControlError>;

    #[zbus(name = "ActivateSession")]
    fn activate_session(
        &self,
        role: SessionRole,
        session: &GraphicalSession,
    ) -> Result<(), ResourceControlError>;

    /// Withdraws contest login permission and cancels the fixed pending login.
    #[zbus(name = "CloseContestAdmission")]
    fn close_contest_admission(&self) -> Result<(), ResourceControlError>;

    #[zbus(name = "TerminateContestSession")]
    fn terminate_contest_session(
        &self,
        session: &GraphicalSession,
    ) -> Result<(), ResourceControlError>;

    /// Requests normal host power-off through logind; accepts no arbitrary command.
    #[zbus(name = "RequestPowerOff")]
    fn request_power_off(&self) -> Result<(), ResourceControlError>;

    #[zbus(name = "RecoverLocalHome")]
    fn recover_local_home(&self) -> Result<(), ResourceControlError>;

    #[zbus(name = "IsHomeReady")]
    fn is_home_ready(&self) -> Result<bool, ResourceControlError>;

    #[zbus(name = "PrepareHomeReset")]
    fn prepare_home_reset(
        &self,
        reset_epoch: u64,
        waiting: &GraphicalSession,
    ) -> Result<(), ResourceControlError>;

    #[zbus(name = "QueryHomeReset")]
    fn query_home_reset(&self) -> Result<Option<HomeResetProgress>, ResourceControlError>;

    #[zbus(name = "ApplyHomeReset")]
    fn apply_home_reset(&self, reset_epoch: u64) -> Result<(), ResourceControlError>;

    #[zbus(name = "VerifyHomeReset")]
    fn verify_home_reset(
        &self,
        reset_epoch: u64,
    ) -> Result<HomeResetProgress, ResourceControlError>;

    #[zbus(name = "RecoverHomeReset")]
    fn recover_home_reset(&self, reset_epoch: u64) -> Result<(), ResourceControlError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_reset_phase_dbus_values_remain_stable() {
        use zbus::wire::{LE, serialized::Context, to_bytes};

        for (phase, value) in [
            (HomeResetPhase::Draining, 0_u32),
            (HomeResetPhase::Prepared, 1),
            (HomeResetPhase::Applied, 2),
            (HomeResetPhase::Verified, 3),
            (HomeResetPhase::RecoveryRequired, 4),
            (HomeResetPhase::InProgress, 5),
        ] {
            let encoded = to_bytes(Context::new(LE, 0), &phase)
                .unwrap_or_else(|error| panic!("phase encoding failed: {error}"));
            assert_eq!(encoded.bytes(), value.to_le_bytes());
            let (decoded, _) = encoded
                .deserialize::<HomeResetPhase>()
                .unwrap_or_else(|error| panic!("phase decoding failed: {error}"));
            assert_eq!(decoded, phase);
        }
    }

    #[test]
    fn local_control_types_have_stable_dbus_signatures() {
        assert_eq!(<super::SystemStatus as Type>::SIGNATURE, "(bsa(ssa(xssx)))");
        assert_eq!(
            <SessionUiSnapshot as Type>::SIGNATURE,
            "(s(ss)tua(ssssssss)a(sssa(ssa(xssx)))(basxx)asbasasat)"
        );
        assert_eq!(
            <GraphicalSessionObservation as Type>::SIGNATURE,
            "(ua(ss)bb)"
        );
        assert_eq!(
            <ManagedSessionsObservation as Type>::SIGNATURE,
            "((ua(ss)bb)(ua(ss)bb)u)"
        );
        assert_eq!(<SessionPresentation as Type>::SIGNATURE, "(s(ss)tbuu)");
        assert_eq!(<Option<HomeResetProgress> as Type>::SIGNATURE, "a(tu)");
    }
}
