//! QuanY v2 IPC. Arguments and payload fields use snake_case. Text edits are UTF-16
//! ranges relative to base_version, ordered by offset. Filesystem paths are absolute
//! unless named relative. Geometry and drop coordinates use physical screen pixels.
//!
//! Before window_bootstrap, subscribe to window-session-changed, doc-patched,
//! doc-reloaded, doc-meta-changed, prefs-changed, tab-merge-preview and the two
//! window-flush events. Freeze editing on window-flush-request, await outstanding
//! stage_document calls, then acknowledge_window_flush. Resume on the matching
//! window-flush-finished (whose payload is the request ID). On doc-reloaded, read
//! the current document and reconcile any edits still local to the WebView.
//! Await staging before closing, detaching or transferring a tab.
use crate::{
    archive,
    chunks::Edit,
    files::{self, OpenedFile, Result},
    folders::{self, Folder, SearchHit, SearchResult, WorkspaceWatch},
    fonts, format, standby,
    storage::{self, Document, DocumentSummary, Library, Place, Session, StageDocument},
    themes,
    windows::{
        self, lifecycle,
        session::{self, WindowSession},
        TabDropTarget, WindowBootstrap, WindowManager,
    },
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::Ordering,
};
use tauri::{ipc::Channel, AppHandle, Emitter, EventTarget, Manager, WebviewWindow};

type Ipc<T> = std::result::Result<T, String>;

pub async fn with_library<T: Send + 'static>(
    app: AppHandle,
    operation: impl FnOnce(&AppHandle, &Library, &mut Session) -> Result<T> + Send + 'static,
) -> Ipc<T> {
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<Library>();
        library
            .access(|state| operation(&app, &library, state))
            .map_err(|error| error.to_string())
    })
    .await
    .expect("library worker aborted")
}

pub fn emit_document<T: Clone + Serialize>(
    app: &AppHandle,
    db: &Connection,
    doc_id: i64,
    except: Option<&str>,
    event: &str,
    payload: T,
) -> Result<()> {
    for id in session::recipients(db, doc_id)? {
        if except != Some(id.as_str()) {
            app.emit_to(EventTarget::webview_window(id), event, payload.clone())?;
        }
    }
    Ok(())
}

pub fn emit_metadata(app: &AppHandle, db: &Connection, summary: &DocumentSummary) -> Result<()> {
    app.state::<crate::document_watch::DocumentWatch>().sync();
    emit_document(app, db, summary.id, None, "doc-meta-changed", summary)
}

#[derive(Clone, Deserialize, Serialize)]
pub struct DocReloaded {
    doc_id: i64,
    doc_version: u64,
    summary: DocumentSummary,
    /// Who caused the reload, so the reader can tell a disk change from an agent rewrite.
    pub origin: ChangeOrigin,
    pub source: Option<String>,
    /// The snapshot holding the body as it was before the change, when one is known.
    pub snapshot_seq: Option<i64>,
}

pub fn emit_reload(app: &AppHandle, db: &Connection, file: &OpenedFile) -> Result<()> {
    if let Some(version) = file.reloaded_version {
        emit_document_reload(app, db, file.id, version)?;
    }
    Ok(())
}

/// A reload caused by the linked file changing underneath the editor.
pub fn emit_document_reload(
    app: &AppHandle,
    db: &Connection,
    id: i64,
    doc_version: u64,
) -> Result<()> {
    emit_document_reloaded(app, db, id, doc_version, ChangeOrigin::Disk, None, None)
}

/// A reload whose cause the host already knows, such as an agent replacing the whole body.
pub fn emit_document_reloaded(
    app: &AppHandle,
    db: &Connection,
    id: i64,
    doc_version: u64,
    origin: ChangeOrigin,
    source: Option<String>,
    snapshot_seq: Option<i64>,
) -> Result<()> {
    let payload = DocReloaded {
        doc_id: id,
        doc_version,
        summary: storage::document_summary(db, id)?,
        origin,
        source,
        snapshot_seq,
    };
    emit_document(app, db, id, None, "doc-reloaded", payload)
}

