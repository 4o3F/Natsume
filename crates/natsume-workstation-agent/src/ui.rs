use std::{
    cell::{Cell, RefCell},
    sync::{LazyLock, Mutex, OnceLock},
};

use natsume_workstation_ipc::{
    BindingSubmission, SessionPresentation, SessionScreenKind, SessionUiSnapshot,
};
use slint::{ComponentHandle as _, Model as _, winit_030::WinitWindowAccessor as _};
use tokio::sync::{mpsc::Sender, watch};

// Slint owns this generated surface. First-party source remains subject to the
// workspace lint policy; generated implementation details are isolated here.
mod generated {
    #![allow(
        unsafe_code,
        clippy::all,
        clippy::pedantic,
        clippy::expect_used,
        clippy::unwrap_used
    )]

    slint::include_modules!();
}

use generated::IncidentBlock;
pub use generated::{DiagnosticRow, DiagnosticTrackStep, SessionWindow};

pub mod avatar;
pub mod diagnostics;
mod incident;
#[cfg(test)]
mod pagination_tests;
mod rotation;
pub mod school_logo;

thread_local! {
    static WINDOW: RefCell<Option<SessionWindow>> = const { RefCell::new(None) };
    static CURRENT_SNAPSHOT: RefCell<Option<SessionUiSnapshot>> = const { RefCell::new(None) };
    static SAVED_DEFAULT_LOGO: RefCell<Option<slint::Image>> = const { RefCell::new(None) };
    static VIEW_GENERATION: Cell<u64> = const { Cell::new(0) };
    static EVIDENCE: RefCell<crate::diagnostics::DiagnosticEvidence> = const { RefCell::new(crate::diagnostics::DiagnosticEvidence {
        latest: Err(crate::diagnostics::ReportReadError::Missing),
        last_failure: Err(crate::diagnostics::ReportReadError::Missing),
    }) };
}

static PENDING_SNAPSHOT: Mutex<Option<SessionUiSnapshot>> = Mutex::new(None);
static PENDING_EVIDENCE: Mutex<Option<crate::diagnostics::DiagnosticEvidence>> = Mutex::new(None);
static BINDING_SUBMISSIONS: OnceLock<Sender<BindingSubmission>> = OnceLock::new();

static PRESENTED: LazyLock<watch::Sender<Option<SessionPresentation>>> =
    LazyLock::new(|| watch::channel(None).0);

/// Watches frames rendered at the actual native monitor size, on the UI thread.
#[must_use]
pub fn presentation_receiver() -> watch::Receiver<Option<SessionPresentation>> {
    PRESENTED.subscribe()
}

/// Revalidates native geometry and retries after monitor/window events settle.
/// Healthy static pages do not redraw on geometry checks.
pub fn retry_presentation() {
    let _queued = slint::invoke_from_event_loop(|| {
        WINDOW.with(|window| {
            if let Some(window) = window.borrow().as_ref() {
                let observed = frame_geometry(window);
                if observed
                    .as_ref()
                    .is_some_and(|frame| frame.first_frame_presented)
                    && *PRESENTED.borrow() == observed
                {
                    return;
                }
                // Geometry alone cannot confirm a newly sized surface. Revoke
                // the old frame now; only AfterRendering can confirm it again.
                let invalid = observed.map(|mut frame| {
                    frame.first_frame_presented = false;
                    frame.fullscreen_width = 0;
                    frame.fullscreen_height = 0;
                    frame
                });
                publish_frame(invalid);
                window.window().request_redraw();
            }
        });
    });
}

fn frame_geometry(window: &SessionWindow) -> Option<SessionPresentation> {
    let fullscreen = window
        .window()
        .with_winit_window(|native| {
            native.fullscreen().is_some()
                // Wayland's fullscreen state comes from the compositor's
                // configure event; global window positions are unavailable.
                && native
                    .current_monitor()
                    .is_some_and(|monitor| native.inner_size() == monitor.size())
        })
        .unwrap_or(false);
    CURRENT_SNAPSHOT.with(|current| {
        current
            .borrow()
            .as_ref()
            .map(|snapshot| presentation(snapshot, window.window().size(), fullscreen))
    })
}

