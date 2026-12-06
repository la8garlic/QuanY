//! The spatial coordinator: where an auxiliary window docks, and how the host returns to a
//! pure single window once the last one closes.
//!
//! The desktop behaviour this models is the one the prototype describes: tearing out a panel
//! nudges the host aside just enough to fit it, and closing every panel slides the host back to
//! the geometry it had before the first panel appeared — unless the user moved or maximised it
//! in the meantime, in which case their arrangement wins.
//!
//! Every geometric decision is a pure function over [`Rect`]s ([`dock`]), so the arithmetic is
//! unit-tested without a display; [`SpatialCoordinator`] only owns the small state machine
//! (which panel belongs to which host, and what the host looked like before) and the native
//! calls that apply a [`Placement`] to real windows.
use super::{
    card::ReferenceCard,
    lifecycle::Coordinator,
    live,
    manager::{
        is_reference_card, is_reference_window, is_tool_window, WindowManager, TOOL_DIRECTORY,
        TOOL_OUTLINE,
    },
    native,
    session::{self, Geometry, WindowSession},
};
use crate::{
    error::Result,
    storage::{Library, Session},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard},
};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

/// Physical pixels between a host and its panels, before the display scale is applied.
const GAP: f64 = 12.0;
/// Physical pixels between a reference card and the window it was torn from.
const CARD_GAP: i32 = 10;
/// Physical pixels each further card steps down and right, so a stack of them stays readable.
const CARD_CASCADE: i32 = 26;

/// A physical rectangle. `width`/`height` are unsigned because no real window is negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    /// Shrink to the area and keep the origin inside it.
    fn fit(self, area: Rect) -> Self {
        let width = self.width.min(area.width);
        let height = self.height.min(area.height);
        Self {
            x: self
                .x
                .clamp(area.x, area.right().saturating_sub(width as i32)),
            y: self
                .y
                .clamp(area.y, area.bottom().saturating_sub(height as i32)),
            width,
            height,
        }
    }

    fn overlaps(self, other: Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// What kind of panel is being docked. The role decides the preferred side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuxRole {
    Directory,
    Outline,
    Reference,
}

impl AuxRole {
    fn prefers_left(self) -> bool {
        matches!(self, Self::Directory)
    }
}

/// The result of a dock: the host's new rectangle when it had to move, and the panel's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub host: Option<Rect>,
    pub aux: Rect,
}

/// Dock `aux` beside `host` inside `area`, pushing the host only as far as it must go.
///
/// * `Directory` prefers the left edge and pushes the host right when the left space is short.
/// * `Outline` prefers the right edge and pushes the host left when the right space is short.
/// * `Reference` also prefers the right edge, but steps aside for an open outline: it stacks
///   below it when the work area is tall enough, and to its right otherwise.
pub fn dock(
    host: Rect,
    aux: (u32, u32),
    area: Rect,
    gap: i32,
    role: AuxRole,
    outline: Option<Rect>,
) -> Placement {
    let host = host.fit(area);
    let width = aux.0.min(area.width);
    let height = aux.1.min(area.height);
    if role.prefers_left() {
        let left_space = host.x.saturating_sub(area.x).saturating_sub(gap);
        if left_space >= width as i32 {
            return Placement {
                host: None,
                aux: Rect::new(host.x - gap - width as i32, host.y, width, height).fit(area),
            };
        }
        let needed = width as i32 + gap - host.x.saturating_sub(area.x);
        let shifted = Rect::new(
            host.x.saturating_add(needed),
            host.y,
            host.width,
            host.height,
        )
        .fit(area);
        return Placement {
            host: (shifted != host).then_some(shifted),
            aux: Rect::new(
                shifted.x.saturating_sub(gap + width as i32),
                host.y,
                width,
                height,
            )
            .fit(area),
        };
    }
    let right_space = area
        .right()
        .saturating_sub(host.right())
        .saturating_sub(gap);
    let placement = if right_space >= width as i32 {
        Placement {
            host: None,
            aux: Rect::new(host.right().saturating_add(gap), host.y, width, height).fit(area),
        }
    } else {
        let needed = width as i32 + gap - area.right().saturating_sub(host.right());
        let shifted = Rect::new(
            host.x.saturating_sub(needed),
            host.y,
            host.width,
            host.height,
        )
        .fit(area);
        Placement {
            host: (shifted != host).then_some(shifted),
            aux: Rect::new(shifted.right().saturating_add(gap), host.y, width, height).fit(area),
        }
    };
    match (role, outline) {
        (AuxRole::Reference, Some(outline)) if placement.aux.overlaps(outline.fit(area)) => {
            let outline = outline.fit(area);
            let below = Rect::new(
                outline.x,
                outline.bottom().saturating_add(gap),
                width,
                height,
            );
            let aux = if below.bottom() <= area.bottom() {
                below
            } else {
                Rect::new(
                    outline.right().saturating_add(gap),
                    outline.y,
                    width,
                    height,
                )
            }
            .fit(area);
            Placement {
                host: placement.host,
                aux,
            }
        }
        _ => placement,
    }
}

