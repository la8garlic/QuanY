//! SQLite 只接收完整稿件快照，正文、标题和修改时间在同一次提交中落盘。

use crate::language::tr;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    fs::{self, File},
    path::Path,
    sync::{Arc, Mutex},
};

pub struct Library {
    pub db: Mutex<Connection>,
    pub search_path: std::path::PathBuf,
    pub search_generation: Arc<std::sync::atomic::AtomicU64>,
    files: Arc<Mutex<(Connection, crate::tracking::ActiveFile)>>,
    // 锁随进程释放，异常退出后无需清理标记文件。
    _writer: File,
}

#[derive(Serialize)]
pub struct Entry {
    #[serde(flatten)]
    details: Details,
    id: i64,
    title: String,
    modified: i64,
}

/// 标签和目标随稿本保存，写出纯文本时只取正文。
#[derive(Serialize, Deserialize)]
pub struct Details {
    tags: Vec<String>,
    goal: u32,
}

#[derive(Serialize)]
pub struct Note {
    pub id: i64,
    title: String,
    body: String,
    modified: i64,
    place: Place,
    path: Option<String>,
    pending: bool,
    pub notice: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Place {
    start: u32,
    end: u32,
    top: f64,
}

#[derive(Serialize)]
pub struct Desk {
    entries: Vec<Entry>,
    pub note: Note,
    folder: String,
}

impl Library {
    /// TXT 读写串行；等待外部卷不占用便笺与检索的连接或异步执行线程。
    pub async fn with_files<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Connection, &mut crate::tracking::ActiveFile) -> crate::files::Result<T>
            + Send
            + 'static,
    ) -> Result<T, String> {
        let files = Arc::clone(&self.files);
        tauri::async_runtime::spawn_blocking(move || {
            let mut session = files.lock().expect("文件操作锁损坏");
            let (db, active) = &mut *session;
            let result = action(db, active).map_err(|e| e.to_string())?;
            active.select(db).map_err(|e| e.to_string())?;
            Ok(result)
        })
        .await
        .expect("文件操作线程异常退出")
    }

    pub fn open(dir: &Path, texts: &Path) -> Result<Self, Box<dyn Error>> {
        fs::create_dir_all(dir)?;
        let writer = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("writer.lock"))?;
        match writer.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(
                    "This library is already open in QuanY. / 这个稿本已经在另一个泉涌窗口中打开。"
                        .into(),
                )
            }
            Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
        }
        let open_connection = || -> rusqlite::Result<Connection> {
            let mut db = Connection::open(dir.join("notes.sqlite3"))?;
            db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
            // 写事务先取得写入权，避免两条连接同时从读事务升级。
            db.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
            Ok(db)
        };
        let mut db = open_connection()?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS notes (
                 id INTEGER PRIMARY KEY, title TEXT NOT NULL, label TEXT NOT NULL, body TEXT NOT NULL,
                 modified INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
             );
             CREATE TABLE IF NOT EXISTS draft_pieces (
                 note INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE, part INTEGER NOT NULL,
                 start_byte INTEGER NOT NULL, keep_bytes INTEGER NOT NULL, addition TEXT NOT NULL,
                 PRIMARY KEY(note,part)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS stage_receipts (
                 note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE, token TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS details (
                 note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
                 pinned INTEGER NOT NULL, tags TEXT NOT NULL, goal INTEGER NOT NULL CHECK(goal>=0)
             );
             CREATE VIEW IF NOT EXISTS catalog AS
                 SELECT id,label,modified,coalesce(pinned,0) AS pinned,coalesce(tags,'') AS tags,coalesce(goal,0) AS goal
                 FROM notes LEFT JOIN details ON details.note=notes.id;
             CREATE TABLE IF NOT EXISTS revisions(seq INTEGER PRIMARY KEY,note INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                 title TEXT NOT NULL,body TEXT NOT NULL,written INTEGER NOT NULL,created INTEGER NOT NULL DEFAULT(unixepoch()));
             CREATE INDEX IF NOT EXISTS revision_note ON revisions(note,seq DESC);
             CREATE TABLE IF NOT EXISTS memos(id INTEGER PRIMARY KEY,body TEXT NOT NULL,modified INTEGER NOT NULL DEFAULT(unixepoch()));
             CREATE INDEX IF NOT EXISTS contents ON notes(modified DESC,id DESC,label);
             CREATE TABLE IF NOT EXISTS places (
                 note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
                 start INTEGER NOT NULL, end INTEGER NOT NULL, top REAL NOT NULL
             );
             CREATE TABLE IF NOT EXISTS links (
                 note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
                 path TEXT NOT NULL UNIQUE COLLATE NOCASE, baseline BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS outbox (note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE);
             CREATE TABLE IF NOT EXISTS hidden_notes (note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE);
             CREATE TABLE IF NOT EXISTS delete_intents (note INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
                 path TEXT NOT NULL);
             CREATE VIEW IF NOT EXISTS visible_catalog AS
                 SELECT * FROM catalog WHERE id NOT IN (SELECT note FROM hidden_notes);
             CREATE TABLE IF NOT EXISTS save_options (slot INTEGER PRIMARY KEY CHECK(slot=1), folder TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS workspace_folder (slot INTEGER PRIMARY KEY CHECK(slot=1), path TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS desk (
                 slot INTEGER PRIMARY KEY CHECK(slot=1), note INTEGER NOT NULL REFERENCES notes(id)
             );",
        )?;
        let tx = db.transaction()?;
        let version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
        if version == 0 {
            tx.execute_batch(include_str!("manuscript_view_v1.sql"))?;
        }
        if version < 2 {
            tx.execute_batch(include_str!("manuscript_v2.sql"))?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO save_options VALUES(1,?1)",
            [texts.to_string_lossy().as_ref()],
        )?;
        if tx.query_row("SELECT count(*) FROM desk", [], |r| r.get::<_, i64>(0))? == 0 {
            let id = insert(&tx, "", "")?;
            tx.execute("INSERT INTO desk VALUES(1, ?1)", [id])?;
        }
        tx.commit()?;
        Ok(Self {
            db: Mutex::new(db),
            search_path: dir.join("notes.sqlite3"),
            search_generation: Arc::default(),
            files: Arc::new(Mutex::new((open_connection()?, Default::default()))),
            _writer: writer,
        })
    }
}

/// Rebase paths carried inside QuanY-Data atomically when the portable library moves.
pub fn relocate_portable_paths(db: &mut Connection, dir: &Path) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS portable_location (slot INTEGER PRIMARY KEY CHECK(slot=1), path TEXT NOT NULL);",
    )?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT path FROM portable_location WHERE slot=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let current = dir.to_string_lossy();
    if previous.as_deref() == Some(current.as_ref()) {
        return tx.commit();
    }
    if let Some(previous) = previous {
        for (table, column) in [
            ("save_options", "folder"),
            ("links", "path"),
            ("delete_intents", "path"),
            ("workspace_folder", "path"),
        ] {
            let mut select = tx.prepare(&format!("SELECT rowid,{column} FROM {table}"))?;
            let paths = select
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut update =
                tx.prepare(&format!("UPDATE {table} SET {column}=?1 WHERE rowid=?2"))?;
            for (id, path) in paths {
                if let Some(relative) =
                    portable_relative_path(Path::new(&path), Path::new(&previous))
                {
                    let relocated = if relative.as_os_str().is_empty() {
                        dir.to_path_buf()
                    } else {
                        dir.join(relative)
                    };
                    update.execute(params![relocated.to_string_lossy().as_ref(), id])?;
                }
            }
        }
    }
    tx.execute(
        "INSERT INTO portable_location VALUES(1,?1) ON CONFLICT(slot) DO UPDATE SET path=excluded.path",
        [current.as_ref()],
    )?;
    tx.commit()
}

