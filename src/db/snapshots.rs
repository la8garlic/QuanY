//! Named and automatic layout snapshots: the multi-window layouts the author can restore.
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Automatic pre-burst layout snapshots kept for recovery.
pub const AUTO_SNAPSHOT_LIMIT: i64 = 5;
/// Name shared by every automatic Close-Burst snapshot.
pub const AUTO_SNAPSHOT_NAME: &str = "auto";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LayoutSnapshotSummary {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub created: i64,
    pub windows: usize,
}

/// Store one snapshot and report the id and `created` stamp SQLite assigned to it.
pub fn insert(
    db: &Connection,
    name: &str,
    kind: &str,
    payload: &str,
) -> rusqlite::Result<(i64, i64)> {
    db.execute(
        "INSERT INTO layout_snapshots(name,kind,payload) VALUES(?1,?2,?3)",
        params![name, kind, payload],
    )?;
    let id = db.last_insert_rowid();
    let created = db.query_row(
        "SELECT created FROM layout_snapshots WHERE id=?1",
        [id],
        |row| row.get(0),
    )?;
    db.execute(
        "DELETE FROM layout_snapshots WHERE kind='auto' AND id NOT IN
         (SELECT id FROM layout_snapshots WHERE kind='auto' ORDER BY created DESC,id DESC LIMIT ?1)",
        [AUTO_SNAPSHOT_LIMIT],
    )?;
    Ok((id, created))
}

pub fn list(db: &Connection) -> rusqlite::Result<Vec<LayoutSnapshotSummary>> {
    let mut statement = db.prepare(
        "SELECT id,name,kind,created,payload FROM layout_snapshots ORDER BY created DESC,id DESC",
    )?;
    let rows = statement
        .query_map([], |row| {
            let payload: String = row.get(4)?;
            let windows = serde_json::from_str::<Vec<serde_json::Value>>(&payload)
                .map(|layouts| layouts.len())
                .unwrap_or(0);
            Ok(LayoutSnapshotSummary {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                created: row.get(3)?,
                windows,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn read(db: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT payload FROM layout_snapshots WHERE id=?1",
        [id],
        |row| row.get(0),
    )
    .optional()
}

pub fn delete(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM layout_snapshots WHERE id=?1", [id])?;
    Ok(())
}
