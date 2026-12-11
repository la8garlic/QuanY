//! The document repository: bodies, versions, viewports, staging and the external-change holds.
//!
//! Two rules live here and nowhere else. A staged patch is accepted only against the exact
//! version it was based on, and a write is refused only when *every* open viewport of the
//! document is read-only. Both answer the same way no matter which layer asks, which is the
//! point of collecting the SQL into one place.
use crate::{
    archive,
    chunks::{self, Edit},
    error::{Error, Result},
    language::tr,
    text::Encoding,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentSummary {
    pub id: i64,
    pub name: Option<String>,
    pub path: Option<String>,
    pub is_draft: bool,
    pub encoding: Encoding,
    pub pending: bool,
    pub modified: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Place {
    pub cursor_start: u32,
    pub cursor_end: u32,
    pub scroll_top: f64,
    /// Character offset of the top visible line. Unlike raw pixel `scroll_top`, this stays
    /// accurate across CodeMirror height re-estimation (`setState`) and across windows of
    /// different widths.
    #[serde(default)]
    pub scroll_pos: Option<u32>,
}

#[derive(Deserialize, Serialize)]
pub struct Document {
    pub summary: DocumentSummary,
    pub body: String,
    pub place: Place,
    pub doc_version: u64,
    pub external_version: Option<u64>,
    pub encoding_label: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct StageDocument {
    pub doc_id: i64,
    /// The viewport that produced the edit. `0` is only used by callers that have no tab,
    /// such as an out-of-process agent write.
    pub tab_id: i64,
    pub base_version: u64,
    pub token: String,
    pub utf16_length: usize,
    pub edits: Vec<Edit>,
    pub place: Place,
}

pub struct StageResult {
    pub doc_version: u64,
    pub changed: bool,
}

/// A linked file plus the two columns the open path compares against the bytes on disk.
pub struct LinkedDocument {
    pub id: i64,
    pub pending: bool,
    pub baseline: Vec<u8>,
}

fn summary(row: &Row<'_>) -> rusqlite::Result<DocumentSummary> {
    let path: Option<String> = row.get(1)?;
    Ok(DocumentSummary {
        id: row.get(0)?,
        name: path.as_ref().map(|path| {
            Path::new(path)
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new(path))
                .to_string_lossy()
                .into_owned()
        }),
        is_draft: path.is_none(),
        path,
        encoding: Encoding::from_str(row.get_ref(2)?.as_str()?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other(error.to_string())),
            )
        })?,
        pending: row.get(3)?,
        modified: row.get(4)?,
    })
}

pub fn document_summary(db: &Connection, id: i64) -> rusqlite::Result<DocumentSummary> {
    db.query_row(
        "SELECT id,path,encoding,pending,modified FROM documents WHERE id=?1",
        [id],
        summary,
    )
}

pub fn list_documents(db: &Connection) -> rusqlite::Result<Vec<DocumentSummary>> {
    let mut statement = db.prepare_cached(
        "SELECT id,path,encoding,pending,modified FROM documents ORDER BY modified DESC,id DESC",
    )?;
    let documents = statement.query_map([], summary)?.collect();
    documents
}

pub fn document(db: &Connection, id: i64) -> Result<Document> {
    let (summary, place, doc_version, external_version) = db.query_row(
        "SELECT d.id,d.path,d.encoding,d.pending,d.modified,d.cursor_start,d.cursor_end,d.scroll_top,d.scroll_pos,
                COALESCE(s.version,0),s.external_version
         FROM documents d LEFT JOIN document_sync s ON s.doc_id=d.id WHERE d.id=?1",
        [id],
        |row| Ok((
            summary(row)?,
            Place { cursor_start: row.get(5)?, cursor_end: row.get(6)?, scroll_top: row.get(7)?, scroll_pos: row.get(8)? },
            row.get(9)?, row.get(10)?,
        )),
    )?;
    Ok(Document {
        encoding_label: (!summary.encoding.is_utf8()).then(|| summary.encoding.label().to_owned()),
        summary,
        body: chunks::read_body(db, id)?,
        place,
        doc_version,
        external_version,
    })
}

