//! 恢复稿按 UTF-8 块保存，编辑坐标沿用 WebView 的 UTF-16 码元。
pub use crate::patch::Edit;
use crate::{error::Result, patch};
use rusqlite::{params, Connection};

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
    // 在上一次导出前又收到新批次时，先在同一个事务中合并旧批次。合并结果已经在内存里，
    // 直接当作新基稿用，不必再从 documents 读一遍正文。
    let base = if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM draft_pieces WHERE doc_id=?1)",
        [id],
        |r| r.get(0),
    )? {
        let merged = read_body(db, id)?;
        replace_body(db, id, &merged)?;
        merged
    } else {
        let mut source = db.prepare_cached("SELECT body FROM documents WHERE id=?1")?;
        let mut rows = source.query([id])?;
        let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        row.get_ref(0)?.as_str()?.to_owned()
    };
    if base.encode_utf16().count() != expected {
        return Err("Draft length changed. Reopen the recovery copy.".into());
    }
    let mut add = db.prepare_cached(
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
            start
                + patch::byte_offset(&base[start..], edit.from - units)
                    .ok_or("Edit offset is outside the text or splits a surrogate pair")?
        };
        let to = if edit.to == expected {
            base.len()
        } else {
            from + patch::byte_offset(&base[from..], edit.to - edit.from)
                .ok_or("Edit offset is outside the text or splits a surrogate pair")?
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
    fn consecutive_batches_merge_into_the_next_base() -> Result<()> {
        let db = library()?;
        let id = scratch(&db, "")?;

        apply(&db, id, 0, &[edit(0, 0, "一")])?;
        assert_eq!(read_body(&db, id)?, "一");
        assert_eq!(
            stored_base(&db, id)?,
            "",
            "the base is untouched by the first batch"
        );

        // 第二次批次到来时旧片段先合并，基稿随之前进。
        apply(&db, id, 1, &[edit(1, 1, "二")])?;
        assert_eq!(read_body(&db, id)?, "一二");
        assert_eq!(stored_base(&db, id)?, "一");

        apply(&db, id, 2, &[edit(0, 1, "甲"), edit(1, 2, "乙")])?;
        assert_eq!(read_body(&db, id)?, "甲乙");
        // 合并后的基稿是「一二」，本批次的片段仍留在表里等待导出。
        assert_eq!(stored_base(&db, id)?, "一二");
        assert_eq!(pieces(&db, id)?, 2);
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