/// Where a torn-out reference card goes: just right of its host, stepping down for each card
/// already on screen, and clamped into the work area so it can never open off-display.
///
/// Unlike [`dock`] this never moves the host. A card is a sticky note, not a panel: the editor
/// keeps the geometry the user gave it, and a card that does not fit beside it simply opens
/// inside the host's top-right corner instead.
pub fn card_spot(host: Option<Rect>, size: (u32, u32), area: Rect, cascade: i32) -> Rect {
    let width = size.0.min(area.width);
    let height = size.1.min(area.height);
    let (x, y) = match host.map(|host| host.fit(area)) {
        Some(host) => {
            let beside = host.right().saturating_add(CARD_GAP);
            let y = host.y.saturating_add(cascade);
            if beside.saturating_add(width as i32) <= area.right() {
                (beside, y)
            } else {
                // No room on the right: sit inside the host, under its own title bar.
                (
                    host.right().saturating_sub(width as i32).saturating_sub(CARD_GAP),
                    y,
                )
            }
        }
        None => (
            area.right()
                .saturating_sub(width as i32)
                .saturating_sub(CARD_GAP),
            area.y.saturating_add(cascade),
        ),
    };
    Rect {
        x: x.clamp(area.x, area.right().saturating_sub(width as i32)),
        y: y.clamp(area.y, area.bottom().saturating_sub(height as i32)),
        width,
        height,
    }
}

/// The host geometry captured before the first panel of a run appeared.
#[derive(Clone, Debug)]
pub struct SoloAnchor {
    pub host_id: String,
    pub geometry: Geometry,
    pub user_moved_host: bool,
}

/// What closing one panel means for its host.
pub struct Release {
    pub host_id: String,
    /// The geometry the host should return to, when it should return at all.
    pub restore: Option<Geometry>,
}

#[derive(Clone)]
struct AuxWindow {
    role: AuxRole,
    host_id: String,
}

/// The per-application docking state. A plain `Default` value is a valid empty coordinator.
#[derive(Default)]
pub struct SpatialCoordinator {
    aux: Mutex<HashMap<String, AuxWindow>>,
    anchors: Mutex<HashMap<String, SoloAnchor>>,
    programmatic: Mutex<HashSet<String>>,
}