pub fn document_version(db: &Connection, id: i64) -> rusqlite::Result<u64> {
    db.query_row(
        "SELECT coalesce((SELECT version FROM document_sync WHERE doc_id=?1),0)",
        [id],
        |row| row.get(0),
    )
}

pub fn advance_version(db: &Connection, id: i64, external: bool) -> rusqlite::Result<u64> {
    db.query_row(
        "INSERT INTO document_sync(doc_id,version,external_version) VALUES(?1,1,CASE WHEN ?2 THEN 1 END)
         ON CONFLICT(doc_id) DO UPDATE SET version=version+1,
         external_version=CASE WHEN ?2 THEN version+1 ELSE external_version END RETURNING version",
        params![id, external], |row| row.get(0),
    )
}

pub fn hold_agent_write(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE document_sync SET agent_hold=1 WHERE doc_id=?1",
        [id],
    )?;
    Ok(())
}

pub fn agent_write_held(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM document_sync WHERE doc_id=?1 AND agent_hold=1)",
        [id],
        |r| r.get(0),
    )
}

pub fn has_external_hold(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM document_sync WHERE doc_id=?1 AND external_hold=1)",
        [id],
        |r| r.get(0),
    )
}

pub fn hold_external(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO document_sync(doc_id,external_hold) VALUES(?1,1)
         ON CONFLICT(doc_id) DO UPDATE SET external_hold=1",
        [id],
    )?;
    Ok(())
}

/// A successful publish clears both holds: the disk copy and the agent's copy are equal again.
pub fn clear_holds(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE document_sync SET external_hold=0,agent_hold=0 WHERE doc_id=?1",
        [id],
    )?;
    Ok(())
}

pub fn replace_content(db: &Connection, id: i64, body: &str) -> Result<()> {
    chunks::replace_body(db, id, body)?;
    clear_stage_receipt(db, id)?;
    mark_pending(db, id)?;
    Ok(())
}

/// Flag a document as carrying edits that are newer than its file on disk.
pub fn mark_pending(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET pending=1, modified=unixepoch() WHERE id=?1",
        [id],
    )?;
    Ok(())
}

pub fn insert_scratch_with_body(db: &Connection, body: &str) -> Result<i64> {
    let id = insert_scratch(db)?;
    if !body.is_empty() {
        replace_content(db, id, body)?;
    }
    Ok(id)
}

pub fn insert_scratch(db: &Connection) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO documents(body,modified) VALUES('',unixepoch())",
        [],
    )?;
    Ok(db.last_insert_rowid())
}

/// Register a linked file without reading it. Used when a workspace file is created empty.
pub fn insert_empty_linked(db: &Connection, path: &Path) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO documents(path,baseline,body,modified) VALUES(?1,x'','',unixepoch())",
        [path.to_string_lossy()],
    )?;
    Ok(db.last_insert_rowid())
}

/// Register a linked file together with the bytes that are already on disk.
pub fn insert_linked(
    db: &Connection,
    path: &Path,
    baseline: &[u8],
    encoding: Encoding,
    body: &str,
) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO documents(path,baseline,encoding,body,modified) VALUES(?1,?2,?3,?4,unixepoch())",
        params![path.to_string_lossy(), baseline, encoding.as_str(), body],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn delete_empty_scratch(db: &Connection, id: i64) -> Result<bool> {
    let eligible: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM documents WHERE id=?1 AND path IS NULL
        AND NOT EXISTS(SELECT 1 FROM window_tabs WHERE doc_id=?1))",
        [id],
        |row| row.get(0),
    )?;
    if eligible && chunks::read_body(db, id)?.is_empty() {
        db.execute("DELETE FROM documents WHERE id=?1", [id])?;
        return Ok(true);
    }
    Ok(false)
}

