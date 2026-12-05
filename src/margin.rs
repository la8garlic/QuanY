//! Margin tabs: the three kinds of paper-edge marker a document can carry.
//!
//! * `anchor` — a bookmark inside the host document; it follows the text as it is edited.
//! * `pin` — a reference to another document, shown in the reference deck next to the canvas.
//! * `sticky` — a narration note with its own body, stored entirely in SQLite.
//!
//! Nothing here ever touches the user's `.txt` / `.md` file: every marker lives in the local
//! library, so the original document stays byte-for-byte what the user wrote.

use crate::{files::Result, layers};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};

pub const KINDS: [&str; 3] = ["anchor", "pin", "sticky"];
pub const TITLE_LIMIT: usize = 64;
/// 16 KiB, measured in bytes, so a runaway paste cannot bloat the library.
pub const BODY_LIMIT: usize = 16 * 1024;
pub const EXCERPT_LIMIT: usize = 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MarginNote {
    pub id: i64,
    pub doc_id: i64,
    pub kind: String,
    pub title: String,
    pub color: String,
    pub layer_id: Option<String>,
    pub target_doc_id: Option<i64>,
    pub line_number: i64,
    pub char_offset: i64,
    pub excerpt: String,
    pub note_body: String,
    pub pinned_open: bool,
    pub position: i64,
    pub created: i64,
    pub updated: i64,
    /// Display helpers for a `pin`, resolved from the referenced document.
    pub target_doc_name: Option<String>,
    pub target_doc_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CreateMarginNote {
    pub doc_id: i64,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub target_doc_id: Option<i64>,
    #[serde(default)]
    pub line_number: Option<i64>,
    #[serde(default)]
    pub char_offset: Option<i64>,
    #[serde(default)]
    pub excerpt: Option<String>,
    #[serde(default)]
    pub note_body: Option<String>,
    #[serde(default)]
    pub pinned_open: Option<bool>,
    #[serde(default)]
    pub position: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct UpdateMarginNote {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// `None` leaves the binding alone, `Some(None)` clears it.
    #[serde(default, deserialize_with = "present")]
    pub layer_id: Option<Option<String>>,
    #[serde(default)]
    pub note_body: Option<String>,
    #[serde(default)]
    pub pinned_open: Option<bool>,
    #[serde(default)]
    pub line_number: Option<i64>,
    #[serde(default)]
    pub char_offset: Option<i64>,
    #[serde(default)]
    pub excerpt: Option<String>,
}

/// Distinguishes "field absent" from "field explicitly null" for an optional column.
fn present<'de, T, D>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AnchorPosition {
    pub id: i64,
    pub line_number: i64,
    pub char_offset: i64,
    #[serde(default)]
    pub excerpt: Option<String>,
}

fn clean_title(title: &str) -> Result<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("书签标题不能为空 / A margin tab needs a title".into());
    }
    if trimmed.chars().count() > TITLE_LIMIT {
        return Err(format!(
            "书签标题最长 {TITLE_LIMIT} 个字符 / Margin tab titles are limited to {TITLE_LIMIT} characters"
        )
        .into());
    }
    Ok(trimmed.to_owned())
}

fn clean_body(body: &str) -> Result<String> {
    if body.len() > BODY_LIMIT {
        return Err(format!(
            "旁白便签正文最长 {BODY_LIMIT} 字节 / Sticky notes are limited to {BODY_LIMIT} bytes"
        )
        .into());
    }
    Ok(body.to_owned())
}

fn clean_excerpt(excerpt: &str) -> Result<String> {
    if excerpt.chars().count() > EXCERPT_LIMIT {
        return Err(format!(
            "摘要最长 {EXCERPT_LIMIT} 个字符 / Excerpts are limited to {EXCERPT_LIMIT} characters"
        )
        .into());
    }
    Ok(excerpt.to_owned())
}

fn document_exists(db: &Connection, doc_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM documents WHERE id=?1)",
        [doc_id],
        |row| row.get(0),
    )?)
}

fn layer_exists(db: &Connection, layer_id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM window_layers WHERE id=?1)",
        [layer_id],
        |row| row.get(0),
    )?)
}

fn row_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<MarginNote> {
    let target_path: Option<String> = row.get(15)?;
    Ok(MarginNote {
        id: row.get(0)?,
        doc_id: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        color: row.get(4)?,
        layer_id: row.get(5)?,
        target_doc_id: row.get(6)?,
        line_number: row.get(7)?,
        char_offset: row.get(8)?,
        excerpt: row.get(9)?,
        note_body: row.get(10)?,
        pinned_open: row.get(11)?,
        position: row.get(12)?,
        created: row.get(13)?,
        updated: row.get(14)?,
        target_doc_name: target_path.as_ref().map(|path| {
            std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        }),
        target_doc_path: target_path,
    })
}

