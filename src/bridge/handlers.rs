//! Command dispatch: the `AgentCommand` variants turned into JSON replies.
//!
//! Each arm resolves a target, flushes the viewports that hold it, and then does all of its work
//! inside one library transaction. Nothing here knows about pipes, tokens or frames — the
//! transport hands over a decoded command and takes back a `serde_json::Value` or a `Failure`.
use crate::{
    archive, chunks,
    db::documents,
    error::Result,
    events::emit::{
        emit_document_patched, emit_document_reloaded, publish_with_events, with_library,
        ChangeOrigin, PatchEvent,
    },
    events::StatusSlots,
    patch::{self, MAX_PATCH_EDITS},
    storage::{self, Library, Session},
    windows::{self, lifecycle, session::WindowSession},
};
use quany_protocol::{AgentCommand, Failure, Manifest, PatchEdit, Target, BODY_LIMIT};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io;
use tauri::{AppHandle, Manager};

pub(super) fn app_error(error: impl ToString) -> Failure {
    Failure::new("operation_failed", error.to_string())
}

pub(super) fn inventory(
    db: &Connection,
    layouts: &[(WindowSession, bool)],
    conflict: impl Fn(i64) -> bool,
) -> Result<Vec<Value>> {
    layouts.iter().map(|(layout, shown)| {
        let tabs = layout.tabs.iter().map(|tab| {
            let doc = storage::document_summary(db, tab.doc_id)?;
            Ok(json!({
                "doc_id": tab.doc_id, "name": doc.name, "path": doc.path, "is_draft": doc.is_draft,
                "pending": doc.pending, "read_only": tab.read_only, "doc_version": storage::document_version(db, tab.doc_id)?,
                "active": layout.active_doc == Some(tab.doc_id), "conflict": conflict(tab.doc_id),
            }))
        }).collect::<Result<Vec<_>>>()?;
        Ok(json!({"window_id": layout.id, "active_doc": layout.active_doc,
            "visible": shown,
            "folder": layout.folder, "tabs": tabs}))
    }).collect()
}

pub(super) fn status_payload(
    info: &Manifest,
    layouts: &[(WindowSession, bool)],
    windows: &[Value],
) -> Value {
    let active = layouts
        .iter()
        .zip(windows)
        .rev()
        .find(|((_, shown), _)| *shown);
    json!({"running": true, "app_version": info.app_version, "mode": info.mode,
        "data_dir": info.data_dir, "active_window": active.map(|(_, window)| &window["window_id"]),
        "active_document": active.and_then(|(_, window)| window["tabs"].as_array())
            .and_then(|tabs| tabs.iter().find(|tab| tab["active"] == true))})
}

pub(super) fn target_doc(
    db: &Connection,
    target: Target,
    layouts: &[(WindowSession, bool)],
) -> Result<i64> {
    let id = match target {
        Target::Doc(id) => Some(storage::document_summary(db, id)?.id),
        Target::Active => layouts
            .iter()
            .rev()
            .find(|(_, shown)| *shown)
            .or_else(|| layouts.first())
            .and_then(|(layout, _)| layout.active_doc),
        Target::Path(path) => {
            let path = dunce::canonicalize(&path).or_else(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    std::path::absolute(path)
                } else {
                    Err(error)
                }
            })?;
            documents::find_id_by_path(db, &path)?
        }
    };
    id.ok_or_else(|| "No document matches the selector".into())
}

pub(super) fn read_body(library: &Library, db: &Connection, id: i64) -> Result<Value> {
    let doc = library.document(db, id)?;
    if doc.body.len() > BODY_LIMIT {
        return Err("Document exceeds the 4 MiB agent body limit".into());
    }
    Ok(json!({
        "doc_id": id, "doc_version": doc.doc_version, "name": doc.summary.name, "path": doc.summary.path,
        "is_draft": doc.summary.is_draft, "pending": doc.summary.pending, "encoding": doc.summary.encoding,
        "place": doc.place, "line_count": doc.body.bytes().filter(|&byte| byte == b'\n').count() + 1,
        "char_count": doc.body.chars().count(), "body": doc.body,
    }))
}

pub(super) fn normalize_body(body: String) -> std::result::Result<String, Failure> {
    if body.len() > BODY_LIMIT || body.contains('\0') {
        return Err(Failure::new(
            "invalid_body",
            "Expected at most 4 MiB of text without NUL characters",
        ));
    }
    Ok(body.replace("\r\n", "\n").replace('\r', "\n"))
}

pub(super) fn invalid_request(message: impl Into<String>) -> Failure {
    Failure::new("invalid_request", message)
}

