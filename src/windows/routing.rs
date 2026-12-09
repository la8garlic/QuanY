//! Routing: which window does an action land in, and how do tabs move between windows.
//!
//! Every public entry point here follows the same three-step shape — take the flush guard, do the
//! work inside one library transaction, then touch the native windows only after the lock is
//! released. Keeping the native calls at the end is what stops `Library::access` from being held
//! across a `WebView2` call that might re-enter the main thread.
use super::{
    create_editor_layout, destroy, emit_session,
    history::{self, Closed},
    live,
    manager::{listed_window, WindowManager},
    native::{
        apply_captured_geometry, capture_all_live_geometries, capture_geometry_by_id, focus,
        show_when_ready,
    },
    new_editor, on_main, session,
    session::{Geometry, WindowSession, WindowTab},
    spawn_committed_window, spawn_window, update_layout, DocumentJump,
};
use crate::{
    error::Result,
    events::emit::{emit_reload, with_library},
    files,
    storage::{self, Library, Session},
};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};

/// Build the native windows of the last session, or a single fresh one.
pub fn restore(app: &AppHandle, visible: bool) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let (layouts, fresh) = app.state::<Library>().access(|Session { db, tracked }| {
        let sessions = session::list(db)?;
        let restore: bool = storage::pref(db, "restore_session")?;
        if let Ok(scale) = storage::pref::<storage::UiScale>(db, "ui_scale") {
            manager.set_ui_scale(scale);
        }
        let max = sessions
            .iter()
            .filter_map(|layout| layout.id.strip_prefix("editor-")?.parse().ok())
            .max()
            .unwrap_or(0);
        manager.remember_editor_id(max);
        if !restore {
            let tx = db.transaction()?;
            session::erase_all(&tx)?;
            let mut removed_scratches = Vec::new();
            if storage::pref::<bool>(&tx, "silent_empty_draft")? {
                for layout in &sessions {
                    for tab in &layout.tabs {
                        if storage::delete_empty_scratch(&tx, tab.doc_id)? {
                            removed_scratches.push(tab.doc_id);
                        }
                    }
                }
            }
            tx.commit()?;
            let data_dir = &app.state::<crate::runtime::RuntimeProfile>().data_dir;
            for doc_id in removed_scratches {
                let _ = files::remove_scratch_assets(data_dir, doc_id);
            }
            let fresh = create_editor_layout(app, db, None, None, visible)?;
            return Ok((vec![fresh], true));
        }
        if sessions.is_empty() {
            let fresh = create_editor_layout(app, db, None, None, visible)?;
            return Ok((vec![fresh], true));
        }
        for layout in &sessions {
            for tab in &layout.tabs {
                tracked.track_best_effort(db, tab.doc_id)?;
            }
        }
        Ok((sessions, false))
    })?;
    // Native WebView2 construction runs strictly after the library lock is released.
    let mut editors = layouts.iter().peekable();
    while let Some(layout) = editors.next() {
        let window = if fresh {
            spawn_committed_window(app, layout, true)?
        } else {
            spawn_window(app, layout)?
        };
        if visible {
            show_when_ready(app, &window, editors.peek().is_none())?;
        }
    }
    Ok(())
}

pub fn open_new_editor(
    app: &AppHandle,
    folder: Option<PathBuf>,
    tab: Option<WindowTab>,
) -> Result<WindowSession> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    new_editor(app, folder, tab, true)
}

pub fn focus_document(app: &AppHandle, id: &str, doc_id: i64) -> Result<()> {
    let window = live(app, id)?;
    update_layout(app, id, |_, layout| {
        let position = layout.tab_position(doc_id)?;
        let tab_id = layout.tabs[position].tab_id;
        layout.activate(tab_id)
    })?;
    focus(app, &window)
}

/// The most recently used main editor that is still on screen, which is where a path opened
/// without `--new-window` lands.
fn recent_main(
    db: &rusqlite::Connection,
    is_live: impl Fn(&str) -> bool,
) -> Result<Option<WindowSession>> {
    Ok(session::list(db)?
        .into_iter()
        .rev()
        .find(|layout| is_live(&layout.id)))
}