impl SpatialCoordinator {
    fn aux(&self) -> MutexGuard<'_, HashMap<String, AuxWindow>> {
        self.aux.lock().expect("auxiliary windows lock poisoned")
    }

    fn anchors(&self) -> MutexGuard<'_, HashMap<String, SoloAnchor>> {
        self.anchors.lock().expect("solo anchors lock poisoned")
    }

    pub fn labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self.aux().keys().cloned().collect();
        labels.sort_unstable();
        labels
    }

    pub fn host_of(&self, label: &str) -> Option<String> {
        self.aux().get(label).map(|aux| aux.host_id.clone())
    }

    /// Every panel currently docked to one host.
    pub fn labels_of_host(&self, host_id: &str) -> Vec<String> {
        let mut labels: Vec<String> = self
            .aux()
            .iter()
            .filter(|(_, aux)| aux.host_id == host_id)
            .map(|(label, _)| label.clone())
            .collect();
        labels.sort_unstable();
        labels
    }

    pub fn has_role(&self, role: AuxRole) -> bool {
        self.aux().values().any(|aux| aux.role == role)
    }

    pub fn reference_count(&self) -> usize {
        self.aux()
            .values()
            .filter(|aux| aux.role == AuxRole::Reference)
            .count()
    }

    pub fn state(&self) -> AuxWindowsState {
        AuxWindowsState {
            directory: self.has_role(AuxRole::Directory),
            outline: self.has_role(AuxRole::Outline),
            reference_count: self.reference_count(),
        }
    }

    /// Register a panel. The first panel of a host records the solo anchor it will restore to.
    pub fn attach(&self, host_id: &str, label: &str, role: AuxRole, host: Geometry) {
        let first = !self.aux().values().any(|aux| aux.host_id == host_id);
        if first {
            self.anchors()
                .entry(host_id.to_owned())
                .or_insert(SoloAnchor {
                    host_id: host_id.to_owned(),
                    geometry: host,
                    user_moved_host: false,
                });
        }
        self.aux().insert(
            label.to_owned(),
            AuxWindow {
                role,
                host_id: host_id.to_owned(),
            },
        );
    }

    /// The user dragged or maximised a host while its panels were open: stop forcing a restore.
    pub fn note_host_moved(&self, host_id: &str) {
        if let Some(anchor) = self.anchors().get_mut(host_id) {
            anchor.user_moved_host = true;
        }
    }

    /// Remember that the coordinator itself is about to move a window, so the resulting
    /// `Moved`/`Resized` event is not mistaken for a user gesture.
    pub fn expect_move(&self, label: &str) {
        self.programmatic
            .lock()
            .expect("programmatic moves lock poisoned")
            .insert(label.to_owned());
    }

    /// Consume the coordinator's own move marker.
    pub fn take_expected_move(&self, label: &str) -> bool {
        self.programmatic
            .lock()
            .expect("programmatic moves lock poisoned")
            .remove(label)
    }

    /// Remove a panel and say whether its host should slide back to its solo geometry.
    pub fn detach(&self, label: &str) -> Option<Release> {
        let aux = self.aux().remove(label)?;
        let remaining = self
            .aux()
            .values()
            .any(|other| other.host_id == aux.host_id);
        if remaining {
            return Some(Release {
                host_id: aux.host_id,
                restore: None,
            });
        }
        let anchor = self.anchors().remove(&aux.host_id);
        Some(match anchor {
            Some(anchor) => Release {
                host_id: anchor.host_id,
                restore: (!anchor.user_moved_host).then_some(anchor.geometry),
            },
            None => Release {
                host_id: aux.host_id,
                restore: None,
            },
        })
    }

    /// Forget everything about one host, used when the host itself is destroyed.
    pub fn forget_host(&self, host_id: &str) {
        self.aux().retain(|_, aux| aux.host_id != host_id);
        self.anchors().remove(host_id);
    }

    pub fn clear(&self) {
        self.aux().clear();
        self.anchors().clear();
    }
}

/// The broadcast shape of `aux-windows-changed`, and the reply of `list_aux_windows`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct AuxWindowsState {
    pub directory: bool,
    pub outline: bool,
    pub reference_count: usize,
}

fn coordinator(app: &AppHandle) -> tauri::State<'_, SpatialCoordinator> {
    app.state::<SpatialCoordinator>()
}

