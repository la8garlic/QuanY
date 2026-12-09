use crate::{error::Result, tracking::TrackedFiles};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Library {
    session: Mutex<Session>,
    _writer: File,
}

pub struct Session {
    pub db: Connection,
    pub tracked: TrackedFiles,
}

pub use crate::db::documents::{
    advance_version, agent_write_held, bookmark, bookmark_tab, delete_empty_scratch,
    document_summary, document_version, hold_agent_write, insert_scratch, insert_scratch_with_body,
    list_documents, replace_content,
};
pub use crate::db::history::{
    drop_entry as drop_closed_history, list as closed_history, pop as pop_closed_history,
    push as push_closed_history, rewrite as rewrite_closed_history,
};
pub use crate::db::prefs::{
    initialize_hotkeys, pref, prefs, set as set_pref, validate as validate_pref,
};
pub use crate::db::{
    Document, DocumentSummary, LayoutSnapshotSummary, Place, StageDocument, StageResult, UiScale,
};

pub use crate::db::snapshots::{
    delete as delete_layout_snapshot, insert as insert_layout_snapshot,
    list as list_layout_snapshots, read as read_layout_snapshot, AUTO_SNAPSHOT_NAME,
};
/// The retention limits are only asserted on, so they are compiled into test builds alone.
#[cfg(test)]
pub use crate::db::{history::CLOSED_HISTORY_LIMIT, snapshots::AUTO_SNAPSHOT_LIMIT};

impl Library {
    pub fn open(dir: &Path, default_folder: &Path, portable: bool) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let writer = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("writer.lock"))?;
        match writer.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => {
                return Err(
                    "This library is already open in QuanY. / 这个稿本已经在另一进程中打开。"
                        .into(),
                )
            }
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
        let db_path = dir.join("quany.sqlite3");
        let mut db = Connection::open(&db_path)?;
        // Refuse a library written by a newer build before any pragma or schema statement can
        // touch it, so "nothing was written" is literally true.
        refuse_newer_library(read_schema_version(&db)?)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        set_journal_mode(&db, "wal")?;
        db.execute_batch("PRAGMA synchronous=NORMAL;")?;
        db.set_transaction_behavior(TransactionBehavior::Immediate);
        initialize(&mut db, &db_path, default_folder)?;
        if portable {
            relocate_portable_paths(&mut db, dir)?;
        }
        Ok(Self {
            session: Mutex::new(Session {
                db,
                tracked: TrackedFiles::default(),
            }),
            _writer: writer,
        })
    }

    pub fn access<T>(&self, operation: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
        let mut session = self.session.lock().expect("library lock poisoned");
        operation(&mut session)
    }

    pub fn checkpoint_wal(&self) -> Result<()> {
        self.access(|Session { db, .. }| {
            let busy = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                row.get::<_, i32>(0)
            })?;
            if busy != 0 {
                return Err(
                    "SQLite could not finish the WAL checkpoint while the library is in use".into(),
                );
            }
            Ok(())
        })
    }

    pub fn set_wal(&self, enabled: bool) -> Result<()> {
        self.access(|Session { db, .. }| {
            set_journal_mode(db, if enabled { "wal" } else { "delete" })
        })
    }

    /// Apply one staged batch. The version check and the chunk bookkeeping live in
    /// [`crate::db::documents::stage`], so the same rules hold for the IPC path and the bridge.
    pub fn stage(
        &self,
        db: &mut Connection,
        patch: &StageDocument,
        external_hold: bool,
    ) -> Result<StageResult> {
        crate::db::documents::stage(db, patch, external_hold)
    }

    pub fn document(&self, db: &Connection, id: i64) -> Result<Document> {
        crate::db::documents::document(db, id)
    }
}

fn set_journal_mode(db: &Connection, mode: &str) -> Result<()> {
    let actual: String =
        db.pragma_update_and_check(None, "journal_mode", mode, |row| row.get(0))?;
    if actual != mode {
        return Err(
            format!("SQLite could not switch journal mode to {mode} (current: {actual})").into(),
        );
    }
    Ok(())
}

