//! Every native window call lives here: WebView construction, placement, the first-frame gate,
//! the Win32 probes behind cross-window tab drops, and the geometry write-back.
//!
//! Keeping the `winsafe`/`tauri` window APIs in one module means a change to how a window is
//! created or measured has exactly one home, and the routing module above it only decides *which*
//! window to act on.
use super::{
    live,
    manager::{FirstFrameSignal, ShowStep, WindowManager},
    session::{Geometry, WindowSession},
    SETTINGS, TOOL_OUTLINE,
};
use crate::{error::Result, language::tr, runtime::RuntimeProfile, storage::UiScale};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Duration};
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    WebviewWindow, WebviewWindowBuilder,
};

/// Quiet period before a moved or resized window is written back to the library.
const GEOMETRY_DEBOUNCE: Duration = Duration::from_millis(400);

fn window_title(profile: &RuntimeProfile) -> String {
    profile.title(tr("泉涌", "QuanY"))
}

fn settings_title() -> &'static str {
    tr("泉涌 · 设置", "QuanY · Settings")
}

fn outline_title() -> &'static str {
    tr("泉涌 · 大纲", "QuanY · Outline")
}

pub fn update_titles(app: &AppHandle) -> Result<()> {
    let profile = app.state::<RuntimeProfile>();
    for (id, window) in app.webview_windows() {
        if id == SETTINGS {
            window.set_title(settings_title())?;
        } else if super::is_outline_window(&id) {
            window.set_title(outline_title())?;
        } else if super::is_main_editor(&id) {
            window.set_title(&window_title(&profile))?;
        }
    }
    Ok(())
}

fn build_webview_window(
    app: &AppHandle,
    config: &tauri::utils::config::WindowConfig,
    data_dir: &std::path::Path,
) -> Result<WebviewWindow> {
    Ok(WebviewWindowBuilder::from_config(app, config)?
        .data_directory(data_dir.to_path_buf())
        .on_page_load(|window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                let id = window.label();
                window.state::<WindowManager>().mark_unready(id);
                window
                    .state::<super::lifecycle::Coordinator>()
                    .cancel_pending_window(id);
            }
        })
        .build()?)
}

pub fn open_settings(app: &AppHandle, source: &WebviewWindow) -> Result<()> {
    app.state::<super::lifecycle::Coordinator>().ensure_idle()?;
    if let Some(window) = app.get_webview_window(SETTINGS) {
        return focus(app, &window);
    }

    let monitor = source
        .current_monitor()?
        .ok_or("Application window has no display")?;
    let area = monitor.work_area();
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    let size = LogicalSize::new(760.0, 540.0);
    config.label = SETTINGS.into();
    config.title = settings_title().into();
    config.visible = false;
    config.focus = false;
    config.center = false;
    config.width = size.width;
    config.height = size.height;
    config.min_width = Some(560.0);
    config.min_height = Some(420.0);
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    let entry = concat!(env!("QUANY_FRONTEND_ENTRY"), "#settings");
    #[cfg(not(feature = "custom-protocol"))]
    let entry = "index.html#settings";
    config.url = tauri::WebviewUrl::App(entry.into());
    let window = build_webview_window(app, &config, &profile.webview_dir)?;
    let position = || -> Result<()> {
        window.set_position(area.position)?;
        window.set_size(size)?;
        let outer = window.outer_size()?;
        window.set_position(PhysicalPosition::new(
            area.position.x + (area.size.width.saturating_sub(outer.width) / 2) as i32,
            area.position.y + (area.size.height.saturating_sub(outer.height) / 2) as i32,
        ))?;
        Ok(())
    };
    if let Err(error) = position() {
        window.destroy()?;
        return Err(error);
    }
    await_first_frame(app, &window, None);
    focus(app, &window)
}

pub(super) fn construct(app: &AppHandle, layout: &WindowSession) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label.clone_from(&layout.id);
    config.title = window_title(&profile);
    config.visible = false;
    config.focus = false;
    #[cfg(feature = "custom-protocol")]
    {
        config.url = tauri::WebviewUrl::App(env!("QUANY_FRONTEND_ENTRY").into());
    }
    config.always_on_top = layout.pinned;
    let window = build_webview_window(app, &config, &profile.webview_dir)?;
    if let Err(error) = position_window(app, &window, layout) {
        window.destroy()?;
        return Err(error);
    }
    await_first_frame(app, &window, None);
    Ok(window)
}