fn presentation(
    snapshot: &SessionUiSnapshot,
    size: slint::PhysicalSize,
    fullscreen: bool,
) -> SessionPresentation {
    let ready = fullscreen && size.width > 0 && size.height > 0;
    SessionPresentation {
        agent_lease_id: snapshot.agent_lease_id.clone(),
        session: snapshot.session.clone(),
        ui_revision: snapshot.ui_revision,
        first_frame_presented: ready,
        fullscreen_width: if ready { size.width } else { 0 },
        fullscreen_height: if ready { size.height } else { 0 },
    }
}

fn publish_frame(frame: Option<SessionPresentation>) {
    PRESENTED.send_if_modified(|current| {
        if *current == frame {
            false
        } else {
            *current = frame;
            true
        }
    });
}

fn record_frame(window: &SessionWindow) {
    let frame = frame_geometry(window);
    let weak = window.as_weak();
    let generation = VIEW_GENERATION.with(Cell::get);
    // AfterRendering precedes presentation. Diagnostic-only view changes keep
    // the same Daemon revision, so fence them with a local rendering generation.
    let _queued = slint::invoke_from_event_loop(move || {
        if let Some(window) = weak.upgrade()
            && VIEW_GENERATION.with(Cell::get) == generation
            && frame_geometry(&window) == frame
        {
            publish_frame(frame);
        }
    });
}

#[must_use]
pub fn seat_input_visible(snapshot: &SessionUiSnapshot) -> bool {
    !snapshot.offline
        && snapshot.screen == SessionScreenKind::BindingPrompt
        && snapshot.negotiation_id.is_some()
        && snapshot.submission_epoch.is_some_and(|epoch| epoch != 0)
}

/// Waiting-only text shown below the team area; empty when it must not appear.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct AnnouncementView {
    /// Whether the announcement band is shown at all.
    visible: bool,
    /// Contest name line; empty hides the line.
    contest_name: String,
    /// Chinese announcement paragraph; empty hides it.
    announcement_zh: String,
    /// English announcement paragraph; empty hides it.
    announcement_en: String,
    /// Status incidents that replace both paragraphs; empty when there are none.
    incidents: Vec<incident::IncidentBlock>,
}

/// The announcement is visible only on an online Waiting page without diagnostics,
/// so it can never cover Binding input or diagnostic evidence, nor outlive the connection.
fn announcement_view(snapshot: &SessionUiSnapshot, diagnostic: bool) -> AnnouncementView {
    match &snapshot.announcement {
        Some(announcement)
            if snapshot.screen == SessionScreenKind::Waiting
                && !snapshot.offline
                && !diagnostic =>
        {
            // Incidents take over the band's text; the contest name stays.
            let incidents = incident::blocks(incident::lines(&announcement.incidents));
            if incidents.is_empty() {
                AnnouncementView {
                    visible: true,
                    contest_name: announcement.contest_name.clone(),
                    announcement_zh: announcement.announcement_zh.clone(),
                    announcement_en: announcement.announcement_en.clone(),
                    incidents: Vec::new(),
                }
            } else {
                AnnouncementView {
                    visible: true,
                    contest_name: announcement.contest_name.clone(),
                    announcement_zh: String::new(),
                    announcement_en: String::new(),
                    incidents,
                }
            }
        }
        _ => AnnouncementView::default(),
    }
}

