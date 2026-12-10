//! 恢复稿按 UTF-8 块保存，编辑坐标沿用 WebView 的 UTF-16 码元。
pub use crate::patch::Edit;
use crate::{error::Result, patch};
use rusqlite::{params, Connection};
use std::borrow::Cow;

enum Piece {
    Base(usize, usize),
    Added(String),
}

fn load_pieces(db: &Connection, id: i64, base: &str) -> Result<(Vec<Piece>, usize)> {
    let mut pieces = Vec::new();
    let mut has_rows = false;
    let mut units = 0;
    let mut statement = db.prepare_cached(
        "SELECT start_byte,keep_bytes,addition FROM draft_pieces WHERE doc_id=?1 ORDER BY part",
    )?;
    let mut rows = statement.query([id])?;
    while let Some(row) = rows.next()? {
        has_rows = true;
        let from: usize = row.get(0)?;
        let keep: usize = row.get(1)?;
        let end = from
            .checked_add(keep)
            .ok_or_else(|| format!("Draft piece {from}+{keep} overflows the base body"))?;
        let kept = base.get(from..end).ok_or_else(|| {
            format!(
                "Draft piece {from}..{end} is outside the {}-byte base body or splits a character",
                base.len()
            )
        })?;
        if !kept.is_empty() {
            pieces.push(Piece::Base(from, end));
            units += kept.encode_utf16().count();
        }
        let addition = row.get_ref(2)?.as_str()?;
        if !addition.is_empty() {
            pieces.push(Piece::Added(addition.to_owned()));
            units += addition.encode_utf16().count();
        }
    }
    if has_rows && pieces.is_empty() {
        pieces.push(Piece::Added(String::new()));
    }
    Ok((pieces, units))
}

fn render_pieces(pieces: &[Piece], base: &str) -> String {
    let capacity = pieces
        .iter()
        .map(|piece| match piece {
            Piece::Base(from, to) => to - from,
            Piece::Added(text) => text.len(),
        })
        .sum();
    let mut body = String::with_capacity(capacity);
    for piece in pieces {
        match piece {
            Piece::Base(from, to) => body.push_str(&base[*from..*to]),
            Piece::Added(text) => body.push_str(text),
        }
    }
    body
}

fn append_piece_range(
    output: &mut Vec<Piece>,
    pieces: &[Piece],
    base: &str,
    from: usize,
    to: usize,
) {
    let mut cursor = 0;
    for piece in pieces {
        let text = match piece {
            Piece::Base(start, end) => &base[*start..*end],
            Piece::Added(text) => text,
        };
        let end = cursor + text.len();
        let keep_from = from.max(cursor);
        let keep_to = to.min(end);
        if keep_from < keep_to {
            let local_from = keep_from - cursor;
            let local_to = keep_to - cursor;
            match piece {
                Piece::Base(start, _) => {
                    output.push(Piece::Base(start + local_from, start + local_to));
                }
                Piece::Added(text) => {
                    output.push(Piece::Added(text[local_from..local_to].to_owned()))
                }
            }
        }
        cursor = end;
        if cursor >= to {
            break;
        }
    }
}

fn write_pieces(db: &Connection, id: i64, pieces: &[Piece]) -> Result<()> {
    db.execute("DELETE FROM draft_pieces WHERE doc_id=?1", [id])?;
    let mut insert = db.prepare_cached(
        "INSERT INTO draft_pieces(doc_id,part,start_byte,keep_bytes,addition) VALUES(?1,?2,?3,?4,?5)",
    )?;
    if pieces.is_empty() {
        insert.execute(params![id, 0, 0, 0, ""])?;
        return Ok(());
    }
    for (part, piece) in pieces.iter().enumerate() {
        let (from, keep, addition) = match piece {
            Piece::Base(from, to) => (*from, to - from, ""),
            Piece::Added(text) => (0, 0, text.as_str()),
        };
        insert.execute(params![id, part, from, keep, addition])?;
    }
    Ok(())
}

/// 每个基稿只读取一次，避免许多离散修改让 SQLite 为每段重复截取大 BLOB。
pub fn read_body(db: &Connection, id: i64) -> Result<String> {
    let mut source = db.prepare_cached("SELECT body FROM documents WHERE id=?1")?;
    let mut rows = source.query([id])?;
    let base = rows
        .next()?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?
        .get_ref(0)?
        .as_str()?;
    let mut pieces = db.prepare_cached(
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
        // 片段的字节区间来自数据库：损坏或被手工改过的行不能让合并在切片时 panic。
        let end = from
            .checked_add(keep)
            .ok_or_else(|| format!("Draft piece {from}+{keep} overflows the base body"))?;
        let kept = base.get(from..end).ok_or_else(|| {
            format!(
                "Draft piece {from}..{end} is outside the {}-byte base body or splits a character",
                base.len()
            )
        })?;
        body.push_str(kept);
        body.push_str(row.get_ref(2)?.as_str()?);
        piece = rows.next()?;
    }
    Ok(body)
}

