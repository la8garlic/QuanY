use crate::{error::Result, storage};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    /// A normal, editable main window (`editor-N`).
    Editor,
    /// A light read-only comparison window (`ref-N`). It holds one read-only viewport so it
    /// receives `doc-patched`/`doc-reloaded`, but it never merges, never guards the close burst
    /// and never decides whether the application exits.
    Reference,
}

impl WindowKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Reference => "reference",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

/// One viewport onto a document. `tab_id` is the stable identity the front end keys its
/// editor sessions on, so it must survive every save: `0` marks a tab that has never been
/// written to the database yet and receives its real id on the next [`save`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WindowTab {
    pub tab_id: i64,
    pub doc_id: i64,
    pub read_only: bool,
    pub place: storage::Place,
}

impl WindowTab {
    /// A viewport that has not been persisted yet.
    pub fn new(doc_id: i64, read_only: bool) -> Self {
        Self {
            tab_id: 0,
            doc_id,
            read_only,
            place: storage::Place::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WindowSession {
    pub id: String,
    pub kind: WindowKind,
    pub folder: Option<PathBuf>,
    pub geometry: Option<Geometry>,
    pub pinned: bool,
    /// The active viewport. `Some(0)` means "the newest tab that is not persisted yet".
    pub active_tab: Option<i64>,
    /// Derived from `active_tab` for read-only consumers; never written to `windows`.
    pub active_doc: Option<i64>,
    pub z_order: i64,
    pub tabs: Vec<WindowTab>,
}

impl WindowSession {
    pub fn new(id: String, kind: WindowKind) -> Self {
        Self {
            id,
            kind,
            folder: None,
            geometry: None,
            pinned: false,
            active_tab: None,
            active_doc: None,
            z_order: 0,
            tabs: Vec::new(),
        }
    }

    /// Position of a viewport by its stable id.
    pub fn tab_index(&self, tab_id: i64) -> Result<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.tab_id == tab_id && tab_id > 0)
            .ok_or("Tab is not open in this window".into())
    }

    /// Position of the first viewport of a document. Used by document-level commands that
    /// only need to know whether the document is open here.
    pub fn tab_position(&self, doc_id: i64) -> Result<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.doc_id == doc_id)
            .ok_or("Document is not open in this window".into())
    }

    /// Index of the active viewport. A `tab_id` of `0` cannot identify a row, so an
    /// unpersisted active tab resolves to the newest unpersisted tab — which is always the
    /// one [`insert_tab`] just appended or spliced in.
    fn active_index(&self) -> Option<usize> {
        match self.active_tab {
            Some(tab_id) if tab_id > 0 => self.tabs.iter().position(|tab| tab.tab_id == tab_id),
            Some(_) => self.tabs.iter().rposition(|tab| tab.tab_id == 0),
            None => None,
        }
    }

    /// Re-derive `active_tab` and `active_doc` from the current tab list, dropping an
    /// activation that points at a viewport this window no longer holds.
    pub fn sync_active(&mut self) {
        let index = self.active_index();
        let (tab, doc) = match index.and_then(|index| self.tabs.get(index)) {
            Some(tab) => (Some(tab.tab_id), Some(tab.doc_id)),
            None => (None, None),
        };
        self.active_tab = tab;
        self.active_doc = doc;
    }

    pub fn activate(&mut self, tab_id: i64) -> Result<()> {
        self.tab_index(tab_id)?;
        self.active_tab = Some(tab_id);
        self.sync_active();
        Ok(())
    }

    pub fn remove_tab(&mut self, tab_id: i64) -> Result<(usize, WindowTab)> {
        let position = self.tab_index(tab_id)?;
        let tab = self.tabs.remove(position);
        if self.active_tab == Some(tab_id) {
            self.active_tab = self
                .tabs
                .get(position)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.tab_id);
        }
        self.sync_active();
        Ok((position, tab))
    }

    /// Drop every viewport of a document and re-derive the activation.
    pub fn remove_document(&mut self, doc_id: i64) -> Vec<WindowTab> {
        let mut removed = Vec::new();
        self.tabs.retain(|tab| {
            if tab.doc_id == doc_id {
                removed.push(tab.clone());
                false
            } else {
                true
            }
        });
        self.sync_active();
        removed
    }

    /// Splice a viewport in and make it active. The same document may back several tabs, so
    /// nothing is deduplicated here; callers that want "switch to the existing tab" must look
    /// for it themselves.
    pub fn insert_tab(&mut self, tab: WindowTab, position: usize) {
        let position = position.min(self.tabs.len());
        self.tabs.insert(position, tab);
        self.active_tab = Some(self.tabs[position].tab_id);
        self.sync_active();
    }

    pub fn add_scratch(&mut self, db: &Connection) -> Result<i64> {
        let doc_id = storage::insert_scratch(db)?;
        self.insert_tab(WindowTab::new(doc_id, false), self.tabs.len());
        Ok(doc_id)
    }
}

