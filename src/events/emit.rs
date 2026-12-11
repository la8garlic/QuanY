//! Document broadcasts and the one library-access helper every IPC command shares.
//!
//! These helpers were in `commands` while every consumer (`windows`, `lifecycle`, `standby`,
//! `document_watch`, `bridge`) called back into it, which made `commands` both the bottom and the
//! top of the crate at once. Moving them here lets the layers below publish their own changes.
//!
//! The one thing this module cannot own is the disk watcher: it is a *consumer* of metadata
//! changes, not a producer. [`WatchAccess`] is the seam — the watcher implements it, this module
//! calls it, and neither has to know the other's internals.
use crate::{
    db::documents,
    error::Result,
    files::{self, ExternalConflict},
    patch::Edit,
    storage::{self, DocumentSummary, Library, Session},
    tracking::TrackedFiles,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, EventTarget, Manager};

/// What the disk watcher has to answer for the layers that publish document changes.
///
/// Every method mirrors a `DocumentWatch` method; keeping them behind a trait is what stops this
/// module from depending on the watcher module (which in turn emits through this one).
pub trait WatchAccess: Send + Sync + 'static {
    /// Re-evaluate which files are open, usually after a document's metadata changed.
    fn sync(&self);
    /// Re-check one window's documents after it gained focus.
    fn focus(&self, window: String);
    /// Drop a conflict whose cause is gone.
    fn clear(&self, app: &AppHandle, db: &Connection, id: i64) -> Result<()>;
    /// Record and broadcast a conflict.
    fn set(&self, app: &AppHandle, db: &Connection, conflict: ExternalConflict) -> Result<()>;
    /// Wake every window showing the document.
    fn focus_recheck(&self, db: &Connection, id: i64) -> Result<()>;
    /// The conflict currently recorded for a document, if any.
    fn conflict(&self, id: i64) -> Option<ExternalConflict>;
    /// Temporarily unwatch `target` and any subdirectories below it so Windows directory
    /// renames/moves/deletes cannot fail on an open `ReadDirectoryChangesW` handle.
    fn suspend_under(&self, target: &std::path::Path);
    /// Re-enable watching under `target` and schedule a watch sync.
    fn resume_under(&self, target: &std::path::Path);
}

/// Managed state holding the registered watcher, if one was started.
pub struct Watch(Arc<dyn WatchAccess>);

impl Watch {
    pub fn new(watch: Arc<dyn WatchAccess>) -> Self {
        Self(watch)
    }
}

/// The running watcher.
///
/// Panicking on a missing watcher is deliberate: it matches the behaviour of the
/// `app.state::<DocumentWatch>()` lookup this replaced, so a mis-ordered startup still fails
/// loudly instead of silently dropping conflict notifications.
pub fn watch(app: &AppHandle) -> Arc<dyn WatchAccess> {
    app.state::<Watch>().0.clone()
}

/// Run one blocking library operation off the UI thread and hand its error back as plain text.
pub async fn with_library<T: Send + 'static>(
    app: AppHandle,
    operation: impl FnOnce(&AppHandle, &Library, &mut Session) -> Result<T> + Send + 'static,
) -> std::result::Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<Library>();
        library
            .access(|state| operation(&app, &library, state))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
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

#[derive(Clone, Deserialize, Serialize)]
pub struct PrefChanged {
    key: String,
    value: Value,
}

/// Send one event to every window that currently shows `doc_id`.
pub fn emit_document<T: Clone + Serialize>(
    app: &AppHandle,
    db: &Connection,
    doc_id: i64,
    except: Option<&str>,
    event: &str,
    payload: T,
) -> Result<()> {
    for id in documents::recipients(db, doc_id)? {
        if except != Some(id.as_str()) {
            app.emit_to(EventTarget::webview_window(id), event, payload.clone())?;
        }
    }
    Ok(())
}

pub fn emit_metadata(app: &AppHandle, db: &Connection, summary: &DocumentSummary) -> Result<()> {
    watch(app).sync();
    emit_document(app, db, summary.id, None, "doc-meta-changed", summary)
}

pub fn emit_reload(app: &AppHandle, db: &Connection, file: &files::OpenedFile) -> Result<()> {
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
        summary: documents::document_summary(db, id)?,
        origin,
        source,
        snapshot_seq,
    };
    emit_document(app, db, id, None, "doc-reloaded", payload)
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
    let summary = documents::document_summary(db, patch.doc_id)?;
    let window_id = match patch.window_id {
        Some(window_id) => window_id,
        None => documents::recipients(db, patch.doc_id)?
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

pub fn emit_pref(app: &AppHandle, key: String, value: Value) -> Result<()> {
    app.emit("prefs-changed", PrefChanged { key, value })?;
    Ok(())
}

/// Write a document back to disk and broadcast everything that changed.
///
/// A failed publish caused by an external change is *not* an error when the caller did not ask
/// for a specific destination: the recovery copy is kept, the conflict is recorded and the save
/// command reports the document's current state instead.
pub fn publish_with_events(
    app: &AppHandle,
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    destination: Option<&std::path::Path>,
    automatic: bool,
) -> Result<DocumentSummary> {
    if automatic && storage::agent_write_held(db, id)? {
        return Ok(storage::document_summary(db, id)?);
    }
    match files::publish(db, tracked, id, destination) {
        Ok(summary) => {
            emit_published(app, db, &summary)?;
            Ok(summary)
        }
        Err(error) => {
            // Only an external change is recoverable; everything else propagates untouched.
            let crate::error::Error::ExternalChange { path, missing } = &error else {
                return Err(error);
            };
            let watches = watch(app);
            let summary = storage::document_summary(db, id)?;
            if watches.conflict(id).is_none() {
                // A scratch document has no stored path, so the error's own path is the fallback.
                // `missing` decides whether the frontend offers "the file is gone" or "it changed".
                let conflict_path = summary
                    .path
                    .as_ref()
                    .map_or_else(|| path.clone(), |path| path.into());
                watches.set(
                    app,
                    db,
                    ExternalConflict::changed(id, conflict_path).with_missing(*missing),
                )?;
            }
            watches.focus_recheck(db, id)?;
            if destination.is_some() {
                return Err(error);
            }
            Ok(summary)
        }
    }
}

pub(crate) fn emit_published(
    app: &AppHandle,
    db: &Connection,
    summary: &DocumentSummary,
) -> Result<()> {
    watch(app).clear(app, db, summary.id)?;
    emit_metadata(app, db, summary)?;
    app.state::<crate::events::EventBus>()
        .emit(quany_protocol::BridgeEvent::DocumentSaved {
            ts_ms: crate::events::now_ms(),
            doc_id: summary.id,
            is_draft: summary.is_draft,
            pending: summary.pending,
        });
    Ok(())
}