/// The one transient tool panel: the standalone outline window. It carries a hash route instead
/// of a session row, so the front end renders the panel shell rather than a document.
pub(super) fn construct_outline(app: &AppHandle) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label = TOOL_OUTLINE.to_owned();
    config.title = outline_title().into();
    config.visible = false;
    config.focus = false;
    config.center = false;
    config.width = 240.0;
    config.height = 380.0;
    config.min_width = Some(200.0);
    config.min_height = Some(240.0);
    config.always_on_top = false;
    // Keep the outline window discoverable in the taskbar and Alt+Tab so it can never be lost
    // behind another editor window.
    config.skip_taskbar = false;
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    {
        config.url = tauri::WebviewUrl::App(
            format!("{}#{TOOL_OUTLINE}", env!("QUANY_FRONTEND_ENTRY")).into(),
        );
    }
    #[cfg(not(feature = "custom-protocol"))]
    {
        config.url = tauri::WebviewUrl::App(format!("index.html#{TOOL_OUTLINE}").into());
    }
    let window = build_webview_window(app, &config, &profile.webview_dir)?;
    await_first_frame(app, &window, None);
    Ok(window)
}

/// Center point of a saved geometry rectangle, avoiding the DWM invisible left border (`x = -7`)
/// that would otherwise resolve a window on monitor 2 back onto monitor 1.
fn geometry_probe_point(geometry: &Geometry) -> (i32, i32) {
    (
        geometry.x.saturating_add((geometry.width / 2) as i32),
        geometry.y.saturating_add((geometry.height / 2) as i32),
    )
}

fn position_window(app: &AppHandle, window: &WebviewWindow, layout: &WindowSession) -> Result<()> {
    let cursor = winsafe::GetCursorPos()?;
    let location = layout
        .geometry
        .as_ref()
        .map_or((cursor.x, cursor.y), geometry_probe_point);
    let monitor = app
        .monitor_from_point(f64::from(location.0), f64::from(location.1))?
        .or(app.monitor_from_point(f64::from(cursor.x), f64::from(cursor.y))?)
        .or(app.primary_monitor()?)
        .ok_or("No available display")?;
    let area = monitor.work_area();
    if let Some(geometry) = &layout.geometry {
        let width = geometry.width.min(area.size.width);
        let height = geometry.height.min(area.size.height);
        let x = geometry.x.clamp(
            area.position.x,
            area.position.x + (area.size.width - width) as i32,
        );
        let y = geometry.y.clamp(
            area.position.y,
            area.position.y + (area.size.height - height) as i32,
        );
        // Move to the target monitor first so mixed-DPI WM_DPICHANGED scales before sizing.
        window.set_position(PhysicalPosition::new(x, y))?;
        window.set_size(PhysicalSize::new(width, height))?;
        window.set_position(PhysicalPosition::new(x, y))?;
        if geometry.maximized {
            window.maximize()?;
        }
    }
    Ok(())
}

pub(super) fn reveal(window: &WebviewWindow, focus: bool) -> Result<()> {
    if focus {
        window.unminimize()?;
    }
    window.show()?;
    window.state::<WindowManager>().mark_visible(window.label());
    if focus {
        window.set_focus()?;
    }
    Ok(())
}

fn await_first_frame(app: &AppHandle, window: &WebviewWindow, doc_id: Option<i64>) {
    app.state::<WindowManager>()
        .frames()
        .begin(window.label(), doc_id);
}

pub(super) fn show_when_ready(app: &AppHandle, window: &WebviewWindow, focus: bool) -> Result<()> {
    let manager = app.state::<WindowManager>();
    match manager.frames().step(window.label(), focus) {
        ShowStep::Reveal => return reveal(window, focus),
        ShowStep::Wait => return Ok(()),
        ShowStep::Armed(ticket) => {
            let app = app.clone();
            let id = window.label().to_owned();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(350)).await;
                if let Err(error) = super::on_main(&app, move |app| {
                    complete_first_frame(app, &id, FirstFrameSignal::Timeout(ticket))
                })
                .await
                {
                    eprintln!("Could not show a starting window: {error}");
                }
            });
        }
    }
    Ok(())
}