/// The same slug rule the status bar slots enforce, so an agent name can never smuggle markup or
/// a control character into the review pill.
pub(super) fn checked_source(
    source: Option<String>,
) -> std::result::Result<Option<String>, Failure> {
    match source {
        Some(source) if !crate::events::valid_source(&source) => Err(invalid_request(
            "A source must match ^[a-z0-9][a-z0-9_-]{0,31}$",
        )),
        source => Ok(source),
    }
}

/// The result of one committed agent write.
#[derive(Debug)]
pub(super) struct WriteOutcome {
    pub(super) doc_version: u64,
    /// Snapshot holding the body exactly as it stood before the write.
    pub(super) snapshot_seq: Option<i64>,
}

/// The result of one committed agent patch, including the concrete UTF-16 edits it applied.
#[derive(Debug)]
pub(super) struct PatchedOutcome {
    pub(super) doc_version: u64,
    pub(super) snapshot_seq: Option<i64>,
    pub(super) edits: Vec<patch::Edit>,
}

pub(super) fn write_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    body: &str,
) -> Result<std::result::Result<WriteOutcome, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let tx = db.transaction()?;
    archive::checkpoint(&tx, id, true)?;
    let snapshot_seq = archive::latest_seq(&tx, id)?;
    storage::replace_content(&tx, id, body)?;
    let doc_version = storage::advance_version(&tx, id, false)?;
    storage::hold_agent_write(&tx, id)?;
    tx.commit()?;
    Ok(Ok(WriteOutcome {
        doc_version,
        snapshot_seq,
    }))
}

/// Apply one incremental patch, snapshotted exactly like a full-body write.
///
/// `edits` must already be folded by [`patch::normalize_edits`]; the request path normalises once
/// at the entry point so a payload is never walked twice for the same result.
pub(super) fn patch_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
) -> Result<std::result::Result<PatchedOutcome, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let text = chunks::read_body(db, id)?;
    let planned = match patch::plan_patch(&text, edits) {
        Ok(planned) => planned,
        Err(failure) => return Ok(Err(failure)),
    };
    // The planner already counted the base in UTF-16 units while indexing its lines.
    let length = planned.length;
    let planned = planned.edits;
    let tx = db.transaction()?;
    archive::checkpoint(&tx, id, true)?;
    let snapshot_seq = archive::latest_seq(&tx, id)?;
    chunks::apply(&tx, id, length, &planned)?;
    // A chunk patch leaves `documents` untouched, so both the recovery state and the pending flag
    // must be set here; `replace_content` does the same for a full-body write.
    documents::mark_pending(&tx, id)?;
    // Any earlier stage receipt described a body that no longer exists.
    documents::clear_stage_receipt(&tx, id)?;
    let doc_version = storage::advance_version(&tx, id, false)?;
    storage::hold_agent_write(&tx, id)?;
    tx.commit()?;
    Ok(Ok(PatchedOutcome {
        doc_version,
        snapshot_seq,
        edits: planned,
    }))
}

pub(super) async fn resolve_target(
    app: &AppHandle,
    target: Target,
) -> std::result::Result<i64, Failure> {
    with_library(app.clone(), move |app, _, Session { db, tracked }| {
        if matches!(target, Target::Path(_)) {
            tracked.resolve_all(db)?;
        }
        target_doc(db, target, &windows::agent_windows(app, db)?)
    })
    .await
    .map_err(|error| Failure::new("document_not_found", error))
}