pub fn bookmark(db: &Connection, id: i64, place: &Place) -> rusqlite::Result<()> {
    if db.execute(
        "UPDATE documents SET cursor_start=?2,cursor_end=?3,scroll_top=?4,scroll_pos=?5 WHERE id=?1",
        params![
            id,
            place.cursor_start,
            place.cursor_end,
            place.scroll_top,
            place.scroll_pos
        ],
    )? == 0
    {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

/// Move one viewport without touching any sibling view of the same document.
pub fn bookmark_tab(db: &Connection, tab_id: i64, place: &Place) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE window_tabs SET cursor_start=?2,cursor_end=?3,scroll_top=?4,scroll_pos=?5 WHERE tab_id=?1",
        params![
            tab_id,
            place.cursor_start,
            place.cursor_end,
            place.scroll_top,
            place.scroll_pos
        ],
    )?;
    Ok(())
}

/// Reject NUL characters and normalize `\r\n` / `\r` to `\n` in staged edits so
/// `Text::restore_endings` never emits `\r\r\n` and saves/exit are never trapped by `\0`.
pub fn normalize_stage_edits(edits: &mut [Edit]) -> Result<()> {
    for edit in edits {
        if edit.insert.contains('\0') {
            return Err(Error::validation(tr(
                "正文含空字符，无法保存为纯文本。",
                "Plain text cannot contain null characters.",
            )));
        }
        if edit.insert.contains('\r') {
            edit.insert = edit.insert.replace("\r\n", "\n").replace('\r', "\n");
        }
    }
    Ok(())
}

fn normalized_edits(edits: &[Edit]) -> Result<Cow<'_, [Edit]>> {
    for edit in edits {
        if edit.insert.contains('\0') {
            return Err(Error::validation(tr(
                "正文含空字符，无法保存为纯文本。",
                "Plain text cannot contain null characters.",
            )));
        }
    }
    if edits.iter().any(|edit| edit.insert.contains('\r')) {
        let mut owned = edits.to_vec();
        normalize_stage_edits(&mut owned)?;
        Ok(Cow::Owned(owned))
    } else {
        Ok(Cow::Borrowed(edits))
    }
}

/// Apply one batch of UTF-16 edits against `patch.base_version`, or reject it as stale.
pub fn stage(
    db: &mut Connection,
    patch: &StageDocument,
    external_hold: bool,
) -> Result<StageResult> {
    let edits = normalized_edits(&patch.edits)?;
    let id = patch.doc_id;
    let version = document_version(db, id)?;
    let receipt: Option<String> = db
        .query_row(
            "SELECT token FROM stage_receipts WHERE doc_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    if receipt.as_deref() == Some(patch.token.as_str())
        && patch.base_version.checked_add(1) == Some(version)
    {
        return Ok(StageResult {
            doc_version: version,
            changed: false,
        });
    }
    if patch.base_version != version {
        return Err(Error::version_conflict(version, patch.base_version));
    }
    let tx = db.transaction()?;
    bookmark(&tx, id, &patch.place)?;
    if patch.tab_id > 0 {
        bookmark_tab(&tx, patch.tab_id, &patch.place)?;
    }
    if external_hold {
        hold_external(&tx, id)?;
    }
    if edits.is_empty() {
        tx.commit()?;
        return Ok(StageResult {
            doc_version: version,
            changed: false,
        });
    }
    archive::checkpoint(&tx, id, false)?;
    chunks::apply(&tx, id, patch.utf16_length, &edits)?;
    tx.execute(
        "UPDATE documents SET pending=1, modified=unixepoch() WHERE id=?1",
        [id],
    )?;
    tx.execute(
        "INSERT INTO stage_receipts VALUES(?1,?2)
        ON CONFLICT(doc_id) DO UPDATE SET token=excluded.token",
        params![id, patch.token],
    )?;
    tx.execute(
        "UPDATE document_sync SET agent_hold=0 WHERE doc_id=?1",
        [id],
    )?;
    let doc_version = advance_version(&tx, id, false)?;
    tx.commit()?;
    Ok(StageResult {
        doc_version,
        changed: true,
    })
}

/// The linked row for a path, exactly as the open path needs it.
pub fn find_linked(db: &Connection, path: &Path) -> rusqlite::Result<Option<LinkedDocument>> {
    db.query_row(
        "SELECT id,pending,baseline FROM documents WHERE path=?1",
        [path.to_string_lossy()],
        |r| {
            Ok(LinkedDocument {
                id: r.get(0)?,
                pending: r.get(1)?,
                baseline: r.get(2)?,
            })
        },
    )
    .optional()
}

/// The document that already owns `path`, if it is not `owner`.
pub fn owner_of_path(db: &Connection, path: &Path, owner: Option<i64>) -> Result<()> {
    let owner_id: Option<i64> = db
        .query_row(
            "SELECT id FROM documents WHERE path=?1",
            [path.to_string_lossy()],
            |row| row.get(0),
        )
        .optional()?;
    if owner_id.is_some() && owner_id != owner {
        return Err(Error::message(tr(
            "此路径已关联另一篇文档。",
            "Another document already uses this path.",
        )));
    }
    Ok(())
}

/// Look a document up by path. Windows paths are case-insensitive, so is this lookup.
pub fn find_id_by_path(db: &Connection, path: &Path) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT id FROM documents WHERE path=?1 COLLATE NOCASE",
        [path.to_string_lossy()],
        |row| row.get(0),
    )
    .optional()
}