fn rect_of(window: &WebviewWindow) -> Result<Rect> {
    let position = window.outer_position()?;
    let size = window.outer_size()?;
    Ok(Rect::new(position.x, position.y, size.width, size.height))
}

fn geometry_of(rect: Rect) -> Geometry {
    Geometry {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
        maximized: false,
    }
}

/// Publish the current auxiliary set so the main window can restore its paper-edge ruler and
/// update its status line immediately.
pub fn broadcast(app: &AppHandle) -> Result<()> {
    app.emit("aux-windows-changed", coordinator(app).state())?;
    Ok(())
}

pub fn state(app: &AppHandle) -> AuxWindowsState {
    coordinator(app).state()
}

fn outline_rect(app: &AppHandle) -> Option<Rect> {
    app.get_webview_window(TOOL_OUTLINE)
        .and_then(|window| rect_of(&window).ok())
}

/// Place a freshly created panel next to its host, moving the host only when the work area is
/// too narrow for both.
pub fn dock_auxiliary(
    app: &AppHandle,
    host_id: &str,
    aux_label: &str,
    role: AuxRole,
) -> Result<()> {
    let host = live(app, host_id)?;
    let aux = live(app, aux_label)?;
    let maximized = host.is_maximized()?;
    let host_rect = rect_of(&host)?;
    let aux_size = aux.outer_size()?;
    let monitor = host
        .current_monitor()?
        .ok_or("The host editor has no display")?;
    let work_area = monitor.work_area();
    let area = Rect::new(
        work_area.position.x,
        work_area.position.y,
        work_area.size.width,
        work_area.size.height,
    );
    let gap = (GAP * host.scale_factor()?).round() as i32;
    let outline = outline_rect(app);
    let placement = dock(
        host_rect,
        (aux_size.width, aux_size.height),
        area,
        gap,
        role,
        outline,
    );
    let spatial = coordinator(app);
    // The anchor is recorded before the host moves. A maximised host has no meaningful solo
    // geometry to return to, so it is treated as if the user had arranged it themselves.
    spatial.attach(host_id, aux_label, role, geometry_of(host_rect));
    if maximized {
        spatial.note_host_moved(host_id);
    }
    if let Some(moved) = placement.host {
        spatial.expect_move(host_id);
        host.set_position(PhysicalPosition::new(moved.x, moved.y))?;
    }
    spatial.expect_move(aux_label);
    aux.set_position(PhysicalPosition::new(placement.aux.x, placement.aux.y))?;
    broadcast(app)?;
    Ok(())
}

/// A panel closed: destroy it (callers own the native close), slide the host back when it was
/// the last one, and republish the auxiliary set.
pub fn on_auxiliary_closed(app: &AppHandle, aux_label: &str) -> Result<()> {
    let Some(release) = coordinator(app).detach(aux_label) else {
        broadcast(app)?;
        return Ok(());
    };
    if let (Some(geometry), Some(host)) =
        (release.restore, app.get_webview_window(&release.host_id))
    {
        if !host.is_maximized()? {
            coordinator(app).expect_move(&release.host_id);
            host.set_position(PhysicalPosition::new(geometry.x, geometry.y))?;
            host.set_size(PhysicalSize::new(geometry.width, geometry.height))?;
        }
    }
    broadcast(app)?;
    Ok(())
}

/// Destroy one auxiliary window and forget it. This never touches the library, so it is safe
/// while a library transaction is open (a host closing takes its panels with it).
pub fn close_auxiliary(app: &AppHandle, label: &str) -> Result<()> {
    if !(is_tool_window(label) || is_reference_window(label) || is_reference_card(label)) {
        return Err("Only an auxiliary window can be closed this way".into());
    }
    if let Some(window) = app.get_webview_window(label) {
        let manager = app.state::<WindowManager>();
        manager.forget(label);
        // A card lives entirely in memory, so destroying its window is what releases the excerpt.
        if is_reference_card(label) {
            manager.forget_card(label);
        }
        window.destroy()?;
    }
    on_auxiliary_closed(app, label)
}