/// Ids of the live main editor windows, in `z_order` order. Runs on a `db` the caller already
/// holds, so it can be called from inside `Library::access`.
fn live_editor_ids(app: &AppHandle, db: &rusqlite::Connection) -> Result<Vec<String>> {
    Ok(session::list(db)?
        .into_iter()
        .filter(|layout| app.get_webview_window(&layout.id).is_some())
        .map(|layout| layout.id)
        .collect())
}

/// Lift every surviving main editor to the foreground in `z_order` order and leave the most
/// recently used one focused. Windows that were already visible keep their relative order, so
/// a tiled layout stays tiled instead of collapsing into a single raised window.
///
/// This deliberately never touches [`Library`]: `std::sync::Mutex` is not reentrant, so calling
/// it from inside `Library::access` would deadlock the main thread for good.
fn raise_editor_windows(app: &AppHandle, ids: &[String]) -> Result<()> {
    for id in ids {
        let window = live(app, id)?;
        window.unminimize()?;
        super::native::reveal(&window, false)?;
    }
    if let Some(last) = ids.last() {
        live(app, last)?.set_focus()?;
    }
    Ok(())
}

/// Bring every open main editor window to the front at once.
pub fn summon_all_editors(app: &AppHandle) -> Result<()> {
    summon(app)
}

/// Bring the main editor windows back: every live one is raised, and when none is left a new
/// window takes over.
pub fn summon_main(app: &AppHandle) -> Result<()> {
    summon(app)
}

fn summon(app: &AppHandle) -> Result<()> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let ids = app
        .state::<Library>()
        .access(|Session { db, .. }| live_editor_ids(app, db))?;
    // Only once the library lock is released may windows be created or raised.
    if ids.is_empty() {
        new_editor(app, None, None, true)?;
    } else {
        raise_editor_windows(app, &ids)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
pub struct OpenOptions {
    pub new_window: bool,
    pub read_only: bool,
    pub create: bool,
    pub line: Option<usize>,
}

#[derive(Serialize)]
pub struct OpenedPath {
    pub window_id: String,
    pub doc_id: Option<i64>,
}

pub(crate) fn jump_to(app: &AppHandle, id: &str, jump: DocumentJump) -> Result<()> {
    let manager = app.state::<WindowManager>();
    if manager.is_ready(id) {
        app.emit_to(tauri::EventTarget::webview_window(id), "doc-jump", jump)?;
    } else {
        manager.remember_jump(id, jump);
    }
    Ok(())
}

/// Jump a main editor to a line, remembering the request while the window is still booting.
pub fn jump_to_line(app: &AppHandle, id: &str, doc_id: i64, line: Option<usize>) -> Result<()> {
    jump_to(app, id, DocumentJump { doc_id, line })
}

pub fn agent_windows(
    app: &AppHandle,
    db: &rusqlite::Connection,
) -> Result<Vec<(WindowSession, bool)>> {
    let manager = app.state::<WindowManager>();
    Ok(session::list(db)?
        .into_iter()
        .map(|layout| {
            let shown = manager.is_visible(&layout.id);
            (layout, shown)
        })
        .collect())
}

/// Drop an agent-authored draft into a scratch document, in the newest live window or a new one.
pub fn agent_draft(app: &AppHandle, new_window: bool, body: &str) -> Result<(i64, String)> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let (doc_id, layout, created_new) =
        app.state::<Library>().access(|Session { db, .. }| {
            let target = if new_window {
                None
            } else {
                recent_main(db, |id| app.get_webview_window(id).is_some())?.map(|layout| layout.id)
            };
            let tx = db.transaction()?;
            let doc_id = storage::insert_scratch_with_body(&tx, body)?;
            let tab = WindowTab::new(doc_id, false);
            if let Some(target) = target {
                let mut layout = session::require(&tx, &target)?;
                layout.insert_tab(tab, layout.tabs.len());
                session::save(&tx, &mut layout)?;
                session::raise(&tx, &target)?;
                tx.commit()?;
                Ok((doc_id, layout, false))
            } else {
                tx.commit()?;
                let layout = create_editor_layout(app, db, None, Some(tab), true)?;
                Ok((doc_id, layout, true))
            }
        })?;
    if created_new {
        let window = spawn_committed_window(app, &layout, true)?;
        focus(app, &window)?;
    } else {
        emit_session(app, &layout)?;
        focus(app, &live(app, &layout.id)?)?;
    }
    jump_to(app, &layout.id, DocumentJump { doc_id, line: None })?;
    Ok((doc_id, layout.id))
}

