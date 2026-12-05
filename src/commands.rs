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
    fonts, format, layers, margin, standby,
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
}

pub fn emit_reload(app: &AppHandle, db: &Connection, file: &OpenedFile) -> Result<()> {
    if let Some(version) = file.reloaded_version {
        emit_document_reload(app, db, file.id, version)?;
    }
    Ok(())
}

pub fn emit_document_reload(
    app: &AppHandle,
    db: &Connection,
    id: i64,
    doc_version: u64,
) -> Result<()> {
    let payload = DocReloaded {
        doc_id: id,
        doc_version,
        summary: storage::document_summary(db, id)?,
    };
    emit_document(app, db, id, None, "doc-reloaded", payload)
}

#[derive(Clone, Deserialize, Serialize)]
pub struct DocPatched {
    doc_id: i64,
    doc_version: u64,
    edits: Vec<Edit>,
    pending: bool,
    modified: i64,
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
        Ok(layout.active_doc.expect("new scratch is active"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn activate_tab(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layout.tab_position(doc_id)?;
            layout.active_doc = Some(doc_id);
            Ok(())
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn move_tab(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            let from = layout.tab_position(doc_id)?;
            let tab = layout.tabs.remove(from);
            layout.tabs.insert(position.min(layout.tabs.len()), tab);
            Ok(())
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_tab_read_only(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    read_only: bool,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            let position = layout.tab_position(doc_id)?;
            layout.tabs[position].read_only = read_only;
            Ok(())
        })
    })
    .await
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
        let read_only: bool = db.query_row(
            "SELECT read_only FROM window_tabs WHERE window_id=?1 AND doc_id=?2",
            rusqlite::params![id, patch.doc_id],
            |row| row.get(0),
        )?;
        if read_only && !patch.edits.is_empty() {
            return Err("Cannot edit a read-only tab".into());
        }
        let result = library.stage(db, &patch, external_hold == Some(true))?;
        if external_hold == Some(true) {
            app.state::<crate::document_watch::DocumentWatch>()
                .focus_recheck(db, patch.doc_id)?;
        }
        if result.changed {
            let summary = storage::document_summary(db, patch.doc_id)?;
            emit_document(
                app,
                db,
                patch.doc_id,
                Some(&id),
                "doc-patched",
                DocPatched {
                    doc_id: patch.doc_id,
                    doc_version: result.doc_version,
                    edits: patch.edits,
                    pending: summary.pending,
                    modified: summary.modified,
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
pub async fn bookmark_document(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    place: Place,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        Ok(storage::bookmark(db, doc_id, &place)?)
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

        app.state::<WindowManager>().forget_document(doc_id);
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
    windows::attach_document(app, &mut state.db, id, file.id, read_only)?;
    Ok(file.id)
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
    Document { doc_id: i64, read_only: bool },
    Path { path: PathBuf },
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
            NewWindow::Document { doc_id, read_only } => {
                tracked.track(db, doc_id)?;
                Ok((
                    None,
                    Some(session::WindowTab {
                        doc_id,
                        read_only,
                        layer_id: None,
                    }),
                ))
            }
            NewWindow::Path { path } => {
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    emit_reload(app, db, &file)?;
                    Ok((
                        None,
                        Some(session::WindowTab {
                            doc_id: file.id,
                            read_only: false,
                            layer_id: None,
                        }),
                    ))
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
        windows::attach_document(app, db, &id, doc_id, false)?;
        Ok(doc_id)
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
pub async fn close_tab(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::close_tab(app, &id, doc_id)).await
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
pub async fn promote_quick_tab(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    if window.label() != windows::QUICK {
        return Err("Only the quick capture window can promote its active tab".to_owned());
    }
    lifecycle::promote_quick_tab(app, doc_id).await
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
    doc_id: i64,
    screen_x: i32,
    screen_y: i32,
    inherit_folder: bool,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    windows::on_main(&app, move |app| {
        windows::detach_tab(
            app,
            &source_window,
            doc_id,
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
    doc_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    windows::on_main(&app, move |app| {
        windows::transfer_tab(app, &source_window, &target_window, doc_id, position)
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
            "SELECT read_only FROM window_tabs WHERE window_id=?1 AND doc_id=?2",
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

// ---------------------------------------------------------------------------
// Composable layers and margin tabs (v2.5.0). Every command here validates the
// calling window and writes only to the local SQLite library.
// ---------------------------------------------------------------------------

/// Layers live on the editor window that owns them, so a layer edit also refreshes the
/// session snapshot every other view of this window renders from.
fn emit_layout(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    app.emit_to(
        EventTarget::webview_window(&layout.id),
        "layout-changed",
        layout,
    )?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_layer(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    color: Option<String>,
    move_doc_id: Option<i64>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layers::create(layout, &name, color.as_deref(), move_doc_id)?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn update_layer(
    app: AppHandle,
    window: WebviewWindow,
    layer_id: String,
    name: Option<String>,
    color: Option<String>,
    visible: Option<bool>,
    is_primary: Option<bool>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layers::update(
                layout,
                &layer_id,
                name.as_deref(),
                color.as_deref(),
                visible,
                is_primary,
            )?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn focus_only_layer(
    app: AppHandle,
    window: WebviewWindow,
    layer_id: String,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layers::focus_only(layout, &layer_id)?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_layer(
    app: AppHandle,
    window: WebviewWindow,
    layer_id: String,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |db, layout| {
            layers::delete(db, layout, &layer_id)?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn assign_tab_layer(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    layer_id: Option<String>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layers::assign_tab(layout, doc_id, layer_id.as_deref())?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reorder_layers(
    app: AppHandle,
    window: WebviewWindow,
    layer_ids: Vec<String>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let layout = windows::on_main(&app, move |app| {
        windows::update_layout(app, &id, |_, layout| {
            layers::reorder(layout, &layer_ids)?;
            Ok(())
        })
    })
    .await?;
    emit_layout(&app, &layout).map_err(|error| error.to_string())?;
    Ok(layout)
}

#[derive(Clone, Serialize)]
struct MarginChanged {
    doc_id: i64,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_margin_notes(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<Vec<margin::MarginNote>> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        margin::list(db, doc_id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_margin_note(
    app: AppHandle,
    window: WebviewWindow,
    input: margin::CreateMarginNote,
) -> Ipc<margin::MarginNote> {
    windows::require_editor(&window)?;
    let doc_id = input.doc_id;
    let note = with_library(app.clone(), move |app, _, Session { db, .. }| {
        let note = margin::create(db, &input)?;
        emit_document(
            app,
            db,
            doc_id,
            None,
            "margin-changed",
            MarginChanged { doc_id },
        )?;
        Ok(note)
    })
    .await?;
    Ok(note)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn update_margin_note(
    app: AppHandle,
    window: WebviewWindow,
    id: i64,
    patch: margin::UpdateMarginNote,
) -> Ipc<margin::MarginNote> {
    windows::require_editor(&window)?;
    with_library(app.clone(), move |app, _, Session { db, .. }| {
        let note = margin::update(db, id, &patch)?;
        emit_document(
            app,
            db,
            note.doc_id,
            None,
            "margin-changed",
            MarginChanged {
                doc_id: note.doc_id,
            },
        )?;
        Ok(note)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn sync_margin_anchors(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    updates: Vec<margin::AnchorPosition>,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        margin::sync_anchors(db, doc_id, &updates)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_margin_note(app: AppHandle, window: WebviewWindow, id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app.clone(), move |app, _, Session { db, .. }| {
        let note = margin::read(db, id)?;
        margin::delete(db, id)?;
        emit_document(
            app,
            db,
            note.doc_id,
            None,
            "margin-changed",
            MarginChanged {
                doc_id: note.doc_id,
            },
        )?;
        Ok(())
    })
    .await
}

/// Read a document for the reference deck. Unlike `read_document` this refuses anything the
/// window is not allowed to look at: its own tabs, or a document the active document pins.
#[tauri::command(rename_all = "snake_case")]
pub async fn read_document_for_reference(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<Document> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, library, Session { db, .. }| {
        let allowed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM window_tabs WHERE window_id=?1 AND doc_id=?2)
                 OR EXISTS(SELECT 1 FROM margin_notes m
                           JOIN window_tabs t ON t.doc_id=m.doc_id
                           WHERE t.window_id=?1 AND m.kind='pin' AND m.target_doc_id=?2)",
            rusqlite::params![id, doc_id],
            |row| row.get(0),
        )?;
        if !allowed {
            return Err("This document is not available for reference in this window".into());
        }
        library.document(db, doc_id)
    })
    .await
}
