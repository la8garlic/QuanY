use crate::{chunks, error::Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// How many snapshots one document keeps automatically. Pinned snapshots sit outside this window
/// and are never trimmed, so a named milestone survives any amount of later autosaving.
const RETENTION: i64 = 40;

pub fn checkpoint(db: &Connection, id: i64, force: bool) -> Result<()> {
    checkpoint_with_meta(db, id, force, "auto", "", false)
}

/// Take a snapshot the caller wants to describe: who made it, what it is called, and whether it
/// must survive automatic trimming. `checkpoint` is the plain autosave that delegates here.
pub fn checkpoint_with_meta(
    db: &Connection,
    id: i64,
    force: bool,
    source: &str,
    label: &str,
    pinned: bool,
) -> Result<()> {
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
    save_body_with_meta(db, id, &body, source, label, pinned)
}

pub fn save_body(db: &Connection, id: i64, body: &str) -> Result<()> {
    save_body_with_meta(db, id, body, "auto", "", false)
}

/// Record one snapshot body, skipping an unchanged repeat of the newest one.
///
/// Trimming only ever removes *unpinned* rows outside the newest [`RETENTION`] snapshots, so a
/// pinned or named milestone is never deleted automatically.
pub fn save_body_with_meta(
    db: &Connection,
    id: i64,
    body: &str,
    source: &str,
    label: &str,
    pinned: bool,
) -> Result<()> {
    let inserted = db.execute(
        "INSERT INTO revisions(doc_id,body,written,label,source,pinned)
        SELECT id,?2,modified,?3,?4,?5 FROM documents WHERE id=?1
        AND NOT EXISTS (SELECT 1 FROM revisions WHERE doc_id=?1 AND seq=
            (SELECT max(seq) FROM revisions WHERE doc_id=?1)
            AND body=?2 AND label=?3 AND source=?4 AND pinned=?5)",
        params![id, body, label, source, pinned],
    )?;
    if inserted > 0 {
        db.execute(
            "DELETE FROM revisions WHERE doc_id=?1 AND pinned=0 AND seq NOT IN
            (SELECT seq FROM revisions WHERE doc_id=?1 AND pinned=0 ORDER BY seq DESC LIMIT ?2)",
            params![id, RETENTION],
        )?;
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
pub struct Revision {
    seq: i64,
    written: i64,
    created: i64,
    /// A reader-chosen name for a milestone; empty for an ordinary autosave.
    pub label: String,
    /// `manual`, `auto`, `agent:<name>` or `pipe:<id>` — where the snapshot came from.
    pub source: String,
    /// A pinned snapshot is never removed by the retention window.
    pub pinned: bool,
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
    let mut statement = db.prepare(
        "SELECT seq,written,created,label,source,pinned FROM revisions WHERE doc_id=?1 ORDER BY seq DESC",
    )?;
    let revisions = statement
        .query_map([id], |r| {
            Ok(Revision {
                seq: r.get(0)?,
                written: r.get(1)?,
                created: r.get(2)?,
                label: r.get(3)?,
                source: r.get(4)?,
                pinned: r.get(5)?,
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

/// Rename a snapshot and/or pin it. Only the metadata moves; the body is never touched.
pub fn update_meta(
    db: &Connection,
    id: i64,
    seq: i64,
    label: Option<&str>,
    pinned: Option<bool>,
) -> Result<Revision> {
    let updated = db.execute(
        "UPDATE revisions SET label=COALESCE(?3,label), pinned=COALESCE(?4,pinned)
        WHERE doc_id=?1 AND seq=?2",
        params![id, seq, label, pinned],
    )?;
    if updated == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows.into());
    }
    Ok(db.query_row(
        "SELECT seq,written,created,label,source,pinned FROM revisions WHERE doc_id=?1 AND seq=?2",
        params![id, seq],
        |r| {
            Ok(Revision {
                seq: r.get(0)?,
                written: r.get(1)?,
                created: r.get(2)?,
                label: r.get(3)?,
                source: r.get(4)?,
                pinned: r.get(5)?,
            })
        },
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{insert_scratch, Library, Session};

    /// Pinned snapshots must survive the automatic 40-row window, even when dozens of newer
    /// autosaves arrive afterwards.
    #[test]
    fn pinned_snapshots_are_never_trimmed_automatically() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            let mut pin_seq = 0;
            for index in 0..3 {
                let body = format!("里程碑 {index}");
                chunks::replace_body(db, id, &body)?;
                save_body_with_meta(db, id, &body, "manual", "卷首", true)?;
                if index == 0 {
                    pin_seq = latest_seq(db, id)?.expect("a pinned snapshot was written");
                }
            }
            for index in 0..(RETENTION + 10) {
                let body = format!("自动稿 {index}");
                chunks::replace_body(db, id, &body)?;
                save_body_with_meta(db, id, &body, "auto", "", false)?;
            }

            let revisions = list(db, id)?;
            assert!(
                revisions.iter().any(|revision| revision.seq == pin_seq),
                "the pinned milestone survived the rolling window"
            );
            let pinned = revisions.iter().filter(|revision| revision.pinned).count();
            assert_eq!(pinned, 3);
            let unpinned = revisions.iter().filter(|revision| !revision.pinned).count() as i64;
            assert!(
                unpinned <= RETENTION,
                "autosaves still obey the window: {unpinned}"
            );
            assert_eq!(read(db, id, pin_seq)?, "里程碑 0");
            Ok(())
        })
    }

    #[test]
    fn update_meta_renames_and_pins_without_touching_the_body() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            chunks::replace_body(db, id, "正文")?;
            checkpoint_with_meta(db, id, true, "manual", "", false)?;
            let seq = latest_seq(db, id)?.expect("a snapshot was written");
            let updated = update_meta(db, id, seq, Some("第一卷定稿"), Some(true))?;
            assert_eq!(updated.label, "第一卷定稿");
            assert!(updated.pinned);
            assert_eq!(updated.source, "manual");
            assert_eq!(read(db, id, seq)?, "正文");
            // A body edit still leaves the label alone.
            let untouched = update_meta(db, id, seq, None, Some(false))?;
            assert_eq!(untouched.label, "第一卷定稿");
            assert!(!untouched.pinned);
            assert!(update_meta(db, id, seq + 99, Some("x"), None).is_err());
            Ok(())
        })
    }

    #[test]
    fn empty_force_snapshot_still_records_a_row() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            checkpoint_with_meta(db, id, true, "agent:claude", "", false)?;
            let revisions = list(db, id)?;
            assert_eq!(revisions.len(), 1);
            assert_eq!(revisions[0].source, "agent:claude");
            assert!(!revisions[0].pinned);
            assert!(revisions[0].label.is_empty());
            Ok(())
        })
    }

    #[test]
    fn milestone_with_identical_body_is_recorded_when_metadata_differs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            chunks::replace_body(db, id, "同文稿")?;
            save_body_with_meta(db, id, "同文稿", "auto", "", false)?;
            save_body_with_meta(db, id, "同文稿", "manual", "第一卷定稿", true)?;
            // Exact duplicate of the latest row (body + all metadata) is still skipped.
            save_body_with_meta(db, id, "同文稿", "manual", "第一卷定稿", true)?;

            let revisions = list(db, id)?;
            assert_eq!(revisions.len(), 2);
            assert_eq!(revisions[0].label, "第一卷定稿");
            assert_eq!(revisions[0].source, "manual");
            assert!(revisions[0].pinned);
            assert_eq!(revisions[1].source, "auto");
            assert!(revisions[1].label.is_empty());
            assert!(!revisions[1].pinned);
            assert_eq!(read(db, id, revisions[0].seq)?, "同文稿");
            Ok(())
        })
    }

    #[test]
    fn pinned_snapshots_do_not_consume_unpinned_retention_quota() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            for index in 0..RETENTION {
                let body = format!("自动稿 {index}");
                chunks::replace_body(db, id, &body)?;
                save_body_with_meta(db, id, &body, "auto", "", false)?;
            }
            for index in 0..45 {
                let body = format!("里程碑 {index}");
                chunks::replace_body(db, id, &body)?;
                save_body_with_meta(db, id, &body, "manual", "定稿", true)?;
            }

            let revisions = list(db, id)?;
            let pinned = revisions.iter().filter(|revision| revision.pinned).count();
            let unpinned = revisions.iter().filter(|revision| !revision.pinned).count() as i64;
            assert_eq!(pinned, 45);
            assert_eq!(unpinned, RETENTION);

            // Adding one more unpinned snapshot trims only the oldest unpinned row.
            chunks::replace_body(db, id, "新自动稿")?;
            save_body_with_meta(db, id, "新自动稿", "auto", "", false)?;
            let after = list(db, id)?;
            assert_eq!(after.iter().filter(|revision| revision.pinned).count(), 45);
            assert_eq!(
                after.iter().filter(|revision| !revision.pinned).count() as i64,
                RETENTION
            );
            Ok(())
        })
    }
}