/// Document tables. A v3 library is upgraded in place by [`migrate_v3_to_v4`]; anything older is
/// copied aside by [`migrate`] before it is rebuilt.
const DOCUMENT_SCHEMA: &str = "
    CREATE TABLE documents (
        id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT UNIQUE COLLATE NOCASE,
        baseline BLOB, encoding TEXT NOT NULL DEFAULT 'utf-8', body TEXT NOT NULL,
        pending INTEGER NOT NULL DEFAULT 0, cursor_start INTEGER NOT NULL DEFAULT 0,
        cursor_end INTEGER NOT NULL DEFAULT 0, scroll_top REAL NOT NULL DEFAULT 0,
        scroll_pos INTEGER,
        modified INTEGER NOT NULL
     );
     CREATE TABLE draft_pieces (
        doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
        part INTEGER NOT NULL, start_byte INTEGER NOT NULL,
        keep_bytes INTEGER NOT NULL, addition TEXT NOT NULL,
        PRIMARY KEY(doc_id, part)
     ) WITHOUT ROWID;
     CREATE TABLE stage_receipts (
        doc_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE, token TEXT NOT NULL
     );
     CREATE TABLE revisions (
        seq INTEGER PRIMARY KEY, doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
        body TEXT NOT NULL, written INTEGER NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()),
        label TEXT NOT NULL DEFAULT '', source TEXT NOT NULL DEFAULT 'auto',
        pinned INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX revision_doc ON revisions(doc_id, seq DESC);
     CREATE TABLE document_sync (
        doc_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
        version INTEGER NOT NULL DEFAULT 0,
        external_version INTEGER,
        external_hold INTEGER NOT NULL DEFAULT 0,
        agent_hold INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// Window model: one document may back any number of independently placed viewports.
/// `windows.active_tab` deliberately carries no foreign key — the application keeps it
/// pointing at a `tab_id` owned by the same window.
const WINDOW_SCHEMA: &str = "
     CREATE TABLE windows (
        id TEXT PRIMARY KEY, folder TEXT, x INTEGER, y INTEGER,
        width INTEGER, height INTEGER, maximized INTEGER NOT NULL DEFAULT 0,
        pinned INTEGER NOT NULL DEFAULT 0, active_tab INTEGER,
        z_order INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE window_tabs (
        tab_id INTEGER PRIMARY KEY AUTOINCREMENT,
        window_id TEXT NOT NULL REFERENCES windows(id) ON DELETE CASCADE,
        doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
        position INTEGER NOT NULL, read_only INTEGER NOT NULL DEFAULT 0,
        cursor_start INTEGER NOT NULL DEFAULT 0, cursor_end INTEGER NOT NULL DEFAULT 0,
        scroll_top REAL NOT NULL DEFAULT 0, scroll_pos INTEGER
     );
     CREATE INDEX window_tabs_window ON window_tabs(window_id, position);
     CREATE INDEX window_tabs_doc ON window_tabs(doc_id);
     CREATE TABLE closed_history (
        seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL,
        created INTEGER NOT NULL DEFAULT (unixepoch())
     );
     CREATE TABLE layout_snapshots (
        id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, kind TEXT NOT NULL,
        payload TEXT NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch())
     );
     CREATE INDEX layout_snapshots_kind_created ON layout_snapshots(kind, created DESC);
";

/// The only schema version this build knows. A brand new database is built at this version, a v3
/// library is upgraded in place (see [`migrate_v3_to_v4`]), anything older is backed up and then
/// rebuilt, and a newer one is refused outright.
const SCHEMA_VERSION: u32 = 4;

fn read_schema_version(db: &Connection) -> Result<u32> {
    Ok(db.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// A library written by a newer build must never be "migrated": this build cannot know what the
/// newer tables mean, so rebuilding them would silently vaporise the writer's work. The library
/// is left exactly as it is and the caller is told to upgrade QuanY instead.
fn refuse_newer_library(version: u32) -> Result<()> {
    if version > SCHEMA_VERSION {
        return Err(format!(
            "数据库版本 (v{version}) 高于当前泉涌支持的版本 (v{SCHEMA_VERSION})，\
             请升级泉涌后再打开此稿本，已取消写入以保护数据。 / The library version (v{version}) \
             is newer than this QuanY build supports (v{SCHEMA_VERSION}). Upgrade QuanY to open \
             this library; nothing was written, so your data is untouched."
        )
        .into());
    }
    Ok(())
}

/// True when the file already holds application tables. A `user_version` of 0 normally means a
/// brand new file, but a build that predates versioning also leaves 0 behind — and its rows must
/// not be dropped just because the version number looks empty.
fn has_application_tables(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%')",
        [],
        |row| row.get(0),
    )?)
}

/// Copy the library that is about to be rebuilt to `quany.sqlite3.v{version}.bak` next to it.
///
/// `VACUUM INTO` writes a consistent standalone snapshot of the open connection, so anything
/// still sitting in the WAL is included and the copy needs no sidecar files of its own. An
/// existing backup is never overwritten: a timestamp (then a counter) is appended instead.
fn backup_library(db: &Connection, db_path: &Path, version: u32) -> Result<PathBuf> {
    let name = db_path
        .file_name()
        .ok_or("The library path has no file name")?
        .to_string_lossy()
        .into_owned();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let mut backup = db_path.with_file_name(format!("{name}.v{version}.bak"));
    let mut attempt = 0u32;
    while backup.exists() {
        attempt = attempt.saturating_add(1);
        backup = db_path.with_file_name(format!("{name}.v{version}.{stamp}-{attempt}.bak"));
    }
    let target = backup.to_string_lossy().into_owned();
    db.execute("VACUUM INTO ?1", params![target])?;
    Ok(backup)
}

/// Build the current schema in an empty file. Nothing exists yet, so nothing can be lost.
fn create_schema(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(DOCUMENT_SCHEMA)?;
    tx.execute_batch(WINDOW_SCHEMA)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    tx.commit()?;
    Ok(())
}

/// Drop and rebuild every table. Callers must have written a backup first — see
/// [`backup_library`] — because this is the one place where rows are destroyed on purpose.
fn rebuild_schema(db: &mut Connection) -> Result<()> {
    // `PRAGMA foreign_keys` is a no-op inside a transaction, so the constraint checks have
    // to be switched off before it starts and back on once it has committed.
    db.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let rebuilt = (|| -> Result<()> {
        let tx = db.transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS window_tabs;
             DROP TABLE IF EXISTS windows;
             DROP TABLE IF EXISTS closed_history;
             DROP TABLE IF EXISTS layout_snapshots;
             DROP TABLE IF EXISTS document_sync;
             DROP TABLE IF EXISTS revisions;
             DROP TABLE IF EXISTS stage_receipts;
             DROP TABLE IF EXISTS draft_pieces;
             DROP TABLE IF EXISTS documents;
             DROP TABLE IF EXISTS prefs;",
        )?;
        tx.execute_batch(DOCUMENT_SCHEMA)?;
        tx.execute_batch(WINDOW_SCHEMA)?;
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        Ok(())
    })();
    let restored = db.execute_batch("PRAGMA foreign_keys=ON;");
    rebuilt?;
    restored?;
    Ok(())
}