/// 仅记录保留的原文区间和新增文本，合并之前保留 documents 中的基稿。
pub fn apply(db: &Connection, id: i64, expected: usize, edits: &[Edit]) -> Result<()> {
    if edits.is_empty() {
        return Ok(());
    }
    let mut source = db.prepare_cached("SELECT body FROM documents WHERE id=?1")?;
    let mut rows = source.query([id])?;
    let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let base = row.get_ref(0)?.as_str()?.to_owned();
    let (mut existing, piece_units) = load_pieces(db, id, &base)?;
    let (current, actual_units) = if existing.is_empty() {
        existing.push(Piece::Base(0, base.len()));
        (Cow::Borrowed(base.as_str()), base.encode_utf16().count())
    } else {
        (Cow::Owned(render_pieces(&existing, &base)), piece_units)
    };
    if actual_units != expected {
        return Err("Draft length changed. Reopen the recovery copy.".into());
    }
    let mut output = Vec::with_capacity(existing.len() + edits.len() * 2);
    let mut units = 0;
    let mut byte_cursor = 0;
    for edit in edits {
        if edit.from < units || edit.from > edit.to || edit.to > expected {
            return Err("Invalid edit range".into());
        }
        let from = if edit.from == expected {
            current.len()
        } else {
            byte_cursor
                + patch::byte_offset(&current[byte_cursor..], edit.from - units)
                    .ok_or("Edit offset is outside the text or splits a surrogate pair")?
        };
        let to = if edit.to == expected {
            current.len()
        } else {
            from + patch::byte_offset(&current[from..], edit.to - edit.from)
                .ok_or("Edit offset is outside the text or splits a surrogate pair")?
        };
        append_piece_range(&mut output, &existing, &base, byte_cursor, from);
        if !edit.insert.is_empty() {
            output.push(Piece::Added(edit.insert.clone()));
        }
        units = edit.to;
        byte_cursor = to;
    }
    append_piece_range(&mut output, &existing, &base, byte_cursor, current.len());
    let added = output
        .iter()
        .map(|piece| match piece {
            Piece::Base(..) => 0,
            Piece::Added(text) => text.len(),
        })
        .sum::<usize>();
    if output.len() >= 32 || added >= 1024 * 1024 {
        let merged = render_pieces(&output, &base);
        replace_body(db, id, &merged)?;
    } else {
        write_pieces(db, id, &output)?;
    }
    Ok(())
}

