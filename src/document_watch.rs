use crate::{
    commands,
    files::{self, DiskCheck, ExternalConflict, Result},
    storage::{self, Library, Session},
    windows::lifecycle::Coordinator,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Listener, Manager};

enum Request {
    Sync,
    Focus(String),
    Paths(Vec<PathBuf>),
}

pub struct DocumentWatch {
    send: mpsc::Sender<Request>,
    conflicts: Mutex<HashMap<i64, ExternalConflict>>,
}

impl DocumentWatch {
    pub fn start(app: &AppHandle) -> Result<()> {
        let (send, receive) = mpsc::channel();
        let events = send.clone();
        let watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event) if !event.kind.is_access() => {
                    let _ = events.send(Request::Paths(event.paths));
                }
                Ok(_) => (),
                Err(error) => eprintln!("Document notification: {error}"),
            })?;
        app.manage(Self {
            send: send.clone(),
            conflicts: Mutex::default(),
        });
        app.listen("windows-changed", move |_| {
            let _ = send.send(Request::Sync);
        });
        let handle = app.clone();
        std::thread::Builder::new()
            .name("document-watch".into())
            .spawn(move || run(&handle, watcher, receive))?;
        app.state::<Self>().sync();
        Ok(())
    }

    pub fn sync(&self) {
        let _ = self.send.send(Request::Sync);
    }

    pub fn focus(&self, window: String) {
        let _ = self.send.send(Request::Focus(window));
    }

    pub fn focus_recheck(&self, db: &Connection, id: i64) -> Result<()> {
        for window in crate::windows::session::recipients(db, id)? {
            self.focus(window);
        }
        Ok(())
    }

    pub fn conflict(&self, id: i64) -> Option<ExternalConflict> {
        self.conflicts
            .lock()
            .expect("document conflicts lock poisoned")
            .get(&id)
            .cloned()
    }

    pub fn set(&self, app: &AppHandle, db: &Connection, conflict: ExternalConflict) -> Result<()> {
        let mut active = self
            .conflicts
            .lock()
            .expect("document conflicts lock poisoned");
        if active.get(&conflict.doc_id) != Some(&conflict) {
            commands::emit_document(
                app,
                db,
                conflict.doc_id,
                None,
                "doc-external-conflict",
                &conflict,
            )?;
            active.insert(conflict.doc_id, conflict);
        }
        Ok(())
    }

    pub fn clear(&self, app: &AppHandle, db: &Connection, id: i64) -> Result<()> {
        let removed = self
            .conflicts
            .lock()
            .expect("document conflicts lock poisoned")
            .remove(&id);
        if removed.is_some() {
            commands::emit_document(app, db, id, None, "doc-external-cleared", id)?;
        }
        Ok(())
    }
}

fn open_documents(db: &Connection) -> Result<HashMap<i64, PathBuf>> {
    let mut query = db.prepare(
        "SELECT DISTINCT d.id,d.path FROM documents d JOIN window_tabs t ON t.doc_id=d.id
         WHERE d.path IS NOT NULL",
    )?;
    let items = query.query_map([], |row| {
        Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
    })?;
    Ok(items.collect::<rusqlite::Result<_>>()?)
}

fn run(app: &AppHandle, mut watcher: RecommendedWatcher, receive: mpsc::Receiver<Request>) {
    let mut watching = HashSet::<PathBuf>::new();
    let mut previous = HashMap::<i64, PathBuf>::new();
    while let Ok(first) = receive.recv() {
        let mut paths = Vec::new();
        let mut focus = HashSet::new();
        let mut sync = false;
        let mut request = first;
        let deadline = Instant::now() + Duration::from_millis(185);
        loop {
            match request {
                Request::Paths(changed) => paths.extend(changed),
                Request::Focus(id) => {
                    focus.insert(id);
                }
                Request::Sync => sync = true,
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(next) = receive.recv_timeout(remaining) else {
                break;
            };
            request = next;
        }
        let state = app.state::<DocumentWatch>();
        let library = app.state::<Library>();
        let result = library.access(|Session { db, tracked }| {
            let current = open_documents(db)?;
            state
                .conflicts
                .lock()
                .expect("document conflicts lock poisoned")
                .retain(|id, _| current.contains_key(id));
            let mut focused = HashSet::new();
            for window in focus {
                if let Some(layout) = crate::windows::session::find(db, &window)? {
                    focused.extend(layout.tabs.into_iter().map(|tab| tab.doc_id));
                }
            }
            if app.state::<Coordinator>().ensure_idle().is_err() {
                previous.clear();
                state.sync();
                return Ok(());
            }
            for (&id, path) in &current {
                let changed = paths.iter().any(|event| {
                    path == event || path.starts_with(event) || path.parent() == event.parent()
                });
                if focused.contains(&id) || changed || (sync && previous.get(&id) != Some(path)) {
                    let effect = files::check_disk(db, tracked, id, false);
                    let summary = storage::document_summary(db, id)?;
                    if summary.path.as_deref().map(Path::new) != Some(path) {
                        commands::emit_metadata(app, db, &summary)?;
                    }
                    match effect {
                        Ok(DiskCheck::Reloaded(version)) => {
                            state.clear(app, db, id)?;
                            commands::emit_document_reload(app, db, id, version)?;
                        }
                        Ok(DiskCheck::Conflict(conflict)) => state.set(app, db, conflict)?,
                        Ok(DiskCheck::Unchanged) if files::has_external_hold(db, id)? => {
                            state.set(app, db, ExternalConflict::changed(id, path.clone()))?;
                        }
                        Ok(DiskCheck::Unchanged) if state.conflict(id).is_some() => {
                            state.clear(app, db, id)?;
                        }
                        Ok(DiskCheck::Unchanged) => (),
                        Err(error)
                            if error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                                matches!(error.raw_os_error(), Some(32 | 33))
                            }) => {}
                        Err(error) => {
                            eprintln!("Checking open document {}: {error}", path.display())
                        }
                    }
                }
            }
            let current = open_documents(db)?;
            let parents: HashSet<_> = current
                .values()
                .filter_map(|path| path.parent().map(Path::to_owned))
                .collect();
            for path in watching.difference(&parents) {
                let _ = watcher.unwatch(path);
            }
            watching.retain(|path| parents.contains(path));
            for path in parents.difference(&watching).cloned().collect::<Vec<_>>() {
                if watcher.watch(&path, RecursiveMode::NonRecursive).is_ok() {
                    watching.insert(path);
                }
            }
            previous = current;
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("Checking open documents: {error}");
        }
    }
}
