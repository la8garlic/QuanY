//! Every native window call lives here: WebView construction, placement, the first-frame gate,
//! the Win32 probes behind cross-window tab drops, and the geometry write-back.
//!
//! Keeping the `winsafe`/`tauri` window APIs in one module means a change to how a window is
//! created or measured has exactly one home, and the routing module above it only decides *which*
//! window to act on.
use super::{
    card::{
        ReferenceCard, CARD_HEIGHT, CARD_MIN_HEIGHT, CARD_MIN_WIDTH, CARD_WIDTH,
    },
    live,
    manager::{FirstFrameSignal, ShowStep, WindowManager},
    session::{Geometry, WindowSession},
    SETTINGS,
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

pub fn update_titles(app: &AppHandle) -> Result<()> {
    let profile = app.state::<RuntimeProfile>();
    for (id, window) in app.webview_windows() {
        if id == SETTINGS {
            window.set_title(settings_title())?;
        } else if super::is_main_editor(&id) {
            window.set_title(&window_title(&profile))?;
        }
    }
    Ok(())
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
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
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
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    if let Err(error) = position_window(app, &window, layout) {
        window.destroy()?;
        return Err(error);
    }
    await_first_frame(app, &window, None);
    Ok(window)
}

/// A light read-only comparison window: one viewport, a minimal title bar, a small default
/// size and no folder binding. Its position is decided by the spatial coordinator.
pub(super) fn construct_reference(
    app: &AppHandle,
    layout: &WindowSession,
) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label.clone_from(&layout.id);
    config.title = tr("泉涌 · 对照", "QuanY · Reference").into();
    config.visible = false;
    config.focus = false;
    config.center = false;
    config.width = 420.0;
    config.height = 520.0;
    config.min_width = Some(320.0);
    config.min_height = Some(260.0);
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    {
        config.url = tauri::WebviewUrl::App(env!("QUANY_FRONTEND_ENTRY").into());
    }
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    await_first_frame(app, &window, None);
    Ok(window)
}

/// A transient tool panel (`tool-dir` / `tool-outline`). It carries a hash route instead of a
/// session row, so the front end renders the panel shell rather than a document.
pub(super) fn construct_tool(app: &AppHandle, label: &str) -> Result<WebviewWindow> {
    let (title, width, height, min_width, min_height) = match label {
        super::TOOL_DIRECTORY => (
            tr("泉涌 · 目录", "QuanY · Folders"),
            240.0,
            460.0,
            200.0,
            280.0,
        ),
        super::TOOL_OUTLINE => (
            tr("泉涌 · 大纲", "QuanY · Outline"),
            240.0,
            380.0,
            200.0,
            240.0,
        ),
        other => return Err(format!("Unknown tool window: {other}").into()),
    };
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label = label.to_owned();
    config.title = title.into();
    config.visible = false;
    config.focus = false;
    config.center = false;
    config.width = width;
    config.height = height;
    config.min_width = Some(min_width);
    config.min_height = Some(min_height);
    config.always_on_top = false;
    config.skip_taskbar = true;
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    {
        config.url =
            tauri::WebviewUrl::App(format!("{}#{label}", env!("QUANY_FRONTEND_ENTRY")).into());
    }
    #[cfg(not(feature = "custom-protocol"))]
    {
        config.url = tauri::WebviewUrl::App(format!("index.html#{label}").into());
    }
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    await_first_frame(app, &window, None);
    Ok(window)
}

/// A torn-out reference card: a small, undecorated, always-on-top note that renders an excerpt
/// instead of a document. It carries the card id as a hash query so the front end knows which
/// excerpt to ask for on its first frame.
pub(super) fn construct_card(app: &AppHandle, card: &ReferenceCard) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label.clone_from(&card.id);
    config.title = tr("泉涌 · 参考卡", "QuanY · Note").into();
    config.visible = false;
    config.focus = false;
    config.center = false;
    config.decorations = false;
    config.width = CARD_WIDTH;
    config.height = CARD_HEIGHT;
    config.min_width = Some(CARD_MIN_WIDTH);
    config.min_height = Some(CARD_MIN_HEIGHT);
    config.always_on_top = true;
    config.skip_taskbar = true;
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    let entry = env!("QUANY_FRONTEND_ENTRY");
    #[cfg(not(feature = "custom-protocol"))]
    let entry = "index.html";
    config.url = tauri::WebviewUrl::App(format!("{entry}#ref-card?id={}", card.id).into());
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    await_first_frame(app, &window, None);
    Ok(window)
}

fn position_window(app: &AppHandle, window: &WebviewWindow, layout: &WindowSession) -> Result<()> {
    let cursor = winsafe::GetCursorPos()?;
    let location = layout
        .geometry
        .as_ref()
        .map_or((cursor.x, cursor.y), |g| (g.x, g.y));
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

pub(super) fn capture_geometry(app: &AppHandle, layout: &mut WindowSession) -> Result<()> {
    let window = live(app, &layout.id)?;
    let maximized = window.is_maximized()?;
    let (position, size) = if maximized || window.is_minimized()? {
        // WINDOWPLACEMENT reports the normal rectangle in work-area coordinates.
        let raw = window.hwnd()?.0 as usize;
        let mut placement = None;
        winsafe::EnumWindows(|candidate| {
            if candidate.ptr() as usize == raw {
                let mut normal = winsafe::WINDOWPLACEMENT::default();
                placement = Some(
                    candidate
                        .GetWindowPlacement(&mut normal)
                        .map(|()| normal.rcNormalPosition),
                );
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
                (normal.right - normal.left) as u32,
                (normal.bottom - normal.top) as u32,
            ),
        )
    } else {
        (window.outer_position()?, window.inner_size()?)
    };
    layout.geometry = Some(Geometry {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized,
    });
    layout.pinned = window.is_always_on_top()?;
    Ok(())
}

pub fn save_layouts(app: &AppHandle) -> Result<()> {
    app.state::<crate::storage::Library>()
        .access(|crate::storage::Session { db, .. }| {
            let tx = db.transaction()?;
            for mut layout in super::session::list(&tx)? {
                if super::manager::listed_window(app, &layout.id) {
                    capture_geometry(app, &mut layout)?;
                    super::session::save(&tx, &mut layout)?;
                }
            }
            tx.commit()?;
            Ok(())
        })
}

/// Write the live geometry of one window back without broadcasting `windows-changed`, so a
/// drag or resize never causes the other windows to repaint mid-gesture.
pub(super) fn persist_geometry(app: &AppHandle, id: &str, ticket: u64) -> Result<()> {
    let manager = app.state::<WindowManager>();
    if !manager.geometry().claim(id, ticket) || app.get_webview_window(id).is_none() {
        return Ok(());
    }
    app.state::<crate::storage::Library>()
        .access(|crate::storage::Session { db, .. }| {
            let tx = db.transaction()?;
            let mut layout = super::session::require(&tx, id)?;
            capture_geometry(app, &mut layout)?;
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
    let ui_scale = app
        .state::<crate::storage::Library>()
        .access(|crate::storage::Session { db, .. }| crate::storage::pref(db, "ui_scale"))?;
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
        winsafe::EnumWindows(|candidate| {
            if target.is_none() {
                target = hits.remove(&(candidate.ptr() as usize));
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
}
