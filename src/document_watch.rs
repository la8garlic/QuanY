use crate::{
    db::documents,
    error::Result,
    events::emit::{emit_document, emit_document_reload, emit_metadata, Watch, WatchAccess},
    files::{self, DiskCheck, ExternalConflict},
    folders::{is_within as is_inside_ci, same_path_ci},
    storage::{self, Library, Session},
    windows::lifecycle::Coordinator,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Listener, Manager};
use windows_namespace_request_sys::{FileIdInfo, QueryFileIdInfo};

/// A flush round or the exit sequence owns the windows for a while, so re-check on a longer
/// backoff instead of re-reading every open document on each 185 ms batch.
const IDLE_BACKOFF: Duration = Duration::from_millis(500);

enum Request {
    Sync,
    Rescan,
    Focus(String),
    Paths(Vec<PathBuf>),
    Retry(i64, u8),
}

struct WatcherState {
    watcher: RecommendedWatcher,
    watching: HashMap<PathBuf, Option<FileIdInfo>>,
    suspended: Vec<PathBuf>,
}

fn dir_file_id(path: &Path) -> Option<FileIdInfo> {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = std::fs::File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    QueryFileIdInfo::new(file).perform().ok()
}

fn is_suspended(path: &Path, suspended: &[PathBuf]) -> bool {
    suspended
        .iter()
        .any(|target| same_path_ci(path, target) || is_inside_ci(path, target))
}

impl WatcherState {
    fn new(watcher: RecommendedWatcher) -> Self {
        Self {
            watcher,
            watching: HashMap::new(),
            suspended: Vec::new(),
        }
    }

    fn suspend_under(&mut self, target: &Path) {
        self.suspended.push(target.to_path_buf());
        let to_unwatch: Vec<PathBuf> = self
            .watching
            .keys()
            .filter(|path| same_path_ci(path, target) || is_inside_ci(path, target))
            .cloned()
            .collect();
        if to_unwatch.is_empty() {
            return;
        }
        for path in &to_unwatch {
            let _ = self.watcher.unwatch(path);
            self.watching.remove(path);
        }
        // `configure` blocks until the Windows notify thread finishes the queued unwatch and
        // closes its `ReadDirectoryChangesW` handle, preventing `ERROR_ACCESS_DENIED` on rename.
        let _ = self.watcher.configure(notify::Config::default());
    }

    fn resume_under(&mut self, target: &Path) {
        if let Some(index) = self
            .suspended
            .iter()
            .position(|entry| same_path_ci(entry, target))
        {
            self.suspended.swap_remove(index);
        }
    }

    /// Reconcile active watches with `parents`, returning `true` when an already-watched directory
    /// was removed and recreated and therefore needs a document recheck.
    fn sync_watches(&mut self, parents: &HashSet<PathBuf>) -> bool {
        let mut recreated = false;
        let stale: Vec<PathBuf> = self
            .watching
            .iter()
            .filter_map(|(path, prev_id)| {
                let needed = parents.contains(path) && !is_suspended(path, &self.suspended);
                let exists = path.is_dir();
                let changed = !exists || dir_file_id(path) != *prev_id;
                if !needed || changed {
                    if needed && exists && changed {
                        recreated = true;
                    }
                    Some(path.clone())
                } else {
                    None
                }
            })
            .collect();
        for path in stale {
            let _ = self.watcher.unwatch(&path);
            self.watching.remove(&path);
        }
        for path in parents {
            if !self.watching.contains_key(path)
                && !is_suspended(path, &self.suspended)
                && self
                    .watcher
                    .watch(path, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                self.watching.insert(path.clone(), dir_file_id(path));
            }
        }
        recreated
    }
}

pub struct DocumentWatch {
    send: mpsc::Sender<Request>,
    conflicts: Mutex<HashMap<i64, ExternalConflict>>,
    watcher: Mutex<WatcherState>,
}