const SELECT: &str = "SELECT m.id,m.doc_id,m.kind,m.title,m.color,m.layer_id,m.target_doc_id,
        m.line_number,m.char_offset,m.excerpt,m.note_body,m.pinned_open,m.position,m.created,m.updated,
        d.path
     FROM margin_notes m LEFT JOIN documents d ON d.id=m.target_doc_id";

pub fn read(db: &Connection, id: i64) -> Result<MarginNote> {
    db.query_row(&format!("{SELECT} WHERE m.id=?1"), [id], row_note)
        .optional()?
        .ok_or_else(|| format!("Unknown margin tab: {id}").into())
}

pub fn list(db: &Connection, doc_id: i64) -> Result<Vec<MarginNote>> {
    let mut statement = db.prepare(&format!(
        "{SELECT} WHERE m.doc_id=?1 ORDER BY m.position, m.id"
    ))?;
    let notes = statement
        .query_map([doc_id], row_note)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(notes)
}

pub fn create(db: &Connection, input: &CreateMarginNote) -> Result<MarginNote> {
    if !KINDS.contains(&input.kind.as_str()) {
        return Err(format!("Unsupported margin tab kind: {}", input.kind).into());
    }
    if !document_exists(db, input.doc_id)? {
        return Err(format!("Unknown document: {}", input.doc_id).into());
    }
    let title = clean_title(&input.title)?;
    let color = input.color.as_deref().unwrap_or("amber");
    layers::valid_color(color)?;
    let body = clean_body(input.note_body.as_deref().unwrap_or(""))?;
    let excerpt = clean_excerpt(input.excerpt.as_deref().unwrap_or(""))?;
    let line_number = input.line_number.unwrap_or(1);
    let char_offset = input.char_offset.unwrap_or(0);
    if line_number < 1 || char_offset < 0 {
        return Err("书签位置无效 / A margin tab needs a valid position".into());
    }
    if let Some(layer_id) = input.layer_id.as_deref() {
        if !layer_exists(db, layer_id)? {
            return Err(format!("Unknown layer: {layer_id}").into());
        }
    }
    // The kind decides what the target column means, so the caller cannot get it wrong.
    let target_doc_id = match input.kind.as_str() {
        "anchor" => Some(input.doc_id),
        "sticky" => None,
        _ => {
            let target = input
                .target_doc_id
                .ok_or("跨文档引用签需要目标文档 / A pin needs a target document")?;
            if !document_exists(db, target)? {
                return Err(format!("Unknown target document: {target}").into());
            }
            Some(target)
        }
    };
    let position = match input.position {
        Some(position) if position >= 0 => position,
        _ => db.query_row(
            "SELECT coalesce(max(position),-1)+1 FROM margin_notes WHERE doc_id=?1",
            [input.doc_id],
            |row| row.get(0),
        )?,
    };
    db.execute(
        "INSERT INTO margin_notes(doc_id,kind,title,color,layer_id,target_doc_id,line_number,
            char_offset,excerpt,note_body,pinned_open,position)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            input.doc_id,
            input.kind,
            title,
            color,
            input.layer_id,
            target_doc_id,
            line_number,
            char_offset,
            excerpt,
            body,
            input.pinned_open.unwrap_or(false),
            position
        ],
    )?;
    read(db, db.last_insert_rowid())
}

pub fn update(db: &Connection, id: i64, patch: &UpdateMarginNote) -> Result<MarginNote> {
    let current = read(db, id)?;
    let title = match patch.title.as_deref() {
        Some(title) => clean_title(title)?,
        None => current.title.clone(),
    };
    let color = match patch.color.as_deref() {
        Some(color) => {
            layers::valid_color(color)?;
            color.to_owned()
        }
        None => current.color.clone(),
    };
    let body = match patch.note_body.as_deref() {
        Some(body) => clean_body(body)?,
        None => current.note_body.clone(),
    };
    let excerpt = match patch.excerpt.as_deref() {
        Some(excerpt) => clean_excerpt(excerpt)?,
        None => current.excerpt.clone(),
    };
    let layer_id = match &patch.layer_id {
        Some(layer_id) => {
            if let Some(layer_id) = layer_id.as_deref() {
                if !layer_exists(db, layer_id)? {
                    return Err(format!("Unknown layer: {layer_id}").into());
                }
            }
            layer_id.clone()
        }
        None => current.layer_id.clone(),
    };
    let line_number = patch.line_number.unwrap_or(current.line_number);
    let char_offset = patch.char_offset.unwrap_or(current.char_offset);
    if line_number < 1 || char_offset < 0 {
        return Err("书签位置无效 / A margin tab needs a valid position".into());
    }
    db.execute(
        "UPDATE margin_notes SET title=?2,color=?3,layer_id=?4,note_body=?5,pinned_open=?6,
            line_number=?7,char_offset=?8,excerpt=?9,updated=unixepoch() WHERE id=?1",
        params![
            id,
            title,
            color,
            layer_id,
            body,
            patch.pinned_open.unwrap_or(current.pinned_open),
            line_number,
            char_offset,
            excerpt
        ],
    )?;
    read(db, id)
}

