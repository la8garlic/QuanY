//! 文件夹视图只枚举文件名。点击文件或选择稿件操作时才读取 TXT。
use crate::{
    commands::query,
    files,
    language::tr,
    storage::{self, Desk, Library},
};
use notify::{event::ModifyKind, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, State, Window};
use tokio::sync::watch;

#[derive(Default)]
pub struct WorkspaceWatch(Mutex<Option<Subscription>>);

struct Subscription {
    root: String,
    changes: watch::Sender<u64>,
    native: Option<RecommendedWatcher>,
    reconnect: Arc<AtomicBool>,
}

impl Subscription {
    fn connect(&mut self) -> notify::Result<()> {
        let changes = self.changes.clone();
        let reconnect = self.reconnect.clone();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                let changed = match result {
                    Ok(event) => {
                        event.need_rescan()
                            || matches!(
                                event.kind,
                                EventKind::Create(_)
                                    | EventKind::Remove(_)
                                    | EventKind::Modify(ModifyKind::Name(_))
                                    | EventKind::Any
                                    | EventKind::Other
                            )
                    }
                    Err(_) => {
                        reconnect.store(true, Ordering::Release);
                        true
                    }
                };
                // 只记录目录结构变化。批量复制无需为每条通知排队或唤醒 WebView。
                if changed {
                    changes.send_modify(|revision| *revision += 1);
                }
            })?;
        watcher.watch(Path::new(&self.root), RecursiveMode::Recursive)?;
        self.native = Some(watcher);
        self.changes.send_modify(|revision| *revision += 1);
        Ok(())
    }
}

impl WorkspaceWatch {
    fn retain(&self, root: Option<&str>) {
        let mut active = self.0.lock().expect("工作区监听锁损坏");
        if active.as_ref().map(|w| w.root.as_str()) != root {
            active.take();
        }
    }
}

#[tauri::command]
pub async fn wait_workspace_change(
    app: AppHandle,
    folder: String,
    after: Option<u64>,
) -> Result<Option<u64>, String> {
    // 建立网络盘监听可能阻塞，既不占用异步线程，也不在 SQLite 锁内等待。
    let subscription = tauri::async_runtime::spawn_blocking(move || {
        let monitor = app.state::<WorkspaceWatch>();
        let mut active = monitor.0.lock().expect("工作区监听锁损坏");
        if query(&app.state::<Library>(), |db| Ok(root(db)?))?.as_ref() != Some(&folder) {
            return Ok::<_, String>(None);
        }
        if !active.as_ref().is_some_and(|w| w.root == folder) {
            *active = Some(Subscription {
                root: folder,
                changes: watch::channel(0).0,
                native: None,
                reconnect: Arc::default(),
            });
        }
        let watch = active.as_mut().expect("已建立工作区订阅");
        if watch.reconnect.swap(false, Ordering::AcqRel) {
            watch.native.take();
        }
        if watch.native.is_none() {
            if let Err(error) = watch.connect() {
                eprintln!(
                    "Workspace notifications unavailable for {}: {error}",
                    watch.root
                );
            }
        }
        let interval = Duration::from_secs(if watch.native.is_some() { 60 } else { 3 });
        Ok(Some((
            watch.changes.subscribe(),
            interval,
            watch.reconnect.clone(),
        )))
    })
    .await
    .expect("工作区监听线程异常退出")?;
    let Some((mut changes, interval, reconnect)) = subscription else {
        return Ok(None);
    };
    let revision = *changes.borrow_and_update();
    if after == Some(revision) {
        match tokio::time::timeout(interval, changes.changed()).await {
            Ok(Err(_)) => return Ok(None),
            Ok(Ok(())) => (),
            // 部分共享盘会漏报，根目录也可能被移除再建；定期校准列表并重新挂接。
            Err(_) => {
                reconnect.store(true, Ordering::Release);
                return Ok(Some(revision));
            }
        }
    }
    if after.is_some() {
        tokio::time::sleep(Duration::from_millis(160)).await;
    }
    let revision = *changes.borrow();
    Ok(Some(revision))
}

#[derive(Serialize)]
pub struct Folder {
    root: String,
    files: Vec<String>,
    errors: Vec<String>,
}

fn root(db: &Connection) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT path FROM workspace_folder WHERE slot=1", [], |r| {
        r.get(0)
    })
    .optional()
}