fn current_announcement(window: &SessionWindow) -> AnnouncementView {
    AnnouncementView {
        visible: window.get_announcement_visible(),
        contest_name: window.get_contest_name().into(),
        announcement_zh: window.get_announcement_zh().into(),
        announcement_en: window.get_announcement_en().into(),
        incidents: (0..window.get_announcement_incidents().row_count())
            .filter_map(|row| window.get_announcement_incidents().row_data(row))
            .map(|block| incident::IncidentBlock {
                heading: block.heading.into(),
                message: block.message.into(),
            })
            .collect(),
    }
}

/// Writes the announcement properties only when the content actually differs,
/// so a repeated identical announcement leaves the window untouched.
fn apply_announcement(window: &SessionWindow, view: AnnouncementView) {
    if current_announcement(window) == view {
        return;
    }
    window.set_announcement_visible(view.visible);
    window.set_contest_name(view.contest_name.into());
    window.set_announcement_zh(view.announcement_zh.into());
    window.set_announcement_en(view.announcement_en.into());
    let blocks: Vec<IncidentBlock> = view
        .incidents
        .into_iter()
        .map(|block| IncidentBlock {
            heading: block.heading.into(),
            message: block.message.into(),
        })
        .collect();
    window.set_announcement_incidents(slint::ModelRc::new(slint::VecModel::from(blocks)));
}

fn snapshot_text(snapshot: &SessionUiSnapshot) -> (&'static str, &'static str, &'static str) {
    match snapshot.screen {
        SessionScreenKind::Waiting => ("", "", ""),
        SessionScreenKind::BindingPrompt => (
            "绑定座位",
            "Bind your seat",
            "输入座位号，关联对应队伍。\n绑定后将显示队伍信息。",
        ),
        SessionScreenKind::BindingPending => (
            "正在绑定座位",
            "Binding your seat",
            "正在确认座位信息，请稍候。\n确认后将显示对应队伍信息。",
        ),
    }
}

fn binding_error_text(code: Option<&str>) -> &'static str {
    match code {
        None => "",
        Some("SEAT_NOT_FOUND") => "未找到这个座位号，请检查后重试。",
        Some("SEAT_UNMAPPED") => "该座位尚未关联队伍，请联系现场工作人员。",
        Some("SEAT_OCCUPIED") => "该座位已被占用。\n请核对座位号，或联系现场工作人员。",
        Some(_) => "暂时无法绑定座位，请重试或联系现场工作人员。",
    }
}

fn binding_submission(
    snapshot: &SessionUiSnapshot,
    seat_code: String,
) -> Option<BindingSubmission> {
    if !seat_input_visible(snapshot) || seat_code.is_empty() {
        return None;
    }
    Some(BindingSubmission {
        session: snapshot.session.clone(),
        negotiation_id: snapshot.negotiation_id.clone()?,
        submission_epoch: snapshot.submission_epoch.filter(|epoch| *epoch != 0)?,
        seat_code,
    })
}

/// Installs the sole channel used by UI callbacks to submit Binding input.
///
/// # Errors
///
/// Returns the sender when a channel was already installed.
pub fn set_binding_submission_sender(
    sender: Sender<BindingSubmission>,
) -> Result<(), Sender<BindingSubmission>> {
    BINDING_SUBMISSIONS.set(sender)
}

/// Stores the latest Daemon snapshot and asks the Slint thread to apply it.
pub fn queue(snapshot: SessionUiSnapshot) {
    match PENDING_SNAPSHOT.lock() {
        Ok(mut pending) => *pending = Some(snapshot),
        Err(poisoned) => *poisoned.into_inner() = Some(snapshot),
    }
    let _queue_result = slint::invoke_from_event_loop(|| {
        if let Err(error) = apply_pending() {
            tracing::error!(error = %error, "Session Agent presentation failed");
        }
    });
}

/// Queues independently read historical evidence; it never changes the live snapshot.
pub fn queue_diagnostics(evidence: crate::diagnostics::DiagnosticEvidence) {
    match PENDING_EVIDENCE.lock() {
        Ok(mut pending) => *pending = Some(evidence),
        Err(poisoned) => *poisoned.into_inner() = Some(evidence),
    }
    let _queued = slint::invoke_from_event_loop(|| {
        if apply_pending().is_err() {
            tracing::warn!("Diagnostic presentation unavailable");
        }
    });
}