/// 将重建的正文设为新基稿，在同一事务中清除已合并的片段。
pub fn replace_body(db: &Connection, id: i64, body: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE documents SET body=?2 WHERE id=?1",
        params![id, body],
    )?;
    db.execute("DELETE FROM draft_pieces WHERE doc_id=?1", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只建 `chunks` 用到的两张表，其余结构与正式库无关。
    fn library() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE documents (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
             CREATE TABLE draft_pieces (
                doc_id INTEGER NOT NULL, part INTEGER NOT NULL,
                start_byte INTEGER NOT NULL, keep_bytes INTEGER NOT NULL,
                addition TEXT NOT NULL, PRIMARY KEY(doc_id, part)
             ) WITHOUT ROWID;",
        )?;
        Ok(db)
    }

    fn scratch(db: &Connection, body: &str) -> Result<i64> {
        db.execute("INSERT INTO documents(body) VALUES(?1)", [body])?;
        Ok(db.last_insert_rowid())
    }

    fn pieces(db: &Connection, id: i64) -> Result<i64> {
        Ok(db.query_row(
            "SELECT count(*) FROM draft_pieces WHERE doc_id=?1",
            [id],
            |row| row.get(0),
        )?)
    }

    fn stored_base(db: &Connection, id: i64) -> Result<String> {
        Ok(
            db.query_row("SELECT body FROM documents WHERE id=?1", [id], |row| {
                row.get(0)
            })?,
        )
    }

    fn edit(from: usize, to: usize, insert: &str) -> Edit {
        Edit {
            from,
            to,
            insert: insert.to_owned(),
        }
    }

    #[test]
    fn an_empty_batch_leaves_the_base_alone() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "原稿")?;
        apply(&db, id, 2, &[])?;
        assert_eq!(read_body(&db, id)?, "原稿");
        assert_eq!(pieces(&db, id)?, 0);
        Ok(())
    }

    #[test]
    fn a_single_insert_replace_delete_and_append_round_trip() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "甲乙")?;

        apply(&db, id, 2, &[edit(1, 1, "中")])?;
        assert_eq!(read_body(&db, id)?, "甲中乙");

        replace_body(&db, id, "甲乙")?;
        apply(&db, id, 2, &[edit(0, 1, "丙")])?;
        assert_eq!(read_body(&db, id)?, "丙乙");

        replace_body(&db, id, "甲乙")?;
        apply(&db, id, 2, &[edit(1, 2, "")])?;
        assert_eq!(read_body(&db, id)?, "甲");

        replace_body(&db, id, "甲")?;
        apply(&db, id, 1, &[edit(1, 1, "乙")])?;
        assert_eq!(read_body(&db, id)?, "甲乙");

        replace_body(&db, id, "甲乙")?;
        apply(&db, id, 2, &[edit(0, 2, "新")])?;
        assert_eq!(read_body(&db, id)?, "新");
        Ok(())
    }

    #[test]
    fn consecutive_batches_stay_in_pieces_until_the_compaction_limit() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "")?;

        apply(&db, id, 0, &[edit(0, 0, "一")])?;
        assert_eq!(read_body(&db, id)?, "一");
        assert_eq!(
            stored_base(&db, id)?,
            "",
            "the base is untouched by the first batch"
        );

        apply(&db, id, 1, &[edit(1, 1, "二")])?;
        assert_eq!(read_body(&db, id)?, "一二");
        assert_eq!(stored_base(&db, id)?, "");

        apply(&db, id, 2, &[edit(0, 1, "甲"), edit(1, 2, "乙")])?;
        assert_eq!(read_body(&db, id)?, "甲乙");
        assert_eq!(stored_base(&db, id)?, "");
        assert_eq!(pieces(&db, id)?, 2);

        for offset in 2..31 {
            apply(&db, id, offset, &[edit(offset, offset, "字")])?;
        }
        assert_eq!(stored_base(&db, id)?, "");
        assert_eq!(pieces(&db, id)?, 31);

        apply(&db, id, 31, &[edit(31, 31, "字")])?;
        let compacted = format!("甲乙{}", "字".repeat(30));
        assert_eq!(read_body(&db, id)?, compacted);
        assert_eq!(stored_base(&db, id)?, compacted);
        assert_eq!(pieces(&db, id)?, 0);
        Ok(())
    }

    #[test]
    fn utf16_offsets_count_cjk_and_surrogate_pairs() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "甲😀乙")?;
        // 甲 1 码元 / 3 字节，😀 2 码元 / 4 字节，乙 1 码元 / 3 字节。
        assert_eq!("甲😀乙".encode_utf16().count(), 4);
        assert_eq!("甲😀乙".len(), 10);

        apply(&db, id, 4, &[edit(1, 3, "丙")])?;
        assert_eq!(read_body(&db, id)?, "甲丙乙");

        replace_body(&db, id, "甲😀乙")?;
        apply(&db, id, 4, &[edit(0, 1, ""), edit(3, 4, "丁")])?;
        assert_eq!(read_body(&db, id)?, "😀丁");
        Ok(())
    }

    #[test]
    fn invalid_offsets_are_refused_without_recording_a_piece() -> Result<()> {
        let mut db = library()?;
        let id = scratch(&db, "甲😀乙")?;
        let cases: [(&str, usize, Vec<Edit>); 5] = [
            ("past the end", 4, vec![edit(0, 5, "x")]),
            ("reversed range", 4, vec![edit(3, 1, "x")]),
            (
                "overlapping batch",
                4,
                vec![edit(0, 2, "x"), edit(1, 3, "y")],
            ),
            ("split surrogate pair", 4, vec![edit(2, 2, "x")]),
            ("stale base length", 5, vec![edit(0, 0, "x")]),
        ];
        for (name, expected, edits) in cases {
            let tx = db.transaction()?;
            assert!(apply(&tx, id, expected, &edits).is_err(), "{name}");
            assert_eq!(pieces(&tx, id)?, 0, "{name}");
            tx.rollback()?;
        }
        assert_eq!(read_body(&db, id)?, "甲😀乙");
        Ok(())
    }

    #[test]
    fn a_corrupted_piece_is_an_error_rather_than_a_panic() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "甲乙")?;
        let cases: [(&str, i64, i64); 3] = [
            ("past the end", 4, 8),
            ("splitting a character", 1, 1),
            ("negative start", -1, 1),
        ];
        for (name, start, keep) in cases {
            db.execute("DELETE FROM draft_pieces WHERE doc_id=?1", [id])?;
            db.execute(
                "INSERT INTO draft_pieces(doc_id,part,start_byte,keep_bytes,addition)
                 VALUES(?1,0,?2,?3,'X')",
                params![id, start, keep],
            )?;
            assert!(read_body(&db, id).is_err(), "{name}");
        }
        Ok(())
    }
}