fn portable_relative_path<'a>(path: &'a Path, previous: &Path) -> Option<&'a Path> {
    let mut remaining = path.components();
    for expected in previous.components() {
        let actual = remaining.next()?;
        let actual = actual.as_os_str().to_str().expect("SQLite paths are UTF-8");
        let expected = expected
            .as_os_str()
            .to_str()
            .expect("SQLite paths are UTF-8");
        if actual.eq_ignore_ascii_case(expected) {
            continue;
        }
        let mut expected = expected.chars();
        if !actual.chars().all(|value| {
            expected
                .next()
                .is_some_and(|expected| value.to_uppercase().eq(expected.to_uppercase()))
        }) || expected.next().is_some()
        {
            return None;
        }
    }
    Some(remaining.as_path())
}

fn read_note(db: &Connection, id: i64) -> rusqlite::Result<Note> {
    db.query_row("SELECT n.id,n.title,n.body,n.modified,coalesce(p.start,0),coalesce(p.end,0),coalesce(p.top,0),
                         l.path, EXISTS(SELECT 1 FROM outbox WHERE note=n.id)
                  FROM manuscript_text n LEFT JOIN places p ON p.note=n.id LEFT JOIN links l ON l.note=n.id WHERE n.id=?1", [id], |r| Ok(Note {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        modified: r.get(3)?,
        place: Place { start: r.get(4)?, end: r.get(5)?, top: r.get(6)? },
        path: r.get(7)?, pending: r.get(8)?, notice: None,
    }))
}