pub fn is_pending(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row("SELECT pending FROM documents WHERE id=?1", [id], |r| {
        r.get(0)
    })
}

pub fn baseline(db: &Connection, id: i64) -> rusqlite::Result<Option<Vec<u8>>> {
    db.query_row("SELECT baseline FROM documents WHERE id=?1", [id], |r| {
        r.get(0)
    })
}

/// Point a freshly published document at the file that now holds its bytes.
pub fn rebind(
    db: &Connection,
    id: i64,
    path: &Path,
    baseline: &[u8],
    encoding: Encoding,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET path=?2,baseline=?3,encoding=?4,pending=0 WHERE id=?1",
        params![id, path.to_string_lossy(), baseline, encoding.as_str()],
    )?;
    clear_holds(db, id)
}

/// After a disk reload the file on disk is the new baseline and the next stage starts clean.
pub fn reset_after_reload(
    db: &Connection,
    id: i64,
    baseline: &[u8],
    encoding: Encoding,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET baseline=?2,encoding=?3,modified=unixepoch(),pending=0 WHERE id=?1",
        params![id, baseline, encoding.as_str()],
    )?;
    clear_stage_receipt(db, id)?;
    clear_holds(db, id)
}

/// Record a rename without touching anything else about the document.
pub fn relink_path(db: &Connection, id: i64, path: &Path) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET path=?2,modified=unixepoch() WHERE id=?1",
        params![id, path.to_string_lossy()],
    )?;
    Ok(())
}

/// The tracked-file resolver may discover that a document moved; it must not steal a path.
pub fn relink_tracked_path(
    db: &Connection,
    id: i64,
    path: &Path,
    previous: &Path,
) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE documents SET path=?1 WHERE id=?2 AND path=?3
        AND NOT EXISTS(SELECT 1 FROM documents WHERE path=?1 AND id<>?2)",
        params![path.to_string_lossy(), id, previous.to_string_lossy()],
    )
}

pub fn clear_stage_receipt(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM stage_receipts WHERE doc_id=?1", [id])?;
    Ok(())
}

/// Delete a document and its viewports. Every window whose active viewport belonged to the
/// document falls back to a surviving sibling tab, so no window is left pointing at a dead
/// `tab_id`.
pub fn delete_with_viewports(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE windows SET active_tab=(SELECT tab_id FROM window_tabs
        WHERE window_id=windows.id AND doc_id<>?1 ORDER BY position LIMIT 1)
        WHERE active_tab IN (SELECT tab_id FROM window_tabs WHERE doc_id=?1)",
        [id],
    )?;
    db.execute("DELETE FROM documents WHERE id=?1", [id])?;
    Ok(())
}

/// Every window holding at least one viewport of the document.
pub fn recipients(db: &Connection, doc_id: i64) -> rusqlite::Result<Vec<String>> {
    let mut statement =
        db.prepare_cached("SELECT DISTINCT window_id FROM window_tabs WHERE doc_id=?1")?;
    let windows = statement.query_map([doc_id], |row| row.get(0))?.collect();
    windows
}