/// Where an edit came from. The frontend uses it to choose between a quiet sync pulse (a human
/// typing in another window, or a disk reload) and an explicit review prompt (an agent rewrite).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOrigin {
    Viewport,
    Agent,
    Disk,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct DocPatched {
    doc_id: i64,
    doc_version: u64,
    edits: Vec<Edit>,
    pending: bool,
    modified: i64,
    /// The viewport that produced the edit. Every window holding the document receives the
    /// broadcast and drops only the viewport that matches this id, so one event stream covers
    /// sibling tabs in the same window and viewports in other windows alike.
    pub source_tab_id: Option<i64>,
    pub origin: ChangeOrigin,
    /// The agent that authored the edit, when it declared one.
    pub source: Option<String>,
    /// Snapshot of the pre-edit body, so the reader can compare or revert in one click.
    pub snapshot_seq: Option<i64>,
}

/// One `doc-patched` broadcast: the exact edits, plus everything the reader needs to review them.
pub struct PatchEvent {
    pub doc_id: i64,
    pub doc_version: u64,
    pub edits: Vec<Edit>,
    pub source_tab_id: Option<i64>,
    pub origin: ChangeOrigin,
    pub source: Option<String>,
    pub snapshot_seq: Option<i64>,
    /// The window that produced a viewport edit; `None` falls back to the first window holding
    /// the document, which is what an agent (that has no window of its own) should report.
    pub window_id: Option<String>,
}

/// Broadcast `doc-patched` and the matching activity telemetry. Shared by viewport staging and by
/// agent patches so both surfaces emit byte-identical events.
pub fn emit_document_patched(app: &AppHandle, db: &Connection, patch: PatchEvent) -> Result<()> {
    let inserted_chars: usize = patch
        .edits
        .iter()
        .map(|edit| edit.insert.chars().count())
        .sum();
    let deleted_utf16: usize = patch
        .edits
        .iter()
        .map(|edit| edit.to.saturating_sub(edit.from))
        .sum();
    let summary = storage::document_summary(db, patch.doc_id)?;
    let window_id = match patch.window_id {
        Some(window_id) => window_id,
        None => session::recipients(db, patch.doc_id)?
            .into_iter()
            .next()
            .unwrap_or_else(|| "agent".to_owned()),
    };
    emit_document(
        app,
        db,
        patch.doc_id,
        None,
        "doc-patched",
        DocPatched {
            doc_id: patch.doc_id,
            doc_version: patch.doc_version,
            edits: patch.edits,
            pending: summary.pending,
            modified: summary.modified,
            source_tab_id: patch.source_tab_id,
            origin: patch.origin,
            source: patch.source,
            snapshot_seq: patch.snapshot_seq,
        },
    )?;
    app.state::<crate::events::EventBus>()
        .emit(quany_protocol::BridgeEvent::Activity {
            ts_ms: crate::events::now_ms(),
            window_id,
            doc_id: patch.doc_id,
            inserted_chars,
            deleted_utf16,
            doc_version: patch.doc_version,
        });
    Ok(())
}