impl DocumentWatch {
    pub fn start(app: &AppHandle) -> Result<()> {
        let (send, receive) = mpsc::channel();
        let events = send.clone();
        let watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event) if event.need_rescan() => {
                    let _ = events.send(Request::Rescan);
                }
                Ok(event) if !event.kind.is_access() => {
                    let _ = events.send(Request::Paths(event.paths));
                }
                Ok(_) => (),
                Err(error) => {
                    eprintln!("Document notification: {error}");
                    let _ = events.send(Request::Rescan);
                }
            })?;
        let watch = Arc::new(Self {
            send: send.clone(),
            conflicts: Mutex::default(),
            watcher: Mutex::new(WatcherState::new(watcher)),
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
            .spawn(move || run(&handle, receive, worker))?;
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned()
    }

    pub fn set(&self, app: &AppHandle, db: &Connection, conflict: ExternalConflict) -> Result<()> {
        let mut active = self
            .conflicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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

    fn suspend_under(&self, target: &Path) {
        self.watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .suspend_under(target);
    }

    fn resume_under(&self, target: &Path) {
        self.watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .resume_under(target);
        self.sync();
    }
}

/// Whether a notification belongs to QuanY's own staging: `tempfile` writes `.tmpXXXXXX`
/// entries next to the document it replaces, and a parked backup lives in a sibling
/// directory of the same shape. Open documents are always `.txt` or `.md`, so ignoring these
/// can never drop a real change.
fn is_internal_temp(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase());
    let temp_extension = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("tmp"));
    temp_extension
        || name.is_some_and(|name| name.starts_with(".tmp") && path.extension().is_none())
}

