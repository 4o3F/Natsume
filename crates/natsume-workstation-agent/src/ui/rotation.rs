//! Waiting team-photo rotation and shared-clock announcement paging.
//!
//! The Daemon supplies `WaitingRotation`; every phase, opacity and page number comes from
//! its methods, evaluated against one `now_ms` per tick. This module only decides which
//! second-page content exists, when decoded images may replace the shown ones, and when
//! the UI thread must wake next. Images are decoded off the UI thread; a request id
//! fences late results.

use std::{cell::RefCell, path::Path, time::Duration};

use natsume_workstation_ipc::{
    GraphicalSession, SessionScreenKind, SessionUiSnapshot, WaitingRotation, WaitingTeam,
};
use snafu::{ResultExt as _, Snafu};

use super::SessionWindow;

/// Frame pacing while a cross-fade is running.
const FRAME: Duration = Duration::from_millis(16);

/// Share of the second-page box height used by a fallback school logo (the rest holds the
/// school name). Mirrors the Slint layout.
const LOGO_SHARE_PERCENT: u32 = 60;

/// Rotation applies to a bound, online or offline Waiting page without diagnostics.
pub(super) fn active(snapshot: &SessionUiSnapshot, diagnostic: bool) -> bool {
    snapshot.rotation.enabled
        && snapshot.screen == SessionScreenKind::Waiting
        && snapshot.team.is_some()
        && !diagnostic
}

/// The team and session a set of rotation images belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Identity {
    session: GraphicalSession,
    team: WaitingTeam,
}

/// Images wanted for the current identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Wanted {
    identity: Identity,
    ui_revision: u64,
    /// Ready local team photo; revoked when `None`.
    photo: Option<String>,
    /// Real school logo only; the generic placeholder never rotates.
    logo: Option<String>,
}

impl Wanted {
    pub(super) fn new(snapshot: &SessionUiSnapshot, team: &WaitingTeam) -> Self {
        Self {
            identity: Identity {
                session: snapshot.session.clone(),
                team: team.clone(),
            },
            ui_revision: snapshot.ui_revision,
            photo: snapshot.rotation.photo_path.clone(),
            logo: snapshot.logo_path.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Photo,
    Logo,
}

/// What the second page currently shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SecondPage {
    Photo,
    Logo,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    path: String,
    fit: (u32, u32),
}

/// One decode the UI thread must start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Request {
    kind: Kind,
    id: u64,
    key: Key,
}

enum Staged<I> {
    Ready(I),
    Failed,
}

/// One image slot: the image on screen, plus a newer one waiting to replace it.
struct Slot<I> {
    /// Revocation drops the selection but cannot stop a running decoder.
    running: Option<u64>,
    pending: Option<Request>,
    key: Option<Key>,
    attempted_revision: u64,
    failed: bool,
    shown: Option<I>,
    staged: Option<Staged<I>>,
}

impl<I> Default for Slot<I> {
    fn default() -> Self {
        Self {
            running: None,
            pending: None,
            key: None,
            attempted_revision: 0,
            failed: false,
            shown: None,
            staged: None,
        }
    }
}

impl<I> Slot<I> {
    fn revoke(&mut self) {
        *self = Self {
            running: self.running,
            ..Self::default()
        };
    }

    fn start_pending(&mut self, revision: u64) -> Option<Request> {
        if self.running.is_some() {
            return None;
        }
        let request = self.pending.take()?;
        self.running = Some(request.id);
        self.attempted_revision = revision;
        Some(request)
    }

    fn want(
        &mut self,
        kind: Kind,
        path: Option<&str>,
        fit: Option<(u32, u32)>,
        revision: u64,
        last_id: &mut u64,
    ) -> Option<Request> {
        let Some(path) = path else {
            self.revoke();
            return None;
        };
        let key = Key {
            path: path.to_owned(),
            fit: fit?,
        };
        if self.key.as_ref() != Some(&key) || (self.failed && revision != self.attempted_revision) {
            *last_id += 1;
            self.failed = false;
            self.staged = None;
            self.key = Some(key.clone());
            self.pending = Some(Request {
                kind,
                id: *last_id,
                key,
            });
        }
        self.start_pending(revision)
    }