/// Close one auxiliary window from a command: its reference row goes first, so the document
/// broadcast never targets a window that no longer exists.
pub fn discard_auxiliary(app: &AppHandle, label: &str) -> Result<()> {
    if is_reference_window(label) {
        app.state::<Library>().access(|Session { db, .. }| {
            session::erase(db, label)?;
            Ok(())
        })?;
    }
    close_auxiliary(app, label)
}

/// Destroy every auxiliary window and restore each host to its solo geometry.
pub fn reset(app: &AppHandle) -> Result<()> {
    // Cards are transient too, but they are not docked, so the coordinator never listed them.
    for (label, window) in app.webview_windows() {
        if is_reference_card(&label) {
            window.destroy()?;
        }
    }
    let labels = coordinator(app).labels();
    for label in labels {
        discard_auxiliary(app, &label)?;
    }
    coordinator(app).clear();
    broadcast(app)?;
    Ok(())
}

/// Every panel docked to one host.
pub fn labels_of_host(app: &AppHandle, host_id: &str) -> Vec<String> {
    coordinator(app).labels_of_host(host_id)
}

/// Whether `label` is a panel the coordinator is currently tracking.
pub fn is_docked(app: &AppHandle, label: &str) -> bool {
    coordinator(app).host_of(label).is_some()
}

/// The two singleton tool panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Directory,
    Outline,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Directory => TOOL_DIRECTORY,
            Self::Outline => TOOL_OUTLINE,
        }
    }

    fn role(self) -> AuxRole {
        match self {
            Self::Directory => AuxRole::Directory,
            Self::Outline => AuxRole::Outline,
        }
    }
}

/// Open (or focus) a singleton tool panel and dock it beside its host.
pub fn open_tool_window(app: &AppHandle, host_id: &str, kind: ToolKind) -> Result<()> {
    app.state::<Coordinator>().ensure_idle()?;
    let label = kind.label();
    if let Some(existing) = app.get_webview_window(label) {
        // A panel restored without a coordinator entry (a crashed run) still follows its host.
        if !is_docked(app, label) {
            let host = live(app, host_id)?;
            coordinator(app).attach(host_id, label, kind.role(), geometry_of(rect_of(&host)?));
            broadcast(app)?;
        }
        return native::show_when_ready(app, &existing, true);
    }
    let window = native::construct_tool(app, label)?;
    if let Err(error) = dock_auxiliary(app, host_id, label, kind.role()) {
        let _ = window.destroy();
        let _ = close_auxiliary(app, label);
        return Err(error);
    }
    if let Err(error) = native::show_when_ready(app, &window, true) {
        let _ = close_auxiliary(app, label);
        return Err(error);
    }
    Ok(())
}

/// Build a read-only comparison window from an already persisted session row and dock it.
pub fn open_reference(app: &AppHandle, host_id: &str, layout: &WindowSession) -> Result<String> {
    let discard = || {
        let _ = app.state::<Library>().access(|Session { db, .. }| {
            session::erase(db, &layout.id)?;
            Ok(())
        });
    };
    let window = match native::construct_reference(app, layout) {
        Ok(window) => window,
        Err(error) => {
            discard();
            return Err(error);
        }
    };
    if let Err(error) = dock_auxiliary(app, host_id, &layout.id, AuxRole::Reference) {
        let _ = window.destroy();
        discard();
        let _ = close_auxiliary(app, &layout.id);
        return Err(error);
    }
    if let Err(error) = native::show_when_ready(app, &window, true) {
        let _ = close_auxiliary(app, &layout.id);
        discard();
        return Err(error);
    }
    Ok(layout.id.clone())
}

