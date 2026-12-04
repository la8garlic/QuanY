use crate::{files::Result, storage};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    Editor,
    Quick,
}

impl WindowKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Quick => "quick",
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WindowTab {
    pub doc_id: i64,
    pub read_only: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WindowSession {
    pub id: String,
    pub kind: WindowKind,
    pub folder: Option<PathBuf>,
    pub geometry: Option<Geometry>,
    pub pinned: bool,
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
            pinned: kind == WindowKind::Quick,
            active_doc: None,
            z_order: 0,
            tabs: Vec::new(),
        }
    }

    pub fn tab_position(&self, id: i64) -> Result<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.doc_id == id)
            .ok_or("Document is not open in this window".into())
    }

    pub fn remove_tab(&mut self, doc_id: i64) -> Result<(usize, WindowTab)> {
        let position = self.tab_position(doc_id)?;
        let tab = self.tabs.remove(position);
        if self.active_doc == Some(doc_id) {
            self.active_doc = self
                .tabs
                .get(position)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.doc_id);
        }
        Ok((position, tab))
    }

    pub fn insert_tab(&mut self, tab: WindowTab, position: usize) {
        self.active_doc = Some(tab.doc_id);
        if self.tabs.iter().all(|open| open.doc_id != tab.doc_id) {
            self.tabs.insert(position.min(self.tabs.len()), tab);
        }
    }

    pub fn add_scratch(&mut self, db: &Connection) -> Result<i64> {
        let doc_id = storage::insert_scratch(db)?;
        self.insert_tab(
            WindowTab {
                doc_id,
                read_only: false,
            },
            self.tabs.len(),
        );
        Ok(doc_id)
    }
}

fn row_session(row: &Row<'_>) -> rusqlite::Result<WindowSession> {
    let kind = match row.get_ref(1)?.as_str()? {
        "editor" => WindowKind::Editor,
        "quick" => WindowKind::Quick,
        other => panic!("Invalid stored window kind: {other}"),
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
        active_doc: row.get(9)?,
        z_order: row.get(10)?,
        tabs: Vec::new(),
    })
}

fn load_tabs(db: &Connection, session: &mut WindowSession) -> rusqlite::Result<()> {
    let mut statement = db
        .prepare("SELECT doc_id,read_only FROM window_tabs WHERE window_id=?1 ORDER BY position")?;
    session.tabs = statement
        .query_map([&session.id], |row| {
            Ok(WindowTab {
                doc_id: row.get(0)?,
                read_only: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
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

pub fn recipients(db: &Connection, doc_id: i64) -> rusqlite::Result<Vec<String>> {
    let mut statement = db.prepare("SELECT window_id FROM window_tabs WHERE doc_id=?1")?;
    let windows = statement.query_map([doc_id], |row| row.get(0))?.collect();
    windows
}

pub fn save(db: &Connection, session: &WindowSession) -> rusqlite::Result<()> {
    let geometry = session.geometry.as_ref();
    db.execute(
        "INSERT INTO windows(id,kind,folder,x,y,width,height,maximized,pinned,active_doc,z_order)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(id) DO UPDATE SET folder=excluded.folder,x=excluded.x,y=excluded.y,
            width=excluded.width,height=excluded.height,maximized=excluded.maximized,pinned=excluded.pinned,
            active_doc=excluded.active_doc,z_order=excluded.z_order",
        params![session.id, session.kind.as_str(), session.folder.as_ref().map(|p| p.to_string_lossy()),
            geometry.map(|g| g.x), geometry.map(|g| g.y), geometry.map(|g| g.width),
            geometry.map(|g| g.height), geometry.is_some_and(|g| g.maximized), session.pinned,
            session.active_doc, session.z_order],
    )?;
    db.execute("DELETE FROM window_tabs WHERE window_id=?1", [&session.id])?;
    let mut insert = db.prepare(
        "INSERT INTO window_tabs(window_id,doc_id,position,read_only) VALUES(?1,?2,?3,?4)",
    )?;
    for (position, tab) in session.tabs.iter().enumerate() {
        insert.execute(params![session.id, tab.doc_id, position, tab.read_only])?;
    }
    Ok(())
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
    doc_id: i64,
    position: usize,
) -> Result<bool> {
    let (_, tab) = source.remove_tab(doc_id)?;
    target.insert_tab(tab, position);
    save(db, target)?;
    let empty = source.tabs.is_empty();
    if empty && source.kind == WindowKind::Editor {
        erase(db, &source.id)?;
    } else {
        save(db, source)?;
    }
    Ok(empty)
}

pub fn merge_tabs(target: &mut WindowSession, source: &WindowSession) {
    let active = target.active_doc;
    for tab in &source.tabs {
        target.insert_tab(tab.clone(), target.tabs.len());
    }
    if active.is_some() {
        target.active_doc = active;
    }
}