/// Applies a queued snapshot after the Slint event loop becomes available.
///
/// # Errors
///
/// Returns a platform error when window creation or presentation fails.
pub fn apply_pending() -> Result<(), slint::PlatformError> {
    let evidence = match PENDING_EVIDENCE.lock() {
        Ok(mut pending) => pending.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    let changed = evidence.is_some_and(|evidence| {
        EVIDENCE.with(|current| {
            let mut current = current.borrow_mut();
            if *current == evidence {
                false
            } else {
                *current = evidence;
                true
            }
        })
    });
    let snapshot = match PENDING_SNAPSHOT.lock() {
        Ok(mut pending) => pending.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
    .or_else(|| {
        if !changed {
            return None;
        }
        // Background reports must not redraw or steal focus from Binding/team pages.
        CURRENT_SNAPSHOT.with(|current| {
            current
                .borrow()
                .as_ref()
                .filter(|snapshot| {
                    EVIDENCE.with(|evidence| diagnostics::visible(snapshot, &evidence.borrow()))
                        || WINDOW.with_borrow(|window| {
                            window
                                .as_ref()
                                .is_some_and(SessionWindow::get_diagnostic_visible)
                        })
                })
                .cloned()
        })
    });
    match snapshot {
        Some(snapshot) => apply(&snapshot),
        None => Ok(()),
    }
}

fn load_author_avatar(window: &SessionWindow) {
    let path = std::path::Path::new("/usr/share/natsume/author-avatar.png");
    match slint::Image::load_from_path(path) {
        Ok(image) => {
            if avatar::install(window, &image).is_err() {
                tracing::warn!("Packaged author avatar pixels are unavailable");
            }
        }
        Err(error) => tracing::warn!(%error, "Packaged author avatar is unavailable"),
    }
}

/// Creates the Session Agent window and registers its callbacks.
fn create_window() -> Result<SessionWindow, slint::PlatformError> {
    let window = SessionWindow::new()?;
    load_author_avatar(&window);
    let placeholder = std::path::Path::new("/usr/share/natsume/waiting.png");
    if placeholder.is_file()
        && let Ok(logo) = slint::Image::load_from_path(placeholder)
    {
        window.set_waiting_logo(logo);
    }
    let weak = window.as_weak();
    window
        .window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering)
                && let Some(window) = weak.upgrade()
            {
                record_frame(&window);
            }
        })
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    window
        .window()
        .on_close_requested(|| slint::CloseRequestResponse::KeepWindowShown);
    window.on_announcement_pages_changed({
        let weak = window.as_weak();
        move |_| {
            if let Some(window) = weak.upgrade() {
                rotation::tick(&window);
            }
        }
    });
    window.on_second_box_changed({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                rotation::refit(&window);
            }
        }
    });
    window.on_confirm_seat({
        let weak = window.as_weak();
        move |seat_code| {
            let Some(window) = weak.upgrade() else {
                tracing::warn!(
                    reason = "session_window_gone",
                    "seat confirmation raced window teardown"
                );
                return;
            };
            if window.get_diagnostic_visible() {
                return;
            }
            let submission = CURRENT_SNAPSHOT.with(|current| {
                current
                    .borrow()
                    .as_ref()
                    .and_then(|snapshot| binding_submission(snapshot, seat_code.to_string()))
            });
            let Some(submission) = submission else {
                tracing::warn!("Binding confirmation has no current intent");
                return;
            };
            let Some(sender) = BINDING_SUBMISSIONS.get() else {
                tracing::warn!("Binding submission channel is unavailable");
                return;
            };
            if sender.try_send(submission).is_err() {
                tracing::warn!("Binding submission is already pending or unavailable");
                return;
            }
            window.set_seat_code(String::new().into());
        }
    });
    WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone_strong()));
    Ok(window)
}