/// Build a torn-out reference card and place it beside the window it came from.
///
/// A card is never docked, never recorded in the coordinator and never added to the auxiliary
/// set: it is a note on top of the desktop, so it does not move its host and does not restore
/// anything when it closes. Its placement is still clamped to the work area so it can never
/// open off-screen.
pub fn open_card(app: &AppHandle, host_id: Option<&str>, card: &ReferenceCard) -> Result<()> {
    app.state::<Coordinator>().ensure_idle()?;
    let window = native::construct_card(app, card)?;
    let placed = (|| -> Result<()> {
        let size = window.outer_size()?;
        let host = host_id
            .and_then(|id| app.get_webview_window(id))
            .map(|host| rect_of(&host))
            .transpose()?;
        let monitor = match host_id.and_then(|id| app.get_webview_window(id)) {
            Some(host) => host.current_monitor()?.or(app.primary_monitor()?),
            None => app.primary_monitor()?,
        }
        .ok_or("No available display")?;
        let work = monitor.work_area();
        let area = Rect::new(
            work.position.x,
            work.position.y,
            work.size.width,
            work.size.height,
        );
        // Every card already on screen pushes the next one a little further down.
        let index = app
            .state::<WindowManager>()
            .card_count()
            .saturating_sub(1)
            .min(8) as i32;
        let spot = card_spot(
            host,
            (size.width, size.height),
            area,
            index.saturating_mul(CARD_CASCADE),
        );
        window.set_position(PhysicalPosition::new(spot.x, spot.y))?;
        Ok(())
    })();
    if let Err(error) = placed {
        let _ = window.destroy();
        return Err(error);
    }
    native::show_when_ready(app, &window, true)
}

