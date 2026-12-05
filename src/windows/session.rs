use crate::{files::Result, storage};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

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
    /// The layer this tab belongs to. `None` is a session that has never been layered.
    #[serde(default)]
    pub layer_id: Option<String>,
}

/// One entry of a window's Photoshop-style layer stack.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WindowLayer {
    pub id: String,
    pub name: String,
    pub color: String,
    pub visible: bool,
    pub is_primary: bool,
    /// The tab this layer was last focused on, so switching the main canvas restores it.
    pub active_doc: Option<i64>,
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
    /// Empty for every window that has never created a layer.
    #[serde(default)]
    pub layers: Vec<WindowLayer>,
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
            layers: Vec::new(),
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
        // A layer that remembered the closed document falls back to whatever it still holds.
        for layer in &mut self.layers {
            if layer.active_doc == Some(doc_id) {
                layer.active_doc = self
                    .tabs
                    .iter()
                    .find(|open| open.layer_id.as_deref() == Some(layer.id.as_str()))
                    .map(|open| open.doc_id);
            }
        }
        Ok((position, tab))
    }

    pub fn insert_tab(&mut self, tab: WindowTab, position: usize) {
        let mut tab = tab;
        // A layered window never leaves a new tab unassigned: it joins the main canvas layer.
        if tab.layer_id.is_none() {
            if let Some(primary) = self.layers.iter().find(|layer| layer.is_primary) {
                tab.layer_id = Some(primary.id.clone());
            }
        }
        self.active_doc = Some(tab.doc_id);
        if self.tabs.iter().all(|open| open.doc_id != tab.doc_id) {
            self.tabs.insert(position.min(self.tabs.len()), tab);
        }
        self.remember_active_doc();
    }

    /// Keep each layer's remembered document pointing at a tab it actually owns.
    pub fn remember_active_doc(&mut self) {
        let active = self.active_doc;
        for layer in &mut self.layers {
            if layer.active_doc.is_some_and(|doc| {
                !self
                    .tabs
                    .iter()
                    .any(|tab| tab.doc_id == doc && tab.layer_id.as_deref() == Some(&layer.id))
            }) {
                layer.active_doc = None;
            }
        }
        if let Some(doc) = active {
            if let Some(layer) = self
                .layers
                .iter_mut()
                .find(|layer| layer.is_primary && layer.active_doc.is_none())
            {
                layer.active_doc = Some(doc);
            }
        }
    }

    pub fn add_scratch(&mut self, db: &Connection) -> Result<i64> {
        let doc_id = storage::insert_scratch(db)?;
        self.insert_tab(
            WindowTab {
                doc_id,
                read_only: false,
                layer_id: None,
            },
            self.tabs.len(),
        );
        Ok(doc_id)
    }

    /// Tabs carried over from another window can name a layer this window does not own.
    /// Dropping the reference keeps the tab open and simply returns it to the unlayered pool.
    pub fn adopt_tabs(&mut self, tabs: impl IntoIterator<Item = WindowTab>) {
        let owned: HashSet<String> = self.layers.iter().map(|layer| layer.id.clone()).collect();
        let mut incoming: Vec<WindowTab> = tabs
            .into_iter()
            .map(|mut tab| {
                if tab
                    .layer_id
                    .as_ref()
                    .is_some_and(|layer| !owned.contains(layer))
                {
                    tab.layer_id = None;
                }
                tab
            })
            .collect();
        // An adopted tab that is already open here keeps the local assignment.
        for tab in &mut incoming {
            if let Some(existing) = self.tabs.iter().find(|open| open.doc_id == tab.doc_id) {
                tab.layer_id.clone_from(&existing.layer_id);
            }
        }
        for tab in incoming {
            self.insert_tab(tab, self.tabs.len());
        }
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
        layers: Vec::new(),
    })
}

fn load_tabs(db: &Connection, session: &mut WindowSession) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "SELECT doc_id,read_only,layer_id FROM window_tabs WHERE window_id=?1 ORDER BY position",
    )?;
    session.tabs = statement
        .query_map([&session.id], |row| {
            Ok(WindowTab {
                doc_id: row.get(0)?,
                read_only: row.get(1)?,
                layer_id: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(())
}

fn load_layers(db: &Connection, session: &mut WindowSession) -> rusqlite::Result<()> {
    let mut statement = db.prepare(
        "SELECT id,name,color,visible,is_primary,active_doc FROM window_layers
         WHERE window_id=?1 ORDER BY position,id",
    )?;
    session.layers = statement
        .query_map([&session.id], |row| {
            Ok(WindowLayer {
                id: row.get(0)?,
                name: row.get(1)?,
                color: row.get(2)?,
                visible: row.get(3)?,
                is_primary: row.get(4)?,
                active_doc: row.get(5)?,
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
        load_layers(db, session)?;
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
        load_layers(db, session)?;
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
    // Layers are upserted rather than rewritten: deleting them here would cascade a tab's
    // assignment to NULL and would silently drop the layer a margin note is bound to.
    let mut layer = db.prepare(
        "INSERT INTO window_layers(id,window_id,name,color,visible,is_primary,position,active_doc)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name,color=excluded.color,visible=excluded.visible,
            is_primary=excluded.is_primary,position=excluded.position,active_doc=excluded.active_doc",
    )?;
    for (position, entry) in session.layers.iter().enumerate() {
        layer.execute(params![
            entry.id,
            session.id,
            entry.name,
            entry.color,
            entry.visible,
            entry.is_primary,
            position,
            entry.active_doc
        ])?;
    }
    let owned: HashSet<&str> = session
        .layers
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    db.execute("DELETE FROM window_tabs WHERE window_id=?1", [&session.id])?;
    let mut insert = db.prepare(
        "INSERT INTO window_tabs(window_id,doc_id,position,read_only,layer_id) VALUES(?1,?2,?3,?4,?5)",
    )?;
    for (position, tab) in session.tabs.iter().enumerate() {
        let layer_id = tab
            .layer_id
            .as_deref()
            .filter(|layer| owned.contains(layer));
        insert.execute(params![
            session.id,
            tab.doc_id,
            position,
            tab.read_only,
            layer_id
        ])?;
    }
    Ok(())
}

/// Remove a layer row and hand every tab and margin note that referenced it back to the
/// unlayered state. Callers must already have moved the tabs they want to keep.
pub fn erase_layer(db: &Connection, window_id: &str, layer_id: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE window_tabs SET layer_id=NULL WHERE window_id=?1 AND layer_id=?2",
        params![window_id, layer_id],
    )?;
    db.execute(
        "DELETE FROM window_layers WHERE id=?1 AND window_id=?2",
        params![layer_id, window_id],
    )?;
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
    // A tab crossing windows cannot keep a layer the target window does not own.
    let mut tab = tab;
    if !target
        .layers
        .iter()
        .any(|layer| Some(layer.id.as_str()) == tab.layer_id.as_deref())
    {
        tab.layer_id = None;
    }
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
    target.adopt_tabs(source.tabs.iter().cloned());
    if active.is_some() {
        target.active_doc = active;
    }
}