    fn adopt(&mut self) -> bool {
        match self.staged.take() {
            Some(Staged::Ready(image)) => {
                self.shown = Some(image);
                true
            }
            Some(Staged::Failed) => self.shown.take().is_some(),
            None => false,
        }
    }
}

/// Which images exist and which are on screen. Independent of Slint for testing.
pub(super) struct Model<I> {
    identity: Option<Identity>,
    photo: Slot<I>,
    logo: Slot<I>,
    last_id: u64,
    /// Whether the second page has been visible for this identity. Until then a new
    /// image is adopted directly (first start, foreground restore).
    presented: bool,
    dirty: bool,
    /// The page kind last handed to the window by `take_dirty`. A page change that no
    /// slot adoption flagged (a pending photo failing or being revoked) still reports.
    reported: SecondPage,
}

impl<I> Model<I> {
    pub(super) fn new() -> Self {
        Self {
            identity: None,
            photo: Slot::default(),
            logo: Slot::default(),
            last_id: 0,
            presented: false,
            dirty: false,
            reported: SecondPage::None,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.identity.is_some()
    }

    fn reset(&mut self) {
        self.identity = None;
        self.photo.revoke();
        self.logo.revoke();
        self.presented = false;
        self.dirty = true;
    }

    /// Synchronizes with the wanted images. `fit` is the physical left-body box, unknown
    /// until the window has a size. Returns the decodes to start.
    pub(super) fn update(
        &mut self,
        wanted: Option<&Wanted>,
        fit: Option<(u32, u32)>,
    ) -> Vec<Request> {
        let Some(wanted) = wanted else {
            if self.identity.is_some() {
                self.reset();
            }
            return Vec::new();
        };
        if self.identity.as_ref() != Some(&wanted.identity) {
            self.reset();
            self.identity = Some(wanted.identity.clone());
        }
        let logo_fit = fit.map(|(width, height)| (width, height * LOGO_SHARE_PERCENT / 100));
        let before = (self.photo.shown.is_some(), self.logo.shown.is_some());
        let requests = [
            self.photo.want(
                Kind::Photo,
                wanted.photo.as_deref(),
                fit,
                wanted.ui_revision,
                &mut self.last_id,
            ),
            self.logo.want(
                Kind::Logo,
                wanted.logo.as_deref(),
                logo_fit,
                wanted.ui_revision,
                &mut self.last_id,
            ),
        ];
        if before != (self.photo.shown.is_some(), self.logo.shown.is_some()) {
            self.dirty = true;
        }
        requests.into_iter().flatten().collect()
    }

    /// Records a decode result; late results of revoked or superseded requests are dropped.
    pub(super) fn arrived(&mut self, kind: Kind, id: u64, image: Option<I>) -> bool {
        let slot = match kind {
            Kind::Photo => &mut self.photo,
            Kind::Logo => &mut self.logo,
        };
        if slot.running != Some(id) {
            return false;
        }
        slot.running = None;
        if slot.key.is_none() || slot.pending.is_some() {
            return false;
        }
        slot.failed = image.is_none();
        slot.staged = Some(image.map_or(Staged::Failed, Staged::Ready));
        true
    }

    pub(super) fn page(&self) -> SecondPage {
        if self.photo.shown.is_some() {
            SecondPage::Photo
        } else if self.photo.key.is_some()
            && (self.photo.running.is_some() || self.photo.pending.is_some())
            && !self.presented
        {
            // A photo is being prepared for a second page not yet shown: wait for it
            // instead of flashing the fallback logo first.
            SecondPage::None
        } else if self.logo.shown.is_some() {
            SecondPage::Logo
        } else {
            SecondPage::None
        }
    }

    /// Adopts staged images while the second page is invisible, or before it was ever
    /// shown for this identity, so nothing changes mid-display.
    pub(super) fn settle(&mut self, second_opacity: f32) {
        let visible = self.page() != SecondPage::None && second_opacity > 0.0;
        if !visible || !self.presented {
            let changed = self.photo.adopt() | self.logo.adopt();
            self.dirty |= changed;
        }
        if self.page() != SecondPage::None && second_opacity > 0.0 {
            self.presented = true;
        }
    }

    pub(super) fn take_dirty(&mut self) -> bool {
        let page = self.page();
        let changed = page != self.reported;
        self.reported = page;
        std::mem::take(&mut self.dirty) | changed
    }

    fn photo(&self) -> Option<&I> {
        self.photo.shown.as_ref()
    }

    fn logo(&self) -> Option<&I> {
        self.logo.shown.as_ref()
    }
}

/// Next UI wake: the sooner of the next fade frame/start and the next announcement page.
/// `None` means nothing is scheduled, so a static page runs no timer at all.
pub(super) fn next_wake(
    rotation: &WaitingRotation,
    now_ms: i64,
    rotating: bool,
    pages: usize,
) -> Option<Duration> {
    let fade = rotating.then(|| match rotation.next_transition_ms(now_ms) {
        0 => FRAME,
        wait => Duration::from_millis(wait),
    });
    let paging = (pages > 1).then(|| Duration::from_millis(rotation.next_page_ms(now_ms)));
    fade.into_iter().chain(paging).min()
}

/// Daemons that publish no epoch (rotation disabled) leave 0; the page then restarts from
/// the moment this window first saw the announcement, as before.
fn with_local_epoch(rotation: &WaitingRotation, local_epoch: i64) -> WaitingRotation {
    if rotation.announcement_epoch_ms == 0 {
        WaitingRotation {
            announcement_epoch_ms: local_epoch,
            ..rotation.clone()
        }
    } else {
        rotation.clone()
    }
}

/// Largest size fitting `bounds` with the same aspect ratio, never upscaled.
fn fit_size(source: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (width, height) = (u64::from(source.0.max(1)), u64::from(source.1.max(1)));
    let (box_width, box_height) = (u64::from(bounds.0.max(1)), u64::from(bounds.1.max(1)));
    if width <= box_width && height <= box_height {
        return (source.0.max(1), source.1.max(1));
    }
    let (new_width, new_height) = if width * box_height > height * box_width {
        (box_width, (height * box_width).div_ceil(width).max(1))
    } else {
        ((width * box_height).div_ceil(height).max(1), box_height)
    };
    (
        u32::try_from(new_width).unwrap_or(bounds.0),
        u32::try_from(new_height).unwrap_or(bounds.1),
    )
}

#[derive(Debug, Snafu)]
enum DecodeError {
    #[snafu(display("rotation image cannot be decoded"))]
    Decode { source: image::ImageError },
}

fn decode(
    kind: Kind,
    path: &Path,
    fit: (u32, u32),
) -> Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, DecodeError> {
    let source = image::open(path).context(DecodeSnafu)?.into_rgba8();
    let size = fit_size(source.dimensions(), fit);
    let pixels = if size == source.dimensions() {
        source
    } else if kind == Kind::Logo {
        super::school_logo::resample(&source, size)
    } else {
        image::imageops::resize(
            &source,
            size.0,
            size.1,
            image::imageops::FilterType::Lanczos3,
        )
    };
    Ok(slint::SharedPixelBuffer::clone_from_slice(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
    ))
}

struct State {
    model: Model<slint::Image>,
    wanted: Option<Wanted>,
    /// Rotation of the current snapshot with the announcement epoch resolved.
    rotation: WaitingRotation,
    announcement_visible: bool,
    local_epoch: Option<i64>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        model: Model::new(),
        wanted: None,
        rotation: WaitingRotation::default(),
        announcement_visible: false,
        local_epoch: None,
    });
    static WAKE: slint::Timer = slint::Timer::default();
}

