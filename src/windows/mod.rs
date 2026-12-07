//! Window lifecycle, routing and the native window layer.
//!
//! This module used to be one 2,200-line file that mixed `Win32` calls, geometry probing, the
//! first-frame gate, close history, layout snapshots and tab routing. It is now split by
//! responsibility, and every public name it used to expose is re-exported here so the rest of
//! the crate keeps calling `crate::windows::…` exactly as before:
//!
//! | module | owns |
//! | --- | --- |
//! | [`manager`] | `WindowManager`, the per-concern state holders, the label guards, `on_main` |
//! | [`native`] | every `winsafe`/`tauri` window call: construction, placement, first frame, geometry, tab-drop probes |
//! | [`history`] | the close history, the close-burst guard and layout snapshots |
//! | [`routing`] | restore, summon, open, and every tab/window transfer |
//! | [`lifecycle`] | the close/flush coordinator and update installation |
//! | [`session`] | the persisted window layout rows |
//! | [`outline_window`] | the standalone outline panel and its placement |
pub mod history;
pub mod lifecycle;
pub mod manager;
pub mod native;
pub mod outline;
pub mod outline_window;
pub mod routing;
pub mod session;

pub use history::{
    delete_layout_snapshot, guard_burst_on_last_window, list_layout_snapshots, reopen_last_closed,
    restore_layout_snapshot, save_layout_snapshot, validate_layout_snapshot,
};
pub use manager::{
    active_editor_id, bootstrap, is_main_editor, is_outline_window, live_sessions, on_main,
    require_app_window, require_editor, FirstFrameSignal, WindowBootstrap, WindowManager, SETTINGS,
    TOOL_OUTLINE,
};
pub use native::{
    clear_preview, complete_first_frame, open_settings, probe_tab_drop, save_layouts,
    schedule_geometry, update_titles, TabDropTarget,
};
pub use outline::{CachedOutline, OutlineCache, OutlineEntry};
pub use routing::{
    agent_draft, agent_windows, attach_document, bind_folder, close_tab, close_window, detach_tab,
    focus_document, jump_to_line, merge_all_windows, open_new_editor, open_paths, restore,
    set_pinned, summon_all_editors, summon_main, transfer_tab, OpenOptions,
};
pub use session::{WindowSession, WindowTab};

use crate::{
    error::Result,
    folders::WorkspaceWatch,
    storage::{Library, Session},
};
use native::{construct, focus};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, EventTarget, Manager, WebviewWindow};

/// A pending `doc-jump` for a window that has not finished bootstrapping yet.
#[derive(Clone, Serialize)]
pub(super) struct DocumentJump {
    pub(super) doc_id: i64,
    pub(super) line: Option<usize>,
}

fn live(app: &AppHandle, id: &str) -> Result<WebviewWindow> {
    app.get_webview_window(id)
        .ok_or_else(|| format!("Window {id} has closed").into())
}

fn acquire_watch(app: &AppHandle, layout: &WindowSession) {
    if let Some(folder) = &layout.folder {
        app.state::<WorkspaceWatch>().acquire(folder);
    }
}

fn destroy_window(app: &AppHandle, layout: &WindowSession, check_outline: bool) -> Result<()> {
    let window = live(app, &layout.id)?;
    clear_preview(app, &layout.id, None)?;
    window.destroy()?;
    unregister(app, layout);
    if check_outline {
        // The outline panel never keeps the application alive or triggers the restore path, so it
        // goes with the last editor that is left.
        outline_window::close_if_no_editors(app, &layout.id)?;
    }
    app.emit("windows-changed", ())?;
    Ok(())
}

fn destroy(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    destroy_window(app, layout, true)
}

/// Tear down an old editor while restoring a layout snapshot, where the replacement editors have
/// already been constructed so the outline panel stays open and follows them.
fn destroy_for_restore(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    destroy_window(app, layout, false)
}

/// Drop every trace of a window that was destroyed.
fn unregister(app: &AppHandle, layout: &WindowSession) {
    app.state::<WindowManager>().forget(&layout.id);
    if let Some(folder) = &layout.folder {
        app.state::<WorkspaceWatch>().release(folder);
    }
}

/// Build and register the native window for a layout whose rows are already committed, without
/// broadcasting `windows-changed`. Used while restoring a session, where the windows are only
/// announced once they are ready to be shown.
fn spawn_window(app: &AppHandle, layout: &WindowSession) -> Result<WebviewWindow> {
    let window = construct(app, layout)?;
    acquire_watch(app, layout);
    Ok(window)
}

/// Build the native window for a freshly committed layout, **outside** [`Library::access`].
/// If constructing the WebView fails, the newly inserted database row is erased in a short
/// compensating transaction so no orphaned session row is left behind.
fn spawn_committed_window(
    app: &AppHandle,
    layout: &WindowSession,
    broadcast: bool,
) -> Result<WebviewWindow> {
    match construct(app, layout) {
        Ok(window) => {
            acquire_watch(app, layout);
            if broadcast {
                app.emit("windows-changed", ())?;
            }
            Ok(window)
        }
        Err(error) => {
            let _ = app.state::<Library>().access(|Session { db, .. }| {
                session::erase(db, &layout.id)?;
                Ok(())
            });
            Err(error)
        }
    }
}

/// Persist a brand-new editor row in SQLite without touching any native window.
fn create_editor_layout(
    app: &AppHandle,
    db: &mut rusqlite::Connection,
    folder: Option<PathBuf>,
    tab: Option<WindowTab>,
    visible: bool,
) -> Result<WindowSession> {
    let tx = db.transaction()?;
    let mut layout = WindowSession::new(app.state::<WindowManager>().next_id());
    layout.folder = folder;
    if let Some(tab) = tab {
        layout.insert_tab(tab, 0);
    } else {
        layout.add_scratch(&tx)?;
    }
    session::save(&tx, &mut layout)?;
    if visible {
        session::raise(&tx, &layout.id)?;
    }
    tx.commit()?;
    Ok(layout)
}

/// Two-phase editor creation: commit the row inside a short [`Library::access`], then build and
/// focus the native WebView2 window after the mutex is released.
fn new_editor(
    app: &AppHandle,
    folder: Option<PathBuf>,
    tab: Option<WindowTab>,
    visible: bool,
) -> Result<WindowSession> {
    let layout = app
        .state::<Library>()
        .access(|Session { db, .. }| create_editor_layout(app, db, folder, tab, visible))?;
    let window = spawn_committed_window(app, &layout, true)?;
    if visible {
        focus(app, &window)?;
    }
    Ok(layout)
}

/// Push a layout to its window: the session, any external conflicts it holds, and the
/// crate-wide `windows-changed` broadcast that keeps every other window in sync.
pub fn emit_session(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    app.emit_to(
        EventTarget::webview_window(&layout.id),
        "window-session-changed",
        layout,
    )?;
    let watches = crate::events::emit::watch(app);
    for tab in &layout.tabs {
        if let Some(conflict) = watches.conflict(tab.doc_id) {
            app.emit_to(
                EventTarget::webview_window(&layout.id),
                "doc-external-conflict",
                conflict,
            )?;
        }
    }
    app.emit("windows-changed", ())?;
    Ok(())
}

pub fn update_layout(
    app: &AppHandle,
    id: &str,
    edit: impl FnOnce(&rusqlite::Connection, &mut WindowSession) -> Result<()>,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let layout = app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        edit(&tx, &mut layout)?;
        session::save(&tx, &mut layout)?;
        tx.commit()?;
        Ok(layout)
    })?;
    emit_session(app, &layout)?;
    Ok(layout)
}