pub fn desk(db: &Connection) -> rusqlite::Result<Desk> {
    let id = db.query_row("SELECT note FROM desk WHERE slot=1", [], |r| r.get(0))?;
    let note = read_note(db, id)?;
    // 稿本列表只读索引信息，打开一本长稿不会把其他稿件的正文带入界面。
    let mut query = db.prepare(
        "SELECT id,label,modified,tags,goal FROM visible_catalog ORDER BY modified DESC,id DESC",
    )?;
    let entries = query
        .query_map([], entry)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Desk {
        entries,
        note,
        folder: crate::files::folder(db)?,
    })
}

pub fn read_entry(db: &Connection, id: i64) -> rusqlite::Result<Entry> {
    db.query_row(
        "SELECT id,label,modified,tags,goal FROM catalog WHERE id=?1",
        [id],
        entry,
    )
}

pub fn set_details(db: &mut Connection, id: i64, details: Details) -> crate::files::Result<Entry> {
    let mut tags = Vec::new();
    for tag in &details.tags {
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        if tag.contains(['\r', '\n', ',', '，']) {
            return Err(tr(
                "标签名称中不能包含逗号或换行。",
                "Tags cannot contain commas or newlines.",
            )
            .into());
        }
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let tx = db.transaction()?;
    // 旧稿本的 pinned 列有非空约束，写入中性值即可沿用现有表结构。
    tx.execute(
        "INSERT INTO details(note,pinned,tags,goal) VALUES(?1,0,?2,?3)
                ON CONFLICT(note) DO UPDATE SET tags=excluded.tags,goal=excluded.goal",
        params![id, tags.join("\n"), details.goal],
    )?;
    let result = read_entry(&tx, id)?;
    tx.commit()?;
    Ok(result)
}

fn entry(r: &Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        details: Details {
            tags: r.get::<_, String>(3)?.lines().map(str::to_owned).collect(),
            goal: r.get(4)?,
        },
        id: r.get(0)?,
        title: r.get(1)?,
        modified: r.get(2)?,
    })
}

fn label(title: &str, body: &str) -> String {
    let text = if title.trim().is_empty() {
        body.trim_start()
    } else {
        title.trim()
    };
    text.chars().take_while(|c| *c != '\n').take(80).collect()
}

pub fn reload_body(db: &Connection, id: i64, body: &str) -> rusqlite::Result<()> {
    let different: bool = db.query_row(
        "SELECT body<>?2 FROM manuscript_text WHERE id=?1",
        params![id, body],
        |r| r.get(0),
    )?;
    if !different {
        return Ok(());
    }
    crate::archive::checkpoint(db, id, false)?;
    let title: String = db.query_row("SELECT title FROM notes WHERE id=?1", [id], |r| r.get(0))?;
    db.execute(
        "UPDATE manuscript_bodies SET body=?2 WHERE note=?1",
        params![id, body],
    )?;
    db.execute(
        "UPDATE notes SET label=?2,modified=CAST(unixepoch('subsec')*1000 AS INTEGER)
        WHERE id=?1",
        params![id, label(&title, body)],
    )?;
    Ok(())
}

pub fn insert(db: &Connection, title: &str, body: &str) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO notes(title,label) VALUES(?1,?2)",
        params![title, label(title, body)],
    )?;
    let id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO manuscript_bodies(note,body) VALUES(?1,?2)",
        params![id, body],
    )?;
    Ok(id)
}

pub fn select(db: &Connection, id: i64) -> rusqlite::Result<Note> {
    let note = read_note(db, id)?;
    db.execute("UPDATE desk SET note=?1 WHERE slot=1", [id])?;
    Ok(note)
}