pub(super) async fn dispatch(
    app: &AppHandle,
    manifest: &Manifest,
    command: AgentCommand,
) -> std::result::Result<Value, Failure> {
    match command {
        // Handled during the connection upgrade, never through the request/response path.
        AgentCommand::Subscribe { .. } => Err(Failure::new(
            "invalid_request",
            "Subscribe must be the first frame of its own connection",
        )),
        AgentCommand::SetStatus {
            source,
            text,
            ttl_secs,
        } => {
            let slots = app.state::<StatusSlots>();
            let items = slots.set(app, &source, text.as_deref(), ttl_secs)?;
            Ok(json!({ "slots": items }))
        }
        AgentCommand::Status | AgentCommand::List => {
            let status = matches!(command, AgentCommand::Status);
            let info = manifest.clone();
            with_library(app.clone(), move |app, _, Session { db, .. }| {
                let layouts = windows::agent_windows(app, db)?;
                let watches = crate::events::emit::watch(app);
                let windows = inventory(db, &layouts, |id| watches.conflict(id).is_some())?;
                Ok(if status {
                    status_payload(&info, &layouts, &windows)
                } else {
                    json!({"windows": windows})
                })
            })
            .await
            .map_err(app_error)
        }
        AgentCommand::Read { target, .. } => {
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |_, library, Session { db, .. }| {
                read_body(library, db, id)
            })
            .await
            .map_err(app_error)
        }
        AgentCommand::Open {
            paths,
            line,
            new_window,
            read_only,
            create,
        } => {
            if paths.is_empty() || paths.len() > 64 || line == Some(0) {
                return Err(Failure::new(
                    "invalid_request",
                    "Expected 1–64 paths and a positive line number",
                ));
            }
            let opened = windows::open_paths(
                app,
                paths,
                windows::OpenOptions {
                    new_window,
                    read_only,
                    create,
                    line,
                },
            )
            .await
            .map_err(app_error)?;
            let window_id = &opened.last().expect("at least one path").window_id;
            let doc_ids: Vec<_> = opened.iter().filter_map(|entry| entry.doc_id).collect();
            Ok(json!({"window_id": window_id, "doc_ids": doc_ids, "opened": opened}))
        }
        AgentCommand::Draft { new_window, body } => {
            let body = normalize_body(body)?;
            let (doc_id, window_id) =
                windows::on_main(app, move |app| windows::agent_draft(app, new_window, &body))
                    .await
                    .map_err(app_error)?;
            Ok(json!({"doc_id": doc_id, "doc_version": 0, "window_id": window_id}))
        }
        AgentCommand::Write {
            target,
            base_version,
            body,
            publish,
            source,
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Write requires an active or document ID target",
                ));
            }
            let source = checked_source(source)?;
            let body = normalize_body(body)?;
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |app, _, Session { db, tracked }| {
                if !documents::is_document_open_writable(db, id)? {
                    return Ok(Err(Failure::new(
                        "read_only",
                        "The document is open read-only",
                    )));
                }
                let outcome = match write_body(db, id, base_version, &body)? {
                    Ok(outcome) => outcome,
                    Err(conflict) => return Ok(Err(conflict)),
                };
                emit_document_reloaded(
                    app,
                    db,
                    id,
                    outcome.doc_version,
                    ChangeOrigin::Agent,
                    source,
                    outcome.snapshot_seq,
                )?;
                let mut summary = storage::document_summary(db, id)?;
                let mut published = false;
                if publish && summary.path.is_some() {
                    summary = publish_with_events(app, db, tracked, id, None, false)?;
                    published = !summary.pending;
                }
                Ok(Ok(json!({"doc_id": id, "doc_version": outcome.doc_version,
                    "snapshot_seq": outcome.snapshot_seq,
                    "pending": summary.pending, "published": published})))
            })
            .await
            .map_err(app_error)?
        }
        AgentCommand::Patch {
            target,
            base_version,
            edits,
            publish,
            source,
            ..
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Patch requires an active or document ID target",
                ));
            }
            if edits.is_empty() || edits.len() > MAX_PATCH_EDITS {
                return Err(invalid_request(format!(
                    "A patch carries between 1 and {MAX_PATCH_EDITS} edits"
                )));
            }
            let source = checked_source(source)?;
            // Reject a bad payload before the viewports are flushed, so an invalid request never
            // costs the user a staging round trip. This is the only place a patch payload is
            // folded: `patch_body` plans the edits exactly as it receives them.
            let edits = patch::normalize_edits(&edits)?;
            let id = resolve_target(app, target).await?;
            // Freeze the viewports first: the patch is expressed against the body every window
            // already agrees on, exactly like a full-body write.
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |app, _, Session { db, tracked }| {
                if !documents::is_document_open_writable(db, id)? {
                    return Ok(Err(Failure::new(
                        "read_only",
                        "The document is open read-only",
                    )));
                }
                let outcome = match patch_body(db, id, base_version, &edits)? {
                    Ok(outcome) => outcome,
                    Err(failure) => return Ok(Err(failure)),
                };
                let applied_edits = outcome.edits.len();
                let snapshot_seq = outcome.snapshot_seq;
                emit_document_patched(
                    app,
                    db,
                    PatchEvent {
                        doc_id: id,
                        doc_version: outcome.doc_version,
                        edits: outcome.edits,
                        source_tab_id: None,
                        origin: ChangeOrigin::Agent,
                        source,
                        snapshot_seq,
                        window_id: None,
                    },
                )?;
                let mut summary = storage::document_summary(db, id)?;
                let mut published = false;
                if publish && summary.path.is_some() {
                    summary = publish_with_events(app, db, tracked, id, None, false)?;
                    published = !summary.pending;
                }
                Ok(Ok(json!({"doc_id": id, "doc_version": outcome.doc_version,
                    "applied_edits": applied_edits, "snapshot_seq": snapshot_seq,
                    "pending": summary.pending, "published": published})))
            })
            .await
            .map_err(app_error)?
        }
        AgentCommand::Outline { .. }
        | AgentCommand::Tree { .. }
        | AgentCommand::Search { .. }
        | AgentCommand::Revisions { .. }
        | AgentCommand::Focus { .. }
        | AgentCommand::Publish { .. } => Err(Failure::new(
            "not_implemented",
            "This bridge command is not implemented yet",
        )),
    }
}
