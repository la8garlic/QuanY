use crate::{
    db::documents,
    error::Result,
    events::emit::{emit_document, emit_document_reload, emit_metadata, Watch, WatchAccess},
    files::{self, DiskCheck, ExternalConflict},
    storage::{self, Library, Session},
    windows::lifecycle::Coordinator,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Listener, Manager};

enum Request {
    Sync,
    Focus(String),
    Paths(Vec<PathBuf>),
    Retry(i64, u8),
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
        let watch = Arc::new(Self {
            send: send.clone(),
            conflicts: Mutex::default(),
        });
        // Register the watcher as the event layer's `WatchAccess` seam before anything can
        // publish a metadata change, so no conflict notification is lost during startup.
        app.manage(Watch::new(watch.clone()));
        let listener = send.clone();
        app.listen("windows-changed", move |_| {
            let _ = listener.send(Request::Sync);
        });
        let handle = app.clone();
        let worker = watch.clone();
        std::thread::Builder::new()
            .name("document-watch".into())
            .spawn(move || run(&handle, watcher, receive, worker))?;
        watch.sync();
        Ok(())
    }

    pub fn sync(&self) {
        let _ = self.send.send(Request::Sync);
    }

    pub fn focus(&self, window: String) {
        let _ = self.send.send(Request::Focus(window));
    }

    pub fn focus_recheck(&self, db: &Connection, id: i64) -> Result<()> {
        for window in documents::recipients(db, id)? {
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
            emit_document(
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
            emit_document(app, db, id, None, "doc-external-cleared", id)?;
        }
        Ok(())
    }
}

impl WatchAccess for DocumentWatch {
    fn sync(&self) {
        Self::sync(self);
    }

    fn focus(&self, window: String) {
        Self::focus(self, window);
    }

    fn clear(&self, app: &AppHandle, db: &Connection, id: i64) -> Result<()> {
        Self::clear(self, app, db, id)
    }

    fn set(&self, app: &AppHandle, db: &Connection, conflict: ExternalConflict) -> Result<()> {
        Self::set(self, app, db, conflict)
    }

    fn focus_recheck(&self, db: &Connection, id: i64) -> Result<()> {
        Self::focus_recheck(self, db, id)
    }

    fn conflict(&self, id: i64) -> Option<ExternalConflict> {
        Self::conflict(self, id)
    }
}

fn should_skip_focus_check(
    changed_by_notify: bool,
    retrying: bool,
    has_conflict: bool,
    cached: Option<&(PathBuf, files::DiskStamp)>,
    path: &Path,
    current_stamp: Option<files::DiskStamp>,
) -> bool {
    !changed_by_notify
        && !retrying
        && !has_conflict
        && cached.is_some_and(|(cached_path, stamp)| {
            cached_path == path && current_stamp == Some(*stamp)
        })
}