pub fn create(db: &mut Connection, title: &str, body: &str) -> rusqlite::Result<Desk> {
    let tx = db.transaction()?;
    let id = insert(&tx, title, body)?;
    tx.execute("UPDATE desk SET note=?1 WHERE slot=1", [id])?;
    let result = desk(&tx)?;
    tx.commit()?;
    Ok(result)
}

pub fn bookmark(db: &Connection, id: i64, place: &Place) -> rusqlite::Result<()> {
    db.execute("INSERT INTO places(note,start,end,top) VALUES(?1,?2,?3,?4)
                ON CONFLICT(note) DO UPDATE SET start=excluded.start,end=excluded.end,top=excluded.top",
                params![id, place.start, place.end, place.top])?;
    Ok(())
}

/// 收据与改动在同一事务落盘，IPC 回执丢失时重发不会重复插字。
pub fn stage(db: &mut Connection, note: &crate::commands::DraftEdits) -> crate::files::Result<()> {
    let tx = db.transaction()?;
    let id = note.id;
    let repeated: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM stage_receipts WHERE note=?1 AND token=?2)",
        params![id, note.token],
        |r| r.get(0),
    )?;
    if repeated {
        return Ok(());
    }
    crate::archive::checkpoint(&tx, id, false)?;
    crate::chunks::apply(&tx, id, note.length, &note.edits)?;
    tx.execute("UPDATE notes SET title=?2,label=?3,modified=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE id=?1",
        params![id,note.title,note.label])?;
    bookmark(&tx, id, &note.place)?;
    // 纯标题修改不需要写已有的 TXT；旧的待写标记必须留给重试。
    tx.execute("INSERT OR IGNORE INTO outbox SELECT ?1 WHERE ?2 OR NOT EXISTS(SELECT 1 FROM links WHERE note=?1)",
        params![id, !note.edits.is_empty()])?;
    tx.execute("INSERT INTO stage_receipts(note,token) VALUES(?1,?2) ON CONFLICT(note) DO UPDATE SET token=excluded.token",params![id,note.token])?;
    tx.commit()?;
    Ok(())
}

/// 操作后台稿件时保持当前编辑器和撤销栈；最后一篇移走后创建空白稿。
pub fn move_off_note(tx: &Connection, id: i64) -> rusqlite::Result<bool> {
    let active: i64 = tx.query_row("SELECT note FROM desk WHERE slot=1", [], |r| r.get(0))?;
    if active != id {
        return Ok(false);
    }
    let next = tx
        .query_row(
            "SELECT id FROM visible_catalog WHERE id<>?1 ORDER BY modified DESC,id DESC LIMIT 1",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    let next = match next {
        Some(next) => next,
        None => insert(tx, "", "")?,
    };
    // 切换到相邻稿件和删除必须一起成功，恢复窗口时始终有一篇有效稿件。
    tx.execute("UPDATE desk SET note=?1 WHERE slot=1", [next])?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_move_rebases_case_variants_and_keeps_external_paths() -> Result<(), Box<dyn Error>>
    {
        let root = tempfile::tempdir()?;
        let previous = Path::new(r"C:\Écriture\QuanY-Data");
        let old_drafts = r"c:\écriture\quany-data\Drafts";
        let external = r"c:\écriture\quany-data-extra\note.txt";
        let library = Library::open(root.path(), Path::new(old_drafts))?;
        let mut db = library.db.lock().expect("library lock poisoned");
        relocate_portable_paths(&mut db, previous)?;
        db.execute("INSERT INTO workspace_folder VALUES(1,?1)", [external])?;
        db.execute(
            "INSERT INTO links SELECT note,?1,X'' FROM desk",
            [format!(r"{old_drafts}\note.txt")],
        )?;
        db.execute(
            "INSERT INTO delete_intents SELECT note,?1 FROM desk",
            [previous.to_string_lossy().as_ref()],
        )?;

        relocate_portable_paths(&mut db, root.path())?;
        let path = |sql| db.query_row(sql, [], |row| row.get::<_, String>(0));
        assert_eq!(
            path("SELECT folder FROM save_options")?,
            root.path().join("Drafts").to_string_lossy()
        );
        assert_eq!(
            path("SELECT path FROM links")?,
            root.path().join(r"Drafts\note.txt").to_string_lossy()
        );
        assert_eq!(
            path("SELECT path FROM delete_intents")?,
            root.path().to_string_lossy()
        );
        assert_eq!(path("SELECT path FROM workspace_folder")?, external);
        Ok(())
    }
}