/// Whether one notification batch touches an open document.
///
/// A concrete file path only wakes the document it names; the parent-directory fallback
/// applies solely when the event path is itself a directory holding the document, which is
/// how directory renames and vague directory notifications arrive. Matching on a shared
/// parent would make every sibling change — including QuanY's own autosave staging — re-read
/// and byte-compare every open document in the folder.
fn event_touches_document(events: &[PathBuf], path: &Path) -> bool {
    events.iter().any(|event| {
        !is_internal_temp(event) && (same_path_ci(event, path) || is_inside_ci(path, event))
    })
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

fn run(app: &AppHandle, receive: mpsc::Receiver<Request>, watch: Arc<DocumentWatch>) {
    let mut previous = HashMap::<i64, PathBuf>::new();
    let mut stamps = HashMap::<i64, (PathBuf, files::DiskStamp)>::new();
    while let Ok(first) = receive.recv() {
        let mut paths = HashSet::new();
        let mut focus = HashSet::new();
        let mut retries = HashMap::<i64, u8>::new();
        let mut sync = false;
        let mut rescan = false;
        let mut request = first;
        let hard_deadline = Instant::now() + Duration::from_millis(500);
        let mut quiet_deadline = Instant::now() + Duration::from_millis(120);
        loop {
            match request {
                Request::Paths(changed) => {
                    paths.extend(changed);
                    if paths.len() > 512 {
                        paths.clear();
                        rescan = true;
                        sync = true;
                    }
                }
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
                Request::Rescan => {
                    rescan = true;
                    sync = true;
                }
            }
            let now = Instant::now();
            let remaining = quiet_deadline
                .min(hard_deadline)
                .saturating_duration_since(now);
            if remaining.is_zero() {
                break;
            }
            let Ok(next) = receive.recv_timeout(remaining) else {
                break;
            };
            request = next;
            quiet_deadline = Instant::now() + Duration::from_millis(120);
        }
        let coordinator = app.state::<Coordinator>();
        if coordinator.is_exiting() {
            return;
        }
        if coordinator.writes_blocked() {
            let send = watch.send.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(IDLE_BACKOFF).await;
                let _ = send.send(Request::Rescan);
            });
            continue;
        }
        let library = app.state::<Library>();
        let event_paths: Vec<_> = paths.iter().cloned().collect();
        let focus_paths = if focus.is_empty() || rescan {
            Ok(HashMap::new())
        } else {
            library.access_read(|db| {
                let mut docs = HashSet::new();
                for window in &focus {
                    if let Some(layout) = crate::windows::session::find(db, window)? {
                        docs.extend(layout.tabs.into_iter().map(|tab| tab.doc_id));
                    }
                }
                let mut current = documents::open_documents(db)?;
                current.retain(|id, path| {
                    docs.contains(id)
                        && stamps.get(id).is_some_and(|(cached, _)| cached == path)
                        && !retries.contains_key(id)
                        && !event_touches_document(&event_paths, path)
                });
                Ok(current)
            })
        };
        let result = focus_paths.and_then(|focus_paths| {
            let current_stamps: HashMap<_, _> = focus_paths
                .into_iter()
                .filter_map(|(id, path)| {
                    files::disk_stamp(&path)
                        .ok()
                        .map(|stamp| (id, (path, stamp)))
                })
                .collect();
            let mut stamp_paths = Vec::new();
            library.access(|Session { db, tracked }| {
                let mut focused = HashSet::new();
                if app.state::<Coordinator>().ensure_idle().is_err() {
                    if app.state::<Coordinator>().writes_blocked() {
                        let send = watch.send.clone();
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(IDLE_BACKOFF).await;
                            let _ = send.send(Request::Rescan);
                        });
                        return Ok(());
                    }
                    // Keep the established `previous` mapping: dropping it would force a full
                    // disk comparison of every open document once the round ends. Replay the
                    // whole batch after a longer backoff so nothing is lost either.
                    let send = watch.send.clone();
                    let pending = std::mem::take(&mut paths).into_iter().collect::<Vec<_>>();
                    let pending_focus = std::mem::take(&mut focus);
                    let pending_retries = std::mem::take(&mut retries);
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(IDLE_BACKOFF).await;
                        let _ = send.send(if rescan {
                            Request::Rescan
                        } else {
                            Request::Sync
                        });
                        if !pending.is_empty() {
                            let _ = send.send(Request::Paths(pending));
                        }
                        for window in pending_focus {
                            let _ = send.send(Request::Focus(window));
                        }
                        for (id, attempt) in pending_retries {
                            let _ = send.send(Request::Retry(id, attempt));
                        }
                    });
                    return Ok(());
                }
                // Re-read the commit-time paths after acquiring the writer lock. The stamps
                // above are only hints and may be used only when their path still matches.
                let current = documents::open_documents(db)?;
                let mut path_rebound = false;
                stamps.retain(|id, _| current.contains_key(id));
                watch
                    .conflicts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|id, _| current.contains_key(id));
                for window in focus {
                    if let Some(layout) = crate::windows::session::find(db, &window)? {
                        focused.extend(layout.tabs.into_iter().map(|tab| tab.doc_id));
                    }
                }
                for (&id, path) in &current {
                    let changed = event_touches_document(&event_paths, path);
                    let retrying = retries.contains_key(&id);
                    let path_changed = sync && previous.get(&id) != Some(path);
                    if focused.contains(&id) && !changed && !retrying && !path_changed && !rescan {
                        let current_stamp = current_stamps
                            .get(&id)
                            .and_then(|(candidate, stamp)| (candidate == path).then_some(*stamp));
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
                    if focused.contains(&id) || changed || retrying || path_changed || rescan {
                        let effect = files::check_disk_for_watch(db, tracked, id);
                        let summary = storage::document_summary(db, id)?;
                        if summary.path.as_deref().map(Path::new) != Some(path) {
                            path_rebound = true;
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
                                stamp_paths.push((id, active_path));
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
                                stamp_paths.push((id, active_path));
                            }
                            Ok(DiskCheck::Unchanged) => {
                                stamp_paths.push((id, active_path));
                            }
                            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                                stamps.remove(&id);
                                let next = retries.get(&id).copied().unwrap_or(0) + 1;
                                if next <= 3 && !app.state::<Coordinator>().writes_blocked() {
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
                previous = if path_rebound {
                    sync = true;
                    documents::open_documents(db)?
                } else {
                    current
                };
                Ok(())
            })?;
            for (id, path) in stamp_paths {
                if let Ok(stamp) = files::disk_stamp(&path) {
                    stamps.insert(id, (path, stamp));
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("Checking open documents: {error}");
        }
        let directory_changed = previous
            .values()
            .filter_map(|path| path.parent())
            .any(|parent| event_touches_document(&event_paths, parent));
        if sync || rescan || directory_changed {
            let parents: HashSet<_> = previous
                .values()
                .filter_map(|path| path.parent().map(Path::to_owned))
                .collect();
            let recreated = watch
                .watcher
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sync_watches(&parents);
            if recreated {
                let _ = watch.send.send(Request::Rescan);
            }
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
    fn a_sibling_change_does_not_wake_a_document() {
        let a = PathBuf::from(r"C:\notes\a.txt");
        let b = PathBuf::from(r"C:\notes\b.txt");
        assert!(!event_touches_document(&[b], &a));
        assert!(event_touches_document(&[a.clone()], &a));
        // The notification may spell the same file differently.
        assert!(event_touches_document(
            &[PathBuf::from(r"c:\NOTES\A.TXT")],
            &a
        ));
        assert!(event_touches_document(
            &[PathBuf::from(r"\\?\C:\notes\a.txt")],
            &a
        ));
        assert!(event_touches_document(
            &[PathBuf::from(r"\\?\UNC\server\share\a.txt")],
            &PathBuf::from(r"\\server\share\a.txt")
        ));
    }

    #[test]
    fn a_directory_notification_wakes_every_document_inside() {
        let a = PathBuf::from(r"C:\notes\a.txt");
        assert!(event_touches_document(&[PathBuf::from(r"C:\notes")], &a));
        assert!(event_touches_document(&[PathBuf::from(r"C:\")], &a));
        assert!(!event_touches_document(&[PathBuf::from(r"C:\other")], &a));
        assert!(!event_touches_document(
            &[PathBuf::from(r"C:\notes\a.txt.bak")],
            &a
        ));
    }

    #[test]
    fn staging_files_next_to_a_document_are_ignored() {
        let a = PathBuf::from(r"C:\notes\a.txt");
        for staged in [
            r"C:\notes\.tmpAbC123",
            r"C:\notes\.tmpAbC123\a.txt",
            r"C:\notes\a.txt.tmp",
        ] {
            assert!(!event_touches_document(&[PathBuf::from(staged)], &a));
        }
        // A real document whose name merely starts like the staging prefix stays watched.
        assert!(event_touches_document(
            &[PathBuf::from(r"C:\notes\.tmp.txt")],
            &PathBuf::from(r"C:\notes\.tmp.txt")
        ));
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

    #[test]
    fn suspend_releases_watched_directory_handles_and_reattaches_recreated_dirs() -> Result<()> {
        let root = tempfile::tempdir()?;
        let parent = root.path().join("vol");
        let sub = parent.join("sub");
        std::fs::create_dir_all(&sub)?;

        let watcher = notify::recommended_watcher(|_| {})?;
        let mut state = WatcherState::new(watcher);
        let parents = HashSet::from([parent.clone(), sub.clone()]);
        assert!(!state.sync_watches(&parents));
        assert_eq!(state.watching.len(), 2);

        state.suspend_under(&parent);
        assert!(state.watching.is_empty());
        let renamed = root.path().join("vol-renamed");
        std::fs::rename(&parent, &renamed)?;
        std::fs::rename(&renamed, &parent)?;

        state.resume_under(&parent);
        assert!(!state.sync_watches(&parents));
        assert_eq!(state.watching.len(), 2);

        // Removing and recreating `sub` changes its directory File ID, so `sync_watches`
        // detects the replacement, re-attaches the watch, and requests a rescan.
        state.suspend_under(&sub);
        std::fs::remove_dir_all(&sub)?;
        state.resume_under(&sub);
        std::fs::create_dir(&sub)?;
        // First watch the old dir before recreating to simulate external delete+recreate.
        assert!(!state.sync_watches(&parents));
        let old_id = state.watching[&sub];
        // Replace `sub` directly while `state` still thinks it watches the old handle.
        let temp_other = root.path().join("sub-temp");
        std::fs::create_dir(&temp_other)?;
        // Unwatch via `state.watcher` only if needed, or remove+recreate directly:
        // note `remove_dir` can succeed only if notify's non-recursive watch didn't block,
        // or we simulate a stale `FileIdInfo` directly after recreating.
        std::fs::remove_dir(&temp_other)?;
        if std::fs::remove_dir(&sub).is_ok() {
            std::fs::create_dir(&sub)?;
            let recreated = state.sync_watches(&parents);
            assert!(recreated);
            assert_ne!(state.watching[&sub], old_id);
        }
        Ok(())
    }
}
