//! Document content: reading, staging patches, publishing, disk reconciliation, drop
//! classification, revisions, and the tab-level read-only gate.
use super::Ipc;
use crate::{
    archive,
    db::documents as docs,
    error::{Error, Result},
    events::emit::{
        emit_document_patched, emit_document_reload, emit_metadata, emit_reload,
        publish_with_events, with_library, ChangeOrigin, PatchEvent,
    },
    files,
    folders::{self},
    format,
    storage::{self, Document, DocumentSummary, Place, Session, StageDocument},
    text::Text,
    windows::{
        self, lifecycle,
        session::{self, WindowSession},
        WindowManager,
    },
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

/// The version a staged batch produced. Kept here because it is this command's reply shape.
#[derive(Deserialize, Serialize)]
pub struct StagedDocument {
    doc_version: u64,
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
pub async fn stage_document(
    app: AppHandle,
    window: WebviewWindow,
    mut patch: StageDocument,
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
        let writable = if patch.tab_id > 0 {
            docs::is_tab_writable(db, patch.tab_id, &id, patch.doc_id)?
        } else {
            docs::is_document_writable(db, &id, patch.doc_id)?
        };
        if !writable && !patch.edits.is_empty() {
            return Err(Error::ReadOnly);
        }
        docs::normalize_stage_edits(&mut patch.edits)?;
        let result = library.stage(db, &patch, external_hold == Some(true))?;
        if external_hold == Some(true) {
            crate::events::emit::watch(app).focus_recheck(db, patch.doc_id)?;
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
    if app.state::<lifecycle::Coordinator>().writes_blocked() {
        return Ok(());
    }
    with_library(app, move |app, _, Session { db, .. }| {
        if app.state::<lifecycle::Coordinator>().writes_blocked() {
            return Ok(());
        }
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
        let watches = crate::events::emit::watch(app);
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
        crate::events::emit::watch(app).clear(app, db, doc_id)?;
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

        windows::history::forget_document(db, doc_id);
        app.emit("document-deleted", doc_id)?;
        for id in affected {
            windows::emit_session(app, &session::require(db, &id)?)?;
        }
        Ok(())
    })
    .await
}

pub(super) fn edit_window(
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
        tracked.track_best_effort(db, doc_id)?;
        windows::attach_document(app, db, &id, doc_id, read_only)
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
pub async fn create_revision(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    label: Option<String>,
    source: Option<String>,
    pinned: Option<bool>,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        let source = source.as_deref().unwrap_or("manual");
        let label = label.unwrap_or_default();
        let pinned = pinned.unwrap_or(true);
        let tx = db.transaction()?;
        archive::checkpoint_with_meta(&tx, doc_id, true, source, &label, pinned)?;
        tx.commit()?;
        Ok(())
    })
    .await
}

/// Rename or pin one existing snapshot. Only the metadata moves; the body is left alone.
#[tauri::command(rename_all = "snake_case")]
pub async fn update_revision_meta(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    seq: i64,
    label: Option<String>,
    pinned: Option<bool>,
) -> Ipc<archive::Revision> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, .. }| {
        archive::update_meta(db, doc_id, seq, label.as_deref(), pinned)
    })
    .await
}

/// The body of a linked document as it stands on disk right now, decoded with its own encoding.
///
/// A read-only preview for the "compare with disk" panel: it never stages, never writes, and
/// touches neither the library rows nor the file. A scratch document has no disk body and is
/// refused exactly like any other path that does not resolve.
#[tauri::command(rename_all = "snake_case")]
pub async fn read_document_disk_body(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, _, Session { db, tracked }| {
        // The document must be open in this window, and it must still own a file on disk.
        session::require(db, &id)?.tab_position(doc_id)?;
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("This document has no file on disk to compare against")?;
        let raw = std::fs::read(&path)?;
        Ok(Text::read(&raw)?.body)
    })
    .await
}