/// Linked documents that at least one window currently shows, with their path.
pub fn open_documents(db: &Connection) -> rusqlite::Result<HashMap<i64, PathBuf>> {
    let mut query = db.prepare_cached(
        "SELECT DISTINCT d.id,d.path FROM documents d JOIN window_tabs t ON t.doc_id=d.id
         WHERE d.path IS NOT NULL",
    )?;
    let items = query.query_map([], |row| {
        Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
    })?;
    items.collect::<rusqlite::Result<_>>()
}

/// Pending linked documents, optionally restricted to one window and/or one document id.
pub fn pending_documents(
    db: &Connection,
    only_window: Option<&str>,
    only_document: Option<i64>,
) -> rusqlite::Result<Vec<i64>> {
    let mut query = db.prepare_cached(
        "SELECT DISTINCT d.id FROM documents d
        JOIN window_tabs t ON d.id=t.doc_id WHERE d.pending=1 AND d.path IS NOT NULL
        AND (?1 IS NULL OR t.window_id=?1) AND (?2 IS NULL OR d.id=?2) ORDER BY d.id",
    )?;
    let ids = query
        .query_map(params![only_window, only_document], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Whether one named viewport may write. A stale `tab_id`, or one belonging to another window
/// or document, is an error rather than a silent yes or no.
pub fn is_tab_writable(
    db: &Connection,
    tab_id: i64,
    window_id: &str,
    doc_id: i64,
) -> rusqlite::Result<bool> {
    let read_only: bool = db.query_row(
        "SELECT read_only FROM window_tabs WHERE tab_id=?1 AND window_id=?2 AND doc_id=?3",
        params![tab_id, window_id, doc_id],
        |row| row.get(0),
    )?;
    Ok(!read_only)
}

/// Whether a document may be written through *this* window. A document this window does not
/// show at all counts as read-only, which is what a document-level patch has to assume.
pub fn is_document_writable(
    db: &Connection,
    window_id: &str,
    doc_id: i64,
) -> rusqlite::Result<bool> {
    let read_only: bool = db.query_row(
        "SELECT COALESCE(MIN(read_only), 1) FROM window_tabs WHERE window_id=?1 AND doc_id=?2",
        params![window_id, doc_id],
        |row| row.get(0),
    )?;
    Ok(!read_only)
}

/// Open/writability state of a document across active editor viewports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenAccess {
    Writable,
    ReadOnly,
    NotOpen,
}

/// Inspect whether a document has at least one open editable viewport, only read-only viewports,
/// or no open viewport at all. Closed historical documents (`tabs == 0`) return [`OpenAccess::NotOpen`]
/// so agent writes/publishes cannot silently mutate unopened records.
pub fn check_open_writable(db: &Connection, doc_id: i64) -> rusqlite::Result<OpenAccess> {
    let (tabs, all_read_only): (u32, bool) = db.query_row(
        "SELECT count(*),coalesce(min(read_only),0) FROM window_tabs WHERE doc_id=?1",
        [doc_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(if tabs == 0 {
        OpenAccess::NotOpen
    } else if all_read_only {
        OpenAccess::ReadOnly
    } else {
        OpenAccess::Writable
    })
}

/// Whether a document is currently open and writable in at least one viewport.
#[cfg(test)]
pub fn is_document_open_writable(db: &Connection, doc_id: i64) -> rusqlite::Result<bool> {
    Ok(check_open_writable(db, doc_id)? == OpenAccess::Writable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Library, Session};

    fn seeded() -> Result<(tempfile::TempDir, Library)> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path())?;
        Ok((dir, library))
    }

    /// The same document may back several viewports; only at least one editable viewport grants a
    /// write, while closed historical documents (`tabs == 0`) and all-read-only documents refuse.
    #[test]
    fn a_document_stays_writable_while_one_viewport_is_editable() -> Result<()> {
        let (_dir, library) = seeded()?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            assert!(!is_document_open_writable(db, id)?);
            assert_eq!(check_open_writable(db, id)?, OpenAccess::NotOpen);
            db.execute(
                "INSERT INTO windows(id,active_tab,z_order) VALUES('editor-1',NULL,0)",
                [],
            )?;
            db.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only) VALUES('editor-1',?1,0,1)",
                [id],
            )?;
            let read_only_tab = db.last_insert_rowid();
            assert!(!is_document_open_writable(db, id)?);
            assert_eq!(check_open_writable(db, id)?, OpenAccess::ReadOnly);
            assert!(!is_document_writable(db, "editor-1", id)?);
            assert!(!is_tab_writable(db, read_only_tab, "editor-1", id)?);

            db.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only) VALUES('editor-1',?1,1,0)",
                [id],
            )?;
            assert!(is_document_open_writable(db, id)?);
            assert_eq!(check_open_writable(db, id)?, OpenAccess::Writable);
            assert!(is_document_writable(db, "editor-1", id)?);
            // A window that does not show the document at all never grants a write.
            assert!(!is_document_writable(db, "editor-2", id)?);
            // A tab id from another window is an error, not a guess.
            assert!(is_tab_writable(db, read_only_tab, "editor-2", id).is_err());
            Ok(())
        })
    }

    #[test]
    fn paths_are_matched_case_insensitively_and_owned_exclusively() -> Result<()> {
        let (_dir, library) = seeded()?;
        library.access(|Session { db, .. }| {
            let path = Path::new(r"C:\Notes\Chapter.txt");
            let id = insert_empty_linked(db, path)?;
            assert_eq!(
                find_id_by_path(db, Path::new(r"c:\notes\CHAPTER.TXT"))?,
                Some(id)
            );
            assert_eq!(find_linked(db, path)?.expect("the linked row").id, id);
            assert!(owner_of_path(db, path, Some(id)).is_ok());
            assert!(owner_of_path(db, path, None).is_err());
            Ok(())
        })
    }

    #[test]
    fn a_stale_patch_is_rejected_as_a_named_conflict() -> Result<()> {
        let (_dir, library) = seeded()?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            let patch = StageDocument {
                doc_id: id,
                tab_id: 0,
                base_version: 0,
                token: "first".into(),
                utf16_length: 0,
                edits: vec![Edit {
                    from: 0,
                    to: 0,
                    insert: "正文".into(),
                }],
                place: Place::default(),
            };
            assert_eq!(stage(db, &patch, false)?.doc_version, 1);
            let stale = StageDocument {
                token: "stale".into(),
                edits: Vec::new(),
                ..patch
            };
            assert!(matches!(
                stage(db, &stale, false),
                Err(Error::VersionConflict {
                    current: 1,
                    base: 0
                })
            ));
            Ok(())
        })
    }

    #[test]
    fn stage_rejects_nul_and_normalizes_carriage_returns() -> Result<()> {
        let (_dir, library) = seeded()?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            let nul_patch = StageDocument {
                doc_id: id,
                tab_id: 0,
                base_version: 0,
                token: "nul".into(),
                utf16_length: 0,
                edits: vec![Edit {
                    from: 0,
                    to: 0,
                    insert: "bad\0text".into(),
                }],
                place: Place::default(),
            };
            assert!(stage(db, &nul_patch, false).is_err());
            assert_eq!(document_version(db, id)?, 0);
            assert_eq!(chunks::read_body(db, id)?, "");

            let crlf_patch = StageDocument {
                doc_id: id,
                tab_id: 0,
                base_version: 0,
                token: "crlf".into(),
                utf16_length: 0,
                edits: vec![Edit {
                    from: 0,
                    to: 0,
                    insert: "one\r\ntwo\rthree".into(),
                }],
                place: Place::default(),
            };
            assert_eq!(stage(db, &crlf_patch, false)?.doc_version, 1);
            let stored = chunks::read_body(db, id)?;
            assert_eq!(stored, "one\ntwo\nthree");
            assert!(!stored.contains('\r'));
            Ok(())
        })
    }

    #[test]
    fn reset_after_reload_clears_external_and_agent_holds() -> Result<()> {
        let (_dir, library) = seeded()?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            hold_external(db, id)?;
            hold_agent_write(db, id)?;
            assert!(has_external_hold(db, id)?);
            assert!(agent_write_held(db, id)?);
            reset_after_reload(db, id, b"fresh", Encoding::Utf8)?;
            assert!(!has_external_hold(db, id)?);
            assert!(!agent_write_held(db, id)?);
            Ok(())
        })
    }
}
