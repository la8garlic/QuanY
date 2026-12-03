//! 恢复稿按 UTF-8 块保存，编辑坐标沿用 WebView 的 UTF-16 码元。
use crate::files::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Edit {
    pub from: usize,
    pub to: usize,
    pub insert: String,
}

/// 每个基稿只读取一次，避免许多离散修改让 SQLite 为每段重复截取大 BLOB。
pub fn read_body(db: &Connection, id: i64) -> Result<String> {
    let mut source = db.prepare("SELECT body FROM documents WHERE id=?1")?;
    let mut rows = source.query([id])?;
    let base = rows
        .next()?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?
        .get_ref(0)?
        .as_str()?;
    let mut pieces = db.prepare(
        "SELECT start_byte,keep_bytes,addition FROM draft_pieces WHERE doc_id=?1 ORDER BY part",
    )?;
    let mut rows = pieces.query([id])?;
    let mut piece = rows.next()?;
    if piece.is_none() {
        return Ok(base.to_owned());
    }
    let mut body = String::with_capacity(base.len());
    while let Some(row) = piece {
        let from: usize = row.get(0)?;
        let keep: usize = row.get(1)?;
        body.push_str(&base[from..from + keep]);
        body.push_str(row.get_ref(2)?.as_str()?);
        piece = rows.next()?;
    }
    Ok(body)
}

fn byte_offset(text: &str, units: usize) -> Result<usize> {
    let mut at = 0;
    for (byte, ch) in text.char_indices() {
        if at == units {
            return Ok(byte);
        }
        at += ch.len_utf16();
        if at > units {
            break;
        }
    }
    if at == units {
        return Ok(text.len());
    }
    Err("Edit offset is outside the text or splits a surrogate pair".into())
}

/// 仅记录保留的原文区间和新增文本，合并之前保留 documents 中的基稿。
pub fn apply(db: &Connection, id: i64, expected: usize, edits: &[Edit]) -> Result<()> {
    if edits.is_empty() {
        return Ok(());
    }
    // 在上一次导出前又收到新批次时，先在同一个事务中合并旧批次。
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM draft_pieces WHERE doc_id=?1)",
        [id],
        |r| r.get(0),
    )? {
        consolidate(db, id, &read_body(db, id)?)?;
    }
    let mut source = db.prepare("SELECT body FROM documents WHERE id=?1")?;
    let mut rows = source.query([id])?;
    let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let base = row.get_ref(0)?.as_str()?;
    if base.encode_utf16().count() != expected {
        return Err("Draft length changed. Reopen the recovery copy.".into());
    }
    let mut add = db.prepare(
        "INSERT INTO draft_pieces(doc_id,part,start_byte,keep_bytes,addition) VALUES(?1,?2,?3,?4,?5)",
    )?;
    let mut units = 0;
    let mut start = 0;
    for (i, edit) in edits.iter().enumerate() {
        if edit.from < units || edit.from > edit.to || edit.to > expected {
            return Err("Invalid edit range".into());
        }
        // 文末追加与整篇替换直接使用已知边界；其余端点只扫描一次。
        let from = if edit.from == expected {
            base.len()
        } else {
            start + byte_offset(&base[start..], edit.from - units)?
        };
        let to = if edit.to == expected {
            base.len()
        } else {
            from + byte_offset(&base[from..], edit.to - edit.from)?
        };
        add.execute(params![id, i, start, from - start, edit.insert])?;
        units = edit.to;
        start = to;
    }
    if start < base.len() {
        add.execute(params![id, edits.len(), start, base.len() - start, ""])?;
    }
    Ok(())
}

/// 将重建的正文设为新基稿，在同一事务中清除已合并的片段。
pub fn consolidate(db: &Connection, id: i64, body: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET body=?2 WHERE id=?1 AND EXISTS(SELECT 1 FROM draft_pieces WHERE doc_id=?1)",
        params![id, body],
    )?;
    db.execute("DELETE FROM draft_pieces WHERE doc_id=?1", [id])?;
    Ok(())
}