pub fn complete_first_frame(app: &AppHandle, id: &str, signal: FirstFrameSignal) -> Result<()> {
    let request = app.state::<WindowManager>().frames().complete(id, signal);
    if let (Some(request), Some(window)) = (request, app.get_webview_window(id)) {
        reveal(&window, request.focus)?;
    }
    Ok(())
}

pub(super) fn focus(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    show_when_ready(app, window, true)
}

pub(super) fn hide(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    window.hide()?;
    let manager = app.state::<WindowManager>();
    manager.clear_visible(window.label());
    manager.frames().cancel_request(window.label());
    Ok(())
}

/// Run `winsafe::EnumWindows` until `predicate` returns `false`, treating an early stop
/// (`winsafe::co::ERROR::SUCCESS` or a caller-flagged stop) as `Ok(())`.
fn interpret_enum_windows_result(
    result: winsafe::SysResult<()>,
    stopped_early: bool,
) -> Result<()> {
    match result {
        Ok(()) | Err(winsafe::co::ERROR::SUCCESS) => Ok(()),
        Err(_) if stopped_early => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn enum_windows_until(mut predicate: impl FnMut(winsafe::HWND) -> bool) -> Result<()> {
    let mut stopped_early = false;
    let result = winsafe::EnumWindows(|hwnd| {
        if !predicate(hwnd) {
            stopped_early = true;
            return false;
        }
        true
    });
    interpret_enum_windows_result(result, stopped_early)
}

/// Lift the outline window above the editors without stealing keyboard focus, so switching
/// between editor windows never buries the outline behind them while leaving non-QuanY apps alone.
pub(super) fn raise_without_focus(window: &WebviewWindow) -> Result<()> {
    if !window.is_visible()? || window.is_minimized()? {
        return Ok(());
    }
    let raw = window.hwnd()?.0 as usize;
    let mut raised = Ok(());
    enum_windows_until(|candidate| {
        if candidate.ptr() as usize == raw {
            raised = candidate
                .SetWindowPos(
                    winsafe::HwndPlace::Place(winsafe::co::HWND_PLACE::TOP),
                    winsafe::POINT::default(),
                    winsafe::SIZE::default(),
                    winsafe::co::SWP::NOMOVE
                        | winsafe::co::SWP::NOSIZE
                        | winsafe::co::SWP::NOACTIVATE,
                )
                .map_err(Into::into);
            return false;
        }
        true
    })?;
    raised
}

/// Geometry read straight from a live native window, without touching [`crate::storage::Library`].
#[derive(Clone, Debug)]
pub(super) struct CapturedGeometry {
    pub(super) geometry: Geometry,
    pub(super) pinned: bool,
    /// True when the size came from `WINDOWPLACEMENT.rcNormalPosition` (an outer rectangle rather
    /// than `inner_size`), so a stored normal inner size should win when only the frame differs.
    from_placement: bool,
}

/// Non-client frame padding (invisible DWM resize borders) around a borderless Windows frame.
const MAX_FRAME_DELTA: u32 = 32;

/// Keep the exact normal `inner_size` when a maximized/minimized window only differs from the
/// previously persisted geometry by Windows' non-client frame thickness, preventing gradual size
/// inflation across maximized restarts.
fn reconcile_geometry(captured: CapturedGeometry, previous: Option<&Geometry>) -> Geometry {
    let mut geometry = captured.geometry;
    if captured.from_placement {
        if let Some(prev) = previous {
            let dw = geometry.width.saturating_sub(prev.width);
            let dh = geometry.height.saturating_sub(prev.height);
            if prev.width > 0
                && prev.height > 0
                && prev.width <= geometry.width
                && prev.height <= geometry.height
                && dw <= MAX_FRAME_DELTA
                && dh <= MAX_FRAME_DELTA
            {
                geometry.width = prev.width;
                geometry.height = prev.height;
            }
        }
    }
    geometry
}

pub(super) fn apply_captured_geometry(layout: &mut WindowSession, captured: CapturedGeometry) {
    let pinned = captured.pinned;
    layout.geometry = Some(reconcile_geometry(captured, layout.geometry.as_ref()));
    layout.pinned = pinned;
}

pub(super) fn capture_window_geometry(window: &WebviewWindow) -> Result<CapturedGeometry> {
    let maximized = window.is_maximized()?;
    let from_placement = maximized || window.is_minimized()?;
    let (position, size) = if from_placement {
        // WINDOWPLACEMENT reports the normal rectangle in work-area coordinates.
        let raw = window.hwnd()?.0 as usize;
        let mut placement = None;
        enum_windows_until(|candidate| {
            if candidate.ptr() as usize == raw {
                let mut normal = winsafe::WINDOWPLACEMENT::default();
                placement = Some(
                    candidate
                        .GetWindowPlacement(&mut normal)
                        .map(|()| normal.rcNormalPosition),
                );
                return false;
            }
            true
        })?;
        let normal = placement.ok_or("Native editor window missing during geometry capture")??;
        let monitor = window
            .current_monitor()?
            .ok_or("Editor window has no display")?;
        let dx = monitor.work_area().position.x - monitor.position().x;
        let dy = monitor.work_area().position.y - monitor.position().y;
        let x = normal.left + dx;
        let y = normal.top + dy;
        (
            PhysicalPosition::new(x, y),
            PhysicalSize::new(
                normal.right.saturating_sub(normal.left).max(1) as u32,
                normal.bottom.saturating_sub(normal.top).max(1) as u32,
            ),
        )
    } else {
        (window.outer_position()?, window.inner_size()?)
    };
    Ok(CapturedGeometry {
        geometry: Geometry {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
            maximized,
        },
        pinned: window.is_always_on_top()?,
        from_placement,
    })
}

pub(super) fn capture_geometry_by_id(app: &AppHandle, id: &str) -> Result<CapturedGeometry> {
    let window = live(app, id)?;
    capture_window_geometry(&window)
}

/// Snapshot the live geometry of every open main editor without holding [`crate::storage::Library`].
pub(super) fn capture_all_live_geometries(app: &AppHandle) -> HashMap<String, CapturedGeometry> {
    let mut captured = HashMap::new();
    for (id, window) in app.webview_windows() {
        if super::is_main_editor(&id) {
            if let Ok(geometry) = capture_window_geometry(&window) {
                captured.insert(id, geometry);
            }
        }
    }
    captured
}

fn persist_captured_layouts(
    db: &mut rusqlite::Connection,
    captured: &HashMap<String, CapturedGeometry>,
) -> Result<()> {
    let tx = db.transaction()?;
    for mut layout in super::session::list(&tx)? {
        if let Some(geometry) = captured.get(&layout.id).cloned() {
            apply_captured_geometry(&mut layout, geometry);
            super::session::save(&tx, &mut layout)?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn save_layouts(app: &AppHandle) -> Result<()> {
    // Capture every live Win32 rect *before* taking the library mutex so no native call runs
    // under `Library::access`.
    let captured = capture_all_live_geometries(app);
    app.state::<crate::storage::Library>()
        .access(|crate::storage::Session { db, .. }| persist_captured_layouts(db, &captured))
}

/// Best-effort non-blocking layout save used during emergency force-exit.
pub fn try_save_layouts(app: &AppHandle) {
    let captured = capture_all_live_geometries(app);
    if let Some(Err(error)) = app
        .state::<crate::storage::Library>()
        .try_access(|crate::storage::Session { db, .. }| persist_captured_layouts(db, &captured))
    {
        eprintln!("Could not save window layouts during force exit: {error}");
    }
}

/// Write the live geometry of one window back without broadcasting `windows-changed`, so a
/// drag or resize never causes the other windows to repaint mid-gesture.
pub(super) fn persist_geometry(app: &AppHandle, id: &str, ticket: u64) -> Result<()> {
    if app
        .state::<super::lifecycle::Coordinator>()
        .writes_blocked()
    {
        return Ok(());
    }
    let manager = app.state::<WindowManager>();
    if !manager.geometry().claim(id, ticket) {
        return Ok(());
    }
    let Some(window) = app.get_webview_window(id) else {
        return Ok(());
    };
    let captured = capture_window_geometry(&window)?;
    app.state::<crate::storage::Library>()
        .access(|crate::storage::Session { db, .. }| {
            if app
                .state::<super::lifecycle::Coordinator>()
                .writes_blocked()
            {
                return Ok(());
            }
            let tx = db.transaction()?;
            let mut layout = super::session::require(&tx, id)?;
            apply_captured_geometry(&mut layout, captured);
            super::session::save(&tx, &mut layout)?;
            tx.commit()?;
            Ok(())
        })
}

/// Ask the debounce scheduler to persist geometry after the window settles.
pub fn schedule_geometry(app: &AppHandle, id: &str) {
    let ticket = app.state::<WindowManager>().geometry().ticket(id);
    let app = app.clone();
    let id = id.to_owned();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(GEOMETRY_DEBOUNCE).await;
        if let Err(error) =
            super::on_main(&app, move |app| persist_geometry(app, &id, ticket)).await
        {
            eprintln!("Could not persist window geometry: {error}");
        }
    });
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TabDropTarget {
    MergeInto { window_id: String },
    DetachAt { x: i32, y: i32 },
}

#[derive(Clone, Deserialize, Serialize)]
struct TabMergePreview<'a> {
    source_window: &'a str,
    active: bool,
}

fn tab_drop_height(ui_scale: UiScale, dpi_scale: f64, viewport: LogicalSize<f64>) -> i32 {
    // Small viewports cap the titlebar at 1×. Keep the standard hit band there,
    // including the invisible resize border around the client area.
    let factor = if viewport.width <= 380.0 || viewport.height <= 280.0 {
        1.0
    } else {
        ui_scale.factor()
    };
    (56.0 * factor * dpi_scale).round() as i32
}

pub fn probe_tab_drop(app: &AppHandle, source_id: &str) -> Result<TabDropTarget> {
    live(app, source_id)?;
    let point = winsafe::GetCursorPos()?;
    let manager = app.state::<WindowManager>();
    let ui_scale = match manager.ui_scale() {
        Some(scale) => scale,
        None => {
            let scale: UiScale = app.state::<crate::storage::Library>().access(
                |crate::storage::Session { db, .. }| crate::storage::pref(db, "ui_scale"),
            )?;
            manager.set_ui_scale(scale);
            scale
        }
    };
    let mut hits = HashMap::new();
    for (id, window) in app.webview_windows() {
        if !super::is_main_editor(&id)
            || id == source_id
            || !window.is_visible()?
            || window.is_minimized()?
        {
            continue;
        }
        let position = window.outer_position()?;
        let size = window.outer_size()?;
        let dpi = window.scale_factor()?;
        let bar = tab_drop_height(ui_scale, dpi, window.inner_size()?.to_logical(dpi));
        if point.x >= position.x
            && point.x < position.x + size.width as i32
            && point.y >= position.y
            && point.y < position.y + bar
        {
            hits.insert(window.hwnd()?.0 as usize, id);
        }
    }
    let mut target = None;
    if !hits.is_empty() {
        enum_windows_until(|candidate| {
            if let Some(found) = hits.remove(&(candidate.ptr() as usize)) {
                target = Some(found);
                return false;
            }
            true
        })?;
    }
    clear_preview(app, source_id, target.as_deref())?;
    Ok(match target {
        Some(window_id) => TabDropTarget::MergeInto { window_id },
        None => TabDropTarget::DetachAt {
            x: point.x,
            y: point.y,
        },
    })
}

pub fn clear_preview(app: &AppHandle, source: &str, target: Option<&str>) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut previews = manager.drag().lock();
    if previews.get(source).map(String::as_str) == target {
        return Ok(());
    }
    if let Some(old) = previews.remove(source) {
        app.emit_to(
            EventTarget::webview_window(old),
            "tab-merge-preview",
            TabMergePreview {
                source_window: source,
                active: false,
            },
        )?;
    }
    if let Some(target) = target {
        previews.insert(source.to_owned(), target.to_owned());
        app.emit_to(
            EventTarget::webview_window(target),
            "tab-merge-preview",
            TabMergePreview {
                source_window: source,
                active: true,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_drop_height_scales_with_interface_size_and_window_dpi() {
        let regular = LogicalSize::new(540.0, 420.0);
        assert_eq!(tab_drop_height(UiScale::Compact, 1.0, regular), 50);
        assert_eq!(tab_drop_height(UiScale::Standard, 1.0, regular), 56);
        assert_eq!(tab_drop_height(UiScale::Comfortable, 1.0, regular), 64);
        assert_eq!(tab_drop_height(UiScale::Large, 1.0, regular), 73);
        assert_eq!(tab_drop_height(UiScale::Large, 1.5, regular), 109);
        assert_eq!(
            tab_drop_height(UiScale::Large, 1.5, LogicalSize::new(280.0, 180.0)),
            84
        );
        assert_eq!(
            tab_drop_height(UiScale::Compact, 1.0, LogicalSize::new(416.0, 280.0)),
            56
        );
    }

    #[test]
    fn placement_capture_preserves_normal_inner_size_without_frame_inflation() {
        let previous = Geometry {
            x: 100,
            y: 80,
            width: 1040,
            height: 740,
            maximized: false,
        };
        // Maximized WINDOWPLACEMENT returns the outer rect (16px wider, 8px taller from DWM frame).
        let placement = CapturedGeometry {
            geometry: Geometry {
                x: 100,
                y: 80,
                width: 1056,
                height: 748,
                maximized: true,
            },
            pinned: false,
            from_placement: true,
        };
        let reconciled = reconcile_geometry(placement, Some(&previous));
        assert_eq!((reconciled.width, reconciled.height), (1040, 740));
        assert!(reconciled.maximized);

        // A genuinely different normal size (e.g. resized by 200px) adopts the new dimensions.
        let resized = CapturedGeometry {
            geometry: Geometry {
                x: 50,
                y: 50,
                width: 1280,
                height: 900,
                maximized: true,
            },
            pinned: true,
            from_placement: true,
        };
        let reconciled = reconcile_geometry(resized, Some(&previous));
        assert_eq!((reconciled.width, reconciled.height), (1280, 900));

        // Direct normal-state capture always replaces previous dimensions verbatim.
        let normal = CapturedGeometry {
            geometry: Geometry {
                x: 100,
                y: 80,
                width: 1050,
                height: 745,
                maximized: false,
            },
            pinned: false,
            from_placement: false,
        };
        let reconciled = reconcile_geometry(normal, Some(&previous));
        assert_eq!((reconciled.width, reconciled.height), (1050, 745));
    }

    #[test]
    fn enum_windows_until_treats_early_stop_as_success() -> Result<()> {
        assert!(interpret_enum_windows_result(Ok(()), false).is_ok());
        assert!(interpret_enum_windows_result(Err(winsafe::co::ERROR::SUCCESS), true).is_ok());
        assert!(interpret_enum_windows_result(Err(winsafe::co::ERROR::SUCCESS), false).is_ok());
        assert!(
            interpret_enum_windows_result(Err(winsafe::co::ERROR::INVALID_PARAMETER), true).is_ok()
        );
        assert!(
            interpret_enum_windows_result(Err(winsafe::co::ERROR::INVALID_PARAMETER), false)
                .is_err()
        );

        let mut seen = 0usize;
        enum_windows_until(|_| {
            seen += 1;
            false
        })?;
        assert!(seen <= 1);
        Ok(())
    }

    #[test]
    fn geometry_probe_uses_window_center_not_dwm_left_border() {
        // Window sitting on secondary monitor at x=1920 has outer_position x = 1913 due to DWM
        // invisible 7px border; the center falls cleanly inside monitor 2.
        let secondary = Geometry {
            x: 1913,
            y: 100,
            width: 1040,
            height: 740,
            maximized: false,
        };
        let (px, py) = geometry_probe_point(&secondary);
        assert!(px >= 1920, "probe x={px} must fall inside monitor 2");
        assert_eq!((px, py), (1913 + 520, 100 + 370));
    }
}
