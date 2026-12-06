use crate::{
    archive,
    chunks::{self, Edit},
    files::Result,
    text::Encoding,
    tracking::TrackedFiles,
};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::Path,
    sync::Mutex,
};

pub struct Library {
    session: Mutex<Session>,
    _writer: File,
}

pub struct Session {
    pub db: Connection,
    pub tracked: TrackedFiles,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UiScale {
    Compact,
    #[default]
    Standard,
    Comfortable,
    Large,
}

impl UiScale {
    pub fn factor(self) -> f64 {
        match self {
            Self::Compact => 0.9,
            Self::Standard => 1.0,
            Self::Comfortable => 1.15,
            Self::Large => 1.3,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentSummary {
    pub id: i64,
    pub name: Option<String>,
    pub path: Option<String>,
    pub is_draft: bool,
    pub encoding: Encoding,
    pub pending: bool,
    pub modified: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Place {
    pub cursor_start: u32,
    pub cursor_end: u32,
    pub scroll_top: f64,
    /// Character offset of the top visible line. Unlike raw pixel `scroll_top`, this stays
    /// accurate across CodeMirror height re-estimation (`setState`) and across windows of
    /// different widths.
    #[serde(default)]
    pub scroll_pos: Option<u32>,
}

#[derive(Deserialize, Serialize)]
pub struct Document {
    pub summary: DocumentSummary,
    pub body: String,
    pub place: Place,
    pub doc_version: u64,
    pub external_version: Option<u64>,
    pub encoding_label: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct StageDocument {
    pub doc_id: i64,
    /// The viewport that produced the edit. `0` is only used by callers that have no tab,
    /// such as an out-of-process agent write.
    pub tab_id: i64,
    pub base_version: u64,
    pub token: String,
    pub utf16_length: usize,
    pub edits: Vec<Edit>,
    pub place: Place,
}

/// Newest closed tabs and windows kept for `Ctrl+Shift+T`.
pub const CLOSED_HISTORY_LIMIT: i64 = 40;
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

pub struct StageResult {
    pub doc_version: u64,
    pub changed: bool,
}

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
        let mut db = Connection::open(dir.join("quany.sqlite3"))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        set_journal_mode(&db, "wal")?;
        db.execute_batch("PRAGMA synchronous=NORMAL;")?;
        db.set_transaction_behavior(TransactionBehavior::Immediate);
        initialize(&mut db, default_folder)?;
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

    pub fn stage(
        &self,
        db: &mut Connection,
        patch: &StageDocument,
        external_hold: bool,
    ) -> Result<StageResult> {
        let id = patch.doc_id;
        let version = document_version(db, id)?;
        let receipt: Option<String> = db
            .query_row(
                "SELECT token FROM stage_receipts WHERE doc_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if receipt.as_deref() == Some(patch.token.as_str())
            && patch.base_version.checked_add(1) == Some(version)
        {
            return Ok(StageResult {
                doc_version: version,
                changed: false,
            });
        }
        if patch.base_version != version {
            return Err(format!(
                "文档版本冲突 / Document version conflict: doc_id={id}, base={}, current={version}",
                patch.base_version
            )
            .into());
        }
        let tx = db.transaction()?;
        bookmark(&tx, id, &patch.place)?;
        if patch.tab_id > 0 {
            bookmark_tab(&tx, patch.tab_id, &patch.place)?;
        }
        if external_hold {
            crate::files::hold_external(&tx, id)?;
        }
        if patch.edits.is_empty() {
            tx.commit()?;
            return Ok(StageResult {
                doc_version: version,
                changed: false,
            });
        }
        archive::checkpoint(&tx, id, false)?;
        chunks::apply(&tx, id, patch.utf16_length, &patch.edits)?;
        tx.execute(
            "UPDATE documents SET pending=1, modified=unixepoch() WHERE id=?1",
            [id],
        )?;
        tx.execute(
            "INSERT INTO stage_receipts VALUES(?1,?2)
            ON CONFLICT(doc_id) DO UPDATE SET token=excluded.token",
            params![id, patch.token],
        )?;
        tx.execute(
            "UPDATE document_sync SET agent_hold=0 WHERE doc_id=?1",
            [id],
        )?;
        let doc_version = advance_version(&tx, id, false)?;
        tx.commit()?;
        Ok(StageResult {
            doc_version,
            changed: true,
        })
    }

    pub fn document(&self, db: &Connection, id: i64) -> Result<Document> {
        let summary = document_summary(db, id)?;
        let place = db.query_row(
            "SELECT cursor_start,cursor_end,scroll_top,scroll_pos FROM documents WHERE id=?1",
            [id],
            |r| {
                Ok(Place {
                    cursor_start: r.get(0)?,
                    cursor_end: r.get(1)?,
                    scroll_top: r.get(2)?,
                    scroll_pos: r.get(3)?,
                })
            },
        )?;
        let (doc_version, external_version) = db
            .query_row(
                "SELECT version,external_version FROM document_sync WHERE doc_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        Ok(Document {
            encoding_label: (!summary.encoding.is_utf8())
                .then(|| summary.encoding.label().to_owned()),
            summary,
            body: chunks::read_body(db, id)?,
            place,
            doc_version,
            external_version,
        })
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

/// Document tables. Identical in every schema version, so a migration never touches them.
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
        body TEXT NOT NULL, written INTEGER NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch())
     );
     CREATE INDEX revision_doc ON revisions(doc_id, seq DESC);
     CREATE TABLE prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// v2 window model: one document may back any number of independently placed viewports.
/// `windows.active_tab` deliberately carries no foreign key — the application keeps it
/// pointing at a `tab_id` owned by the same window.
const WINDOW_SCHEMA: &str = "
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

struct LegacyWindow {
    id: String,
    kind: String,
    folder: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<u32>,
    height: Option<u32>,
    maximized: bool,
    pinned: bool,
    active_doc: Option<i64>,
    z_order: i64,
}

struct LegacyTab {
    window_id: String,
    doc_id: i64,
    position: i64,
    read_only: bool,
}

/// Rebuild the window tables in place. `PRAGMA foreign_keys` is a no-op inside a transaction,
/// so the constraint checks stay off while the old tables are dropped and repopulated, and the
/// result is validated with `foreign_key_check` once the pragma is back on.
fn migrate_v1_to_v2(db: &mut Connection) -> Result<()> {
    let windows: Vec<LegacyWindow> = {
        let mut statement = db.prepare(
            "SELECT id,kind,folder,x,y,width,height,maximized,pinned,active_doc,z_order
             FROM windows",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(LegacyWindow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    folder: row.get(2)?,
                    x: row.get(3)?,
                    y: row.get(4)?,
                    width: row.get(5)?,
                    height: row.get(6)?,
                    maximized: row.get(7)?,
                    pinned: row.get(8)?,
                    active_doc: row.get(9)?,
                    z_order: row.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let tabs: Vec<LegacyTab> = {
        let mut statement = db.prepare(
            "SELECT window_id,doc_id,position,read_only FROM window_tabs
             ORDER BY window_id,position",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(LegacyTab {
                    window_id: row.get(0)?,
                    doc_id: row.get(1)?,
                    position: row.get(2)?,
                    read_only: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    db.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let rebuilt = (|| -> Result<()> {
        let tx = db.transaction()?;
        tx.execute_batch("DROP TABLE window_tabs; DROP TABLE windows;")?;
        tx.execute_batch(WINDOW_SCHEMA)?;
        for window in &windows {
            tx.execute(
                "INSERT INTO windows(id,kind,folder,x,y,width,height,maximized,pinned,active_tab,z_order)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL,?10)",
                params![
                    window.id,
                    window.kind,
                    window.folder,
                    window.x,
                    window.y,
                    window.width,
                    window.height,
                    window.maximized,
                    window.pinned,
                    window.z_order
                ],
            )?;
        }
        // Every legacy tab keeps the reading position the document itself carried.
        for tab in &tabs {
            tx.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only,cursor_start,cursor_end,scroll_top)
                 SELECT ?1,?2,?3,?4,cursor_start,cursor_end,scroll_top FROM documents WHERE id=?2",
                params![tab.window_id, tab.doc_id, tab.position, tab.read_only],
            )?;
        }
        for window in &windows {
            let Some(doc_id) = window.active_doc else {
                continue;
            };
            let tab_id: Option<i64> = tx
                .query_row(
                    "SELECT tab_id FROM window_tabs WHERE window_id=?1 AND doc_id=?2
                     ORDER BY position LIMIT 1",
                    params![window.id, doc_id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(tab_id) = tab_id {
                tx.execute(
                    "UPDATE windows SET active_tab=?2 WHERE id=?1",
                    params![window.id, tab_id],
                )?;
            }
        }
        tx.execute_batch("PRAGMA user_version = 2;")?;
        tx.commit()?;
        Ok(())
    })();
    // The pragma has to come back on even when the rebuild failed, or the connection would
    // silently stop enforcing referential integrity for the rest of the process.
    let restored = db.execute_batch("PRAGMA foreign_keys=ON;");
    rebuilt?;
    restored?;
    let broken: Vec<String> = {
        let mut statement = db.prepare("PRAGMA foreign_key_check")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    if !broken.is_empty() {
        return Err(format!(
            "Migrating the QuanY library to schema v2 left broken references in: {}",
            broken.join(", ")
        )
        .into());
    }
    Ok(())
}

fn initialize(db: &mut Connection, default_folder: &Path) -> Result<()> {
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => {
            let tx = db.transaction()?;
            tx.execute_batch(DOCUMENT_SCHEMA)?;
            tx.execute_batch(WINDOW_SCHEMA)?;
            tx.execute_batch("PRAGMA user_version = 2;")?;
            tx.commit()?;
        }
        1 => migrate_v1_to_v2(db)?,
        2 => (),
        _ => return Err(format!("Unsupported QuanY database version {version}").into()),
    }
    let tx = db.transaction()?;
    ensure_column(&tx, "documents", "scroll_pos", "INTEGER")?;
    ensure_column(&tx, "window_tabs", "scroll_pos", "INTEGER")?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS document_sync (
        doc_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
        version INTEGER NOT NULL DEFAULT 0,
        external_version INTEGER,
        external_hold INTEGER NOT NULL DEFAULT 0,
        agent_hold INTEGER NOT NULL DEFAULT 0
    )",
    )?;
    for (key, value) in [
        ("default_folder", serde_json::to_value(default_folder)?),
        ("language", serde_json::json!("zh")),
        ("ui_scale", serde_json::to_value(UiScale::default())?),
        ("restore_session", serde_json::json!(true)),
        ("close_to_tray", serde_json::json!(true)),
        ("silent_empty_draft", serde_json::json!(true)),
        ("recent_documents", serde_json::json!([])),
    ] {
        tx.execute(
            "INSERT OR IGNORE INTO prefs VALUES(?1,?2)",
            params![key, serde_json::to_string(&value)?],
        )?;
    }
    tx.commit()?;
    migrate_remove_quick(db)?;
    Ok(())
}

/// Preferences that only ever existed for the removed quick capture window. Named once, here,
/// so the migration can drop them without scattering their names across the crate.
const LEGACY_QUICK_PREFS: [&str; 3] = ["quick_geometry", "hotkey_quick", "tray_click_action"];

/// Fold a legacy quick-capture window (and every preference that only existed for it) into the
/// main editors, then delete it.
///
/// Nothing the author wrote may be lost: every non-empty draft and every linked file moves to
/// the most recently raised editor, keeping its read-only flag and reading place. Empty drafts
/// simply disappear when the author opted into `silent_empty_draft`. The whole migration runs
/// in one transaction and is idempotent, so a library that never had a quick window is
/// untouched apart from the stale preference and history rows being cleaned up.
fn migrate_remove_quick(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    let quick: Vec<String> = {
        let mut statement = tx.prepare("SELECT id FROM windows WHERE kind='quick' OR id='quick'")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let silent_empty_draft: bool = tx
        .query_row(
            "SELECT value FROM prefs WHERE key='silent_empty_draft'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or(true);
    for window_id in &quick {
        let tabs: Vec<(i64, bool, u32, u32, f64, Option<u32>)> = {
            let mut statement = tx.prepare(
                "SELECT doc_id,read_only,cursor_start,cursor_end,scroll_top,scroll_pos
                 FROM window_tabs WHERE window_id=?1 ORDER BY position",
            )?;
            let rows = statement
                .query_map([window_id], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        // Detach the viewports first: `delete_empty_scratch` only removes a draft once no
        // window references it any more.
        tx.execute("DELETE FROM window_tabs WHERE window_id=?1", [window_id])?;
        let mut kept = Vec::new();
        for tab in tabs {
            if silent_empty_draft && delete_empty_scratch(&tx, tab.0)? {
                continue;
            }
            kept.push(tab);
        }
        if kept.is_empty() {
            continue;
        }
        let target: Option<String> = tx
            .query_row(
                "SELECT id FROM windows WHERE kind='editor' ORDER BY z_order DESC, id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let target = match target {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO windows(id,kind,folder,maximized,pinned,active_tab,z_order)
                     VALUES('editor-1','editor',NULL,0,0,NULL,1)",
                    [],
                )?;
                "editor-1".to_owned()
            }
        };
        let start: i64 = tx.query_row(
            "SELECT coalesce(max(position), -1) + 1 FROM window_tabs WHERE window_id=?1",
            [&target],
            |row| row.get(0),
        )?;
        let active: Option<i64> = tx.query_row(
            "SELECT active_tab FROM windows WHERE id=?1",
            [&target],
            |row| row.get(0),
        )?;
        let mut first_moved = None;
        for (offset, tab) in kept.into_iter().enumerate() {
            let (doc_id, read_only, cursor_start, cursor_end, scroll_top, scroll_pos) = tab;
            tx.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only,cursor_start,cursor_end,scroll_top,scroll_pos)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    target,
                    doc_id,
                    start + offset as i64,
                    read_only,
                    cursor_start,
                    cursor_end,
                    scroll_top,
                    scroll_pos
                ],
            )?;
            if first_moved.is_none() {
                first_moved = Some(tx.last_insert_rowid());
            }
        }
        if active.is_none() {
            if let Some(tab_id) = first_moved {
                tx.execute(
                    "UPDATE windows SET active_tab=?2 WHERE id=?1",
                    params![target, tab_id],
                )?;
            }
        }
    }
    tx.execute("DELETE FROM windows WHERE kind='quick' OR id='quick'", [])?;
    tx.execute("DELETE FROM closed_history WHERE kind='quick'", [])?;
    tx.execute(
        "DELETE FROM prefs WHERE key IN (?1,?2,?3)",
        params![
            LEGACY_QUICK_PREFS[0],
            LEGACY_QUICK_PREFS[1],
            LEGACY_QUICK_PREFS[2]
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn initialize_hotkeys(db: &mut Connection, dev: bool) -> Result<()> {
    let tx = db.transaction()?;
    // Reset the defaults written by earlier v2 Dev builds once, preserving custom bindings.
    let reset_defaults = dev
        && tx.execute(
            "INSERT OR IGNORE INTO prefs VALUES('dev_hotkey_defaults_reset','true')",
            [],
        )? == 1;
    let unassigned = serde_json::to_string("")?;
    let default = serde_json::to_string("Ctrl+Alt+M")?;
    if reset_defaults {
        tx.execute(
            "UPDATE prefs SET value=?1 WHERE key='hotkey_main' AND value=?2",
            params![unassigned, default],
        )?;
    }
    let value = if dev { &unassigned } else { &default };
    tx.execute(
        "INSERT OR IGNORE INTO prefs VALUES('hotkey_main',?1)",
        params![value],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn pref<T: serde::de::DeserializeOwned>(db: &Connection, key: &str) -> Result<T> {
    let stored: String = db.query_row("SELECT value FROM prefs WHERE key=?1", [key], |row| {
        row.get(0)
    })?;
    Ok(serde_json::from_str(&stored)?)
}

pub fn prefs(db: &Connection) -> Result<BTreeMap<String, serde_json::Value>> {
    let mut statement = db.prepare(
        "SELECT key,value FROM prefs
         WHERE key NOT IN ('portable_location','dev_hotkey_defaults_reset')",
    )?;
    let mut rows = statement.query([])?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next()? {
        result.insert(
            row.get(0)?,
            serde_json::from_str(row.get_ref(1)?.as_str()?)?,
        );
    }
    Ok(result)
}

pub fn set_pref(db: &Connection, key: &str, value: &impl Serialize) -> Result<()> {
    db.execute(
        "INSERT INTO prefs VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, serde_json::to_string(value)?],
    )?;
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
            for (id, path) in paths {
                if let Some(relative) = portable_relative_path(Path::new(&path), previous) {
                    update.execute(params![dir.join(relative).to_string_lossy(), id])?;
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

fn summary(row: &Row<'_>) -> rusqlite::Result<DocumentSummary> {
    let path: Option<String> = row.get(1)?;
    Ok(DocumentSummary {
        id: row.get(0)?,
        name: path.as_ref().map(|path| {
            Path::new(path)
                .file_name()
                .expect("linked document has a filename")
                .to_string_lossy()
                .into_owned()
        }),
        is_draft: path.is_none(),
        path,
        encoding: Encoding::from_str(row.get_ref(2)?.as_str()?),
        pending: row.get(3)?,
        modified: row.get(4)?,
    })
}

pub fn document_summary(db: &Connection, id: i64) -> rusqlite::Result<DocumentSummary> {
    db.query_row(
        "SELECT id,path,encoding,pending,modified FROM documents WHERE id=?1",
        [id],
        summary,
    )
}

pub fn list_documents(db: &Connection) -> rusqlite::Result<Vec<DocumentSummary>> {
    let mut statement = db.prepare(
        "SELECT id,path,encoding,pending,modified FROM documents ORDER BY modified DESC,id DESC",
    )?;
    let documents = statement.query_map([], summary)?.collect();
    documents
}

pub fn document_version(db: &Connection, id: i64) -> rusqlite::Result<u64> {
    db.query_row(
        "SELECT coalesce((SELECT version FROM document_sync WHERE doc_id=?1),0)",
        [id],
        |row| row.get(0),
    )
}

pub fn advance_version(db: &Connection, id: i64, external: bool) -> rusqlite::Result<u64> {
    db.query_row(
        "INSERT INTO document_sync(doc_id,version,external_version) VALUES(?1,1,CASE WHEN ?2 THEN 1 END)
         ON CONFLICT(doc_id) DO UPDATE SET version=version+1,
         external_version=CASE WHEN ?2 THEN version+1 ELSE external_version END RETURNING version",
        params![id, external], |row| row.get(0),
    )
}

pub fn hold_agent_write(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE document_sync SET agent_hold=1 WHERE doc_id=?1",
        [id],
    )?;
    Ok(())
}

pub fn agent_write_held(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM document_sync WHERE doc_id=?1 AND agent_hold=1)",
        [id],
        |r| r.get(0),
    )
}

pub fn replace_content(db: &Connection, id: i64, body: &str) -> Result<()> {
    chunks::replace_body(db, id, body)?;
    db.execute("DELETE FROM stage_receipts WHERE doc_id=?1", [id])?;
    db.execute(
        "UPDATE documents SET pending=1,modified=unixepoch() WHERE id=?1",
        [id],
    )?;
    Ok(())
}

pub fn insert_scratch_with_body(db: &Connection, body: &str) -> Result<i64> {
    let id = insert_scratch(db)?;
    if !body.is_empty() {
        replace_content(db, id, body)?;
    }
    Ok(id)
}

pub fn insert_scratch(db: &Connection) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO documents(body,modified) VALUES('',unixepoch())",
        [],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn delete_empty_scratch(db: &Connection, id: i64) -> Result<bool> {
    let eligible: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM documents WHERE id=?1 AND path IS NULL
        AND NOT EXISTS(SELECT 1 FROM window_tabs WHERE doc_id=?1))",
        [id],
        |row| row.get(0),
    )?;
    if eligible && chunks::read_body(db, id)?.is_empty() {
        db.execute("DELETE FROM documents WHERE id=?1", [id])?;
        return Ok(true);
    }
    Ok(false)
}

pub fn bookmark(db: &Connection, id: i64, place: &Place) -> rusqlite::Result<()> {
    if db.execute(
        "UPDATE documents SET cursor_start=?2,cursor_end=?3,scroll_top=?4,scroll_pos=?5 WHERE id=?1",
        params![
            id,
            place.cursor_start,
            place.cursor_end,
            place.scroll_top,
            place.scroll_pos
        ],
    )? == 0
    {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

/// Move one viewport without touching any sibling view of the same document.
pub fn bookmark_tab(db: &Connection, tab_id: i64, place: &Place) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE window_tabs SET cursor_start=?2,cursor_end=?3,scroll_top=?4,scroll_pos=?5 WHERE tab_id=?1",
        params![
            tab_id,
            place.cursor_start,
            place.cursor_end,
            place.scroll_top,
            place.scroll_pos
        ],
    )?;
    Ok(())
}

fn ensure_column(db: &Connection, table: &str, column: &str, definition: &str) -> Result<()> {
    let mut statement = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let present = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == column);
    if !present {
        db.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
    }
    Ok(())
}

pub fn push_closed_history(db: &Connection, kind: &str, payload: &str) -> rusqlite::Result<()> {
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

pub fn pop_closed_history(db: &Connection) -> rusqlite::Result<Option<(i64, String, String)>> {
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

pub fn closed_history(db: &Connection) -> rusqlite::Result<Vec<(i64, String, String)>> {
    let mut statement = db.prepare("SELECT seq,kind,payload FROM closed_history ORDER BY seq")?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn rewrite_closed_history(db: &Connection, seq: i64, payload: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE closed_history SET payload=?2 WHERE seq=?1",
        params![seq, payload],
    )?;
    Ok(())
}

pub fn drop_closed_history(db: &Connection, seq: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM closed_history WHERE seq=?1", [seq])?;
    Ok(())
}

/// Store one snapshot and report the id and `created` stamp SQLite assigned to it.
pub fn insert_layout_snapshot(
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

pub fn list_layout_snapshots(db: &Connection) -> rusqlite::Result<Vec<LayoutSnapshotSummary>> {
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

pub fn read_layout_snapshot(db: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT payload FROM layout_snapshots WHERE id=?1",
        [id],
        |row| row.get(0),
    )
    .optional()
}

pub fn delete_layout_snapshot(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM layout_snapshots WHERE id=?1", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::session::{self, Geometry, WindowKind, WindowSession, WindowTab};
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

    fn foreign_key_check_is_empty(db: &Connection) -> Result<()> {
        let broken: Vec<String> = {
            let mut statement = db.prepare("PRAGMA foreign_key_check")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        assert!(broken.is_empty(), "foreign_key_check reported {broken:?}");
        Ok(())
    }

    /// Removing the quick capture window must never cost the author a word: non-empty drafts
    /// and linked files move into the existing main editor, and every quick-only preference
    /// and history row is dropped.
    #[test]
    fn migrates_legacy_quick_window_without_losing_nonempty_drafts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        initialize(&mut db, dir.path())?;

        let empty = insert_scratch(&db)?;
        let written = insert_scratch_with_body(&db, "速记正文")?;
        db.execute(
            "INSERT INTO documents(path,body,modified) VALUES('kept.txt','disk',0)",
            [],
        )?;
        let linked = db.last_insert_rowid();

        db.execute(
            "INSERT INTO windows(id,kind,folder,maximized,pinned,active_tab,z_order)
             VALUES('editor-1','editor',NULL,0,0,NULL,3)",
            [],
        )?;
        db.execute(
            "INSERT INTO windows(id,kind,folder,maximized,pinned,active_tab,z_order)
             VALUES('quick','quick',NULL,0,1,NULL,9)",
            [],
        )?;
        for (doc_id, position, read_only, cursor_start) in
            [(empty, 0, 0, 0), (written, 1, 1, 7), (linked, 2, 0, 3)]
        {
            db.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only,cursor_start,cursor_end,scroll_top)
                 VALUES('quick',?1,?2,?3,?4,?4,42.0)",
                params![doc_id, position, read_only, cursor_start],
            )?;
        }
        for key in LEGACY_QUICK_PREFS {
            set_pref(&db, key, &serde_json::Value::String("legacy".into()))?;
        }
        push_closed_history(&db, "quick", "{}")?;

        initialize(&mut db, dir.path())?;

        assert!(
            document_summary(&db, empty).is_err(),
            "the empty draft is discarded"
        );
        assert_eq!(chunks::read_body(&db, written)?, "速记正文");
        let layout = session::require(&db, "editor-1")?;
        assert_eq!(
            layout.tabs.iter().map(|tab| tab.doc_id).collect::<Vec<_>>(),
            [written, linked]
        );
        assert!(layout.tabs[0].read_only);
        assert_eq!(layout.tabs[0].place.cursor_start, 7);
        assert_eq!(layout.tabs[0].place.scroll_top, 42.0);
        // The target window had no active tab, so the first moved viewport takes over.
        assert_eq!(layout.active_tab, Some(layout.tabs[0].tab_id));
        assert_eq!(layout.active_doc, Some(written));
        assert!(session::find(&db, "quick")?.is_none());
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM prefs WHERE key IN (?1,?2,?3)",
                params![
                    LEGACY_QUICK_PREFS[0],
                    LEGACY_QUICK_PREFS[1],
                    LEGACY_QUICK_PREFS[2]
                ],
                |row| row.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM closed_history WHERE kind='quick'",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            0
        );
        foreign_key_check_is_empty(&db)
    }

    /// A library that only ever had the quick window still keeps its one real draft.
    #[test]
    fn migrates_legacy_quick_window_into_a_fresh_editor_when_none_exists() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        initialize(&mut db, dir.path())?;

        let written = insert_scratch_with_body(&db, "只此一窗")?;
        db.execute(
            "INSERT INTO windows(id,kind,folder,maximized,pinned,active_tab,z_order)
             VALUES('quick','quick',NULL,0,1,NULL,4)",
            [],
        )?;
        db.execute(
            "INSERT INTO window_tabs(window_id,doc_id,position) VALUES('quick',?1,0)",
            [written],
        )?;

        initialize(&mut db, dir.path())?;

        let layout = session::require(&db, "editor-1")?;
        assert_eq!(layout.kind, WindowKind::Editor);
        assert_eq!(layout.tabs.len(), 1);
        assert_eq!(layout.tabs[0].doc_id, written);
        assert_eq!(layout.active_tab, Some(layout.tabs[0].tab_id));
        assert_eq!(layout.active_doc, Some(written));
        assert!(session::find(&db, "quick")?.is_none());
        assert_eq!(chunks::read_body(&db, written)?, "只此一窗");
        foreign_key_check_is_empty(&db)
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
        initialize(&mut db, dir.path())?;
        db.execute("DELETE FROM prefs WHERE key='ui_scale'", [])?;
        initialize(&mut db, dir.path())?;
        assert_eq!(pref::<UiScale>(&db, "ui_scale")?, UiScale::Standard);
        set_pref(&db, "ui_scale", &UiScale::Large)?;
        initialize(&mut db, dir.path())?;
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
            assert_eq!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?, 2);
            assert_eq!(db.query_row("PRAGMA synchronous", [], |r| r.get::<_, u32>(0))?, 1);
            assert_eq!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, u32>(0))?, 1);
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
            let mut editor = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
                ..WindowSession::new("editor-1".into(), WindowKind::Editor)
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
            let mut first = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
            let mut second = WindowSession::new("editor-2".into(), WindowKind::Editor);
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
            let mut third = WindowSession::new("editor-3".into(), WindowKind::Editor);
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

    /// A v1 library must keep every window, tab, reading position and activation.
    #[test]
    fn migrates_a_v1_library_to_v2_without_losing_viewports() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quany.sqlite3");
        {
            let db = Connection::open(&path)?;
            db.execute_batch("PRAGMA foreign_keys=ON;")?;
            db.execute_batch(DOCUMENT_SCHEMA)?;
            db.execute_batch(
                "CREATE TABLE windows (
                    id TEXT PRIMARY KEY, kind TEXT NOT NULL, folder TEXT, x INTEGER, y INTEGER,
                    width INTEGER, height INTEGER, maximized INTEGER NOT NULL DEFAULT 0,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    active_doc INTEGER REFERENCES documents(id) ON DELETE SET NULL,
                    z_order INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE window_tabs (
                    window_id TEXT NOT NULL REFERENCES windows(id) ON DELETE CASCADE,
                    doc_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL, read_only INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY(window_id, doc_id)
                 );
                 PRAGMA user_version = 1;",
            )?;
            db.execute(
                "INSERT INTO documents(id,body,modified,cursor_start,cursor_end,scroll_top)
                 VALUES(1,'',0,7,9,120.5),(2,'',0,3,3,0)",
                [],
            )?;
            db.execute(
                "INSERT INTO windows(id,kind,folder,x,y,width,height,maximized,pinned,active_doc,z_order)
                 VALUES('editor-1','editor',NULL,10,20,800,600,0,0,1,3)",
                [],
            )?;
            db.execute(
                "INSERT INTO window_tabs(window_id,doc_id,position,read_only)
                 VALUES('editor-1',1,0,0),('editor-1',2,1,1)",
                [],
            )?;
        }
        let db = Connection::open(&path)?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        let mut db = db;
        initialize(&mut db, dir.path())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))?,
            2
        );
        assert_eq!(
            db.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, u32>(0))?,
            1
        );
        let broken: Vec<String> = {
            let mut statement = db.prepare("PRAGMA foreign_key_check")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        assert!(broken.is_empty(), "foreign_key_check reported {broken:?}");
        let layout = session::require(&db, "editor-1")?;
        assert_eq!(layout.tabs.len(), 2);
        assert_eq!(layout.tabs[0].doc_id, 1);
        assert_eq!(layout.tabs[1].doc_id, 2);
        assert!(!layout.tabs[0].read_only);
        assert!(layout.tabs[1].read_only);
        // Each legacy tab inherits the reading position its document carried.
        assert_eq!(
            (
                layout.tabs[0].place.cursor_start,
                layout.tabs[0].place.cursor_end,
                layout.tabs[0].place.scroll_top
            ),
            (7, 9, 120.5)
        );
        assert_eq!(layout.tabs[1].place.cursor_start, 3);
        // `active_doc` was 1, so the first tab of that document becomes `active_tab`.
        assert_eq!(layout.active_tab, Some(layout.tabs[0].tab_id));
        assert_eq!(layout.active_doc, Some(1));
        assert_eq!(layout.z_order, 3);
        assert_eq!(layout.geometry.expect("geometry").width, 800);
        // The document-level default position survives the migration.
        let place = db.query_row(
            "SELECT cursor_start,cursor_end,scroll_top FROM documents WHERE id=1",
            [],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, f64>(2)?,
                ))
            },
        )?;
        assert_eq!(place, (7, 9, 120.5));
        Ok(())
    }

    /// Two viewports of one document must not overwrite each other's reading position, and
    /// repeated saves must never recycle their ids.
    #[test]
    fn sibling_viewports_keep_independent_places_and_stable_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = insert_scratch(db)?;
            let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
            let mut first = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
            let mut second = WindowSession::new("editor-2".into(), WindowKind::Editor);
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
            let mut third = WindowSession::new("editor-3".into(), WindowKind::Editor);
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
            let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
            let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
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
}
