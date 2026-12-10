//! Window and tab lifecycle: bootstrap, the first-frame handshake, tab activation and drags,
//! layout snapshots, the flush/exit handshake, and opening a new standalone window.
use super::Ipc;
use crate::{
    events::emit::{emit_reload, with_library},
    files,
    storage::{self, Place, Session},
    windows::{
        self as win, lifecycle,
        session::{self, WindowSession},
        CachedOutline, OutlineCache, OutlineEntry, TabDropTarget, WindowBootstrap, WindowManager,
    },
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[tauri::command(rename_all = "snake_case")]
pub async fn window_bootstrap(app: AppHandle, window: WebviewWindow) -> Ipc<WindowBootstrap> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, library, Session { db, .. }| {
        win::bootstrap(app, library, db, &id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn window_first_frame(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: Option<i64>,
) -> Ipc<()> {
    win::require_app_window(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| {
        win::complete_first_frame(app, &id, win::FirstFrameSignal::Rendered(doc_id))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_windows(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<WindowSession>> {
    win::require_editor(&window)?;
    with_library(app, |app, _, Session { db, .. }| {
        win::live_sessions(app, db)
    })
    .await
}

/// Run a pure-library window mutation off the Win32 main thread so SQLite contention never stalls
/// the UI message loop.
async fn on_worker<T: Send + 'static>(
    action: impl FnOnce() -> crate::error::Result<T> + Send + 'static,
) -> Ipc<T> {
    tauri::async_runtime::spawn_blocking(move || action().map_err(|error| error.to_string()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_scratch(app: AppHandle, window: WebviewWindow) -> Ipc<i64> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    on_worker(move || {
        let layout = win::update_layout(&app, &id, |db, layout| {
            layout.add_scratch(db)?;
            Ok(())
        })?;
        Ok(layout.active_tab.expect("new scratch is active"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn activate_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    let window_id = id.clone();
    let worker_app = app.clone();
    let session = on_worker(move || {
        win::update_layout(&worker_app, &id, |_, layout| layout.activate(tab_id))
    })
    .await?;
    app.state::<crate::events::EventBus>()
        .emit(quany_protocol::BridgeEvent::DocumentFocus {
            ts_ms: crate::events::now_ms(),
            window_id,
            doc_id: session.active_doc,
        });
    Ok(session)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn move_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    on_worker(move || {
        win::update_layout(&app, &id, |_, layout| {
            let from = layout.tab_index(tab_id)?;
            let tab = layout.tabs.remove(from);
            layout.tabs.insert(position.min(layout.tabs.len()), tab);
            layout.sync_active();
            Ok(())
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_tab_read_only(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    read_only: bool,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    on_worker(move || {
        win::update_layout(&app, &id, |_, layout| {
            let position = layout.tab_index(tab_id)?;
            layout.tabs[position].read_only = read_only;
            Ok(())
        })
    })
    .await
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum NewWindow {
    Empty,
    Document {
        doc_id: i64,
        read_only: bool,
        /// Inherit the reading position of the viewport that asked for the new window.
        #[serde(default)]
        place: Option<Place>,
    },
    Path {
        path: PathBuf,
        /// Open the file read-only, which is what the directory tree's "open read-only" asks for.
        #[serde(default)]
        read_only: bool,
    },
}

#[tauri::command(rename_all = "snake_case")]
pub async fn new_standalone_window(
    app: AppHandle,
    window: WebviewWindow,
    target: NewWindow,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let (folder, tab) = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        match target {
            NewWindow::Empty => Ok((None, None)),
            NewWindow::Document {
                doc_id,
                read_only,
                place,
            } => {
                tracked.track_best_effort(db, doc_id)?;
                let mut tab = session::WindowTab::new(doc_id, read_only);
                if let Some(place) = place {
                    tab.place = place;
                }
                Ok((None, Some(tab)))
            }
            NewWindow::Path { path, read_only } => {
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    emit_reload(app, db, &file)?;
                    Ok((None, Some(session::WindowTab::new(file.id, read_only))))
                }
            }
        }
    })
    .await?;
    win::on_main(&app, move |app| win::open_new_editor(app, folder, tab)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn focus_window_document(
    app: AppHandle,
    window: WebviewWindow,
    window_id: String,
    doc_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, move |app| {
        win::focus_document(app, &window_id, doc_id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_tab(app: AppHandle, window: WebviewWindow, tab_id: i64) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    on_worker(move || win::close_tab(&app, &id, tab_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_editor_window(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::close(app.clone(), window.label().to_owned()).await?;
    if app.state::<lifecycle::Coordinator>().is_exiting() {
        // Every WebView2 window was already destroyed before `app.exit(0)`; returning `Ok(())`
        // would post an IPC reply to the dead HWND and log `ERROR_INVALID_WINDOW_HANDLE` in wry.
        std::future::pending().await
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_window_pinned(
    app: AppHandle,
    window: WebviewWindow,
    pinned: bool,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::set_pinned(app, &id, pinned)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_main(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, win::summon_main).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_all_editors(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, win::summon_all_editors).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
) -> Ipc<storage::LayoutSnapshotSummary> {
    win::require_editor(&window)?;
    win::on_main(&app, move |app| win::save_layout_snapshot(app, &name)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_layout_snapshots(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Vec<storage::LayoutSnapshotSummary>> {
    win::require_editor(&window)?;
    on_worker(move || win::list_layout_snapshots(&app)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn restore_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::restore_layout(app, snapshot_id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    on_worker(move || win::delete_layout_snapshot(&app, snapshot_id)).await
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_app_window(&window)?;
    win::on_main(&app, move |app| win::open_settings(app, &window)).await
}

fn source(window: &WebviewWindow, label: &str) -> Ipc<()> {
    win::require_editor(window)?;
    if window.label() == label {
        Ok(())
    } else {
        Err("Only the source window can drive a tab drag".to_owned())
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn probe_tab_drop(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
) -> Ipc<TabDropTarget> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| win::probe_tab_drop(app, &source_window)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_tab_drop(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::clear_preview(app, &id, None)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn detach_tab(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
    tab_id: i64,
    screen_x: i32,
    screen_y: i32,
    inherit_folder: bool,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| {
        win::detach_tab(
            app,
            &source_window,
            tab_id,
            screen_x,
            screen_y,
            inherit_folder,
        )
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn transfer_tab(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
    target_window: String,
    tab_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| {
        win::transfer_tab(app, &source_window, &target_window, tab_id, position)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn merge_all_windows(
    app: AppHandle,
    window: WebviewWindow,
    target_window: String,
) -> Ipc<WindowSession> {
    source(&window, &target_window)?;
    lifecycle::merge(app, target_window).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reopen_last_closed(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Option<WindowSession>> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::reopen_last_closed(app, &id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn acknowledge_window_flush(
    app: AppHandle,
    window: WebviewWindow,
    result: lifecycle::FlushResult,
) -> Ipc<()> {
    win::require_editor(&window)?;
    app.state::<lifecycle::Coordinator>()
        .acknowledge(window.label(), result)
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn request_app_exit(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::exit(app).await?;
    // Every WebView2 window was already destroyed before `app.exit(0)`; returning `Ok(())` would
    // post an IPC reply to the dead HWND and log `ERROR_INVALID_WINDOW_HANDLE` in wry.
    std::future::pending().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn report_window_crash(
    app: AppHandle,
    window: WebviewWindow,
    message: String,
) -> Ipc<()> {
    win::require_app_window(&window)?;
    let id = window.label().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        crate::crash::record_frontend_crash(&id, &message);
        app.state::<WindowManager>().mark_crashed(&id);
        app.state::<lifecycle::Coordinator>()
            .cancel_pending_window(&id);
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn log_window_error(window: WebviewWindow, message: String) -> Ipc<()> {
    win::require_app_window(&window)?;
    let id = window.label().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        crate::crash::record_frontend_error(&id, &message)
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn force_close_window(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_app_window(&window)?;
    let id = window.label().to_owned();
    app.state::<WindowManager>().mark_crashed(&id);
    app.state::<lifecycle::Coordinator>()
        .cancel_pending_window(&id);
    if win::is_main_editor(&id) {
        lifecycle::force_close(app.clone(), id).await?;
        if app.state::<lifecycle::Coordinator>().is_exiting() {
            std::future::pending().await
        }
        return Ok(());
    }
    if win::is_outline_window(&id) {
        win::on_main(&app, win::outline_window::close_outline).await?;
        return Ok(());
    }
    win::on_main(&app, move |app| {
        if let Some(target) = app.get_webview_window(&id) {
            let _ = target.destroy();
        }
        Ok(())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn request_force_exit(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_app_window(&window)?;
    lifecycle::force_exit(app).await?;
    std::future::pending().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_outline_window(app: AppHandle, window: WebviewWindow) -> Ipc<bool> {
    win::require_editor(&window)?;
    let host = window.label().to_owned();
    // The editor that asks for the panel is the one it has to follow, so it becomes the active
    // host before the panel is constructed — otherwise a background editor's stale outline wins.
    app.state::<WindowManager>().set_active_editor(&host);
    win::on_main(&app, move |app| {
        win::outline_window::open_outline(app, &host)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_outline_window(app: AppHandle, window: WebviewWindow) -> Ipc<bool> {
    win::require_app_window(&window)?;
    win::on_main(&app, win::outline_window::close_outline).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn toggle_outline_window(app: AppHandle, window: WebviewWindow) -> Ipc<bool> {
    win::require_editor(&window)?;
    let host = window.label().to_owned();
    app.state::<WindowManager>().set_active_editor(&host);
    win::on_main(&app, move |app| {
        win::outline_window::toggle_outline(app, &host)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn is_outline_window_open(app: AppHandle, window: WebviewWindow) -> Ipc<bool> {
    win::require_app_window(&window)?;
    Ok(win::outline_window::is_open(&app))
}

/// Mirror an editor's outline into the cache the standalone panel reads.
///
/// Every editor window hears `outline-window-changed`, so an unfocused window with an empty draft
/// would otherwise overwrite the outline of the window the panel is actually following and blank
/// the panel. Only the active editor may publish unless the caller explicitly forces it, which is
/// what the focus handler and "open the panel right now" use.
#[tauri::command(rename_all = "snake_case")]
pub fn publish_outline(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    doc_title: String,
    items: Vec<OutlineEntry>,
    active_index: i32,
    force: Option<bool>,
) -> Ipc<()> {
    win::require_editor(&window)?;
    let manager = app.state::<WindowManager>();
    if force.unwrap_or(false) {
        manager.set_active_editor(window.label());
    } else if manager
        .active_editor()
        .as_deref()
        .is_some_and(|active| active != window.label())
    {
        return Ok(());
    }
    let outline = app
        .state::<OutlineCache>()
        .store(doc_id, doc_title, items, active_index);
    app.emit("outline-changed", outline)
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_cached_outline(app: AppHandle, window: WebviewWindow) -> Ipc<CachedOutline> {
    win::require_app_window(&window)?;
    Ok(app.state::<OutlineCache>().get())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn jump_window_line(
    app: AppHandle,
    window: WebviewWindow,
    target_window: Option<String>,
    doc_id: i64,
    line: usize,
) -> Ipc<()> {
    win::require_app_window(&window)?;
    let target = match target_window {
        Some(target) => target,
        None => {
            with_library(app.clone(), |app, _, Session { db, .. }| {
                win::active_editor_id(app, db)?
                    .ok_or_else(|| "No editor window is available".into())
            })
            .await?
        }
    };
    if !win::is_main_editor(&target) {
        return Err("The target must be a main editor window".to_owned());
    }
    win::jump_to_line(&app, &target, doc_id, Some(line)).map_err(|error| error.to_string())
}