fn row_session(row: &Row<'_>) -> rusqlite::Result<WindowSession> {
    let kind = match row.get_ref(1)?.as_str()? {
        "editor" => WindowKind::Editor,
        "reference" => WindowKind::Reference,
        other => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                format!("Invalid stored window kind: {other}").into(),
            ))
        }
    };
    let x: Option<i32> = row.get(3)?;
    let geometry = if let Some(x) = x {
        Some(Geometry {
            x,
            y: row.get(4)?,
            width: row.get(5)?,
            height: row.get(6)?,
            maximized: row.get(7)?,
        })
    } else {
        None
    };
    Ok(WindowSession {
        id: row.get(0)?,
        kind,
        folder: row.get::<_, Option<String>>(2)?.map(PathBuf::from),
        geometry,
        pinned: row.get(8)?,
        active_tab: row.get(9)?,
        active_doc: None,
        z_order: row.get(10)?,
        tabs: Vec::new(),
    })
}

fn load_tabs(db: &Connection, session: &mut WindowSession) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "SELECT tab_id,doc_id,read_only,cursor_start,cursor_end,scroll_top,scroll_pos
         FROM window_tabs WHERE window_id=?1 ORDER BY position",
    )?;
    session.tabs = statement
        .query_map([&session.id], |row| {
            Ok(WindowTab {
                tab_id: row.get(0)?,
                doc_id: row.get(1)?,
                read_only: row.get(2)?,
                place: storage::Place {
                    cursor_start: row.get(3)?,
                    cursor_end: row.get(4)?,
                    scroll_top: row.get(5)?,
                    scroll_pos: row.get(6)?,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    session.sync_active();
    Ok(())
}

pub fn find(db: &Connection, window_id: &str) -> rusqlite::Result<Option<WindowSession>> {
    let mut session = db
        .query_row(
            "SELECT * FROM windows WHERE id=?1",
            [window_id],
            row_session,
        )
        .optional()?;
    if let Some(ref mut session) = session {
        load_tabs(db, session)?;
    }
    Ok(session)
}

pub fn require(db: &Connection, window_id: &str) -> rusqlite::Result<WindowSession> {
    find(db, window_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

pub fn list(db: &Connection) -> rusqlite::Result<Vec<WindowSession>> {
    let mut statement = db.prepare("SELECT * FROM windows ORDER BY z_order,id")?;
    let mut sessions = statement
        .query_map([], row_session)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for session in &mut sessions {
        load_tabs(db, session)?;
    }
    Ok(sessions)
}

/// Every window holding at least one viewport of the document. Implemented in the document
/// repository, because the event layer needs it without depending on this module.
pub fn recipients(db: &Connection, doc_id: i64) -> rusqlite::Result<Vec<String>> {
    crate::db::documents::recipients(db, doc_id)
}

/// Forget every stored editor window, used when a run is restored from a snapshot instead.
pub fn erase_editors(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM windows WHERE kind='editor'", [])?;
    Ok(())
}

/// Reference windows are transient: they are stored so `doc-patched` reaches them through
/// `window_tabs`, but a new run never restores them. Any row left behind by a crashed run is
/// dropped on startup, which also cascades away its viewport.
pub fn erase_references(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM windows WHERE kind='reference'", [])?;
    Ok(())
}

/// Persist a window **without** recycling its `tab_id`s. New tabs are inserted and handed
/// their row id, existing tabs are updated in place, and only tabs this session dropped are
/// deleted — so the front end never loses the identity it keys its editor states on.
pub fn save(db: &Connection, session: &mut WindowSession) -> rusqlite::Result<()> {
    let active_index = session.active_index();
    let geometry = session.geometry.as_ref();
    db.execute(
        "INSERT INTO windows(id,kind,folder,x,y,width,height,maximized,pinned,active_tab,z_order)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL,?10)
         ON CONFLICT(id) DO UPDATE SET folder=excluded.folder,x=excluded.x,y=excluded.y,
            width=excluded.width,height=excluded.height,maximized=excluded.maximized,
            pinned=excluded.pinned,z_order=excluded.z_order",
        params![
            session.id,
            session.kind.as_str(),
            session.folder.as_ref().map(|p| p.to_string_lossy()),
            geometry.map(|g| g.x),
            geometry.map(|g| g.y),
            geometry.map(|g| g.width),
            geometry.map(|g| g.height),
            geometry.is_some_and(|g| g.maximized),
            session.pinned,
            session.z_order
        ],
    )?;
    let mut insert = db.prepare(
        "INSERT INTO window_tabs(window_id,doc_id,position,read_only,cursor_start,cursor_end,scroll_top,scroll_pos)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
    )?;
    let mut update = db.prepare(
        "INSERT INTO window_tabs(tab_id,window_id,doc_id,position,read_only,cursor_start,cursor_end,scroll_top,scroll_pos)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(tab_id) DO UPDATE SET window_id=excluded.window_id,position=excluded.position,
            read_only=excluded.read_only,cursor_start=excluded.cursor_start,
            cursor_end=excluded.cursor_end,scroll_top=excluded.scroll_top,
            scroll_pos=excluded.scroll_pos",
    )?;
    for (position, tab) in session.tabs.iter_mut().enumerate() {
        if tab.tab_id > 0 {
            let place = &tab.place;
            update.execute(params![
                tab.tab_id,
                session.id,
                tab.doc_id,
                position,
                tab.read_only,
                place.cursor_start,
                place.cursor_end,
                place.scroll_top,
                place.scroll_pos
            ])?;
        } else {
            // A brand-new viewport opens where the document was last left, so the document's
            // remembered position seeds any viewport that did not ask for a position of its own.
            if tab.place == storage::Place::default() {
                if let Some(inherited) = db
                    .query_row(
                        "SELECT cursor_start,cursor_end,scroll_top,scroll_pos FROM documents WHERE id=?1",
                        [tab.doc_id],
                        |row| Ok(storage::Place {
                            cursor_start: row.get(0)?,
                            cursor_end: row.get(1)?,
                            scroll_top: row.get(2)?,
                            scroll_pos: row.get(3)?,
                        }),
                    )
                    .optional()?
                {
                    tab.place = inherited;
                }
            }
            let place = &tab.place;
            insert.execute(params![
                session.id,
                tab.doc_id,
                position,
                tab.read_only,
                place.cursor_start,
                place.cursor_end,
                place.scroll_top,
                place.scroll_pos
            ])?;
            tab.tab_id = db.last_insert_rowid();
        }
    }
    drop(insert);
    drop(update);
    // Anything still owned by this window but missing from the session was closed.
    let keep: Vec<i64> = session.tabs.iter().map(|tab| tab.tab_id).collect();
    let existing: Vec<i64> = {
        let mut statement = db.prepare("SELECT tab_id FROM window_tabs WHERE window_id=?1")?;
        let rows = statement
            .query_map([&session.id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    for tab_id in existing {
        if !keep.contains(&tab_id) {
            db.execute("DELETE FROM window_tabs WHERE tab_id=?1", [tab_id])?;
        }
    }
    let active = active_index
        .and_then(|index| session.tabs.get(index))
        .map(|tab| tab.tab_id);
    db.execute(
        "UPDATE windows SET active_tab=?2 WHERE id=?1",
        params![session.id, active],
    )?;
    session.active_tab = active;
    session.sync_active();
    Ok(())
}

/// Move one viewport and refresh the document's default opening position.
pub fn update_tab_place(
    db: &Connection,
    tab_id: i64,
    place: &storage::Place,
) -> rusqlite::Result<()> {
    if tab_id <= 0 {
        return Ok(());
    }
    let doc_id: Option<i64> = db
        .query_row(
            "SELECT doc_id FROM window_tabs WHERE tab_id=?1",
            [tab_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(doc_id) = doc_id else {
        return Ok(());
    };
    storage::bookmark(db, doc_id, place)?;
    storage::bookmark_tab(db, tab_id, place)
}

pub fn erase(db: &Connection, window_id: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM windows WHERE id=?1", [window_id])?;
    Ok(())
}

pub fn raise(db: &Connection, window_id: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE windows SET z_order=(SELECT coalesce(max(z_order),0)+1 FROM windows) WHERE id=?1",
        [window_id],
    )?;
    Ok(())
}

pub fn route<'a>(sessions: &'a [WindowSession], folder: Option<&Path>) -> Option<&'a str> {
    let key = folder.map(crate::folders::root_key);
    sessions
        .iter()
        .rev()
        .find(|session| {
            session.kind == WindowKind::Editor
                && session.folder.as_deref().map(crate::folders::root_key) == key
        })
        .map(|session| session.id.as_str())
}

pub fn move_tab(
    db: &Connection,
    source: &mut WindowSession,
    target: &mut WindowSession,
    tab_id: i64,
    position: usize,
) -> Result<bool> {
    let (_, tab) = source.remove_tab(tab_id)?;
    target.insert_tab(tab, position);
    save(db, target)?;
    let empty = source.tabs.is_empty();
    if empty {
        erase(db, &source.id)?;
    } else {
        save(db, source)?;
    }
    Ok(empty)
}

pub fn merge_tabs(target: &mut WindowSession, source: &WindowSession) {
    let active = target.active_tab;
    for tab in &source.tabs {
        target.insert_tab(tab.clone(), target.tabs.len());
    }
    if active.is_some() {
        target.active_tab = active;
        target.sync_active();
    }
}
