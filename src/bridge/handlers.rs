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
    folders,
    format::DocumentFormat,
    outline_parse,
    patch::{self, MAX_PATCH_EDITS},
    storage::{self, Library, Session},
    windows::{self, lifecycle, session::WindowSession},
};
use quany_protocol::{is_unc_path, AgentCommand, Failure, Manifest, PatchEdit, Target, BODY_LIMIT};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs, io,
    path::{Component, Path, PathBuf},
};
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
            if is_unc_path(&path) {
                return Err("UNC and device namespace paths are not valid document targets".into());
            }
            let normalized = normalize_path(&std::path::absolute(&path)?);
            if let Some(id) = documents::find_id_by_path(db, &normalized)? {
                Some(id)
            } else {
                let canonical = dunce::canonicalize(&path).or_else(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        Ok(normalized)
                    } else {
                        Err(error)
                    }
                })?;
                documents::find_id_by_path(db, &canonical)?
            }
        }
    };
    id.ok_or_else(|| "No document matches the selector".into())
}

/// The 1-based line an offset in UTF-16 code units falls on.
///
/// The WebView counts in UTF-16 code units, so a cursor sitting after a surrogate pair is two
/// units in, not one. Offsets past the end of the body clamp to the last line instead of
/// reporting a line nobody can jump to.
pub(super) fn utf16_offset_to_line(text: &str, offset: usize) -> usize {
    let mut line = 1;
    let mut consumed = 0;
    for ch in text.chars() {
        if consumed >= offset {
            break;
        }
        consumed += ch.len_utf16();
        if ch == '\n' {
            line += 1;
        }
    }
    line.min(text.bytes().filter(|&byte| byte == b'\n').count() + 1)
}