fn is_txt(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

fn scan(root: String, hidden: HashSet<String>) -> Folder {
    let mut folder = Folder {
        root,
        files: Vec::new(),
        errors: Vec::new(),
    };
    let mut pending = vec![PathBuf::from(&folder.root)];
    while let Some(dir) = pending.pop() {
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(e) => {
                folder.errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        for child in children {
            let entry = match child {
                Ok(entry) => entry,
                Err(e) => {
                    folder.errors.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let path = entry.path();
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    folder.errors.push(format!("{}: {e}", path.display()));
                    continue;
                }
            };
            // 跳过目录联接与符号链接，避免沿链接离开工作区或重复遍历。
            if meta.is_dir() && meta.file_attributes() & 0x400 == 0 {
                pending.push(path);
            } else if meta.is_file()
                && is_txt(&path)
                && !hidden.contains(&path.to_string_lossy().to_ascii_lowercase())
            {
                let relative = path
                    .strip_prefix(&folder.root)
                    .expect("child of workspace root");
                folder.files.push(relative.to_string_lossy().into_owned());
            }
        }
    }
    folder
}

#[tauri::command]
pub async fn read_workspace(state: State<'_, Library>) -> Result<Option<Folder>, String> {
    let listing = query(&state, |db| {
        let Some(root) = root(db)? else {
            return Ok(None);
        };
        let mut stmt = db.prepare("SELECT path FROM links JOIN hidden_notes USING(note)")?;
        let hidden = stmt
            .query_map([], |r| Ok(r.get::<_, String>(0)?.to_ascii_lowercase()))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(Some((root, hidden)))
    })?;
    // 扫描慢盘时不持有数据库锁，自动保存仍可继续。
    match listing {
        Some((root, hidden)) => Ok(Some(
            tauri::async_runtime::spawn_blocking(move || scan(root, hidden))
                .await
                .expect("workspace scan panicked"),
        )),
        None => Ok(None),
    }
}

#[tauri::command]
pub async fn choose_workspace(
    window: Window,
    state: State<'_, Library>,
    monitor: State<'_, WorkspaceWatch>,
) -> Result<Option<Folder>, String> {
    let initial = query(&state, |db| {
        Ok(match root(db)? {
            Some(p) => p,
            None => files::folder(db)?,
        })
    })?;
    let selected = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_directory(initial)
        .set_title(tr("打开文件夹", "Open folder"))
        .pick_folder()
        .await;
    let Some(dir) = selected else { return Ok(None) };
    query(&state, |db| {
        db.execute("INSERT INTO workspace_folder VALUES(1,?1) ON CONFLICT(slot) DO UPDATE SET path=excluded.path",
            [dir.path().to_string_lossy().as_ref()])?;
        Ok(())
    })?;
    monitor.retain(Some(dir.path().to_string_lossy().as_ref()));
    read_workspace(state).await
}

#[tauri::command]
pub async fn close_workspace(
    state: State<'_, Library>,
    monitor: State<'_, WorkspaceWatch>,
) -> Result<(), String> {
    query(&state, |db| {
        db.execute("DELETE FROM workspace_folder WHERE slot=1", [])?;
        Ok(())
    })?;
    monitor.retain(None);
    Ok(())
}

#[derive(Deserialize)]
pub struct FolderFile {
    root: String,
    relative: PathBuf,
}

impl FolderFile {
    fn locate(&self, db: &Connection) -> files::Result<(PathBuf, Option<i64>)> {
        if root(db)?.as_deref() != Some(&self.root)
            || !is_txt(&self.relative)
            || !self
                .relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(tr(
                "文件不属于当前工作区。",
                "The file is outside the current workspace.",
            )
            .into());
        }
        let path = Path::new(&self.root).join(&self.relative);
        let id = db
            .query_row(
                "SELECT note FROM links WHERE path=?1",
                [path.to_string_lossy().as_ref()],
                |r| r.get(0),
            )
            .optional()?;
        // 目录枚举后，路径可能变为联接；重新解析后再交给普通 TXT 打开流程。
        match fs::canonicalize(&path) {
            Ok(real) if !real.starts_with(fs::canonicalize(&self.root)?) => {
                return Err(tr(
                    "文件位于工作区之外。",
                    "The file resolves outside the workspace.",
                )
                .into())
            }
            Err(e) if id.is_none() || e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e.into())
            }
            _ => {}
        }
        Ok((path, id))
    }
}

#[tauri::command]
pub async fn open_workspace_file(
    file: FolderFile,
    state: State<'_, Library>,
) -> Result<Desk, String> {
    state
        .with_files(move |db, active| {
            active.before_open(db)?;
            let (path, id) = file.locate(db)?;
            let notice = match id {
                Some(id) => {
                    let notice = files::refresh(db, id)?;
                    db.execute("DELETE FROM hidden_notes WHERE note=?1", [id])?;
                    db.execute("UPDATE desk SET note=?1 WHERE slot=1", [id])?;
                    notice
                }
                None => {
                    files::import(db, active, &path, true)?;
                    None
                }
            };
            let mut desk = storage::desk(db)?;
            desk.note.notice = notice;
            Ok(desk)
        })
        .await
}

#[tauri::command]
pub async fn workspace_file_id(file: FolderFile, state: State<'_, Library>) -> Result<i64, String> {
    state
        .with_files(move |db, active| {
            active.before_open(db)?;
            let (path, id) = file.locate(db)?;
            match id {
                Some(id) => Ok(id),
                None => files::import(db, active, &path, false),
            }
        })
        .await
}
