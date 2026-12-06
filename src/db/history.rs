//! The closed-tab/window history that backs `Ctrl+Shift+T`.
//!
//! The history lives in the library rather than in memory, so a crash or a tray restart does not
//! cost the author the tab they just closed.
use rusqlite::{params, Connection, OptionalExtension};

/// Newest closed tabs and windows kept for `Ctrl+Shift+T`.
pub const CLOSED_HISTORY_LIMIT: i64 = 40;

pub fn push(db: &Connection, kind: &str, payload: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO closed_history(kind,payload) VALUES(?1,?2)",
        params![kind, payload],
    )?;
    db.execute(
        "DELETE FROM closed_history WHERE seq NOT IN
         (SELECT seq FROM closed_history ORDER BY seq DESC LIMIT ?1)",
        [CLOSED_HISTORY_LIMIT],
    )?;
    Ok(())
}

pub fn pop(db: &Connection) -> rusqlite::Result<Option<(i64, String, String)>> {
    let newest = db
        .query_row(
            "SELECT seq,kind,payload FROM closed_history ORDER BY seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((seq, _, _)) = &newest {
        db.execute("DELETE FROM closed_history WHERE seq=?1", [seq])?;
    }
    Ok(newest)
}

pub fn list(db: &Connection) -> rusqlite::Result<Vec<(i64, String, String)>> {
    let mut statement = db.prepare("SELECT seq,kind,payload FROM closed_history ORDER BY seq")?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn rewrite(db: &Connection, seq: i64, payload: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE closed_history SET payload=?2 WHERE seq=?1",
        params![seq, payload],
    )?;
    Ok(())
}

pub fn drop_entry(db: &Connection, seq: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM closed_history WHERE seq=?1", [seq])?;
    Ok(())
}
