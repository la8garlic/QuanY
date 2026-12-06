use crate::{chunks, files::Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

pub fn checkpoint(db: &Connection, id: i64, force: bool) -> Result<()> {
    let due: bool = db.query_row(
        "SELECT ?2 OR NOT EXISTS(SELECT 1 FROM revisions WHERE doc_id=?1 AND created>unixepoch()-600)",
        params![id, force], |r| r.get(0),
    )?;
    if !due {
        return Ok(());
    }
    let body = chunks::read_body(db, id)?;
    if body.is_empty() && !force {
        return Ok(());
    }
    save_body(db, id, &body)
}

pub fn save_body(db: &Connection, id: i64, body: &str) -> Result<()> {
    let inserted = db.execute(
        "INSERT INTO revisions(doc_id,body,written)
        SELECT id,?2,modified FROM documents WHERE id=?1
        AND NOT EXISTS (SELECT 1 FROM revisions WHERE doc_id=?1 AND seq=
            (SELECT max(seq) FROM revisions WHERE doc_id=?1) AND body=?2)",
        params![id, body],
    )?;
    if inserted > 0 {
        db.execute(
            "DELETE FROM revisions WHERE doc_id=?1 AND seq NOT IN
            (SELECT seq FROM revisions WHERE doc_id=?1 ORDER BY seq DESC LIMIT 40)",
            [id],
        )?;
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
pub struct Revision {
    seq: i64,
    written: i64,
    created: i64,
}

/// The newest snapshot of a document, or `None` while it has never been checkpointed.
///
/// Call it right after [`checkpoint`] with `force`: a changed body inserts a snapshot, and an
/// unchanged body keeps (or inserts) a snapshot holding exactly the current text, so the answer is
/// always the version of the body as it stood before the edit that follows.
pub fn latest_seq(db: &Connection, id: i64) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT max(seq) FROM revisions WHERE doc_id=?1",
        [id],
        |row| row.get(0),
    )
}

pub fn list(db: &Connection, id: i64) -> rusqlite::Result<Vec<Revision>> {
    let mut statement =
        db.prepare("SELECT seq,written,created FROM revisions WHERE doc_id=?1 ORDER BY seq DESC")?;
    let revisions = statement
        .query_map([id], |r| {
            Ok(Revision {
                seq: r.get(0)?,
                written: r.get(1)?,
                created: r.get(2)?,
            })
        })?
        .collect();
    revisions
}

pub fn read(db: &Connection, id: i64, seq: i64) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT body FROM revisions WHERE doc_id=?1 AND seq=?2",
        params![id, seq],
        |r| r.get(0),
    )
}