/// Batch-write the positions the editor recomputed after a burst of typing. Only `anchor`
/// tabs of this document are touched; anything else in the payload is ignored.
pub fn sync_anchors(db: &Connection, doc_id: i64, updates: &[AnchorPosition]) -> Result<()> {
    let mut statement = db.prepare_cached(
        "UPDATE margin_notes SET line_number=?2,char_offset=?3,excerpt=coalesce(?4,excerpt),
            updated=unixepoch()
         WHERE id=?1 AND doc_id=?5 AND kind='anchor'",
    )?;
    for update in updates {
        if update.line_number < 1 || update.char_offset < 0 {
            return Err("书签位置无效 / A margin tab needs a valid position".into());
        }
        let excerpt = match update.excerpt.as_deref() {
            Some(excerpt) => Some(clean_excerpt(excerpt)?),
            None => None,
        };
        statement.execute(params![
            update.id,
            update.line_number,
            update.char_offset,
            excerpt,
            doc_id
        ])?;
    }
    Ok(())
}

pub fn delete(db: &Connection, id: i64) -> Result<()> {
    if db.execute("DELETE FROM margin_notes WHERE id=?1", [id])? == 0 {
        return Err(format!("Unknown margin tab: {id}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{self, Library, Session};

    fn create(db: &Connection, doc_id: i64, kind: &str, title: &str) -> Result<MarginNote> {
        super::create(
            db,
            &CreateMarginNote {
                doc_id,
                kind: kind.to_owned(),
                title: title.to_owned(),
                color: None,
                layer_id: None,
                target_doc_id: None,
                line_number: None,
                char_offset: None,
                excerpt: None,
                note_body: None,
                pinned_open: None,
                position: None,
            },
        )
    }

    #[test]
    fn creates_reads_updates_and_deletes_every_kind() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let host = storage::insert_scratch(db)?;
            let other = storage::insert_scratch(db)?;
            let anchor = create(db, host, "anchor", "开篇")?;
            assert_eq!(anchor.target_doc_id, Some(host));
            assert_eq!(anchor.color, "amber");
            assert_eq!(anchor.position, 0);
            let pin_input = CreateMarginNote {
                doc_id: host,
                kind: "pin".to_owned(),
                title: "人物设定".to_owned(),
                color: Some("cobalt".to_owned()),
                layer_id: None,
                target_doc_id: Some(other),
                line_number: Some(12),
                char_offset: Some(40),
                excerpt: Some("她推开门".to_owned()),
                note_body: None,
                pinned_open: Some(true),
                position: None,
            };
            let pin = super::create(db, &pin_input)?;
            assert_eq!(pin.target_doc_id, Some(other));
            assert_eq!(pin.line_number, 12);
            assert!(pin.pinned_open);
            let sticky = super::create(
                db,
                &CreateMarginNote {
                    doc_id: host,
                    kind: "sticky".to_owned(),
                    title: "旁白".to_owned(),
                    color: None,
                    layer_id: None,
                    target_doc_id: Some(other),
                    line_number: None,
                    char_offset: None,
                    excerpt: None,
                    note_body: Some("这一段要压住节奏".to_owned()),
                    pinned_open: None,
                    position: None,
                },
            )?;
            // A sticky never keeps a target, whatever the caller sent.
            assert_eq!(sticky.target_doc_id, None);
            assert_eq!(sticky.note_body, "这一段要压住节奏");
            assert_eq!(list(db, host)?.len(), 3);
            assert_eq!(list(db, other)?.len(), 0);

            let renamed = update(
                db,
                anchor.id,
                &UpdateMarginNote {
                    title: Some("  序章  ".to_owned()),
                    color: Some("plum".to_owned()),
                    note_body: Some("正文".to_owned()),
                    pinned_open: Some(true),
                    ..UpdateMarginNote::default()
                },
            )?;
            assert_eq!(renamed.title, "序章");
            assert_eq!(renamed.color, "plum");
            assert_eq!(renamed.note_body, "正文");
            // An absent layer field leaves the binding untouched, an explicit null clears it.
            assert_eq!(renamed.layer_id, None);
            delete(db, sticky.id)?;
            assert_eq!(list(db, host)?.len(), 2);
            assert!(delete(db, sticky.id).is_err());
            Ok(())
        })
    }

    #[test]
    fn batch_syncs_only_the_anchor_tabs_of_the_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let host = storage::insert_scratch(db)?;
            let elsewhere = storage::insert_scratch(db)?;
            let anchor = create(db, host, "anchor", "开篇")?;
            let pin = super::create(
                db,
                &CreateMarginNote {
                    doc_id: host,
                    kind: "pin".to_owned(),
                    title: "设定".to_owned(),
                    color: None,
                    layer_id: None,
                    target_doc_id: Some(elsewhere),
                    line_number: None,
                    char_offset: None,
                    excerpt: None,
                    note_body: None,
                    pinned_open: None,
                    position: None,
                },
            )?;
            let foreign = create(db, elsewhere, "anchor", "别处")?;
            sync_anchors(
                db,
                host,
                &[
                    AnchorPosition {
                        id: anchor.id,
                        line_number: 48,
                        char_offset: 320,
                        excerpt: Some("新的上下文".to_owned()),
                    },
                    AnchorPosition {
                        id: pin.id,
                        line_number: 99,
                        char_offset: 99,
                        excerpt: None,
                    },
                    AnchorPosition {
                        id: foreign.id,
                        line_number: 7,
                        char_offset: 7,
                        excerpt: None,
                    },
                ],
            )?;
            let notes = list(db, host)?;
            let anchor = notes
                .iter()
                .find(|note| note.id == anchor.id)
                .expect("anchor");
            assert_eq!((anchor.line_number, anchor.char_offset), (48, 320));
            assert_eq!(anchor.excerpt, "新的上下文");
            let pin = notes.iter().find(|note| note.id == pin.id).expect("pin");
            assert_eq!((pin.line_number, pin.char_offset), (1, 0));
            assert_eq!(read(db, foreign.id)?.line_number, 1);
            assert!(sync_anchors(
                db,
                host,
                &[AnchorPosition {
                    id: anchor.id,
                    line_number: 0,
                    char_offset: 0,
                    excerpt: None
                }]
            )
            .is_err());
            Ok(())
        })
    }

    #[test]
    fn deleting_a_document_removes_its_margin_tabs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let host = storage::insert_scratch(db)?;
            create(db, host, "anchor", "开篇")?;
            create(db, host, "sticky", "旁白")?;
            assert_eq!(list(db, host)?.len(), 2);
            db.execute("DELETE FROM documents WHERE id=?1", [host])?;
            assert!(list(db, host)?.is_empty());
            Ok(())
        })
    }

    #[test]
    fn rejects_oversized_fields_and_unknown_types() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let host = storage::insert_scratch(db)?;
            assert!(create(db, host, "bookmark", "开篇").is_err());
            assert!(create(db, host, "anchor", "   ").is_err());
            assert!(create(db, host, "anchor", &"名".repeat(TITLE_LIMIT + 1)).is_err());
            assert!(create(db, host, "pin", "设定").is_err());
            let sticky = create(db, host, "sticky", "旁白")?;
            let huge = "字".repeat(BODY_LIMIT / 3 + 1);
            assert!(update(
                db,
                sticky.id,
                &UpdateMarginNote {
                    note_body: Some(huge),
                    ..UpdateMarginNote::default()
                }
            )
            .is_err());
            assert!(update(
                db,
                sticky.id,
                &UpdateMarginNote {
                    color: Some("magenta".to_owned()),
                    ..UpdateMarginNote::default()
                }
            )
            .is_err());
            assert!(update(
                db,
                sticky.id,
                &UpdateMarginNote {
                    layer_id: Some(Some("nope".to_owned())),
                    ..UpdateMarginNote::default()
                }
            )
            .is_err());
            assert!(super::create(
                db,
                &CreateMarginNote {
                    doc_id: host + 1000,
                    kind: "anchor".to_owned(),
                    title: "开篇".to_owned(),
                    color: None,
                    layer_id: None,
                    target_doc_id: None,
                    line_number: None,
                    char_offset: None,
                    excerpt: None,
                    note_body: None,
                    pinned_open: None,
                    position: None,
                }
            )
            .is_err());
            Ok(())
        })
    }
}
