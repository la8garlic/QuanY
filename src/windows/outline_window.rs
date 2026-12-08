//! The standalone outline window: the one external tool window this application has.
//!
//! It carries no state of its own. `app.get_webview_window(TOOL_OUTLINE).is_some()` is the single
//! source of truth for whether it is open, so nothing has to be registered, forgotten or
//! synchronised. Placement is a pure function over rectangles ([`place_beside`]) that **never**
//! moves or resizes the host editor: the panel takes the space beside it when there is room, and
//! falls back to the inside edge of the work area when there is not.
use super::{is_main_editor, lifecycle::Coordinator, live, manager::WindowManager, native};
use crate::error::Result;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition};

/// Physical pixels between the host editor and the panel, before the display scale is applied.
const GAP: f64 = 12.0;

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
    pub fn fit(self, area: Rect) -> Self {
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
}

/// Where the outline panel goes, given the host it belongs to. The host is never modified.
///
/// * Right of the host when the work area still has room for the panel and the gap.
/// * Left of the host when the right edge is too short.
/// * Inside the right edge of the work area when neither side fits.
pub fn place_beside(host: Rect, panel: (u32, u32), area: Rect, gap: i32) -> Rect {
    let host = host.fit(area);
    let width = panel.0.min(area.width);
    let height = panel.1.min(area.height);
    let x = if area
        .right()
        .saturating_sub(host.right())
        .saturating_sub(gap)
        >= width as i32
    {
        host.right().saturating_add(gap)
    } else if host.x.saturating_sub(area.x).saturating_sub(gap) >= width as i32 {
        host.x.saturating_sub(gap).saturating_sub(width as i32)
    } else {
        area.right()
            .saturating_sub(gap)
            .saturating_sub(width as i32)
    };
    Rect::new(x, host.y, width, height).fit(area)
}

/// Whether the outline panel is on screen right now.
pub fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window(super::TOOL_OUTLINE).is_some()
}

/// Publish whether the panel is open, so the host can update its toggle immediately.
pub fn broadcast(app: &AppHandle) -> Result<()> {
    app.emit("outline-window-changed", is_open(app))?;
    Ok(())
}

/// Open the outline panel beside a host editor, or focus the one that is already open.
pub fn open_outline(app: &AppHandle, host_id: &str) -> Result<bool> {
    app.state::<Coordinator>().ensure_idle()?;
    if let Some(existing) = app.get_webview_window(super::TOOL_OUTLINE) {
        native::show_when_ready(app, &existing, true)?;
        broadcast(app)?;
        return Ok(true);
    }
    let window = native::construct_outline(app)?;
    let placed = (|| -> Result<()> {
        let host = live(app, host_id)?;
        let position = host.outer_position()?;
        let size = host.outer_size()?;
        let host_rect = Rect::new(position.x, position.y, size.width, size.height);
        let monitor = host
            .current_monitor()?
            .or(app.primary_monitor()?)
            .ok_or("No available display")?;
        let work = monitor.work_area();
        let area = Rect::new(
            work.position.x,
            work.position.y,
            work.size.width,
            work.size.height,
        );
        let gap = (GAP * host.scale_factor()?).round() as i32;
        let panel = window.outer_size()?;
        let spot = place_beside(host_rect, (panel.width, panel.height), area, gap);
        window.set_position(PhysicalPosition::new(spot.x, spot.y))?;
        window.set_size(tauri::PhysicalSize::new(spot.width, spot.height))?;
        Ok(())
    })();
    let shown = placed.and_then(|()| native::show_when_ready(app, &window, true));
    if let Err(error) = shown {
        let _ = window.destroy();
        broadcast(app)?;
        return Err(error);
    }
    broadcast(app)?;
    Ok(true)
}

/// Destroy the outline panel if it exists. The return value is always `false`: it is not open.
pub fn close_outline(app: &AppHandle) -> Result<bool> {
    if let Some(window) = app.get_webview_window(super::TOOL_OUTLINE) {
        app.state::<WindowManager>().forget(super::TOOL_OUTLINE);
        window.destroy()?;
    }
    broadcast(app)?;
    Ok(false)
}

pub fn toggle_outline(app: &AppHandle, host_id: &str) -> Result<bool> {
    if is_open(app) {
        close_outline(app)
    } else {
        open_outline(app, host_id)
    }
}

/// A destroy nobody asked this module for still has to republish the panel state.
pub fn on_outline_destroyed(app: &AppHandle) -> Result<()> {
    app.state::<WindowManager>().forget(super::TOOL_OUTLINE);
    broadcast(app)
}

/// The panel cannot outlive the last editor, so it goes when the editor it follows does.
pub fn close_if_no_editors(app: &AppHandle, closing_id: &str) -> Result<()> {
    if app
        .webview_windows()
        .keys()
        .any(|id| id != closing_id && is_main_editor(id))
    {
        return Ok(());
    }
    if is_open(app) {
        close_outline(app)?;
    }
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

    /// With room on the right the panel simply sits beside the host, which does not move.
    #[test]
    fn the_panel_sits_on_the_right_when_there_is_room() {
        let spot = place_beside(host(), (240, 380), area(), 12);
        assert_eq!(spot, Rect::new(1412, 100, 240, 380));
        assert_eq!(spot.x, host().right() + 12);
    }

    /// A host flush against the right edge leaves no room there, so the panel takes the left.
    #[test]
    fn a_short_right_edge_puts_the_panel_on_the_left() {
        let flush_right = Rect::new(900, 100, 1000, 700);
        let spot = place_beside(flush_right, (240, 380), area(), 12);
        assert_eq!(spot.x, flush_right.x - 12 - 240);
        assert_eq!(spot.y, flush_right.y);
    }

    /// A host that fills the work area has no room on either side, so the panel lands inside
    /// the right edge of the work area instead of leaving the display.
    #[test]
    fn a_host_filling_the_work_area_falls_back_to_its_inner_right_edge() {
        let wide = Rect::new(0, 0, 1920, 1080);
        let spot = place_beside(wide, (240, 380), area(), 12);
        assert_eq!(spot.x, 1920 - 12 - 240);
        assert!(spot.right() <= area().right());
        assert!(spot.x >= area().x);
    }

    /// A display smaller than the panel shrinks it rather than letting it overflow.
    #[test]
    fn a_tiny_display_clamps_the_panel_inside_the_work_area() {
        let tiny = Rect::new(0, 0, 200, 150);
        let spot = place_beside(Rect::new(0, 0, 200, 150), (240, 380), tiny, 12);
        assert_eq!((spot.width, spot.height), (200, 150));
        assert_eq!((spot.x, spot.y), (0, 0));
        assert!(spot.right() <= tiny.right() && spot.bottom() <= tiny.bottom());
    }
}