fn box_size(window: &SessionWindow) -> Option<(u32, u32)> {
    let width = u32::try_from(window.get_second_box_width()).ok()?;
    let height = u32::try_from(window.get_second_box_height()).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Applies a snapshot: refreshes the wanted images and the shared-clock state, then ticks.
pub(super) fn apply(
    window: &SessionWindow,
    snapshot: &SessionUiSnapshot,
    diagnostic: bool,
    announcement_visible: bool,
    announcement_changed: bool,
) {
    let wanted = if active(snapshot, diagnostic) {
        snapshot
            .team
            .as_ref()
            .map(|team| Wanted::new(snapshot, team))
    } else {
        None
    };
    let requests = STATE.with_borrow_mut(|state| {
        let now = snapshot.rotation.now_ms();
        if announcement_changed || state.local_epoch.is_none() {
            state.local_epoch = Some(now);
        }
        state.rotation = with_local_epoch(&snapshot.rotation, state.local_epoch.unwrap_or(now));
        state.announcement_visible = announcement_visible;
        let requests = state.model.update(wanted.as_ref(), box_size(window));
        state.wanted = wanted;
        requests
    });
    start_decodes(requests);
    tick(window);
}

/// Dispatch the latest selection when the box changes or a decoder becomes idle.
pub(super) fn refit(window: &SessionWindow) {
    let requests =
        STATE.with_borrow_mut(|state| state.model.update(state.wanted.as_ref(), box_size(window)));
    start_decodes(requests);
    tick(window);
}

fn start_decodes(requests: Vec<Request>) {
    for request in requests {
        let Request { kind, id, key } = request;
        let spawned = std::thread::Builder::new()
            .name("rotation-decode".into())
            .spawn(move || {
                let result = decode(kind, Path::new(&key.path), key.fit);
                let _queued = slint::invoke_from_event_loop(move || arrived(kind, id, result));
            });
        if spawned.is_err() {
            tracing::warn!(?kind, "Rotation image decoder thread unavailable");
            // Hand the failure back so the slot is not left pending forever.
            let _matched = STATE.with_borrow_mut(|state| state.model.arrived(kind, id, None));
        }
    }
}

fn arrived(
    kind: Kind,
    id: u64,
    result: Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, DecodeError>,
) {
    let image = match result {
        Ok(buffer) => Some(slint::Image::from_rgba8(buffer)),
        Err(error) => {
            tracing::warn!(error = %error, ?kind, "Rotation image unavailable");
            None
        }
    };
    let _matched = STATE.with_borrow_mut(|state| state.model.arrived(kind, id, image));
    super::WINDOW.with_borrow(|window| {
        if let Some(window) = window {
            refit(window);
        }
    });
}

/// Evaluates the current phase from one clock reading, updates the window, and arms the
/// single next wake.
pub(super) fn tick(window: &SessionWindow) {
    let wake = STATE.with_borrow_mut(|state| {
        let now = state.rotation.now_ms();
        let pages = if state.announcement_visible {
            usize::try_from(window.get_announcement_pages()).unwrap_or(0)
        } else {
            0
        };
        let page = if pages > 1 {
            i32::try_from(state.rotation.announcement_page(now, pages)).unwrap_or(0)
        } else {
            0
        };
        if window.get_announcement_page() != page {
            window.set_announcement_page(page);
        }
        let opacity = if state.model.is_active() {
            state.rotation.photo_opacity(now)
        } else {
            0.0
        };
        state.model.settle(opacity);
        if state.model.take_dirty() {
            window.set_rotation_photo(state.model.photo().cloned().unwrap_or_default());
            window.set_rotation_logo(state.model.logo().cloned().unwrap_or_default());
            window.set_second_kind(match state.model.page() {
                SecondPage::None => 0,
                SecondPage::Photo => 1,
                SecondPage::Logo => 2,
            });
        }
        let has_second = state.model.page() != SecondPage::None;
        let shown = if has_second { opacity } else { 0.0 };
        if window.get_second_opacity().to_bits() != shown.to_bits() {
            window.set_second_opacity(shown);
        }
        next_wake(&state.rotation, now, has_second, pages)
    });
    WAKE.with(|timer| match wake {
        Some(delay) => {
            let weak = slint::ComponentHandle::as_weak(window);
            timer.start(slint::TimerMode::SingleShot, delay, move || {
                if let Some(window) = weak.upgrade() {
                    tick(&window);
                }
            });
        }
        None => timer.stop(),
    });
}

#[cfg(test)]
mod tests {
    use natsume_workstation_ipc::{
        GraphicalSession, SessionScreenKind, SessionUiSnapshot, WaitingRotation, WaitingTeam,
    };

    use super::{
        Identity, Kind, Model, SecondPage, Wanted, active, decode, fit_size, next_wake,
        with_local_epoch,
    };

    fn identity(team: &str) -> Identity {
        Identity {
            session: GraphicalSession {
                logind_session_id: "session".into(),
                boot_id: "boot".into(),
            },
            team: WaitingTeam {
                binding_id: "binding".into(),
                account_id: team.into(),
                seat_code: "A-1".into(),
                organization_id: "school".into(),
                team_name_zh: String::new(),
                team_name_en: "Team".into(),
                school_name_zh: String::new(),
                school_name_en: "School".into(),
            },
        }
    }

    fn wanted(team: &str, photo: Option<&str>, logo: Option<&str>) -> Wanted {
        Wanted {
            identity: identity(team),
            ui_revision: 1,
            photo: photo.map(str::to_owned),
            logo: logo.map(str::to_owned),
        }
    }

    const FIT: Option<(u32, u32)> = Some((1000, 600));

    /// Starts the decodes for `wanted` and completes them with the given pixels.
    fn load(
        model: &mut Model<&'static str>,
        wanted: &Wanted,
        photo: Option<&'static str>,
        logo: Option<&'static str>,
    ) {
        for request in model.update(Some(wanted), FIT) {
            let image = match request.kind {
                Kind::Photo => photo,
                Kind::Logo => logo,
            };
            assert!(model.arrived(request.kind, request.id, image));
        }
    }

    #[test]
    fn second_page_prefers_photo_then_real_logo_then_nothing() {
        let mut model = Model::new();
        let both = wanted("a", Some("p.png"), Some("l.png"));
        load(&mut model, &both, Some("photo"), Some("logo"));
        model.settle(0.0);
        assert_eq!(model.page(), SecondPage::Photo);

        let mut model = Model::new();
        load(&mut model, &both, None, Some("logo"));
        model.settle(0.0);
        assert_eq!(
            model.page(),
            SecondPage::Logo,
            "failed photo falls back to logo"
        );

        let mut model = Model::new();
        load(&mut model, &both, None, None);
        model.settle(0.0);
        assert_eq!(
            model.page(),
            SecondPage::None,
            "both failed stays on identity"
        );

        // Placeholder-only: no logo path is ever wanted, so no second page exists.
        let mut model = Model::<&str>::new();
        assert_eq!(model.update(Some(&wanted("a", None, None)), FIT).len(), 0);
        model.settle(0.0);
        assert_eq!(model.page(), SecondPage::None);
    }

    #[test]
    fn a_replacement_photo_is_adopted_only_when_the_second_page_is_hidden() {
        let mut model = Model::new();
        load(
            &mut model,
            &wanted("a", Some("1.png"), None),
            Some("one"),
            None,
        );
        model.settle(1.0);
        assert_eq!(model.photo(), Some(&"one"));
        assert!(model.presented);

        load(
            &mut model,
            &wanted("a", Some("2.png"), None),
            Some("two"),
            None,
        );
        model.settle(1.0);
        model.settle(0.4);
        assert_eq!(
            model.photo(),
            Some(&"one"),
            "no jump mid-display or mid-fade"
        );
        model.settle(0.0);
        assert_eq!(model.photo(), Some(&"two"), "adopted before the next entry");
    }

    #[test]
    fn a_photo_in_preparation_is_not_preempted_by_the_logo_on_first_display() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), Some("l.png"));
        let requests = model.update(Some(&value), FIT);
        let logo = requests.iter().find(|request| request.kind == Kind::Logo);
        let photo = requests.iter().find(|request| request.kind == Kind::Photo);
        let (Some(logo), Some(photo)) = (logo, photo) else {
            panic!("both images must be requested");
        };
        assert!(model.arrived(Kind::Logo, logo.id, Some("logo")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::None);
        assert!(!model.presented);
        assert!(model.arrived(Kind::Photo, photo.id, Some("photo")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Photo);
    }

    #[test]
    fn a_photo_whose_decoder_cannot_start_falls_back_to_the_logo() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), Some("l.png"));
        let requests = model.update(Some(&value), FIT);
        let logo = requests.iter().find(|request| request.kind == Kind::Logo);
        let photo = requests.iter().find(|request| request.kind == Kind::Photo);
        let (Some(logo), Some(photo)) = (logo, photo) else {
            panic!("both images must be requested");
        };
        assert!(model.arrived(Kind::Logo, logo.id, Some("logo")));
        assert!(model.arrived(Kind::Photo, photo.id, None));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Logo);
        assert!(!model.arrived(Kind::Photo, photo.id, Some("late")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Logo);
    }

    #[test]
    fn a_photo_failing_after_the_logo_switches_the_window_to_the_logo() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), Some("l.png"));
        let requests = model.update(Some(&value), FIT);
        let logo = requests.iter().find(|request| request.kind == Kind::Logo);
        let photo = requests.iter().find(|request| request.kind == Kind::Photo);
        let (Some(logo), Some(photo)) = (logo, photo) else {
            panic!("both images must be requested");
        };
        model.settle(1.0);
        model.take_dirty();
        assert!(model.arrived(Kind::Logo, logo.id, Some("logo")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::None);
        model.take_dirty();
        assert!(model.arrived(Kind::Photo, photo.id, None));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Logo);
        assert!(model.take_dirty());
        assert!(!model.take_dirty());
    }

    #[test]
    fn a_photo_revoked_while_pending_switches_to_the_logo_and_ignores_the_late_result() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), Some("l.png"));
        let requests = model.update(Some(&value), FIT);
        let logo = requests.iter().find(|request| request.kind == Kind::Logo);
        let photo = requests.iter().find(|request| request.kind == Kind::Photo);
        let (Some(logo), Some(photo)) = (logo, photo) else {
            panic!("both images must be requested");
        };
        model.settle(1.0);
        model.take_dirty();
        assert!(model.arrived(Kind::Logo, logo.id, Some("logo")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::None);
        model.take_dirty();
        model.update(Some(&wanted("a", None, Some("l.png"))), FIT);
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Logo);
        assert!(model.take_dirty());
        assert!(!model.arrived(Kind::Photo, photo.id, Some("late")));
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Logo);
        assert!(!model.take_dirty());
    }

    #[test]
    fn first_images_follow_the_current_phase_directly() {
        let mut model = Model::new();
        load(
            &mut model,
            &wanted("a", Some("1.png"), None),
            Some("one"),
            None,
        );
        model.settle(1.0);
        assert_eq!(model.page(), SecondPage::Photo);
    }

    #[test]
    fn revoke_drops_shown_and_staged_images_and_ignores_late_results() {
        let mut model = Model::new();
        let with_photo = wanted("a", Some("1.png"), None);
        load(&mut model, &with_photo, Some("one"), None);
        model.settle(1.0);
        let pending = model.update(Some(&wanted("a", Some("2.png"), None)), FIT);
        model.update(Some(&wanted("a", None, None)), FIT);
        assert_eq!(model.page(), SecondPage::None);
        for request in pending {
            assert!(!model.arrived(request.kind, request.id, Some("late")));
        }
        model.settle(0.0);
        assert_eq!(model.page(), SecondPage::None);
    }

    #[test]
    fn team_change_unbind_and_disable_cancel_everything() {
        let mut model = Model::new();
        load(
            &mut model,
            &wanted("a", Some("1.png"), Some("l.png")),
            Some("one"),
            Some("l"),
        );
        model.settle(0.0);
        let late = model.update(Some(&wanted("a", Some("2.png"), Some("l.png"))), FIT);
        let next = wanted("b", Some("1.png"), None);
        assert_eq!(model.update(Some(&next), FIT).len(), 0);
        assert_eq!(model.page(), SecondPage::None, "old team's images are gone");
        for request in late {
            assert!(!model.arrived(request.kind, request.id, Some("late")));
        }
        let other = model.update(Some(&next), FIT);
        assert_eq!(other.len(), 1);
        assert!(model.arrived(Kind::Photo, other[0].id, Some("new")));

        assert_eq!(model.update(None, FIT).len(), 0);
        assert!(!model.is_active());
        assert!(!model.arrived(Kind::Photo, other[0].id, Some("late")));
        model.settle(0.0);
        assert_eq!(model.page(), SecondPage::None);
    }

    #[test]
    fn an_identical_update_starts_nothing_and_stays_clean() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), Some("l.png"));
        load(&mut model, &value, Some("one"), Some("l"));
        model.settle(0.0);
        assert!(model.take_dirty());
        assert_eq!(model.update(Some(&value), FIT).len(), 0);
        model.settle(0.0);
        assert!(!model.take_dirty());
    }

    #[test]
    fn resize_burst_starts_only_one_decode_per_slot() {
        let mut model = Model::<&str>::new();
        let value = wanted("a", Some("photo.png"), Some("logo.png"));
        let running = model.update(Some(&value), FIT);
        assert_eq!(running.len(), 2);
        for width in [1100, 1200, 1300] {
            let started = model.update(Some(&value), Some((width, 600)));
            assert!(started.is_empty(), "extra decodes while busy: {started:?}");
        }
        for request in running {
            assert!(!model.arrived(request.kind, request.id, Some("obsolete")));
            let latest = model.update(Some(&value), Some((1300, 600)));
            assert_eq!(latest.len(), 1);
            assert_eq!(latest[0].kind, request.kind);
            assert_eq!(latest[0].key.fit.0, 1300);
            assert!(model.arrived(request.kind, latest[0].id, Some("latest")));
        }
        model.settle(0.0);
        assert_eq!(model.photo(), Some(&"latest"));
        assert_eq!(model.logo(), Some(&"latest"));
    }

    #[test]
    fn repaired_photo_retries_once_on_a_new_ui_revision() {
        let mut model = Model::new();
        let mut update = snapshot(SessionScreenKind::Waiting, true, true);
        update.rotation.photo_path = Some("photo.png".into());
        update.logo_path = Some("logo.png".into());
        let team = identity("a").team;
        let initial = Wanted::new(&update, &team);
        load(&mut model, &initial, None, Some("logo"));
        model.settle(0.0);
        assert_eq!(model.page(), SecondPage::Logo);
        assert_eq!(model.update(Some(&initial), FIT).len(), 0);

        update.ui_revision += 1;
        let repaired = Wanted::new(&update, &team);
        let retry = model.update(Some(&repaired), FIT);
        assert_eq!(retry.len(), 1, "the failed photo should be retried");
        assert_eq!(retry[0].kind, Kind::Photo);
        assert!(model.arrived(Kind::Photo, retry[0].id, Some("repaired")));
        model.settle(0.0);
        assert_eq!(model.photo(), Some(&"repaired"));
        assert_eq!(model.update(Some(&repaired), FIT).len(), 0);
    }

    #[test]
    fn repair_during_decode_is_not_lost_or_retried_in_a_loop() {
        let mut model = Model::<&str>::new();
        let mut value = wanted("a", None, Some("logo.png"));
        let first = model.update(Some(&value), FIT);
        value.ui_revision += 1;
        assert_eq!(model.update(Some(&value), FIT).len(), 0);
        assert!(model.arrived(Kind::Logo, first[0].id, None));
        let retry = model.update(Some(&value), FIT);
        assert_eq!(retry.len(), 1);
        assert!(model.arrived(Kind::Logo, retry[0].id, None));
        assert_eq!(model.update(Some(&value), FIT).len(), 0);
    }

    #[test]
    fn a_new_display_size_stages_a_fresh_decode_of_the_same_path() {
        let mut model = Model::new();
        let value = wanted("a", Some("1.png"), None);
        load(&mut model, &value, Some("small"), None);
        model.settle(1.0);
        let again = model.update(Some(&value), Some((2000, 1200)));
        assert_eq!(again.len(), 1);
        assert!(model.arrived(Kind::Photo, again[0].id, Some("large")));
        model.settle(1.0);
        assert_eq!(model.photo(), Some(&"small"));
        model.settle(0.0);
        assert_eq!(model.photo(), Some(&"large"));
    }

    #[test]
    fn an_unknown_display_size_waits_without_dropping_anything() {
        let mut model = Model::<&str>::new();
        let value = wanted("a", Some("1.png"), None);
        assert_eq!(model.update(Some(&value), None).len(), 0);
        assert_eq!(model.update(Some(&value), FIT).len(), 1);
    }

    fn snapshot(screen: SessionScreenKind, enabled: bool, team: bool) -> SessionUiSnapshot {
        let identity = identity("a");
        SessionUiSnapshot {
            agent_lease_id: String::new(),
            session: identity.session,
            ui_revision: 1,
            screen,
            team: team.then_some(identity.team),
            announcement: None,
            rotation: WaitingRotation {
                enabled,
                ..WaitingRotation::default()
            },
            logo_path: None,
            offline: false,
            binding_error_code: None,
            negotiation_id: None,
            submission_epoch: None,
        }
    }

    #[test]
    fn rotation_applies_only_to_a_bound_waiting_page_without_diagnostics() {
        let waiting = snapshot(SessionScreenKind::Waiting, true, true);
        assert!(active(&waiting, false));
        let mut offline = waiting.clone();
        offline.offline = true;
        assert!(active(&offline, false), "offline keeps rotating");
        assert!(!active(&waiting, true));
        assert!(!active(
            &snapshot(SessionScreenKind::Waiting, false, true),
            false
        ));
        assert!(!active(
            &snapshot(SessionScreenKind::Waiting, true, false),
            false
        ));
        for screen in [
            SessionScreenKind::BindingPrompt,
            SessionScreenKind::BindingPending,
        ] {
            assert!(!active(&snapshot(screen, true, true), false));
        }
    }

    #[test]
    fn timers_exist_only_for_a_visible_fade_or_multi_page_announcement() {
        let rotation = WaitingRotation {
            enabled: true,
            ..WaitingRotation::default()
        };
        assert_eq!(
            next_wake(&rotation, 1_000, false, 0),
            None,
            "disabled or no second page"
        );
        assert_eq!(next_wake(&rotation, 1_000, false, 1), None, "single page");
        // Static identity page: one wake at the start of the fade.
        assert_eq!(
            next_wake(&rotation, 1_000, true, 1),
            Some(std::time::Duration::from_millis(13_400))
        );
        // Inside the fade: frame pacing.
        assert_eq!(
            next_wake(&rotation, 14_700, true, 1),
            Some(std::time::Duration::from_millis(16))
        );
        // The sooner of fade and paging wins; paging alone needs no rotation.
        let paged = WaitingRotation {
            announcement_epoch_ms: 1_000,
            ..rotation.clone()
        };
        assert_eq!(
            next_wake(&paged, 1_000, true, 3),
            Some(std::time::Duration::from_millis(9_000))
        );
        assert_eq!(
            next_wake(&paged, 1_000, false, 3),
            Some(std::time::Duration::from_millis(9_000))
        );
    }

    #[test]
    fn toggling_the_photo_switch_does_not_move_the_announcement_page() {
        let epoch = WaitingRotation {
            announcement_epoch_ms: 5_000,
            ..WaitingRotation::default()
        };
        let enabled = WaitingRotation {
            enabled: true,
            ..epoch.clone()
        };
        for now in [5_000, 13_999, 14_000, 40_000] {
            assert_eq!(
                with_local_epoch(&epoch, 99).announcement_page(now, 4),
                with_local_epoch(&enabled, 99).announcement_page(now, 4)
            );
        }
        // A missing epoch falls back to the local one, so new text starts on page 0.
        assert_eq!(
            with_local_epoch(&WaitingRotation::default(), 70_000).announcement_page(70_100, 4),
            0
        );
    }

    #[test]
    fn images_fit_their_box_without_upscaling_or_distortion() {
        assert_eq!(fit_size((4000, 3000), (1000, 600)), (800, 600));
        assert_eq!(fit_size((3000, 4000), (1000, 600)), (450, 600));
        assert_eq!(fit_size((100, 50), (1000, 600)), (100, 50));
        assert_eq!(fit_size((2000, 100), (1000, 600)), (1000, 50));
    }

    #[test]
    fn decoding_resizes_to_the_box_and_reports_unreadable_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| panic!("temporary directory"));
        let path = dir.path().join("wide.png");
        let wide = image::RgbaImage::from_pixel(2000, 1000, image::Rgba([10, 20, 30, 255]));
        assert!(wide.save(&path).is_ok());
        let photo =
            decode(Kind::Photo, &path, (500, 500)).unwrap_or_else(|_| panic!("photo must decode"));
        assert_eq!((photo.width(), photo.height()), (500, 250));
        let logo =
            decode(Kind::Logo, &path, (500, 500)).unwrap_or_else(|_| panic!("logo must decode"));
        assert_eq!((logo.width(), logo.height()), (500, 250));
        let missing = dir.path().join("missing.png");
        assert!(decode(Kind::Photo, &missing, (500, 500)).is_err());
        let garbage = dir.path().join("garbage.png");
        assert!(std::fs::write(&garbage, b"not an image").is_ok());
        assert!(decode(Kind::Photo, &garbage, (500, 500)).is_err());
    }
}