/// Applies one typed Daemon snapshot to the lazily created Session Agent window.
///
/// Must be called on the Slint event-loop thread: the window handle lives in a
/// thread-local slot and Slint window operations are not thread-safe.
///
/// # Errors
///
/// Returns a platform error when window creation, visibility, or presentation fails.
pub fn apply(snapshot: &SessionUiSnapshot) -> Result<(), slint::PlatformError> {
    VIEW_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
    let previous = CURRENT_SNAPSHOT.replace(Some(snapshot.clone()));
    PRESENTED.send_replace(None);
    let existing =
        WINDOW.with_borrow(|slot| slot.as_ref().map(slint::ComponentHandle::clone_strong));

    let window = if let Some(window) = existing {
        window
    } else {
        create_window()?
    };

    apply_team(&window, snapshot, previous.as_ref());
    window.set_offline(snapshot.offline);
    let (title, subtitle, message) = snapshot_text(snapshot);
    window.set_waiting_visible(snapshot.screen == SessionScreenKind::Waiting);
    if !window.window().is_fullscreen() {
        window.window().set_fullscreen(true);
    }
    window.set_binding_pending(snapshot.screen == SessionScreenKind::BindingPending);
    window
        .set_binding_error_text(binding_error_text(snapshot.binding_error_code.as_deref()).into());
    window.set_subtitle_text(subtitle.into());
    window.set_title_text(title.into());
    window.set_message_text(message.into());
    let diagnostic = EVIDENCE.with(|evidence| diagnostics::visible(snapshot, &evidence.borrow()));
    window.set_diagnostic_visible(diagnostic);
    let announcement = announcement_view(snapshot, diagnostic);
    let announcement_visible = announcement.visible;
    let announcement_changed = current_announcement(&window) != announcement;
    apply_announcement(&window, announcement);
    window.set_seat_input_visible(seat_input_visible(snapshot) && !diagnostic);
    // Revoke the old frame immediately, including view changes within one UI revision.
    publish_frame(frame_geometry(&window).map(|mut frame| {
        frame.first_frame_presented = false;
        frame.fullscreen_width = 0;
        frame.fullscreen_height = 0;
        frame
    }));
    if diagnostic {
        EVIDENCE.with(|evidence| diagnostics::apply(&window, snapshot, &evidence.borrow()));
    }
    if !window.window().is_visible() {
        window.show()?;
    }
    rotation::apply(
        &window,
        snapshot,
        diagnostic,
        announcement_visible,
        announcement_changed,
    );
    window.window().request_redraw();
    Ok(())
}

fn same_logo(previous: &SessionUiSnapshot, snapshot: &SessionUiSnapshot) -> bool {
    // The daemon names each image by its content digest.
    previous.session == snapshot.session
        && previous.team == snapshot.team
        && previous.logo_path == snapshot.logo_path
}

fn apply_team(
    window: &SessionWindow,
    snapshot: &SessionUiSnapshot,
    previous: Option<&SessionUiSnapshot>,
) {
    window.set_team_visible(snapshot.team.is_some());
    if let Some(team) = &snapshot.team {
        let (school, school_secondary) = display_names(&team.school_name_zh, &team.school_name_en);
        let (name, name_secondary) = display_names(&team.team_name_zh, &team.team_name_en);
        window.set_school_primary(school.into());
        window.set_school_secondary(school_secondary.into());
        window.set_long_seat(team.seat_code.chars().count() > 12);
        window.set_team_primary(name.into());
        window.set_team_secondary(name_secondary.into());
        window.set_assigned_seat(team.seat_code.as_str().into());
        if let Some(path) = &snapshot.logo_path {
            let custom = SAVED_DEFAULT_LOGO.with_borrow(Option::is_some);
            if custom && previous.is_some_and(|old| same_logo(old, snapshot)) {
                return;
            }
            match slint::Image::load_from_path(std::path::Path::new(path)) {
                Ok(image) => {
                    let default = (!custom).then(|| window.get_school_logo());
                    if school_logo::install(window, &image).is_ok() {
                        if let Some(default) = default {
                            SAVED_DEFAULT_LOGO.set(Some(default));
                        }
                        return;
                    }
                    tracing::warn!("School logo pixels unavailable; displaying default icon");
                }
                Err(error) => {
                    tracing::warn!(%error, "School logo unavailable; displaying default icon");
                }
            }
        }
    }
    if let Some(default) = SAVED_DEFAULT_LOGO.take() {
        school_logo::reset(window, default);
    }
}