#[derive(Deserialize, Serialize)]
pub struct StagedDocument {
    doc_version: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PrefChanged {
    key: String,
    value: Value,
}

pub fn emit_pref(app: &AppHandle, key: String, value: Value) -> Result<()> {
    app.emit("prefs-changed", PrefChanged { key, value })?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn window_bootstrap(app: AppHandle, window: WebviewWindow) -> Ipc<WindowBootstrap> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, library, Session { db, .. }| {
        windows::bootstrap(app, library, db, &id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn window_first_frame(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: Option<i64>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::complete_first_frame(app, &id, windows::FirstFrameSignal::Rendered(doc_id))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_windows(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<WindowSession>> {
    windows::require_editor(&window)?;
    with_library(app, |app, _, Session { db, .. }| {
        windows::live_sessions(app, db)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_documents(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<DocumentSummary>> {
    windows::require_editor(&window)?;
    with_library(app, |_, _, Session { db, .. }| {
        Ok(storage::list_documents(db)?)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn read_document(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<Document> {
    windows::require_editor(&window)?;
    with_library(app, move |_, library, Session { db, .. }| {
        library.document(db, doc_id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_scratch(app: AppHandle, window: WebviewWindow) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        let layout = windows::update_layout(app, &id, |db, layout| {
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
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let window_id = id.clone();
    let session = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| layout.activate(tab_id))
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
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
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
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            let position = layout.tab_index(tab_id)?;
            layout.tabs[position].read_only = read_only;
            Ok(())
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn clone_tab(app: AppHandle, window: WebviewWindow, tab_id: i64) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::clone_tab(app, &id, tab_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn stage_document(
    app: AppHandle,
    window: WebviewWindow,
    patch: StageDocument,
    external_hold: Option<bool>,
) -> Ipc<StagedDocument> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, library, Session { db, .. }| {
        app.state::<lifecycle::Coordinator>()
            .ensure_editable(&id, patch.doc_id)?;
        if !app.state::<WindowManager>().is_ready(&id) {
            return Err(
                "Subscribe to editor events and invoke window_bootstrap before editing".into(),
            );
        }
        // A patch that carries no viewport identity (agent writes) is checked at document level,
        // where the document stays writable as long as this window keeps one writable viewport.
        // A patch that does carry one must name a viewport of *this* document in *this* window,
        // so a stale `tab_id` from another window or another document can never stage through.
        let read_only: bool = if patch.tab_id > 0 {
            db.query_row(
                "SELECT read_only FROM window_tabs WHERE tab_id=?1 AND window_id=?2 AND doc_id=?3",
                rusqlite::params![patch.tab_id, id, patch.doc_id],
                |row| row.get(0),
            )?
        } else {
            db.query_row(
                "SELECT COALESCE(MIN(read_only), 1) FROM window_tabs WHERE window_id=?1 AND doc_id=?2",
                rusqlite::params![id, patch.doc_id],
                |row| row.get(0),
            )?
        };
        if read_only && !patch.edits.is_empty() {
            return Err("Cannot edit a read-only tab".into());
        }
        let result = library.stage(db, &patch, external_hold == Some(true))?;
        if external_hold == Some(true) {
            app.state::<crate::document_watch::DocumentWatch>()
                .focus_recheck(db, patch.doc_id)?;
        }
        if result.changed {
            // Derived from the patch itself in O(edits), never by re-reading the body.
            emit_document_patched(
                app,
                db,
                PatchEvent {
                    doc_id: patch.doc_id,
                    doc_version: result.doc_version,
                    edits: patch.edits,
                    source_tab_id: Some(patch.tab_id),
                    origin: ChangeOrigin::Viewport,
                    source: None,
                    snapshot_seq: None,
                    window_id: Some(id),
                },
            )?;
        }
        Ok(StagedDocument {
            doc_version: result.doc_version,
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn bookmark_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    place: Place,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        Ok(session::update_tab_place(db, tab_id, &place)?)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn publish_document(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    destination: Option<PathBuf>,
    automatic: bool,
) -> Ipc<DocumentSummary> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, tracked }| {
        publish_with_events(app, db, tracked, doc_id, destination.as_deref(), automatic)
    })
    .await
}

pub fn publish_with_events(
    app: &AppHandle,
    db: &mut Connection,
    tracked: &mut crate::tracking::TrackedFiles,
    id: i64,
    destination: Option<&Path>,
    automatic: bool,
) -> Result<DocumentSummary> {
    if automatic && storage::agent_write_held(db, id)? {
        return Ok(storage::document_summary(db, id)?);
    }
    let watches = app.state::<crate::document_watch::DocumentWatch>();
    match files::publish(db, tracked, id, destination) {
        Ok(summary) => {
            watches.clear(app, db, id)?;
            emit_metadata(app, db, &summary)?;
            app.state::<crate::events::EventBus>().emit(
                quany_protocol::BridgeEvent::DocumentSaved {
                    ts_ms: crate::events::now_ms(),
                    doc_id: id,
                    is_draft: summary.is_draft,
                    pending: summary.pending,
                },
            );
            Ok(summary)
        }
        Err(error) if error.is::<files::ExternalChange>() => {
            let summary = storage::document_summary(db, id)?;
            if watches.conflict(id).is_none() {
                watches.set(
                    app,
                    db,
                    files::ExternalConflict::changed(
                        id,
                        summary.path.as_ref().expect("linked path").into(),
                    ),
                )?;
            }
            watches.focus_recheck(db, id)?;
            if destination.is_some() {
                return Err(error);
            }
            Ok(summary)
        }
        Err(error) => Err(error),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reload_document_from_disk(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        session::require(db, &id)?.tab_position(doc_id)?;
        let files::DiskCheck::Reloaded(version) = files::check_disk(db, tracked, doc_id, true)?
        else {
            unreachable!("forced disk check must reload or return a disk error");
        };
        let watches = app.state::<crate::document_watch::DocumentWatch>();
        watches.clear(app, db, doc_id)?;
        watches.sync();
        emit_document_reload(app, db, doc_id, version)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn overwrite_document_to_disk(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<DocumentSummary> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        session::require(db, &id)?.tab_position(doc_id)?;
        let summary = files::overwrite_disk(db, tracked, doc_id)?;
        app.state::<crate::document_watch::DocumentWatch>()
            .clear(app, db, doc_id)?;
        emit_metadata(app, db, &summary)?;
        Ok(summary)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_document_file(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    new_name: String,
) -> Ipc<DocumentSummary> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, tracked }| {
        let summary = files::rename_linked(db, tracked, doc_id, &new_name)?;
        emit_metadata(app, db, &summary)?;
        Ok(summary)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn convert_document_utf8(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<DocumentSummary> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, tracked }| {
        let summary = files::convert_to_utf8(db, tracked, doc_id)?;
        emit_metadata(app, db, &summary)?;
        Ok(summary)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn follow_document_path(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<Option<PathBuf>> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, tracked }| {
        let before = storage::document_summary(db, doc_id)?;
        let after = tracked.resolve(db, doc_id)?;
        let current = storage::document_summary(db, doc_id)?;
        if before.path != current.path {
            emit_metadata(app, db, &current)?;
        }
        Ok(after)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn adjacent_document(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    direction: i32,
) -> Ipc<Option<PathBuf>> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, tracked }| {
        let Some(path) = tracked.resolve(db, doc_id)? else {
            return Ok(None);
        };
        folders::adjacent_document(&path, direction)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_document_permanently(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    expected_path: PathBuf,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let affected = session::recipients(db, doc_id)?;
        files::delete_document_permanently(db, tracked, doc_id, &expected_path)?;

        app.state::<WindowManager>().forget_document(db, doc_id);
        app.emit("document-deleted", doc_id)?;
        for id in affected {
            windows::emit_session(app, &session::require(db, &id)?)?;
        }
        Ok(())
    })
    .await
}

fn edit_window(
    app: &AppHandle,
    state: &mut Session,
    id: &str,
    path: &Path,
    read_only: bool,
) -> Result<i64> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    session::require(&state.db, id)?;
    let file = files::open_disk_file(&mut state.db, &mut state.tracked, path)?;
    emit_reload(app, &state.db, &file)?;
    let layout = windows::attach_document(app, &mut state.db, id, file.id, read_only)?;
    // The caller focuses a viewport, so the new tab id is what it needs back.
    Ok(layout.active_tab.expect("an attached document is active"))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_document(
    app: AppHandle,
    window: WebviewWindow,
    path: PathBuf,
    read_only: bool,
) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, state| {
        edit_window(app, state, &id, &path, read_only)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_existing_document(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    read_only: bool,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        tracked.track(db, doc_id)?;
        windows::attach_document(app, db, &id, doc_id, read_only)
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
    },
}

#[tauri::command(rename_all = "snake_case")]
pub async fn new_standalone_window(
    app: AppHandle,
    window: WebviewWindow,
    target: NewWindow,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let (folder, tab) = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        match target {
            NewWindow::Empty => Ok((None, None)),
            NewWindow::Document {
                doc_id,
                read_only,
                place,
            } => {
                tracked.track(db, doc_id)?;
                let mut tab = session::WindowTab::new(doc_id, read_only);
                if let Some(place) = place {
                    tab.place = place;
                }
                Ok((None, Some(tab)))
            }
            NewWindow::Path { path } => {
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    emit_reload(app, db, &file)?;
                    Ok((None, Some(session::WindowTab::new(file.id, false))))
                }
            }
        }
    })
    .await?;
    windows::on_main(&app, move |app| windows::open_new_editor(app, folder, tab)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn focus_window_document(
    app: AppHandle,
    window: WebviewWindow,
    window_id: String,
    doc_id: i64,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    windows::on_main(&app, move |app| {
        windows::focus_document(app, &window_id, doc_id)
    })
    .await
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DroppedPathKind {
    Directory,
    Document,
    Unsupported,
}

#[derive(Deserialize, Serialize)]
pub struct DroppedPath {
    path: PathBuf,
    kind: DroppedPathKind,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn classify_dropped_paths(
    window: WebviewWindow,
    paths: Vec<PathBuf>,
) -> Ipc<Vec<DroppedPath>> {
    windows::require_editor(&window)?;
    Ok(tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let kind = if path.is_dir() {
                    DroppedPathKind::Directory
                } else if path.is_file() && format::is_supported_path(&path) {
                    DroppedPathKind::Document
                } else {
                    DroppedPathKind::Unsupported
                };
                DroppedPath { path, kind }
            })
            .collect()
    })
    .await
    .expect("drop classification aborted"))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn publish_named_draft(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    name: String,
) -> Ipc<DocumentSummary> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        let layout = session::require(db, &id)?;
        layout.tab_position(doc_id)?;
        if !storage::document_summary(db, doc_id)?.is_draft {
            return Err("Document has already been saved to disk".into());
        }
        let name = format::validate_filename(&name, format::default_extension())?;
        let folder = match layout.folder {
            Some(folder) => folder,
            None => {
                let folder: PathBuf = storage::pref(db, "default_folder")?;
                std::fs::create_dir_all(&folder)?;
                folder
            }
        };
        let summary = files::publish(db, tracked, doc_id, Some(&folder.join(name)))?;
        emit_metadata(app, db, &summary)?;
        Ok(summary)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_paths(
    app: AppHandle,
    window: WebviewWindow,
    paths: Vec<PathBuf>,
) -> Ipc<Vec<String>> {
    windows::require_editor(&window)?;
    windows::open_paths(&app, paths, windows::OpenOptions::default())
        .await
        .map(|opened| opened.into_iter().map(|path| path.window_id).collect())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_workspace_folder(
    app: AppHandle,
    window: WebviewWindow,
    folder: Option<PathBuf>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::bind_folder(app, &id, folder)).await
}

fn workspace(db: &Connection, id: &str) -> Result<PathBuf> {
    session::require(db, id)?
        .folder
        .ok_or("Bind a workspace folder first".into())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_file_in_folder(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    relative_dir: Option<PathBuf>,
) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &id)?;
        let folder = match relative_dir {
            Some(relative) => folders::directory_in_folder(&root, &relative)?,
            None => root,
        };
        let doc_id = files::create_file_in_folder(db, tracked, &folder, &name)?;
        let layout = windows::attach_document(app, db, &id, doc_id, false)?;
        Ok(layout.active_tab.expect("an attached document is active"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_workspace_document(
    app: AppHandle,
    window: WebviewWindow,
    relative: PathBuf,
    read_only: bool,
) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, state| {
        let path = folders::document_in_folder(&workspace(&state.db, &id)?, &relative)?;
        edit_window(app, state, &id, &path, read_only)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn scan_folder(app: AppHandle, window: WebviewWindow) -> Ipc<Folder> {
    windows::require_editor(&window)?;
    let folder = current_folder(app, window.label().to_owned()).await?;
    Ok(
        tauri::async_runtime::spawn_blocking(move || folders::scan_folder(&folder))
            .await
            .expect("folder scanner aborted"),
    )
}

async fn current_folder(app: AppHandle, id: String) -> Ipc<PathBuf> {
    with_library(app, move |_, _, Session { db, .. }| workspace(db, &id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wait_folder_change(
    app: AppHandle,
    window: WebviewWindow,
    after: Option<u64>,
) -> Ipc<Option<u64>> {
    windows::require_editor(&window)?;
    let folder = current_folder(app.clone(), window.label().to_owned()).await?;
    Ok(app
        .state::<WorkspaceWatch>()
        .wait_folder_change(&folder, after)
        .await)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_folder_contents(
    app: AppHandle,
    window: WebviewWindow,
    term: String,
    on_hit: Channel<SearchHit>,
) -> Ipc<SearchResult> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let generation = app.state::<WindowManager>().search_generation(&id);
    let request = generation.fetch_add(1, Ordering::AcqRel) + 1;
    let folder = current_folder(app, id).await?;
    tauri::async_runtime::spawn_blocking(move || {
        folders::search_folder_contents(&folder, &term, request, &generation, |hit| {
            on_hit.send(hit.clone())?;
            Ok(())
        })
        .map_err(|error| error.to_string())
    })
    .await
    .expect("folder search aborted")
}

#[tauri::command(rename_all = "snake_case")]
pub fn cancel_folder_search(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    app.state::<WindowManager>().cancel_search(window.label());
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_tab(app: AppHandle, window: WebviewWindow, tab_id: i64) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::close_tab(app, &id, tab_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_editor_window(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    lifecycle::close(app, window.label().to_owned()).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_window_pinned(
    app: AppHandle,
    window: WebviewWindow,
    pinned: bool,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::set_pinned(app, &id, pinned)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_quick(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    windows::on_main(&app, windows::summon_quick).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_main(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    windows::on_main(&app, windows::summon_main).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_all_editors(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    windows::on_main(&app, windows::summon_all_editors).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn promote_quick_tab(app: AppHandle, window: WebviewWindow, tab_id: i64) -> Ipc<()> {
    if window.label() != windows::QUICK {
        return Err("Only the quick capture window can promote its active tab".to_owned());
    }
    lifecycle::promote_quick_tab(app, tab_id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
) -> Ipc<storage::LayoutSnapshotSummary> {
    windows::require_editor(&window)?;
    windows::on_main(&app, move |app| windows::save_layout_snapshot(app, &name)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_layout_snapshots(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Vec<storage::LayoutSnapshotSummary>> {
    windows::require_editor(&window)?;
    windows::on_main(&app, windows::list_layout_snapshots).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn restore_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    lifecycle::restore_layout(app, snapshot_id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    windows::on_main(&app, move |app| {
        windows::delete_layout_snapshot(app, snapshot_id)
    })
    .await
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_app_window(&window)?;
    windows::on_main(&app, move |app| windows::open_settings(app, &window)).await
}

fn source(window: &WebviewWindow, label: &str) -> Ipc<()> {
    windows::require_editor(window)?;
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
    windows::on_main(&app, move |app| {
        windows::probe_tab_drop(app, &source_window)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_tab_drop(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::clear_preview(app, &id, None)).await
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
    windows::on_main(&app, move |app| {
        windows::detach_tab(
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
    windows::on_main(&app, move |app| {
        windows::transfer_tab(app, &source_window, &target_window, tab_id, position)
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
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::reopen_last_closed(app, &id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn acknowledge_window_flush(
    app: AppHandle,
    window: WebviewWindow,
    result: lifecycle::FlushResult,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    app.state::<lifecycle::Coordinator>()
        .acknowledge(window.label(), result)
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn request_app_exit(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    lifecycle::exit(app).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn record_recent_document(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |app, _, Session { db, .. }| {
        let mut recent: Vec<i64> = storage::pref(db, "recent_documents")?;
        if recent.first() == Some(&doc_id) {
            return Ok(());
        }
        recent.retain(|id| *id != doc_id);
        recent.insert(0, doc_id);
        recent.truncate(24);
        storage::set_pref(db, "recent_documents", &recent)?;
        emit_pref(
            app,
            "recent_documents".to_owned(),
            serde_json::to_value(recent)?,
        )
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_prefs(app: AppHandle, window: WebviewWindow) -> Ipc<BTreeMap<String, Value>> {
    windows::require_app_window(&window)?;
    with_library(app, |_, _, Session { db, .. }| storage::prefs(db)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_pref(app: AppHandle, window: WebviewWindow, key: String, value: Value) -> Ipc<()> {
    windows::require_app_window(&window)?;
    match key.as_str() {
        "portable_location" | "quick_geometry" | "recent_documents" => {
            return Err("This preference is managed by the runtime".to_owned())
        }
        "hotkey_quick" | "hotkey_main" => {
            let key_value = serde_json::from_value(value).map_err(|error| error.to_string())?;
            let target = if key == "hotkey_quick" {
                standby::Target::Quick
            } else {
                standby::Target::Main
            };
            return windows::on_main(&app, move |app| {
                standby::bind(app, key_value, target).map(drop)
            })
            .await;
        }
        "language" => {
            let language = serde_json::from_value(value).map_err(|error| error.to_string())?;
            return windows::on_main(&app, move |app| standby::set_language(app, language)).await;
        }
        "tray_click_action" => {
            let click = serde_json::from_value(value).map_err(|error| error.to_string())?;
            return windows::on_main(&app, move |app| standby::set_tray_click_action(app, click))
                .await;
        }
        "ui_scale" => {
            serde_json::from_value::<storage::UiScale>(value.clone())
                .map_err(|error| error.to_string())?;
        }
        // A theme id reaches the DOM as `data-theme`, so it must stay a safe identifier.
        "theme" => {
            let id = value.as_str().ok_or("Theme must be a string")?;
            if !themes::is_safe_id(id) {
                return Err("Theme id must match ^[a-z0-9][a-z0-9_-]{0,47}$".to_owned());
            }
        }
        // Font names end up inside a CSS `font-family` list; keep them to plain text.
        "ui_font" | "writing_font" | "code_font" => {
            let name = value.as_str().ok_or("Font must be a string")?;
            if name.chars().count() > 128
                || name.chars().any(|c| {
                    c.is_control() || matches!(c, ';' | '{' | '}' | '"' | '\'' | '\\' | '`')
                })
            {
                return Err("Font name is too long or contains unsafe characters".to_owned());
            }
        }
        _ => (),
    }
    with_library(app, move |app, _, Session { db, .. }| {
        if matches!(
            key.as_str(),
            "restore_session" | "close_to_tray" | "silent_empty_draft"
        ) && !value.is_boolean()
        {
            return Err("Window preferences require a boolean".into());
        }
        if key == "default_folder" {
            let path: PathBuf = serde_json::from_value(value.clone())?;
            if !path.is_absolute() || !path.is_dir() {
                return Err("Default folder must be an existing absolute directory".into());
            }
        }
        storage::set_pref(db, &key, &value)?;
        emit_pref(app, key, value)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_revisions(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<Vec<archive::Revision>> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        Ok(archive::list(db, doc_id)?)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn read_revision(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    seq: i64,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        Ok(archive::read(db, doc_id, seq)?)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_revision(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        let tx = db.transaction()?;
        archive::checkpoint(&tx, doc_id, true)?;
        tx.commit()?;
        Ok(())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn choose_folder(
    window: WebviewWindow,
    directory: Option<PathBuf>,
) -> Ipc<Option<PathBuf>> {
    windows::require_app_window(&window)?;
    let mut dialog = rfd::AsyncFileDialog::new().set_parent(&window);
    if let Some(directory) = directory {
        dialog = dialog.set_directory(directory);
    }
    Ok(dialog
        .pick_folder()
        .await
        .map(|folder| folder.path().to_owned()))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn choose_document_path(
    app: AppHandle,
    window: WebviewWindow,
    save: bool,
    name: Option<String>,
    preferred_format: Option<format::DocumentFormat>,
) -> Ipc<Option<PathBuf>> {
    windows::require_editor(&window)?;
    let dir: PathBuf = with_library(app, |_, _, Session { db, .. }| {
        storage::pref(db, "default_folder")
    })
    .await?;
    let mut dialog = rfd::AsyncFileDialog::new().set_directory(dir);
    let preferred = preferred_format.unwrap_or_default();
    let open_filters = format::open_dialog_filters();
    let save_filters = format::save_dialog_filters(preferred);
    let filters: &[_] = if save { &save_filters } else { &open_filters };
    for &(label, extensions) in filters {
        dialog = dialog.add_filter(label, extensions);
    }
    if let Some(name) = name {
        dialog = dialog.set_file_name(name);
    }
    let picked = if save {
        dialog.save_file().await
    } else {
        dialog.pick_file().await
    };
    Ok(picked.map(|file| {
        let path = file.path();
        if save && !format::is_supported_path(path) {
            let mut suffixed = path.as_os_str().to_os_string();
            suffixed.push(".");
            suffixed.push(preferred.extension());
            PathBuf::from(suffixed)
        } else {
            path.to_owned()
        }
    }))
}

fn explorer(path: &Path, select: bool) -> Result<()> {
    let root = env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let mut command = Command::new(PathBuf::from(root).join("explorer.exe"));
    if select {
        let mut argument = std::ffi::OsString::from("/select,");
        argument.push(path);
        command.arg(argument);
    } else {
        command.arg(path);
    }
    command.spawn()?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn open_data_dir(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    explorer(&profile.data_dir, false).map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_document_location(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, tracked }| {
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        explorer(&path, true)
    })
    .await
}

/// Markdown images are resolved against the folder of a document that is open in this window.
/// The path never leaves that folder, so a crafted `.md` cannot read arbitrary files.
#[tauri::command(rename_all = "snake_case")]
pub async fn read_document_asset(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    relative_path: String,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        let base_dir = path
            .parent()
            .ok_or("The document has no parent directory")?
            .to_owned();
        files::read_document_asset(&base_dir, &relative_path)
    })
    .await
}

/// Store a pasted screenshot beside a linked, writable document and return `assets/<name>`.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_document_image(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    bytes: Vec<u8>,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        let read_only: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM window_tabs WHERE window_id=?1 AND doc_id=?2 AND read_only=0)",
            rusqlite::params![id, doc_id],
            |row| row.get(0),
        )?;
        if read_only {
            return Err("Cannot add images to a read-only tab".into());
        }
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        let base_dir = path
            .parent()
            .ok_or("The document has no parent directory")?
            .to_owned();
        files::save_document_image(&base_dir, &bytes)
    })
    .await
}

/// Enumerate the installed font families. The first call scans the machine on a blocking
/// worker and caches the result, so opening Settings never stalls a typing window.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_system_fonts(
    window: WebviewWindow,
    refresh: Option<bool>,
) -> Ipc<Vec<fonts::SystemFont>> {
    windows::require_app_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || fonts::system_fonts(refresh.unwrap_or(false)))
        .await
        .map_err(|error| error.to_string())
}

fn themes_dir(app: &AppHandle) -> PathBuf {
    themes::themes_dir(&app.state::<crate::runtime::RuntimeProfile>().data_dir)
}

#[tauri::command]
pub async fn list_themes(app: AppHandle, window: WebviewWindow) -> Ipc<themes::ThemeListing> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    tauri::async_runtime::spawn_blocking(move || themes::load(&dir))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn open_themes_dir(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    explorer(&dir, false).map_err(|error| error.to_string())
}

/// Write a ready-to-edit template modelled on `base_id`. Existing files are never touched.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_theme_template(
    app: AppHandle,
    window: WebviewWindow,
    base_id: String,
) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let listing = themes::load(&dir);
        let base = listing
            .themes
            .iter()
            .find(|theme| theme.id == base_id)
            .ok_or_else(|| format!("Unknown theme \"{base_id}\""))?;
        let path = themes::export_template(&dir, base).map_err(|error| error.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Rescan the theme folder and tell every open window to pick the new list up.
#[tauri::command]
pub async fn reload_themes(app: AppHandle, window: WebviewWindow) -> Ipc<themes::ThemeListing> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    let listing = tauri::async_runtime::spawn_blocking(move || themes::load(&dir))
        .await
        .map_err(|error| error.to_string())?;
    app.emit("themes-changed", listing.clone())
        .map_err(|error| error.to_string())?;
    Ok(listing)
}

/// Current plain-text status bar slots owned by external processes. Read-only.
#[tauri::command(rename_all = "snake_case")]
pub fn list_external_status(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Vec<crate::events::StatusSlotItem>> {
    windows::require_editor(&window)?;
    Ok(app.state::<crate::events::StatusSlots>().list())
}