/// Destroy every panel of a host that is closing, before the host itself disappears.
pub fn close_host_panels(app: &AppHandle, host_id: &str) -> Result<()> {
    for label in coordinator(app).labels_of_host(host_id) {
        close_auxiliary(app, &label)?;
    }
    coordinator(app).forget_host(host_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::new(0, 0, 1920, 1080)
    }

    fn host() -> Rect {
        Rect::new(600, 100, 800, 700)
    }

    #[test]
    fn a_directory_fits_on_the_left_without_moving_the_host() {
        let placement = dock(host(), (240, 460), area(), 12, AuxRole::Directory, None);
        assert_eq!(placement.host, None);
        assert_eq!(placement.aux, Rect::new(348, 100, 240, 460));
        assert_eq!(placement.aux.right() + 12, host().x);
    }

    #[test]
    fn a_short_left_edge_pushes_the_host_right_within_the_work_area() {
        let flush_left = Rect::new(40, 100, 800, 700);
        let placement = dock(flush_left, (240, 460), area(), 12, AuxRole::Directory, None);
        let moved = placement.host.expect("the host has to move");
        // 40px of left space is 28px short of the 240px panel plus the 12px gap.
        assert_eq!(moved.x, 252);
        assert_eq!(placement.aux.x, 0);
        assert_eq!(placement.aux.right() + 12, moved.x);
        // Pushing never leaves the work area on the right either.
        let wide = Rect::new(10, 100, 1900, 700);
        let placement = dock(wide, (240, 460), area(), 12, AuxRole::Directory, None);
        let moved = placement.host.expect("the host has to move");
        assert!(moved.x >= area().x);
        assert!(moved.right() <= area().right());
        assert!(placement.aux.x >= area().x);
    }

    #[test]
    fn an_outline_prefers_the_right_edge_and_shifts_the_host_left() {
        let placement = dock(host(), (240, 380), area(), 12, AuxRole::Outline, None);
        assert_eq!(placement.host, None);
        assert_eq!(placement.aux.x, 1412);
        let flush_right = Rect::new(900, 100, 1000, 700);
        let placement = dock(flush_right, (240, 380), area(), 12, AuxRole::Outline, None);
        let moved = placement.host.expect("the host has to move");
        assert_eq!(moved.right() + 12, placement.aux.x);
        assert!(moved.x >= area().x);
    }

    #[test]
    fn a_reference_steps_aside_for_an_open_outline() {
        let outline = Rect::new(1412, 100, 240, 380);
        let placement = dock(
            host(),
            (420, 520),
            area(),
            12,
            AuxRole::Reference,
            Some(outline),
        );
        assert_eq!(placement.host, None);
        assert!(!placement.aux.overlaps(outline));
        assert_eq!(placement.aux.x, outline.x);
        assert_eq!(placement.aux.y, outline.bottom() + 12);
    }

    /// A card opens just right of its host when there is room, and never leaves the work area.
    #[test]
    fn a_card_opens_beside_its_host_and_stays_on_screen() {
        let spot = card_spot(Some(host()), (340, 240), area(), 0);
        assert_eq!(spot, Rect::new(host().right() + 10, host().y, 340, 240));
        // The second card steps down, and a third steps further down still.
        let second = card_spot(Some(host()), (340, 240), area(), 26);
        assert_eq!(second.y, host().y + 26);
        // A host flush against the right edge pushes the card inside its own corner.
        let flush = Rect::new(1000, 100, 900, 700);
        let spot = card_spot(Some(flush), (340, 240), area(), 0);
        assert_eq!(spot.x, 1900 - 340 - 10);
        assert!(spot.right() <= area().right());
        // A cascade that would fall off the bottom is clamped back inside the work area.
        let spot = card_spot(Some(host()), (340, 240), area(), 2000);
        assert_eq!(spot.bottom(), area().bottom());
        // Without a host, cards stack down the right edge of the display.
        let spot = card_spot(None, (340, 240), area(), 26);
        assert_eq!(spot, Rect::new(1920 - 350, 26, 340, 240));
        // A card larger than the display shrinks to fit instead of overflowing.
        let spot = card_spot(None, (4000, 3000), area(), 0);
        assert_eq!((spot.width, spot.height), (area().width, area().height));
        assert!(spot.right() <= area().right() && spot.bottom() <= area().bottom());
    }

    #[test]
    fn only_the_last_panel_to_close_restores_the_host() {
        let spatial = SpatialCoordinator::default();
        let solo = geometry_of(host());
        spatial.attach("editor-1", TOOL_DIRECTORY, AuxRole::Directory, solo.clone());
        spatial.attach("editor-1", TOOL_OUTLINE, AuxRole::Outline, solo.clone());
        assert_eq!(
            spatial.state(),
            AuxWindowsState {
                directory: true,
                outline: true,
                reference_count: 0
            }
        );
        let release = spatial.detach(TOOL_DIRECTORY).expect("a docked panel");
        assert_eq!(release.host_id, "editor-1");
        assert!(release.restore.is_none(), "another panel is still open");
        let release = spatial.detach(TOOL_OUTLINE).expect("the last panel");
        let restore = release.restore.expect("the host slides back");
        assert_eq!((restore.x, restore.y), (solo.x, solo.y));
        assert_eq!((restore.width, restore.height), (solo.width, solo.height));
        assert!(spatial.detach(TOOL_OUTLINE).is_none());
    }

    #[test]
    fn a_host_the_user_rearranged_is_left_alone() {
        let spatial = SpatialCoordinator::default();
        spatial.attach("editor-2", "ref-1", AuxRole::Reference, geometry_of(host()));
        spatial.note_host_moved("editor-2");
        let release = spatial.detach("ref-1").expect("a docked panel");
        assert!(release.restore.is_none());
        assert!(spatial.state().reference_count == 0);
    }

    #[test]
    fn the_coordinator_recognises_its_own_moves() {
        let spatial = SpatialCoordinator::default();
        assert!(!spatial.take_expected_move("editor-1"));
        spatial.expect_move("editor-1");
        assert!(spatial.take_expected_move("editor-1"));
        assert!(!spatial.take_expected_move("editor-1"));
    }
}