/// Open files or folders, honouring `--new-window`, `--read-only`, `--create` and `--line`.
pub async fn open_paths(
    app: &AppHandle,
    paths: Vec<PathBuf>,
    options: OpenOptions,
) -> std::result::Result<Vec<OpenedPath>, String> {
    let mut opened = Vec::with_capacity(paths.len());
    let mut new_target: Option<String> = None;
    for path in paths {
        let (folder, doc_id) = with_library(app.clone(), move |app, _, Session { db, tracked }| {
            app.state::<crate::windows::lifecycle::Coordinator>()
                .ensure_idle()?;
            if options.create && !path.try_exists()? {
                files::create_empty(&path)?;
            }
            let path = dunce::canonicalize(path)?;
            if path.is_dir() {
                Ok((Some(path), None))
            } else {
                let file = files::open_disk_file(db, tracked, &path)?;
                emit_reload(app, db, &file)?;
                Ok((None, Some(file.id)))
            }
        })
        .await?;
        let target = new_target.clone();
        let id = on_main(app, move |app| {
            app.state::<crate::windows::lifecycle::Coordinator>()
                .ensure_idle()?;
            let (layout, created_new, updated) =
                app.state::<Library>().access(|Session { db, .. }| {
                    let layouts: Vec<_> = session::list(db)?
                        .into_iter()
                        .filter(|layout| app.get_webview_window(&layout.id).is_some())
                        .collect();
                    let target = if options.new_window {
                        folder.is_none().then_some(target.as_deref()).flatten()
                    } else {
                        session::route(&layouts, folder.as_deref())
                    };
                    let target = target.filter(|id| {
                        app.get_webview_window(id).is_some()
                            && (!options.read_only
                                || !layouts.iter().any(|layout| {
                                    layout.id == *id
                                        && layout
                                            .tabs
                                            .iter()
                                            .any(|tab| Some(tab.doc_id) == doc_id && !tab.read_only)
                                }))
                    });
                    if let Some(id) = target {
                        let tx = db.transaction()?;
                        let mut layout = session::require(&tx, id)?;
                        let updated = if let Some(doc_id) = doc_id {
                            attach_tab(&mut layout, doc_id, options.read_only)?;
                            session::save(&tx, &mut layout)?;
                            true
                        } else {
                            false
                        };
                        session::raise(&tx, id)?;
                        tx.commit()?;
                        Ok((layout, false, updated))
                    } else {
                        let layout = create_editor_layout(
                            app,
                            db,
                            folder,
                            doc_id.map(|doc_id| WindowTab::new(doc_id, options.read_only)),
                            true,
                        )?;
                        Ok((layout, true, false))
                    }
                })?;
            if created_new {
                let window = spawn_committed_window(app, &layout, true)?;
                focus(app, &window)?;
            } else {
                if updated {
                    emit_session(app, &layout)?;
                }
                focus(app, &live(app, &layout.id)?)?;
            }
            if let Some(doc_id) = doc_id {
                jump_to(
                    app,
                    &layout.id,
                    DocumentJump {
                        doc_id,
                        line: options.line,
                    },
                )?;
            }
            Ok(layout.id)
        })
        .await?;
        if options.new_window {
            new_target = Some(id.clone());
        }
        opened.push(OpenedPath {
            window_id: id,
            doc_id,
        });
    }
    Ok(opened)
}

/// Attach a document to a window, reusing a viewport that already shows it.
///
/// Opening the same file twice from `Ctrl+O`, a folder search hit, `Alt+←/→`, a drop or
/// `quany open` must switch to the existing viewport; only an explicit clone creates a
/// second view of one document.
fn attach_tab(layout: &mut WindowSession, doc_id: i64, read_only: bool) -> Result<()> {
    match layout.tabs.iter().find(|tab| tab.doc_id == doc_id) {
        Some(existing) => {
            let tab_id = existing.tab_id;
            layout.activate(tab_id)
        }
        None => {
            layout.insert_tab(WindowTab::new(doc_id, read_only), layout.tabs.len());
            Ok(())
        }
    }
}