fn run(
    app: &AppHandle,
    mut watcher: RecommendedWatcher,
    receive: mpsc::Receiver<Request>,
    watch: Arc<DocumentWatch>,
) {
    let mut watching = HashSet::<PathBuf>::new();
    let mut previous = HashMap::<i64, PathBuf>::new();
    let mut stamps = HashMap::<i64, (PathBuf, files::DiskStamp)>::new();
    while let Ok(first) = receive.recv() {
        let mut paths = Vec::new();
        let mut focus = HashSet::new();
        let mut retries = HashMap::<i64, u8>::new();
        let mut sync = false;
        let mut request = first;
        let deadline = Instant::now() + Duration::from_millis(185);
        loop {
            match request {
                Request::Paths(changed) => paths.extend(changed),
                Request::Focus(id) => {
                    focus.insert(id);
                }
                Request::Retry(id, attempt) => {
                    retries
                        .entry(id)
                        .and_modify(|v| *v = (*v).max(attempt))
                        .or_insert(attempt);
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
        let library = app.state::<Library>();
        let result = library.access(|Session { db, tracked }| {
            let current = documents::open_documents(db)?;
            stamps.retain(|id, _| current.contains_key(id));
            watch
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
                watch.sync();
                return Ok(());
            }
            for (&id, path) in &current {
                let changed = paths.iter().any(|event| {
                    path == event || path.starts_with(event) || path.parent() == event.parent()
                });
                let retrying = retries.contains_key(&id);
                let path_changed = sync && previous.get(&id) != Some(path);
                if focused.contains(&id) && !changed && !retrying && !path_changed {
                    let current_stamp = files::disk_stamp(path).ok();
                    if should_skip_focus_check(
                        changed,
                        retrying,
                        watch.conflict(id).is_some(),
                        stamps.get(&id),
                        path,
                        current_stamp,
                    ) {
                        continue;
                    }
                }
                if focused.contains(&id) || changed || retrying || path_changed {
                    let effect = files::check_disk(db, tracked, id, false);
                    let summary = storage::document_summary(db, id)?;
                    if summary.path.as_deref().map(Path::new) != Some(path) {
                        emit_metadata(app, db, &summary)?;
                    }
                    let active_path = summary
                        .path
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| path.clone());
                    match effect {
                        Ok(DiskCheck::Reloaded(version)) => {
                            watch.clear(app, db, id)?;
                            emit_document_reload(app, db, id, version)?;
                            if let Ok(stamp) = files::disk_stamp(&active_path) {
                                stamps.insert(id, (active_path, stamp));
                            }
                        }
                        Ok(DiskCheck::Conflict(conflict)) => {
                            stamps.remove(&id);
                            watch.set(app, db, conflict)?
                        }
                        Ok(DiskCheck::Unchanged) if files::has_external_hold(db, id)? => {
                            stamps.remove(&id);
                            watch.set(app, db, ExternalConflict::changed(id, path.clone()))?;
                        }
                        Ok(DiskCheck::Unchanged) if watch.conflict(id).is_some() => {
                            watch.clear(app, db, id)?;
                            if let Ok(stamp) = files::disk_stamp(&active_path) {
                                stamps.insert(id, (active_path, stamp));
                            }
                        }
                        Ok(DiskCheck::Unchanged) => {
                            if let Ok(stamp) = files::disk_stamp(&active_path) {
                                stamps.insert(id, (active_path, stamp));
                            }
                        }
                        Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                            stamps.remove(&id);
                            let next = retries.get(&id).copied().unwrap_or(0) + 1;
                            if next <= 3 {
                                let send = watch.send.clone();
                                tauri::async_runtime::spawn(async move {
                                    tokio::time::sleep(Duration::from_millis(250)).await;
                                    let _ = send.send(Request::Retry(id, next));
                                });
                            }
                        }
                        Err(error) => {
                            stamps.remove(&id);
                            eprintln!("Checking open document {}: {error}", path.display())
                        }
                    }
                }
            }
            let current = crate::db::documents::open_documents(db)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn stamp(len: u64, seconds: u64) -> files::DiskStamp {
        files::DiskStamp {
            len,
            modified: Some(UNIX_EPOCH + Duration::from_secs(seconds)),
        }
    }

    #[test]
    fn unchanged_metadata_skips_the_focus_check() {
        let path = PathBuf::from(r"C:\notes\a.txt");
        let cached = (path.clone(), stamp(12, 100));
        assert!(should_skip_focus_check(
            false,
            false,
            false,
            Some(&cached),
            &path,
            Some(stamp(12, 100))
        ));
    }

    #[test]
    fn notify_changes_and_retries_never_skip() {
        let path = PathBuf::from(r"C:\notes\a.txt");
        let cached = (path.clone(), stamp(12, 100));
        assert!(!should_skip_focus_check(
            true,
            false,
            false,
            Some(&cached),
            &path,
            Some(stamp(12, 100))
        ));
        assert!(!should_skip_focus_check(
            false,
            true,
            false,
            Some(&cached),
            &path,
            Some(stamp(12, 100))
        ));
    }

    #[test]
    fn an_open_conflict_never_skips() {
        let path = PathBuf::from(r"C:\notes\a.txt");
        let cached = (path.clone(), stamp(12, 100));
        assert!(!should_skip_focus_check(
            false,
            false,
            true,
            Some(&cached),
            &path,
            Some(stamp(12, 100))
        ));
    }

    #[test]
    fn changed_metadata_or_path_or_missing_cache_does_not_skip() {
        let path = PathBuf::from(r"C:\notes\a.txt");
        let cached = (path.clone(), stamp(12, 100));
        assert!(!should_skip_focus_check(
            false,
            false,
            false,
            Some(&cached),
            &path,
            Some(stamp(13, 100))
        ));
        assert!(!should_skip_focus_check(
            false,
            false,
            false,
            Some(&cached),
            &path,
            Some(stamp(12, 101))
        ));
        assert!(!should_skip_focus_check(
            false,
            false,
            false,
            Some(&cached),
            &path,
            None
        ));
        assert!(!should_skip_focus_check(
            false,
            false,
            false,
            None,
            &path,
            Some(stamp(12, 100))
        ));
        let other = PathBuf::from(r"C:\notes\b.txt");
        assert!(!should_skip_focus_check(
            false,
            false,
            false,
            Some(&(other, stamp(12, 100))),
            &path,
            Some(stamp(12, 100))
        ));
    }
}