/// The `read` reply: the whole body, or one 1-based inclusive line range of it.
///
/// A sliced read never materialises the rest of the document, so a 40 MiB manuscript can be
/// paged through even though the whole-body reply is capped at [`BODY_LIMIT`]. Business failures
/// travel as [`Failure`] so the error codes in the protocol table survive the library boundary.
pub(super) fn read_body(
    library: &Library,
    db: &Connection,
    id: i64,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> std::result::Result<Value, Failure> {
    if start_line == Some(0) || end_line == Some(0) {
        return Err(invalid_request("Line numbers are 1-based"));
    }
    if matches!((start_line, end_line), (Some(start), Some(end)) if start > end) {
        return Err(invalid_request(
            "start_line must not be greater than end_line",
        ));
    }
    let doc = library.document(db, id).map_err(app_error)?;
    let line_count = doc.body.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let char_count = doc.body.chars().count();
    let cursor_line = utf16_offset_to_line(&doc.body, doc.place.cursor_start as usize);
    let selection_end_line = utf16_offset_to_line(&doc.body, doc.place.cursor_end as usize);
    let sliced = start_line.is_some() || end_line.is_some();
    if !sliced && doc.body.len() > BODY_LIMIT {
        return Err(Failure::new(
            "body_too_large",
            "Document exceeds the 4 MiB agent body limit",
        ));
    }
    let (body, first_line, last_line, truncated) = if sliced {
        let first_line = start_line.unwrap_or(1);
        if first_line > line_count {
            return Err(invalid_request(format!(
                "start_line {first_line} is past the end of a {line_count}-line document"
            )));
        }
        let last_line = end_line.unwrap_or(line_count).min(line_count);
        let body = doc
            .body
            .split('\n')
            .skip(first_line - 1)
            .take(last_line - first_line + 1)
            .collect::<Vec<_>>()
            .join("\n");
        if body.len() > BODY_LIMIT {
            return Err(Failure::new(
                "body_too_large",
                "The requested line range exceeds the 4 MiB agent body limit",
            ));
        }
        (
            body,
            first_line,
            last_line,
            first_line > 1 || last_line < line_count,
        )
    } else {
        (doc.body, 1, line_count, false)
    };
    Ok(json!({
        "doc_id": id, "doc_version": doc.doc_version, "name": doc.summary.name,
        "path": doc.summary.path, "is_draft": doc.summary.is_draft,
        "pending": doc.summary.pending, "encoding": doc.summary.encoding,
        "place": doc.place, "line_count": line_count, "char_count": char_count,
        "start_line": first_line, "end_line": last_line, "truncated": truncated,
        "cursor_line": cursor_line, "selection_end_line": selection_end_line, "body": body,
    }))
}

/// Pick the window whose workspace folder a tree scan or a folder search should read.
///
/// An explicit `window_id` must exist and be bound to a folder; otherwise the newest *visible*
/// window with a folder wins, falling back to the newest bound window when nothing is on screen.
/// Both failures are named codes rather than a generic message, so an agent can tell "that window
/// is gone" from "open a folder first".
pub(super) fn resolve_workspace_folder(
    layouts: &[(WindowSession, bool)],
    window_id: Option<&str>,
) -> std::result::Result<(String, PathBuf), Failure> {
    if let Some(window_id) = window_id {
        let (layout, _) = layouts
            .iter()
            .find(|(layout, _)| layout.id == window_id)
            .ok_or_else(|| {
                Failure::new("window_not_found", format!("No window named {window_id}"))
            })?;
        let root = layout.folder.clone().ok_or_else(|| {
            Failure::new(
                "no_workspace_folder",
                format!("Window {window_id} has no workspace folder"),
            )
        })?;
        return Ok((layout.id.clone(), root));
    }
    let chosen = layouts
        .iter()
        .rev()
        .find(|(layout, shown)| *shown && layout.folder.is_some())
        .or_else(|| {
            layouts
                .iter()
                .rev()
                .find(|(layout, _)| layout.folder.is_some())
        })
        .ok_or_else(|| {
            Failure::new(
                "no_workspace_folder",
                "No editor window has a workspace folder",
            )
        })?;
    let root = chosen.0.folder.clone().ok_or_else(|| {
        Failure::new(
            "no_workspace_folder",
            "No editor window has a workspace folder",
        )
    })?;
    Ok((chosen.0.id.clone(), root))
}

fn pending_overrides(db: &Connection, root: &Path) -> Result<HashMap<String, String>> {
    let mut overrides = HashMap::new();
    for document in storage::list_documents(db)? {
        if !document.pending {
            continue;
        }
        let Some(path) = document.path else {
            continue;
        };
        let Some(relative) = folders::strip_prefix_ci(Path::new(&path), root) else {
            continue;
        };
        if !relative.as_os_str().is_empty() {
            overrides.insert(
                folders::override_key(&relative),
                chunks::read_body(db, document.id)?,
            );
        }
    }
    Ok(overrides)
}

/// Agent-facing paths always use forward slashes, whatever separator the platform stores.
pub(super) fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// One excerpt centred on the first match of a line, with an ellipsis on every side that was cut.
const SNIPPET_CHARS: usize = 120;

fn snippet(line: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    let first = line[..start].chars().count();
    let hit = line[start..end].chars().count();
    let lead = SNIPPET_CHARS.saturating_sub(hit) / 2;
    let from = first.saturating_sub(lead);
    let to = (from + SNIPPET_CHARS).min(chars.len());
    let mut text = String::new();
    if from > 0 {
        text.push('…');
    }
    text.extend(&chars[from..to]);
    if to < chars.len() {
        text.push('…');
    }
    text
}

/// Case-insensitive search inside one body, returning JSON hit objects and whether the limit cut
/// the list short. Line numbers are 1-based, and `matches` counts every occurrence on the line.
pub(super) fn search_document_body(
    body: &str,
    term: &str,
    limit: usize,
) -> Result<(Vec<Value>, bool)> {
    let regex = regex::RegexBuilder::new(&regex::escape(term))
        .case_insensitive(true)
        .build()?;
    let mut hits = Vec::new();
    let mut truncated = false;
    for (index, line) in body.split('\n').enumerate() {
        let mut found = regex.find_iter(line);
        let Some(first) = found.next() else {
            continue;
        };
        if hits.len() == limit {
            truncated = true;
            break;
        }
        hits.push(json!({
            "line": index + 1,
            "snippet": snippet(line, first.start(), first.end()),
            "matches": 1 + found.count(),
        }));
    }
    Ok((hits, truncated))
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

/// The `source` stamp a pre-write snapshot carries: `agent:<name>` when the agent declared one, or
/// a bare `agent` otherwise. It is what the snapshot list shows as the origin badge.
fn agent_source(source: Option<&str>) -> String {
    match source {
        Some(name) if !name.is_empty() => format!("agent:{name}"),
        _ => "agent".to_owned(),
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

/// The source-less write used by the tests; production writes always name their author.
#[cfg(test)]
pub(super) fn write_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    body: &str,
) -> Result<std::result::Result<WriteOutcome, Failure>> {
    write_body_sourced(db, id, base, body, None)
}

/// Exactly [`write_body`], but the pre-write snapshot records which agent produced the change so
/// the snapshot list can say "AI (claude)" instead of a bare timestamp.
pub(super) fn write_body_sourced(
    db: &mut Connection,
    id: i64,
    base: u64,
    body: &str,
    source: Option<&str>,
) -> Result<std::result::Result<WriteOutcome, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let tx = db.transaction()?;
    archive::checkpoint_with_meta(&tx, id, true, &agent_source(source), "", false)?;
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
/// The source-less patch used by the tests; production patches always name their author.
#[cfg(test)]
pub(super) fn patch_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
) -> Result<std::result::Result<PatchedOutcome, Failure>> {
    patch_body_sourced(db, id, base, edits, None)
}

/// Exactly [`patch_body`], with the authoring agent recorded on the pre-write snapshot.
pub(super) fn patch_body_sourced(
    db: &mut Connection,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
    source: Option<&str>,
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
    archive::checkpoint_with_meta(&tx, id, true, &agent_source(source), "", false)?;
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

/// Validate a patch against the flushed body and report the edits it *would* apply.
///
/// The base version and every edit coordinate are checked exactly like a real patch, but nothing
/// is written: no transaction, no snapshot, no viewport event. An agent can therefore preview a
/// whole batch — or dry-run against a stale version just to learn the current one — for free.
pub(super) fn plan_patch_dry_run(
    db: &Connection,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
) -> Result<std::result::Result<Vec<patch::Edit>, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let text = chunks::read_body(db, id)?;
    match patch::plan_patch(&text, edits) {
        Ok(planned) => Ok(Ok(planned.edits)),
        Err(failure) => Ok(Err(failure)),
    }
}

pub(super) fn ensure_open_writable(
    db: &Connection,
    id: i64,
) -> Result<std::result::Result<(), Failure>> {
    Ok(match documents::check_open_writable(db, id)? {
        documents::OpenAccess::Writable => Ok(()),
        documents::OpenAccess::ReadOnly => {
            Err(Failure::new("read_only", "The document is open read-only"))
        }
        documents::OpenAccess::NotOpen => Err(Failure::new(
            "not_open",
            "The document is not open in any editor window",
        )),
    })
}

async fn with_flushed_writable_doc<T, F>(
    app: &AppHandle,
    id: i64,
    operation: F,
) -> std::result::Result<std::result::Result<T, Failure>, String>
where
    T: Send + 'static,
    F: FnOnce(&AppHandle, &mut Session) -> Result<std::result::Result<T, Failure>> + Send + 'static,
{
    let _guard = lifecycle::flush_document(app, id)
        .await
        .map_err(|error| error.to_string())?;
    with_library(app.clone(), move |app, _, session| {
        if let Err(failure) = ensure_open_writable(&session.db, id)? {
            return Ok(Err(failure));
        }
        operation(app, session)
    })
    .await
}

pub(super) fn outline_reply(library: &Library, db: &Connection, id: i64) -> Result<Value> {
    let doc = library.document(db, id)?;
    let format = doc
        .summary
        .path
        .as_deref()
        .and_then(|path| crate::format::from_path(Path::new(path)))
        .unwrap_or(DocumentFormat::PlainText);
    let line_count = doc.body.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let items = outline_parse::parse_outline(&doc.body, format);
    let label = match format {
        DocumentFormat::Markdown => "md",
        DocumentFormat::PlainText => "txt",
    };
    Ok(json!({
        "doc_id": id, "doc_version": doc.doc_version, "format": label,
        "line_count": line_count, "items": items,
    }))
}

pub(super) fn search_doc_reply(
    library: &Library,
    db: &Connection,
    id: i64,
    term: &str,
    limit: usize,
) -> Result<Value> {
    let doc = library.document(db, id)?;
    let (hits, truncated) = search_document_body(&doc.body, term, limit)?;
    Ok(json!({
        "scope": "document", "doc_id": id, "doc_version": doc.doc_version,
        "hits": hits, "truncated": truncated,
    }))
}

pub(super) fn revisions_reply(
    db: &Connection,
    id: i64,
    seq: Option<i64>,
) -> Result<std::result::Result<Value, Failure>> {
    let Some(seq) = seq else {
        let revisions = archive::list(db, id)?;
        return Ok(Ok(json!({"doc_id": id, "revisions": revisions})));
    };
    if seq <= 0 {
        return Ok(Err(invalid_request("A revision seq must be positive")));
    }
    let body = match archive::read(db, id, seq) {
        Ok(body) => body,
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            return Ok(Err(Failure::new(
                "revision_not_found",
                format!("No revision {seq} belongs to document {id}"),
            )))
        }
        Err(error) => return Err(error.into()),
    };
    if body.len() > BODY_LIMIT {
        return Ok(Err(Failure::new(
            "body_too_large",
            "The revision exceeds the 4 MiB agent body limit",
        )));
    }
    let line_count = body.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let char_count = body.chars().count();
    Ok(Ok(json!({
        "doc_id": id, "seq": seq, "line_count": line_count,
        "char_count": char_count, "body": body,
    })))
}

pub(super) fn validate_open_request(
    paths: &[PathBuf],
    line: Option<usize>,
) -> std::result::Result<(), Failure> {
    if paths.is_empty() || paths.len() > 64 || line == Some(0) {
        return Err(Failure::new(
            "invalid_request",
            "Expected 1–64 paths and a positive line number",
        ));
    }
    Ok(())
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    let absolute = path.is_absolute();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !absolute {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn check_no_reparse_between(root: &Path, target: &Path) -> std::result::Result<(), Failure> {
    let Some(relative) = folders::strip_prefix_ci(target, root) else {
        return Err(Failure::new(
            "permission_denied",
            format!(
                "Path '{}' is outside bound workspace folders",
                target.display()
            ),
        ));
    };
    let mut cursor = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(Failure::new(
                "permission_denied",
                format!("Path '{}' contains an invalid component", target.display()),
            ));
        };
        cursor.push(part);
        let meta = fs::symlink_metadata(&cursor).map_err(app_error)?;
        if folders::is_disallowed_reparse_point_with_meta(&cursor, &meta).map_err(app_error)? {
            return Err(Failure::new(
                "permission_denied",
                format!(
                    "MCP open_or_focus cannot traverse symlink or junction reparse points: '{}'",
                    cursor.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Enforce the MCP `open_or_focus` workspace boundary: reject UNC paths, paths outside all
/// currently bound workspace folders, directories, and symlink/junction reparse points.
pub(super) fn confine_open_paths(
    paths: &[PathBuf],
    roots: &[PathBuf],
) -> std::result::Result<(), Failure> {
    let canonical_roots: Vec<(PathBuf, PathBuf)> = roots
        .iter()
        .filter_map(|root| {
            let canon = dunce::canonicalize(root).ok()?;
            let raw = std::path::absolute(root).unwrap_or_else(|_| canon.clone());
            Some((raw, canon))
        })
        .collect();
    if canonical_roots.is_empty() {
        return Err(Failure::new(
            "no_workspace_folder",
            "No editor window has a bound workspace folder",
        ));
    }
    let check_reparse_under = |(raw_root, canon_root): &(PathBuf, PathBuf),
                               target: &Path|
     -> std::result::Result<(), Failure> {
        let base = if folders::strip_prefix_ci(target, canon_root).is_some() {
            canon_root.as_path()
        } else {
            raw_root.as_path()
        };
        check_no_reparse_between(base, target)
    };
    for path in paths {
        if is_unc_path(path) {
            return Err(Failure::new(
                "permission_denied",
                format!("MCP open_or_focus refuses UNC paths: '{}'", path.display()),
            ));
        }
        let abs = std::path::absolute(path).map_err(|error| invalid_request(error.to_string()))?;
        if is_unc_path(&abs) {
            return Err(Failure::new(
                "permission_denied",
                format!("MCP open_or_focus refuses UNC paths: '{}'", abs.display()),
            ));
        }
        match fs::symlink_metadata(&abs) {
            Ok(meta) => {
                if folders::is_disallowed_reparse_point_with_meta(&abs, &meta).map_err(app_error)? {
                    return Err(Failure::new(
                        "permission_denied",
                        format!(
                            "MCP open_or_focus cannot open symlink or junction reparse points: '{}'",
                            abs.display()
                        ),
                    ));
                }
                if meta.is_dir() {
                    return Err(Failure::new(
                        "permission_denied",
                        format!(
                            "MCP open_or_focus cannot bind directories: '{}'",
                            abs.display()
                        ),
                    ));
                }
                let canon = dunce::canonicalize(&abs).map_err(app_error)?;
                let Some(matched_root) = canonical_roots
                    .iter()
                    .find(|(_, canon_root)| folders::is_within(&canon, canon_root))
                else {
                    return Err(Failure::new(
                        "permission_denied",
                        format!(
                            "Path '{}' is outside all bound workspace folders",
                            abs.display()
                        ),
                    ));
                };
                check_reparse_under(matched_root, &abs)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut ancestor = abs.as_path();
                let ancestor_meta = loop {
                    match fs::symlink_metadata(ancestor) {
                        Ok(meta) => break meta,
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            ancestor = ancestor.parent().ok_or_else(|| {
                                Failure::new(
                                    "permission_denied",
                                    format!(
                                        "Path '{}' is outside all bound workspace folders",
                                        abs.display()
                                    ),
                                )
                            })?;
                        }
                        Err(err) => return Err(app_error(err)),
                    }
                };
                if folders::is_disallowed_reparse_point_with_meta(ancestor, &ancestor_meta)
                    .map_err(app_error)?
                {
                    return Err(Failure::new(
                        "permission_denied",
                        format!(
                            "MCP open_or_focus cannot traverse symlink or junction reparse points: '{}'",
                            ancestor.display()
                        ),
                    ));
                }
                let canon_anc = dunce::canonicalize(ancestor).map_err(app_error)?;
                let Some(matched_root) = canonical_roots.iter().find(|(_, canon_root)| {
                    folders::same_path_ci(&canon_anc, canon_root)
                        || folders::is_within(&canon_anc, canon_root)
                }) else {
                    return Err(Failure::new(
                        "permission_denied",
                        format!(
                            "Path '{}' is outside all bound workspace folders",
                            abs.display()
                        ),
                    ));
                };
                check_reparse_under(matched_root, ancestor)?;
                let tail = abs.strip_prefix(ancestor).map_err(|_| {
                    Failure::new(
                        "permission_denied",
                        format!(
                            "Path '{}' is outside all bound workspace folders",
                            abs.display()
                        ),
                    )
                })?;
                if tail
                    .components()
                    .any(|component| !matches!(component, Component::Normal(_)))
                {
                    return Err(Failure::new(
                        "permission_denied",
                        format!("Path '{}' contains an invalid component", abs.display()),
                    ));
                }
            }
            Err(error) => return Err(app_error(error)),
        }
    }
    Ok(())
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
        AgentCommand::Read {
            target,
            start_line,
            end_line,
        } => {
            if start_line == Some(0) || end_line == Some(0) {
                return Err(invalid_request("Line numbers are 1-based"));
            }
            if matches!((start_line, end_line), (Some(start), Some(end)) if start > end) {
                return Err(invalid_request(
                    "start_line must not be greater than end_line",
                ));
            }
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |_, library, Session { db, .. }| {
                Ok(read_body(library, db, id, start_line, end_line))
            })
            .await
            .map_err(app_error)?
        }
        AgentCommand::Open {
            paths,
            line,
            new_window,
            read_only,
            create,
            confined,
        } => {
            validate_open_request(&paths, line)?;
            if confined {
                let roots = with_library(app.clone(), move |app, _, Session { db, .. }| {
                    let layouts = windows::agent_windows(app, db)?;
                    Ok(layouts
                        .into_iter()
                        .filter_map(|(layout, _)| layout.folder)
                        .collect::<Vec<_>>())
                })
                .await
                .map_err(app_error)?;
                confine_open_paths(&paths, &roots)?;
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
            let window_id = &opened
                .last()
                .ok_or_else(|| invalid_request("At least one path must be opened"))?
                .window_id;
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
            with_flushed_writable_doc(app, id, move |app, Session { db, tracked }| {
                let outcome =
                    match write_body_sourced(db, id, base_version, &body, source.as_deref())? {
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
            dry_run,
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Patch requires an active or document ID target",
                ));
            }
            if dry_run && publish {
                return Err(invalid_request("A dry run cannot publish"));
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
            with_flushed_writable_doc(app, id, move |app, Session { db, tracked }| {
                if dry_run {
                    let planned = match plan_patch_dry_run(db, id, base_version, &edits)? {
                        Ok(planned) => planned,
                        Err(failure) => return Ok(Err(failure)),
                    };
                    let applied_edits = planned.len();
                    return Ok(Ok(json!({"doc_id": id, "base_version": base_version,
                        "dry_run": true, "valid": true, "applied_edits": applied_edits,
                        "edits": planned})));
                }
                let outcome =
                    match patch_body_sourced(db, id, base_version, &edits, source.as_deref())? {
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
        AgentCommand::Outline { target } => {
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |_, library, Session { db, .. }| {
                outline_reply(library, db, id)
            })
            .await
            .map_err(app_error)
        }
        AgentCommand::Tree { window_id } => {
            let (window_id, root) = with_library(app.clone(), move |app, _, Session { db, .. }| {
                let layouts = windows::agent_windows(app, db)?;
                Ok(resolve_workspace_folder(&layouts, window_id.as_deref()))
            })
            .await
            .map_err(app_error)??;
            // The scan walks the disk, so it must run after the library lock is released.
            let scan_root = root.clone();
            let folder =
                tauri::async_runtime::spawn_blocking(move || folders::scan_folder(&scan_root))
                    .await
                    .map_err(app_error)?;
            let directories: Vec<String> = folder
                .directories
                .iter()
                .map(|path| slash_path(path.as_path()))
                .collect();
            let files: Vec<String> = folder
                .files
                .iter()
                .map(|path| slash_path(path.as_path()))
                .collect();
            let file_meta = folder
                .file_meta
                .iter()
                .map(|(path, meta)| {
                    (
                        slash_path(path.as_path()),
                        json!({"modified": meta.modified, "size_bytes": meta.size_bytes}),
                    )
                })
                .collect::<serde_json::Map<String, Value>>();
            Ok(json!({
                "window_id": window_id, "root": root.to_string_lossy().into_owned(),
                "directories": directories, "files": files, "file_meta": file_meta,
                "errors": folder.errors,
            }))
        }
        AgentCommand::Search {
            term,
            target,
            window_id,
            max_hits,
        } => {
            if term.trim().is_empty() || term.len() > 256 {
                return Err(invalid_request(
                    "A search term carries between 1 and 256 bytes of non-blank text",
                ));
            }
            if max_hits == Some(0) {
                return Err(invalid_request("max_hits must be a positive number"));
            }
            let limit = max_hits.unwrap_or(100).min(200);
            match target {
                Some(target) => {
                    if window_id.is_some() {
                        return Err(invalid_request(
                            "A document search takes a target, not a window_id",
                        ));
                    }
                    let id = resolve_target(app, target).await?;
                    let _guard = lifecycle::flush_document(app, id)
                        .await
                        .map_err(app_error)?;
                    let term = term.clone();
                    with_library(app.clone(), move |_, library, Session { db, .. }| {
                        search_doc_reply(library, db, id, &term, limit)
                    })
                    .await
                    .map_err(app_error)
                }
                None => {
                    let (window_id, root, overrides) =
                        with_library(app.clone(), move |app, _, Session { db, .. }| {
                            let layouts = windows::agent_windows(app, db)?;
                            let (window_id, root) =
                                match resolve_workspace_folder(&layouts, window_id.as_deref()) {
                                    Ok(workspace) => workspace,
                                    Err(error) => return Ok(Err(error)),
                                };
                            let overrides = pending_overrides(db, &root)?;
                            Ok(Ok((window_id, root, overrides)))
                        })
                        .await
                        .map_err(app_error)??;
                    // Walking and reading the folder happens outside the library lock.
                    let scan_root = root.clone();
                    let scan_term = term.clone();
                    let result = tauri::async_runtime::spawn_blocking(move || {
                        let generation = std::sync::atomic::AtomicU64::new(1);
                        folders::search_folder_with_options(
                            &scan_root,
                            &scan_term,
                            &folders::SearchOptions::default(),
                            &overrides,
                            1,
                            &generation,
                            |_| Ok(()),
                        )
                    })
                    .await
                    .map_err(app_error)?
                    .map_err(app_error)?;
                    let truncated = result.truncated || result.hits.len() > limit;
                    let hits: Vec<Value> = result
                        .hits
                        .into_iter()
                        .take(limit)
                        .map(|hit| {
                            json!({"relative": slash_path(&hit.relative), "line": hit.line,
                                "snippet": hit.snippet, "matches": hit.matches})
                        })
                        .collect();
                    Ok(json!({"scope": "folder", "window_id": window_id,
                        "root": root.to_string_lossy().into_owned(), "hits": hits,
                        "truncated": truncated, "skipped_large": result.skipped_large,
                        "errors": result.errors}))
                }
            }
        }
        AgentCommand::Revisions { target, seq } => {
            if matches!(seq, Some(seq) if seq <= 0) {
                return Err(invalid_request("A revision seq must be positive"));
            }
            let id = resolve_target(app, target).await?;
            with_library(app.clone(), move |_, _, Session { db, .. }| {
                revisions_reply(db, id, seq)
            })
            .await
            .map_err(app_error)?
        }
        AgentCommand::Focus { target, line } => {
            if line == Some(0) {
                return Err(invalid_request("Line numbers are 1-based"));
            }
            let (window_id, doc_id) =
                with_library(app.clone(), move |app, _, Session { db, tracked }| {
                    if matches!(target, Target::Path(_)) {
                        tracked.resolve_all(db)?;
                    }
                    let layouts = windows::agent_windows(app, db)?;
                    let doc_id = match target_doc(db, target, &layouts) {
                        Ok(id) => id,
                        Err(error) => {
                            return Ok(Err(Failure::new("document_not_found", error.to_string())))
                        }
                    };
                    let holder = layouts
                        .iter()
                        .rev()
                        .find(|(layout, shown)| {
                            *shown && layout.tabs.iter().any(|tab| tab.doc_id == doc_id)
                        })
                        .or_else(|| {
                            layouts.iter().rev().find(|(layout, _)| {
                                layout.tabs.iter().any(|tab| tab.doc_id == doc_id)
                            })
                        })
                        .map(|(layout, _)| layout.id.clone());
                    match holder {
                        Some(window_id) => Ok(Ok((window_id, doc_id))),
                        None => Ok(Err(Failure::new(
                            "not_open",
                            "The document is not open in any editor window",
                        ))),
                    }
                })
                .await
                .map_err(app_error)??;
            // Native window calls run after the lock is released, never inside it.
            let focus_id = window_id.clone();
            windows::on_main(app, move |app| {
                windows::focus_document(app, &focus_id, doc_id)?;
                if let Some(line) = line {
                    windows::jump_to_line(app, &focus_id, doc_id, Some(line))?;
                }
                Ok(())
            })
            .await
            .map_err(app_error)?;
            Ok(json!({"window_id": window_id, "doc_id": doc_id, "line": line}))
        }
        AgentCommand::Publish { target } => {
            if matches!(target, Target::Path(_)) {
                return Err(invalid_request(
                    "Publish requires an active or document ID target",
                ));
            }
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            with_library(app.clone(), move |app, _, Session { db, tracked }| {
                if let Err(failure) = ensure_open_writable(db, id)? {
                    return Ok(Err(failure));
                }
                if storage::document_summary(db, id)?.path.is_none() {
                    return Ok(Err(Failure::new(
                        "unlinked_draft",
                        "A draft with no linked file cannot be published",
                    )));
                }
                let updated = publish_with_events(app, db, tracked, id, None, false)?;
                let doc_version = storage::document_version(db, id)?;
                Ok(Ok(json!({"doc_id": id, "doc_version": doc_version,
                    "path": updated.path, "pending": updated.pending,
                    "published": !updated.pending})))
            })
            .await
            .map_err(app_error)?
        }
    }
}