pub fn attach_document(
    app: &AppHandle,
    db: &mut rusqlite::Connection,
    id: &str,
    doc_id: i64,
    read_only: bool,
) -> Result<WindowSession> {
    let tx = db.transaction()?;
    let mut layout = session::require(&tx, id)?;
    attach_tab(&mut layout, doc_id, read_only)?;
    session::save(&tx, &mut layout)?;
    tx.commit()?;
    emit_session(app, &layout)?;
    Ok(layout)
}

pub fn close_tab(app: &AppHandle, id: &str, tab_id: i64) -> Result<WindowSession> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let layout = app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        let (position, tab) = layout.remove_tab(tab_id)?;
        let doc_id = tab.doc_id;
        session::save(&tx, &mut layout)?;
        let empty = storage::pref::<bool>(&tx, "silent_empty_draft")?
            && storage::delete_empty_scratch(&tx, doc_id)?;
        tx.commit()?;
        if session::recipients(db, doc_id)?.is_empty() {
            tracked.untrack(doc_id);
        }
        if empty {
            let _ = files::remove_scratch_assets(
                &app.state::<crate::runtime::RuntimeProfile>().data_dir,
                doc_id,
            );
            history::forget_document(db, doc_id);
        } else {
            // A reopened tab is a fresh viewport, never a recycled row id.
            history::record(
                db,
                Closed::Tab {
                    window_id: id.to_owned(),
                    position,
                    tab: WindowTab { tab_id: 0, ..tab },
                },
            );
        }
        Ok(layout)
    })?;
    emit_session(app, &layout)?;
    Ok(layout)
}

pub fn set_pinned(app: &AppHandle, id: &str, pinned: bool) -> Result<WindowSession> {
    let window = live(app, id)?;
    let previous = window.is_always_on_top()?;
    window.set_always_on_top(pinned)?;
    let updated = update_layout(app, id, |_, layout| {
        layout.pinned = pinned;
        Ok(())
    });
    if updated.is_err() {
        let _ = window.set_always_on_top(previous);
    }
    updated
}

pub fn bind_folder(app: &AppHandle, id: &str, folder: Option<PathBuf>) -> Result<WindowSession> {
    let folder = folder.map(dunce::canonicalize).transpose()?;
    if folder.as_ref().is_some_and(|path| !path.is_dir()) {
        return Err("Workspace path must be a directory".into());
    }
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let (layout, previous) = app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        let previous = std::mem::replace(&mut layout.folder, folder);
        session::save(&tx, &mut layout)?;
        tx.commit()?;
        Ok((layout, previous))
    })?;
    if previous != layout.folder {
        app.state::<WindowManager>().cancel_search(id);
        let watches = app.state::<crate::folders::WorkspaceWatch>();
        super::acquire_watch(app, &layout);
        if let Some(previous) = previous {
            watches.release(&previous);
        }
    }
    emit_session(app, &layout)?;
    Ok(layout)
}

pub fn close_window(app: &AppHandle, id: &str) -> Result<()> {
    // Capture live Win32 rects before taking the library lock so neither `guard_burst` nor
    // `capture_geometry` invokes Win32 APIs while holding `Library::access`.
    let closing_geometry = capture_geometry_by_id(app, id)?;
    let live_geometries = capture_all_live_geometries(app);
    let closed_layout = app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        history::guard_burst_with_geometries(app, &tx, true, &live_geometries)?;
        apply_captured_geometry(&mut layout, closing_geometry);
        let destroy_layout = layout.clone();
        session::erase(&tx, id)?;
        let mut remove = Vec::new();
        if storage::pref::<bool>(&tx, "silent_empty_draft")? {
            for tab in &layout.tabs {
                if storage::delete_empty_scratch(&tx, tab.doc_id)? {
                    remove.push(tab.doc_id);
                }
            }
        }
        tx.commit()?;
        let data_dir = &app.state::<crate::runtime::RuntimeProfile>().data_dir;
        for doc_id in remove {
            let _ = files::remove_scratch_assets(data_dir, doc_id);
            history::forget_document(db, doc_id);
            layout.remove_document(doc_id);
        }
        for tab in &layout.tabs {
            if session::recipients(db, tab.doc_id)?.is_empty() {
                tracked.untrack(tab.doc_id);
            }
        }
        if !layout.tabs.is_empty() || layout.folder.is_some() {
            // The rows are gone with the window, but their ids stay on the snapshot so the
            // reopened window resolves the same active viewport.
            history::record(db, Closed::Window(layout));
        }
        Ok(destroy_layout)
    })?;
    destroy(app, &closed_layout)
}