/// Bring an existing file up to [`SCHEMA_VERSION`].
///
/// A v3 library can be upgraded in place, because the only change is three new columns on
/// `revisions`; it is backed up first and then altered column by column, so every existing row —
/// documents, windows and snapshots — survives untouched. Any older layout still has no in-place
/// path, so it is copied to `quany.sqlite3.v{version}.bak` before a single table is dropped.
fn migrate(db: &mut Connection, db_path: &Path, version: u32) -> Result<()> {
    let backup = backup_library(db, db_path, version)?;
    eprintln!(
        "[quany] 已将 v{version} 稿本备份到 {}，随后升级到 v{SCHEMA_VERSION}。 / Backed the v{version} \
         library up to {} before upgrading it to v{SCHEMA_VERSION}.",
        backup.display(),
        backup.display()
    );
    let has_revisions: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='revisions')",
        [],
        |row| row.get(0),
    )?;
    if version == 3 && has_revisions {
        migrate_v3_to_v4(db)?;
        return Ok(());
    }
    rebuild_schema(db)
}

/// Add the three snapshot-metadata columns to a v3 library without touching a single row.
///
/// `ALTER TABLE ... ADD COLUMN` is not `IF NOT EXISTS` in SQLite, so the existing columns are read
/// first and any that a partially migrated file already carries are skipped. Everything happens in
/// one transaction, including the version bump, so a failure leaves the library at v3.
fn migrate_v3_to_v4(db: &mut Connection) -> Result<()> {
    let existing = {
        let mut statement = db.prepare("PRAGMA table_info(revisions)")?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        columns
    };
    let tx = db.transaction()?;
    for (name, definition) in [
        ("label", "TEXT NOT NULL DEFAULT ''"),
        ("source", "TEXT NOT NULL DEFAULT 'auto'"),
        ("pinned", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !existing
            .iter()
            .any(|column| column.eq_ignore_ascii_case(name))
        {
            tx.execute_batch(&format!(
                "ALTER TABLE revisions ADD COLUMN {name} {definition};"
            ))?;
        }
    }
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    tx.commit()?;
    Ok(())
}

fn initialize(db: &mut Connection, db_path: &Path, default_folder: &Path) -> Result<()> {
    let version = read_schema_version(db)?;
    refuse_newer_library(version)?;
    if version == SCHEMA_VERSION {
        // Already current: nothing to build, nothing to migrate.
    } else if version == 0 && !has_application_tables(db)? {
        create_schema(db)?;
    } else {
        migrate(db, db_path, version)?;
    }
    let tx = db.transaction()?;
    for (key, value) in [
        ("default_folder", serde_json::to_value(default_folder)?),
        ("language", serde_json::json!("zh")),
        ("ui_scale", serde_json::to_value(UiScale::default())?),
        ("restore_session", serde_json::json!(true)),
        ("close_to_tray", serde_json::json!(true)),
        ("silent_empty_draft", serde_json::json!(true)),
        ("margin_outline", serde_json::json!(true)),
        ("suppress_default_app_hint", serde_json::json!(false)),
        // Off by default: a daily goal is opt-in, and `0` means "no goal at all".
        ("daily_word_goal", serde_json::json!(0)),
        ("recent_documents", serde_json::json!([])),
    ] {
        tx.execute(
            "INSERT OR IGNORE INTO prefs VALUES(?1,?2)",
            params![key, serde_json::to_string(&value)?],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn relocate_portable_paths(db: &mut Connection, dir: &Path) -> Result<()> {
    let tx = db.transaction()?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT value FROM prefs WHERE key='portable_location'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        let previous: String = serde_json::from_str(&previous)?;
        let previous = Path::new(&previous);
        if previous == dir {
            tx.commit()?;
            return Ok(());
        }
        for (table, column) in [("documents", "path"), ("windows", "folder")] {
            let mut select = tx.prepare(&format!(
                "SELECT rowid,{column} FROM {table} WHERE {column} IS NOT NULL"
            ))?;
            let paths = select
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut update =
                tx.prepare(&format!("UPDATE {table} SET {column}=?1 WHERE rowid=?2"))?;
            let mut has_collision = (table == "documents")
                .then(|| {
                    tx.prepare("SELECT EXISTS(SELECT 1 FROM documents WHERE path=?1 AND rowid<>?2)")
                })
                .transpose()?;
            for (id, path) in paths {
                if let Some(relative) = portable_relative_path(Path::new(&path), previous) {
                    let rewritten = dir.join(relative);
                    let target = rewritten.to_string_lossy();
                    if let Some(check) = has_collision.as_mut() {
                        let collides: bool =
                            check.query_row(params![target, id], |row| row.get(0))?;
                        if collides {
                            eprintln!(
                                "Warning: skipping portable path relocation for document {id} ({path} -> {target}): target path already exists in library"
                            );
                            continue;
                        }
                    }
                    update.execute(params![target, id])?;
                }
            }
        }
        let folder: String = pref(&tx, "default_folder")?;
        if let Some(relative) = portable_relative_path(Path::new(&folder), previous) {
            set_pref(&tx, "default_folder", &dir.join(relative))?;
        }
    }
    set_pref(&tx, "portable_location", &dir)?;
    tx.commit()?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive,
        chunks::{self, Edit},
        windows::session::{self, Geometry, WindowSession, WindowTab},
    };
    use std::path::PathBuf;

    #[test]
    fn wal_checkpoint_truncates_and_shutdown_removes_sidecars() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), true)?;
        let db_path = dir.path().join("quany.sqlite3");
        let wal = dir.path().join("quany.sqlite3-wal");
        let shm = dir.path().join("quany.sqlite3-shm");
        let id = library.access(|Session { db, .. }| {
            let journal: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            let synchronous: i64 = db.pragma_query_value(None, "synchronous", |row| row.get(0))?;
            assert_eq!((journal.as_str(), synchronous), ("wal", 1));
            Ok(insert_scratch(db)?)
        })?;
        assert!(fs::metadata(&wal)?.len() > 0);
        library.checkpoint_wal()?;
        assert_eq!(fs::metadata(&wal)?.len(), 0);
        library.set_wal(false)?;
        assert!(!wal.exists());
        assert!(!shm.exists());
        let copy = dir.path().join("copy.sqlite3");
        fs::copy(db_path, &copy)?;
        assert_eq!(document_summary(&Connection::open(copy)?, id)?.id, id);
        library.set_wal(true)?;
        library.access(|Session { db, .. }| {
            let journal: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            assert_eq!(journal, "wal");
            Ok(())
        })
    }

    #[test]
    fn ui_scale_validates_wire_values_and_seeds_existing_libraries() -> Result<()> {
        for (name, scale) in [
            ("compact", UiScale::Compact),
            ("standard", UiScale::Standard),
            ("comfortable", UiScale::Comfortable),
            ("large", UiScale::Large),
        ] {
            let value = serde_json::json!(name);
            assert_eq!(serde_json::from_value::<UiScale>(value.clone())?, scale);
            assert_eq!(serde_json::to_value(scale)?, value);
        }
        for invalid in [serde_json::json!(1.3), serde_json::json!("larger")] {
            assert!(serde_json::from_value::<UiScale>(invalid).is_err());
        }
        let dir = tempfile::tempdir()?;
        let mut db = Connection::open_in_memory()?;
        let db_path = dir.path().join("quany.sqlite3");
        initialize(&mut db, &db_path, dir.path())?;
        db.execute("DELETE FROM prefs WHERE key='ui_scale'", [])?;
        initialize(&mut db, &db_path, dir.path())?;
        assert_eq!(pref::<UiScale>(&db, "ui_scale")?, UiScale::Standard);
        set_pref(&db, "ui_scale", &UiScale::Large)?;
        initialize(&mut db, &db_path, dir.path())?;
        assert_eq!(pref::<UiScale>(&db, "ui_scale")?, UiScale::Large);
        Ok(())
    }

    #[test]
    fn creates_isolated_v2_library_and_locks_writer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let legacy = dir.path().join("notes.sqlite3");
        fs::write(&legacy, b"original")?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        assert!(Library::open(dir.path(), dir.path(), false).is_err());
        assert_eq!(fs::read(legacy)?, b"original");
        assert!(dir.path().join("quany.sqlite3").is_file());
        library.access(|Session { db, .. }| {
            let mut query = db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
            let names = query.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(names, ["closed_history", "document_sync", "documents", "draft_pieces", "layout_snapshots", "prefs", "revisions", "stage_receipts", "window_tabs", "windows"]);
            assert_eq!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?, SCHEMA_VERSION);
            assert_eq!(db.query_row("PRAGMA synchronous", [], |r| r.get::<_, u32>(0))?, 1);
            assert_eq!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, u32>(0))?, 1);
            Ok(())
        })
    }

    /// A library left behind by an older build is not migrated: it is rebuilt as a clean library
    /// at the current version — but only after a `.v2.bak` copy of the old file exists next to it.
    #[test]
    fn an_older_library_is_rebuilt_as_a_clean_library() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        {
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE documents (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
                 CREATE TABLE windows (
                    id TEXT PRIMARY KEY, kind TEXT NOT NULL, folder TEXT, x INTEGER, y INTEGER,
                    width INTEGER, height INTEGER, maximized INTEGER NOT NULL DEFAULT 0,
                    pinned INTEGER NOT NULL DEFAULT 0, active_tab INTEGER,
                    z_order INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE window_tabs (
                    tab_id INTEGER PRIMARY KEY AUTOINCREMENT,
                    window_id TEXT NOT NULL REFERENCES windows(id) ON DELETE CASCADE,
                    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL
                 );
                 INSERT INTO windows(id,kind,z_order) VALUES('editor-1','editor',1);
                 PRAGMA user_version = 2;",
            )?;
        }
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))?,
                SCHEMA_VERSION
            );
            let mut columns = db.prepare("PRAGMA table_info(windows)")?;
            let names = columns
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert!(
                !names.iter().any(|name| name == "kind"),
                "the kind column is gone"
            );
            assert!(session::list(db)?.is_empty(), "the old rows were dropped");
            let mut layout = WindowSession::new("editor-1".into());
            layout.add_scratch(db)?;
            session::save(db, &mut layout)?;
            assert_eq!(session::require(db, "editor-1")?.tabs.len(), 1);
            Ok(())
        })
    }

    /// `user_version == 0` on an empty file is the only case that may build the schema outright,
    /// and it must leave no backup behind because there is nothing to preserve.
    #[test]
    fn a_brand_new_library_is_built_at_the_current_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        let mut db = Connection::open(&path)?;
        assert_eq!(read_schema_version(&db)?, 0);
        initialize(&mut db, &path, dir.path())?;

        assert_eq!(read_schema_version(&db)?, SCHEMA_VERSION);
        let names = {
            let mut query = db.prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )?;
            let names = query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            names
        };
        assert_eq!(
            names,
            [
                "closed_history",
                "document_sync",
                "documents",
                "draft_pieces",
                "layout_snapshots",
                "prefs",
                "revisions",
                "stage_receipts",
                "window_tabs",
                "windows"
            ]
        );
        assert_eq!(pref::<String>(&db, "language")?, "zh");
        assert!(
            !dir.path().join("quany.sqlite3.v0.bak").exists(),
            "an empty file needs no backup"
        );
        // Re-running on a current library is a no-op, not a second rebuild.
        initialize(&mut db, &path, dir.path())?;
        assert_eq!(read_schema_version(&db)?, SCHEMA_VERSION);
        Ok(())
    }

    /// A library from a newer build must be refused before anything is written, and its rows
    /// must still be there afterwards.
    #[test]
    fn a_newer_library_is_refused_and_keeps_every_row() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        {
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE documents (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
                 INSERT INTO documents(body) VALUES('来自更新版本的稿件');
                 PRAGMA user_version = 99;",
            )?;
        }

        let error = Library::open(dir.path(), dir.path(), false)
            .err()
            .expect("a v99 library must be refused");
        let message = error.to_string();
        assert!(message.contains("v99"), "{message}");
        assert!(message.contains("v4"), "{message}");
        assert!(message.contains("已取消写入"), "{message}");

        let db = Connection::open(&path)?;
        assert_eq!(read_schema_version(&db)?, 99, "the file is untouched");
        let body: String = db.query_row("SELECT body FROM documents WHERE id=1", [], |row| {
            row.get(0)
        })?;
        assert_eq!(body, "来自更新版本的稿件");
        Ok(())
    }

    /// A v3 library is upgraded in place: every document, viewport and snapshot survives, and the
    /// three new snapshot columns arrive with their defaults, so no existing library is rebuilt.
    #[test]
    fn a_v3_library_is_upgraded_in_place_without_losing_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        {
            let mut db = Connection::open(&path)?;
            create_schema(&mut db)?;
            // Roll the file back to the v3 shape: `revisions` carried no metadata columns yet.
            db.execute_batch(
                "DROP TABLE revisions;
                 CREATE TABLE revisions (
                    seq INTEGER PRIMARY KEY,
                    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                    body TEXT NOT NULL, written INTEGER NOT NULL,
                    created INTEGER NOT NULL DEFAULT (unixepoch())
                 );
                 CREATE INDEX revision_doc ON revisions(doc_id, seq DESC);
                 PRAGMA user_version = 3;",
            )?;
            db.execute_batch(
                "INSERT INTO documents(id,body,modified) VALUES(1,'旧稿',11);
                 INSERT INTO windows(id,z_order) VALUES('editor-1',1);
                 INSERT INTO window_tabs(window_id,doc_id,position) VALUES('editor-1',1,0);
                 INSERT INTO revisions(seq,doc_id,body,written) VALUES(7,1,'第一稿',5);",
            )?;
        }

        let library = Library::open(dir.path(), dir.path(), false)?;
        assert!(
            dir.path().join("quany.sqlite3.v3.bak").is_file(),
            "a v3 library is copied aside before it is altered"
        );
        library.access(|Session { db, .. }| {
            assert_eq!(read_schema_version(db)?, SCHEMA_VERSION);
            let body: String =
                db.query_row("SELECT body FROM documents WHERE id=1", [], |row| {
                    row.get(0)
                })?;
            assert_eq!(body, "旧稿");
            let layout = session::require(db, "editor-1")?;
            assert_eq!(layout.tabs.len(), 1);
            assert_eq!(layout.tabs[0].doc_id, 1);
            let (label, source, pinned): (String, String, bool) = db.query_row(
                "SELECT label,source,pinned FROM revisions WHERE seq=7",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(
                (label.as_str(), source.as_str(), pinned),
                ("", "auto", false)
            );
            let stored: String =
                db.query_row("SELECT body FROM revisions WHERE seq=7", [], |row| {
                    row.get(0)
                })?;
            assert_eq!(stored, "第一稿");
            Ok(())
        })
    }

    /// The rebuild may only start once the old file has been copied aside, so the backup has to
    /// be a complete, still-readable v2 database rather than an empty placeholder.
    #[test]
    fn an_older_library_is_backed_up_before_it_is_rebuilt() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        {
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE documents (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
                 INSERT INTO documents(body) VALUES('旧稿');
                 PRAGMA user_version = 2;",
            )?;
        }

        let library = Library::open(dir.path(), dir.path(), false)?;
        let backup = dir.path().join("quany.sqlite3.v2.bak");
        assert!(backup.is_file(), "the v2 library must be backed up first");

        let old = Connection::open(&backup)?;
        assert_eq!(read_schema_version(&old)?, 2);
        let body: String = old.query_row("SELECT body FROM documents WHERE id=1", [], |row| {
            row.get(0)
        })?;
        assert_eq!(body, "旧稿");
        drop(old);

        library.access(|Session { db, .. }| {
            assert_eq!(read_schema_version(db)?, SCHEMA_VERSION);
            assert_eq!(
                db.query_row("SELECT count(*) FROM documents", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
    }

    #[test]
    fn versions_conflicts_idempotency_and_utf16_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = insert_scratch(db)?;
            let mut patch = StageDocument {
                doc_id,
                tab_id: 0,
                base_version: 0,
                token: "first".to_owned(),
                utf16_length: 0,
                edits: vec![Edit {
                    from: 0,
                    to: 0,
                    insert: "甲😀乙".to_owned(),
                }],
                place: Place::default(),
            };
            assert_eq!(library.stage(db, &patch, false)?.doc_version, 1);
            assert!(!library.stage(db, &patch, false)?.changed);
            patch.token = "second".to_owned();
            assert!(library.stage(db, &patch, false).is_err());
            patch.base_version = 1;
            patch.utf16_length = 4;
            patch.edits[0] = Edit {
                from: 2,
                to: 3,
                insert: "错".to_owned(),
            };
            assert!(library.stage(db, &patch, false).is_err());
            assert_eq!(library.document(db, doc_id)?.body, "甲😀乙");
            patch.edits[0].from = 1;
            assert_eq!(library.stage(db, &patch, false)?.doc_version, 2);
            assert_eq!(library.document(db, doc_id)?.body, "甲错乙");
            assert_eq!(archive::list(db, doc_id)?.len(), 1);
            archive::checkpoint(db, doc_id, true)?;
            assert_eq!(archive::list(db, doc_id)?.len(), 2);
            Ok(())
        })
    }

    #[test]
    fn clean_scratch_requires_empty_effective_body_and_no_window_reference() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let id = insert_scratch(db)?;
            let mut editor = WindowSession::new("editor-1".into());
            editor.insert_tab(WindowTab::new(id, false), 0);
            session::save(db, &mut editor)?;
            assert!(!delete_empty_scratch(db, id)?);
            session::erase(db, &editor.id)?;
            assert!(delete_empty_scratch(db, id)?);

            let draft = insert_scratch(db)?;
            chunks::apply(
                db,
                draft,
                0,
                &[Edit {
                    from: 0,
                    to: 0,
                    insert: "仅暂存".into(),
                }],
            )?;
            assert!(!delete_empty_scratch(db, draft)?);
            db.execute(
                "INSERT INTO documents(path,body,modified) VALUES('a.txt','',0)",
                [],
            )?;
            assert!(!delete_empty_scratch(db, db.last_insert_rowid())?);
            Ok(())
        })
    }

    #[test]
    fn relocates_paths_case_insensitively_without_affecting_external_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            set_pref(db, "portable_location", &r"C:\Étage\QuanY-Data")?;
            set_pref(db, "default_folder", &r"c:\étage\quany-data\Drafts")?;
            let mut window = WindowSession {
                folder: Some(Path::new(r"c:\étage\QUANY-DATA\Workspace").into()),
                ..WindowSession::new("editor-1".into())
            };
            session::save(db, &mut window)?;
            for path in [
                r"c:\étage\quany-data\Drafts\章.txt",
                r"C:\Étage\QuanY-Data-old\章.txt",
            ] {
                db.execute(
                    "INSERT INTO documents(path,body,modified) VALUES(?1,'',0)",
                    [path],
                )?;
            }
            let new_root = Path::new(r"D:\Portable\QuanY-Data");
            relocate_portable_paths(db, new_root)?;
            assert_eq!(
                pref::<PathBuf>(db, "default_folder")?,
                new_root.join("Drafts")
            );
            assert_eq!(
                session::require(db, "editor-1")?.folder,
                Some(new_root.join("Workspace"))
            );
            assert_eq!(
                document_summary(db, 1)?.path.as_deref(),
                new_root.join(r"Drafts\章.txt").to_str()
            );
            assert_eq!(
                document_summary(db, 2)?.path.as_deref(),
                Some(r"C:\Étage\QuanY-Data-old\章.txt")
            );
            Ok(())
        })
    }

    #[test]
    fn saves_sessions_and_moves_tabs_with_folder_routing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut first = WindowSession::new("editor-1".into());
            first.folder = Some(Path::new(r"C:\写作").to_owned());
            let a = first.add_scratch(db)?;
            let b = first.add_scratch(db)?;
            first.tabs[0].read_only = true;
            first.geometry = Some(Geometry {
                x: -600,
                y: 95,
                width: 540,
                height: 420,
                maximized: true,
            });
            first.pinned = true;
            session::save(db, &mut first)?;
            let loaded = session::require(db, &first.id)?;
            assert_eq!(loaded.active_doc, Some(b));
            assert_eq!(loaded.geometry.expect("geometry").x, -600);
            assert!(loaded.pinned);
            let mut second = WindowSession::new("editor-2".into());
            let a_tab = first
                .tabs
                .iter()
                .find(|tab| tab.doc_id == a)
                .map(|tab| tab.tab_id)
                .expect("tab for a");
            let tx = db.transaction()?;
            assert!(!session::move_tab(&tx, &mut first, &mut second, a_tab, 0)?);
            tx.commit()?;
            assert!(session::require(db, &second.id)?.tabs[0].read_only);
            let mut third = WindowSession::new("editor-3".into());
            third.folder = Some(Path::new(r"C:\速记").to_owned());
            third.add_scratch(db)?;
            session::save(db, &mut third)?;
            let layouts = session::list(db)?;
            assert_eq!(session::route(&layouts, None), Some("editor-2"));
            assert_eq!(
                session::route(&layouts, first.folder.as_deref()),
                Some("editor-1")
            );
            assert_eq!(session::route(&layouts, Some(Path::new(r"D:\other"))), None);
            let tx = db.transaction()?;
            assert!(session::move_tab(&tx, &mut second, &mut first, a_tab, 1)?);
            tx.commit()?;
            assert!(session::find(db, "editor-2")?.is_none());
            assert_eq!(session::require(db, "editor-1")?.active_doc, Some(a));
            session::merge_tabs(&mut first, &third);
            session::merge_tabs(&mut first, &third);
            // Merging is no longer deduplicated by document: the same document may back
            // several viewports, so merging the same source twice yields two of them.
            assert_eq!(first.tabs.len(), 4);
            assert_eq!(first.active_doc, Some(a));
            Ok(())
        })
    }

    /// Two viewports of one document must not overwrite each other's reading position, and
    /// repeated saves must never recycle their ids.
    #[test]
    fn sibling_viewports_keep_independent_places_and_stable_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = insert_scratch(db)?;
            let mut layout = WindowSession::new("editor-1".into());
            layout.insert_tab(WindowTab::new(doc_id, false), 0);
            session::save(db, &mut layout)?;
            let first = layout.tabs[0].tab_id;
            assert!(first > 0, "a saved tab must receive a row id");

            // Clone it into a second viewport of the same document.
            layout.insert_tab(
                WindowTab {
                    tab_id: 0,
                    ..layout.tabs[0].clone()
                },
                1,
            );
            session::save(db, &mut layout)?;
            let second = layout.tabs[1].tab_id;
            assert!(second > 0);
            assert_ne!(first, second);
            assert_eq!(layout.active_tab, Some(second));
            assert_eq!(layout.active_doc, Some(doc_id));

            session::update_tab_place(
                db,
                first,
                &Place {
                    cursor_start: 11,
                    cursor_end: 13,
                    scroll_top: 40.0,
                    scroll_pos: Some(10),
                },
            )?;
            session::update_tab_place(
                db,
                second,
                &Place {
                    cursor_start: 200,
                    cursor_end: 205,
                    scroll_top: 900.0,
                    scroll_pos: Some(180),
                },
            )?;
            let loaded = session::require(db, "editor-1")?;
            assert_eq!(loaded.tabs[0].tab_id, first);
            assert_eq!(loaded.tabs[1].tab_id, second);
            assert_eq!(loaded.tabs[0].place.cursor_start, 11);
            assert_eq!(loaded.tabs[0].place.scroll_top, 40.0);
            assert_eq!(loaded.tabs[0].place.scroll_pos, Some(10));
            assert_eq!(loaded.tabs[1].place.cursor_start, 200);
            assert_eq!(loaded.tabs[1].place.scroll_top, 900.0);
            assert_eq!(loaded.tabs[1].place.scroll_pos, Some(180));

            // Saving again must update in place instead of minting new row ids.
            for _ in 0..3 {
                session::save(db, &mut layout)?;
            }
            let reloaded = session::require(db, "editor-1")?;
            assert_eq!(
                reloaded
                    .tabs
                    .iter()
                    .map(|tab| tab.tab_id)
                    .collect::<Vec<_>>(),
                [first, second]
            );
            assert_eq!(session::recipients(db, doc_id)?, ["editor-1"]);
            Ok(())
        })
    }

    #[test]
    fn a_new_viewport_opens_where_the_document_was_last_left() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = insert_scratch(db)?;
            let mut first = WindowSession::new("editor-1".into());
            first.insert_tab(WindowTab::new(doc_id, false), 0);
            session::save(db, &mut first)?;
            let first_tab = first.tabs[0].tab_id;
            session::update_tab_place(
                db,
                first_tab,
                &Place {
                    cursor_start: 12,
                    cursor_end: 18,
                    scroll_top: 240.0,
                    scroll_pos: Some(12),
                },
            )?;

            // A viewport that asks for no position of its own inherits the document's.
            let mut second = WindowSession::new("editor-2".into());
            second.insert_tab(WindowTab::new(doc_id, false), 0);
            session::save(db, &mut second)?;
            assert_eq!(second.tabs[0].place.cursor_start, 12);
            assert_eq!(second.tabs[0].place.cursor_end, 18);
            assert_eq!(second.tabs[0].place.scroll_top, 240.0);
            assert_eq!(second.tabs[0].place.scroll_pos, Some(12));
            let reloaded = session::require(db, "editor-2")?;
            assert_eq!(reloaded.tabs[0].place.cursor_start, 12);
            assert_eq!(reloaded.tabs[0].place.scroll_top, 240.0);
            assert_eq!(reloaded.tabs[0].place.scroll_pos, Some(12));

            // An explicit position is never overwritten by the document default.
            let mut third = WindowSession::new("editor-3".into());
            let mut explicit = WindowTab::new(doc_id, false);
            explicit.place = Place {
                cursor_start: 3,
                cursor_end: 3,
                scroll_top: 0.0,
                scroll_pos: Some(0),
            };
            third.insert_tab(explicit, 0);
            session::save(db, &mut third)?;
            let third_reloaded = session::require(db, "editor-3")?;
            assert_eq!(third_reloaded.tabs[0].place.cursor_start, 3);
            assert_eq!(third_reloaded.tabs[0].place.scroll_top, 0.0);
            Ok(())
        })
    }

    /// Closing a tab must drop its row without disturbing the surviving viewports.
    #[test]
    fn closing_one_viewport_leaves_its_sibling_alone() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = insert_scratch(db)?;
            let mut layout = WindowSession::new("editor-1".into());
            layout.insert_tab(WindowTab::new(doc_id, false), 0);
            layout.insert_tab(WindowTab::new(doc_id, false), 1);
            session::save(db, &mut layout)?;
            let [first, second] = [layout.tabs[0].tab_id, layout.tabs[1].tab_id];
            layout.remove_tab(second)?;
            assert_eq!(layout.active_tab, Some(first));
            session::save(db, &mut layout)?;
            let loaded = session::require(db, "editor-1")?;
            assert_eq!(loaded.tabs.len(), 1);
            assert_eq!(loaded.tabs[0].tab_id, first);
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM window_tabs WHERE tab_id=?1",
                    [second],
                    |row| row.get::<_, i64>(0)
                )?,
                0
            );
            Ok(())
        })
    }

    /// `Ctrl+Shift+T` has to survive a restart, so the history lives in the library.
    #[test]
    fn closed_history_survives_a_restart_and_is_trimmed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let doc_id = {
            let library = Library::open(dir.path(), dir.path(), false)?;
            library.access(|Session { db, .. }| {
                let doc_id = insert_scratch(db)?;
                for index in 0..(CLOSED_HISTORY_LIMIT + 5) {
                    push_closed_history(db, "tab", &format!("{{\"n\":{index}}}"))?;
                }
                Ok(doc_id)
            })?
        };
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let entries = closed_history(db)?;
            assert_eq!(entries.len() as i64, CLOSED_HISTORY_LIMIT);
            // The oldest entries were trimmed, so the newest is still on top.
            let (seq, kind, payload) = pop_closed_history(db)?.expect("newest entry");
            assert_eq!(kind, "tab");
            assert_eq!(payload, format!("{{\"n\":{}}}", CLOSED_HISTORY_LIMIT + 4));
            assert_eq!(closed_history(db)?.len() as i64, CLOSED_HISTORY_LIMIT - 1);
            assert!(seq > 0);
            assert_eq!(document_summary(db, doc_id)?.id, doc_id);
            Ok(())
        })
    }

    #[test]
    fn layout_snapshots_are_listed_restored_deleted_and_auto_trimmed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = WindowSession::new("editor-1".into());
            layout.insert_tab(WindowTab::new(insert_scratch(db)?, false), 0);
            session::save(db, &mut layout)?;
            let payload = serde_json::to_string(&vec![layout.clone()])?;

            let (named, created) = insert_layout_snapshot(db, "工作区", "named", &payload)?;
            // The real `created` stamp must come back, so a freshly stored snapshot can be
            // ordered against the automatic ones in the layout panel.
            assert!(created > 0);
            assert_eq!(
                list_layout_snapshots(db)?
                    .into_iter()
                    .find(|entry| entry.id == named)
                    .expect("the named snapshot is listed")
                    .created,
                created
            );
            for index in 0..(AUTO_SNAPSHOT_LIMIT + 3) {
                insert_layout_snapshot(db, AUTO_SNAPSHOT_NAME, "auto", &payload)?;
                assert!(index < AUTO_SNAPSHOT_LIMIT + 3);
            }
            let listed = list_layout_snapshots(db)?;
            assert_eq!(
                listed.iter().filter(|entry| entry.kind == "auto").count() as i64,
                AUTO_SNAPSHOT_LIMIT
            );
            assert_eq!(
                listed.iter().filter(|entry| entry.kind == "named").count(),
                1
            );
            assert!(listed.iter().all(|entry| entry.windows == 1));

            let stored = read_layout_snapshot(db, named)?.expect("named snapshot");
            let restored: Vec<WindowSession> = serde_json::from_str(&stored)?;
            assert_eq!(restored.len(), 1);
            assert_eq!(restored[0].id, "editor-1");
            assert_eq!(restored[0].tabs[0].doc_id, layout.tabs[0].doc_id);

            delete_layout_snapshot(db, named)?;
            assert!(read_layout_snapshot(db, named)?.is_none());
            Ok(())
        })
    }

    #[test]
    fn relocate_portable_paths_skips_unique_path_collisions_instead_of_crashing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            set_pref(db, "portable_location", &r"C:\USB\QuanY")?;
            let new_root = Path::new(r"D:\Portable\QuanY");
            // Both the pre-relocation row and a row already pointing at the new root exist.
            db.execute(
                "INSERT INTO documents(path,body,modified) VALUES(?1,'old copy',0)",
                [r"C:\USB\QuanY\Drafts\章.txt"],
            )?;
            let old_id = db.last_insert_rowid();
            db.execute(
                "INSERT INTO documents(path,body,modified) VALUES(?1,'new copy',0)",
                [new_root.join(r"Drafts\章.txt").to_string_lossy()],
            )?;
            let new_id = db.last_insert_rowid();
            db.execute(
                "INSERT INTO documents(path,body,modified) VALUES(?1,'other',0)",
                [r"C:\USB\QuanY\Drafts\二.txt"],
            )?;
            let other_id = db.last_insert_rowid();

            relocate_portable_paths(db, new_root)?;
            assert_eq!(
                document_summary(db, old_id)?.path.as_deref(),
                Some(r"C:\USB\QuanY\Drafts\章.txt")
            );
            assert_eq!(
                document_summary(db, new_id)?.path.as_deref(),
                new_root.join(r"Drafts\章.txt").to_str()
            );
            assert_eq!(
                document_summary(db, other_id)?.path.as_deref(),
                new_root.join(r"Drafts\二.txt").to_str()
            );
            Ok(())
        })
    }
}