fn display_names<'a>(primary: &'a str, secondary: &'a str) -> (&'a str, &'a str) {
    if primary.is_empty() {
        (secondary, "")
    } else {
        (primary, secondary)
    }
}

#[cfg(test)]
mod tests {
    use natsume_workstation_ipc::{GraphicalSession, SessionScreenKind, SessionUiSnapshot};

    use super::{
        AnnouncementView, announcement_view, binding_error_text, binding_submission,
        seat_input_visible, snapshot_text,
    };

    fn snapshot(screen: SessionScreenKind) -> SessionUiSnapshot {
        SessionUiSnapshot {
            agent_lease_id: String::new(),
            session: GraphicalSession {
                logind_session_id: "test-session".to_owned(),
                boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
            },
            ui_revision: 1,
            screen,
            team: None,
            announcement: None,
            rotation: natsume_workstation_ipc::WaitingRotation::default(),
            logo_path: None,
            offline: false,
            binding_error_code: None,
            negotiation_id: None,
            submission_epoch: None,
        }
    }

    fn announced(screen: SessionScreenKind) -> SessionUiSnapshot {
        let mut value = snapshot(screen);
        value.announcement = Some(natsume_workstation_ipc::WaitingAnnouncement {
            incidents: Vec::new(),
            contest_name: "Contest".into(),
            announcement_zh: "公告".into(),
            announcement_en: "Notice".into(),
        });
        value
    }

    #[test]
    fn announcement_is_shown_only_on_online_waiting_without_diagnostics() {
        let waiting = announced(SessionScreenKind::Waiting);
        let shown = announcement_view(&waiting, false);
        assert!(shown.visible);
        assert_eq!(shown.contest_name, "Contest");
        assert_eq!(shown.announcement_zh, "公告");
        assert_eq!(shown.announcement_en, "Notice");
        assert_eq!(
            announcement_view(&waiting, true),
            AnnouncementView::default()
        );
        assert_eq!(
            announcement_view(&snapshot(SessionScreenKind::Waiting), false),
            AnnouncementView::default()
        );
    }

    fn with_incident(mut value: SessionUiSnapshot, status: &str) -> SessionUiSnapshot {
        if let Some(announcement) = &mut value.announcement {
            announcement
                .incidents
                .push(natsume_workstation_ipc::StatusIncident {
                    incident_id: "incident".into(),
                    title: "Judging delay".into(),
                    updates: vec![natsume_workstation_ipc::StatusUpdate {
                        revision: 2,
                        status: status.into(),
                        message: "Queue is recovering.".into(),
                        created_at_unix_ms: 1,
                    }],
                });
        }
        value
    }

    #[test]
    fn incidents_replace_the_bilingual_text_and_keep_the_contest_name() {
        let value = with_incident(announced(SessionScreenKind::Waiting), "identified");
        let shown = announcement_view(&value, false);
        assert!(shown.visible);
        assert_eq!(shown.contest_name, "Contest");
        assert_eq!(shown.announcement_zh, "");
        assert_eq!(shown.announcement_en, "");
        assert_eq!(
            shown.incidents,
            [super::incident::IncidentBlock {
                heading: "Issue Identified · Judging delay".into(),
                message: "Queue is recovering.".into(),
            }]
        );
    }