pub fn detach_tab(
    app: &AppHandle,
    source_id: &str,
    tab_id: i64,
    x: i32,
    y: i32,
    inherit_folder: bool,
) -> Result<WindowSession> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let source_geometry = capture_geometry_by_id(app, source_id)?;
    let (original_source, source, target, close_source) =
        app.state::<Library>().access(|Session { db, .. }| {
            let tx = db.transaction()?;
            let mut source = session::require(&tx, source_id)?;
            apply_captured_geometry(&mut source, source_geometry);
            let original_source = source.clone();
            let mut target = WindowSession::new(app.state::<WindowManager>().next_id());
            if inherit_folder {
                target.folder.clone_from(&source.folder);
            }
            target.geometry = source.geometry.as_ref().map(|g| Geometry {
                x,
                y,
                maximized: false,
                ..g.clone()
            });
            let close_source = session::move_tab(&tx, &mut source, &mut target, tab_id, 0)?;
            tx.commit()?;
            Ok((original_source, source, target, close_source))
        })?;
    let window = match super::native::construct(app, &target) {
        Ok(window) => {
            super::acquire_watch(app, &target);
            app.emit("windows-changed", ())?;
            window
        }
        Err(error) => {
            // Roll back the detached tab onto its original window so a failed WebView2 build
            // never loses the user's tab or leaves an orphaned target row behind.
            let mut restored = original_source;
            let _ = app.state::<Library>().access(|Session { db, .. }| {
                let tx = db.transaction()?;
                session::erase(&tx, &target.id)?;
                session::save(&tx, &mut restored)?;
                tx.commit()?;
                Ok(())
            });
            return Err(error);
        }
    };
    finish_transfer(app, &source, &target, &window, close_source)?;
    Ok(target)
}

fn finish_transfer(
    app: &AppHandle,
    source: &WindowSession,
    target: &WindowSession,
    window: &tauri::WebviewWindow,
    close_source: bool,
) -> Result<()> {
    if close_source {
        destroy(app, source)?;
    } else {
        emit_session(app, source)?;
    }
    super::native::clear_preview(app, &source.id, None)?;
    emit_session(app, target)?;
    focus(app, window)
}

pub fn transfer_tab(
    app: &AppHandle,
    source_id: &str,
    target_id: &str,
    tab_id: i64,
    position: usize,
) -> Result<WindowSession> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    if source_id == target_id {
        return Err("Source and target windows must differ".into());
    }
    if !listed_window(app, target_id) {
        return Err(format!("Window {target_id} is unavailable for tab drops").into());
    }
    let window = live(app, target_id)?;
    let (source, target, close_source) =
        app.state::<Library>().access(|Session { db, .. }| {
            let tx = db.transaction()?;
            let mut source = session::require(&tx, source_id)?;
            let mut target = session::require(&tx, target_id)?;
            let close_source = session::move_tab(&tx, &mut source, &mut target, tab_id, position)?;
            tx.commit()?;
            Ok((source, target, close_source))
        })?;
    finish_transfer(app, &source, &target, &window, close_source)?;
    Ok(target)
}

/// Split non-target session rows into windows that actually have a live WebView2 (which should be
/// merged and destroyed) and stale orphaned rows (which should only be erased from SQLite).
fn partition_merge_sources(
    sessions: Vec<WindowSession>,
    target_id: &str,
    is_live: impl Fn(&str) -> bool,
) -> (Vec<WindowSession>, Vec<String>) {
    let mut live_others = Vec::new();
    let mut stale_ids = Vec::new();
    for layout in sessions {
        if layout.id == target_id {
            continue;
        }
        if is_live(&layout.id) {
            live_others.push(layout);
        } else {
            stale_ids.push(layout.id);
        }
    }
    (live_others, stale_ids)
}

pub fn merge_all_windows(app: &AppHandle, target_id: &str) -> Result<WindowSession> {
    let window = live(app, target_id)?;
    let (target, live_others) = app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut target = session::require(&tx, target_id)?;
        let (live_others, stale_ids) =
            partition_merge_sources(session::list(&tx)?, target_id, |id| {
                app.get_webview_window(id).is_some()
            });
        for source in &live_others {
            session::merge_tabs(&mut target, source);
            session::erase(&tx, &source.id)?;
        }
        for stale_id in &stale_ids {
            session::erase(&tx, stale_id)?;
        }
        session::save(&tx, &mut target)?;
        tx.commit()?;
        Ok((target, live_others))
    })?;
    let mut first_error = None;
    for source in &live_others {
        if let Err(error) = destroy(app, source) {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    emit_session(app, &target)?;
    focus(app, &window)?;
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A main window routes to the newest editor that is still live.
    #[test]
    fn main_window_routing_uses_recent_live_editors_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            for id in ["editor-1", "editor-2", "editor-3"] {
                session::save(db, &mut WindowSession::new(id.into()))?;
            }
            session::raise(db, "editor-1")?;
            session::raise(db, "editor-3")?;
            assert_eq!(
                recent_main(db, |_| true)?.map(|layout| layout.id),
                Some("editor-3".into())
            );
            assert_eq!(
                recent_main(db, |id| id != "editor-3")?.map(|layout| layout.id),
                Some("editor-1".into())
            );
            // A window the caller rejects as not live is never offered as a target.
            assert!(recent_main(db, |_| false)?.is_none());
            Ok(())
        })
    }

    /// `Ctrl+O`, a folder search hit, `Alt+←/→`, a drop and `quany open` all funnel through
    /// `attach_document`, so reopening a file this window already shows must switch to the
    /// existing viewport instead of piling up copies of it.
    #[test]
    fn reopening_an_open_document_reuses_its_viewport_and_only_a_clone_adds_a_second() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = storage::insert_scratch(db)?;
            let mut layout = WindowSession::new("editor-1".into());
            attach_tab(&mut layout, doc_id, false)?;
            session::save(db, &mut layout)?;
            let tab_id = layout.tabs[0].tab_id;
            assert!(tab_id > 0, "the first save assigns a real viewport id");

            for _ in 0..3 {
                attach_tab(&mut layout, doc_id, false)?;
                session::save(db, &mut layout)?;
                assert_eq!(
                    layout.tabs.len(),
                    1,
                    "an open document must not spawn a tab"
                );
                assert_eq!(
                    layout.active_tab,
                    Some(tab_id),
                    "the existing view is activated"
                );
                assert_eq!(layout.active_doc, Some(doc_id));
            }

            // A different document still gets a tab of its own.
            let other = storage::insert_scratch(db)?;
            attach_tab(&mut layout, other, true)?;
            session::save(db, &mut layout)?;
            assert_eq!(layout.tabs.len(), 2);
            assert_eq!(layout.active_tab, Some(layout.tabs[1].tab_id));
            Ok(())
        })
    }

    /// Stale non-live rows left in `windows` must be erased during merge without ever being
    /// passed to native teardown (which would abort mid-loop with "Window has closed").
    #[test]
    fn merge_partition_separates_live_sources_from_stale_rows() {
        let sessions = vec![
            WindowSession::new("editor-1".into()),
            WindowSession::new("editor-2".into()),
            WindowSession::new("editor-3".into()),
            WindowSession::new("editor-4".into()),
        ];
        let (live_others, stale_ids) =
            partition_merge_sources(sessions, "editor-1", |id| id != "editor-3");
        let live_ids: Vec<&str> = live_others.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(live_ids, ["editor-2", "editor-4"]);
        assert_eq!(stale_ids, ["editor-3"]);
    }
}