    #[test]
    fn incidents_never_show_offline_in_diagnostics_off_waiting_or_without_announcement() {
        let mut offline = with_incident(announced(SessionScreenKind::Waiting), "resolved");
        offline.offline = true;
        assert_eq!(
            announcement_view(&offline, false),
            AnnouncementView::default()
        );
        let online = with_incident(announced(SessionScreenKind::Waiting), "resolved");
        assert_eq!(
            announcement_view(&online, true),
            AnnouncementView::default()
        );
        let mut binding = with_incident(announced(SessionScreenKind::BindingPrompt), "resolved");
        binding.negotiation_id = Some("negotiation".into());
        assert_eq!(
            announcement_view(&binding, false),
            AnnouncementView::default()
        );
        let mut bare = with_incident(announced(SessionScreenKind::Waiting), "resolved");
        bare.announcement = None;
        assert_eq!(announcement_view(&bare, false), AnnouncementView::default());
    }

    #[test]
    fn an_expired_incident_list_restores_the_original_announcement() {
        let value = announced(SessionScreenKind::Waiting);
        let shown = announcement_view(&value, false);
        assert_eq!(shown.announcement_zh, "公告");
        assert_eq!(shown.announcement_en, "Notice");
    }

    #[test]
    fn announcement_never_covers_binding_input_and_keeps_seat_focus_state() {
        for screen in [
            SessionScreenKind::BindingPrompt,
            SessionScreenKind::BindingPending,
        ] {
            let mut value = announced(screen);
            value.negotiation_id = Some("negotiation".into());
            value.submission_epoch = Some(1);
            assert_eq!(
                announcement_view(&value, false),
                AnnouncementView::default()
            );
            // The seat input state does not depend on the announcement.
            let mut without = value.clone();
            without.announcement = None;
            assert_eq!(seat_input_visible(&value), seat_input_visible(&without));
        }
    }

    #[test]
    fn offline_hides_a_stale_announcement() {
        let mut value = announced(SessionScreenKind::Waiting);
        value.offline = true;
        assert_eq!(
            announcement_view(&value, false),
            AnnouncementView::default()
        );
    }

    #[test]
    fn identical_announcements_produce_equal_views_and_new_ones_differ() {
        let first = announcement_view(&announced(SessionScreenKind::Waiting), false);
        let mut next = announced(SessionScreenKind::Waiting);
        next.ui_revision += 1;
        // Equal views make `apply_announcement` skip every property write; window
        // show and fullscreen stay guarded by the existing visibility checks.
        assert_eq!(announcement_view(&next, false), first);
        if let Some(announcement) = &mut next.announcement {
            announcement.announcement_en.push('!');
        }
        assert_ne!(announcement_view(&next, false), first);
    }

    #[test]
    fn logo_reuse_requires_matching_session_team_and_content() {
        let mut previous = snapshot(SessionScreenKind::Waiting);
        previous.team = Some(natsume_workstation_ipc::WaitingTeam {
            binding_id: "binding".into(),
            account_id: "team".into(),
            organization_id: "school".into(),
            seat_code: "B-12".into(),
            team_name_zh: String::new(),
            team_name_en: "Stars".into(),
            school_name_zh: String::new(),
            school_name_en: "University".into(),
        });
        previous.logo_path = Some("image.png".into());
        let mut next = previous.clone();
        next.offline = true;
        next.ui_revision += 1;
        assert!(super::same_logo(&previous, &next));
        next.logo_path = Some("updated.png".into());
        assert!(!super::same_logo(&previous, &next));
        next.logo_path.clone_from(&previous.logo_path);
        next.session.logind_session_id.push('2');
        assert!(!super::same_logo(&previous, &next));
        next.session.clone_from(&previous.session);
        if let Some(team) = &mut next.team {
            team.binding_id.push('2');
        }
        assert!(!super::same_logo(&previous, &next));
        next.team = None;
        assert!(!super::same_logo(&previous, &next));
    }

    #[test]
    fn offline_prompts_are_never_actionable_and_single_language_is_not_duplicated() {
        let mut prompt = snapshot(SessionScreenKind::BindingPrompt);
        prompt.negotiation_id = Some("negotiation".into());
        prompt.submission_epoch = Some(1);
        prompt.offline = true;
        assert!(!seat_input_visible(&prompt));
        assert!(binding_submission(&prompt, "A-01".into()).is_none());
        assert_eq!(super::display_names("", "Team"), ("Team", ""));
        assert_eq!(super::display_names("队伍", "Team"), ("队伍", "Team"));
    }

    #[test]
    fn binding_copy_names_the_seat_and_errors_do_not_expose_protocol_codes() {
        let (title, subtitle, message) = snapshot_text(&snapshot(SessionScreenKind::BindingPrompt));
        assert_eq!(title, "绑定座位");
        assert_eq!(subtitle, "Bind your seat");
        assert!(!message.contains("工位"));
        let (title, subtitle, _) = snapshot_text(&snapshot(SessionScreenKind::BindingPending));
        assert_eq!(title, "正在绑定座位");
        assert_eq!(subtitle, "Binding your seat");
        for code in [
            "SEAT_NOT_FOUND",
            "SEAT_UNMAPPED",
            "SEAT_OCCUPIED",
            "FUTURE_ERROR",
        ] {
            let text = binding_error_text(Some(code));
            assert_ne!(text, "");
            assert!(!text.contains(code));
            assert!(!text.contains("工位"));
        }
        assert_eq!(binding_error_text(None), "");
    }

    #[test]
    fn seat_code_is_visible_only_for_a_complete_binding_intent() {
        let mut prompt = snapshot(SessionScreenKind::BindingPrompt);
        prompt.negotiation_id = Some("019c1234-5678-7abc-8def-0123456789ab".to_owned());
        prompt.submission_epoch = Some(1);
        assert!(seat_input_visible(&prompt));
        assert!(!seat_input_visible(&snapshot(
            SessionScreenKind::BindingPrompt
        )));
        prompt.screen = SessionScreenKind::BindingPending;
        assert!(!seat_input_visible(&prompt));
    }

    #[test]
    fn native_readiness_requires_geometry_not_diagnostic_report_status() {
        let snapshot = snapshot(SessionScreenKind::Waiting);
        let size = slint::PhysicalSize::new(1920, 1080);
        let ready = super::presentation(&snapshot, size, true);
        assert!(ready.first_frame_presented);
        assert_eq!(
            (ready.fullscreen_width, ready.fullscreen_height),
            (1920, 1080)
        );
        let invalid = super::presentation(&snapshot, size, false);
        assert!(!invalid.first_frame_presented);
        assert_eq!(
            (invalid.fullscreen_width, invalid.fullscreen_height),
            (0, 0)
        );
        assert!(
            !super::presentation(&snapshot, slint::PhysicalSize::new(0, 1080), true)
                .first_frame_presented
        );
    }

    #[test]
    fn binding_confirmation_echoes_the_current_intent_generation() {
        let mut prompt = snapshot(SessionScreenKind::BindingPrompt);
        prompt.negotiation_id = Some("019c1234-5678-7abc-8def-0123456789ab".to_owned());
        prompt.submission_epoch = Some(3);

        assert!(binding_submission(&prompt, String::new()).is_none());
        let submission = binding_submission(&prompt, "A-01".to_owned())
            .unwrap_or_else(|| panic!("complete Binding intent must submit"));
        assert_eq!(submission.session, prompt.session);
        assert_eq!(
            submission.negotiation_id,
            "019c1234-5678-7abc-8def-0123456789ab"
        );
        assert_eq!(submission.submission_epoch, 3);
        assert_eq!(submission.seat_code, "A-01");
    }
}
