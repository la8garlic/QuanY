pub mod lifecycle;
pub mod session;

use crate::{
    commands, files,
    files::Result,
    folders::WorkspaceWatch,
    language::tr,
    runtime::RuntimeProfile,
    storage::{self, Library, Session},
};
use serde::{Deserialize, Serialize};
use session::{Geometry, WindowKind, WindowSession, WindowTab};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    WebviewWindow, WebviewWindowBuilder,
};

pub const QUICK: &str = "quick";
pub const SETTINGS: &str = "settings";
const HISTORY_LIMIT: usize = 40;

#[derive(Default)]
pub struct WindowManager {
    next_editor: AtomicU64,
    closed: Mutex<Vec<Closed>>,
    ready: Mutex<HashSet<String>>,
    searches: Mutex<HashMap<String, Arc<AtomicU64>>>,
    previews: Mutex<HashMap<String, String>>,
}

enum Closed {
    Tab {
        window_id: String,
        position: usize,
        tab: WindowTab,
    },
    Window(WindowSession),
}

impl WindowManager {
    fn next_id(&self) -> String {
        format!(
            "editor-{}",
            self.next_editor.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    fn record(&self, entry: Closed) {
        let mut closed = self.closed.lock().expect("closed history lock poisoned");
        if closed.len() == HISTORY_LIMIT {
            closed.remove(0);
        }
        closed.push(entry);
    }

    pub fn forget_document(&self, doc_id: i64) {
        let mut closed = self.closed.lock().expect("closed history lock poisoned");
        closed.retain_mut(|entry| match entry {
            Closed::Tab { tab, .. } => tab.doc_id != doc_id,
            Closed::Window(session) => {
                if session.tabs.iter().any(|tab| tab.doc_id == doc_id) {
                    session.remove_tab(doc_id).expect("known closed tab");
                }
                !session.tabs.is_empty() || session.folder.is_some()
            }
        });
    }

    pub fn is_ready(&self, window_id: &str) -> bool {
        self.ready
            .lock()
            .expect("ready window lock poisoned")
            .contains(window_id)
    }

    pub fn search_generation(&self, window_id: &str) -> Arc<AtomicU64> {
        self.searches
            .lock()
            .expect("search generations lock poisoned")
            .entry(window_id.to_owned())
            .or_default()
            .clone()
    }

    pub fn cancel_search(&self, window_id: &str) {
        if let Some(generation) = self
            .searches
            .lock()
            .expect("search generations lock poisoned")
            .get(window_id)
        {
            generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

pub fn is_editor_window(label: &str) -> bool {
    label == QUICK
        || label.strip_prefix("editor-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub fn is_app_window(label: &str) -> bool {
    is_editor_window(label) || label == SETTINGS
}

pub fn require_app_window(window: &WebviewWindow) -> std::result::Result<(), String> {
    if is_app_window(window.label()) {
        Ok(())
    } else {
        Err("This command requires a QuanY application window".to_owned())
    }
}

pub fn require_editor(window: &WebviewWindow) -> std::result::Result<(), String> {
    if is_editor_window(window.label()) {
        Ok(())
    } else {
        Err("This command requires a QuanY editor window".to_owned())
    }
}

pub async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    action: impl FnOnce(&AppHandle) -> Result<T> + Send + 'static,
) -> std::result::Result<T, String> {
    let owned = app.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = send.send(action(&owned).map_err(|error| error.to_string()));
    })
    .map_err(|error| error.to_string())?;
    receive.await.map_err(|error| error.to_string())?
}

fn window_title(profile: &RuntimeProfile, kind: WindowKind) -> String {
    profile.title(match kind {
        WindowKind::Editor => tr("泉涌", "QuanY"),
        WindowKind::Quick => tr("泉涌 · 速记", "QuanY · Quick capture"),
    })
}

fn settings_title() -> &'static str {
    tr("泉涌 · 设置", "QuanY · Settings")
}

pub fn update_titles(app: &AppHandle) -> Result<()> {
    let profile = app.state::<RuntimeProfile>();
    for (id, window) in app.webview_windows() {
        if id == SETTINGS {
            window.set_title(settings_title())?;
        } else if is_editor_window(&id) {
            let kind = if id == QUICK {
                WindowKind::Quick
            } else {
                WindowKind::Editor
            };
            window.set_title(&window_title(&profile, kind))?;
        }
    }
    Ok(())
}

pub fn open_settings(app: &AppHandle, source: &WebviewWindow) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    if let Some(window) = app.get_webview_window(SETTINGS) {
        return focus(&window);
    }

    let monitor = source
        .current_monitor()?
        .ok_or("Application window has no display")?;
    let area = monitor.work_area();
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    let size = LogicalSize::new(760.0, 540.0);
    config.label = SETTINGS.into();
    config.title = settings_title().into();
    config.visible = false;
    config.center = false;
    config.width = size.width;
    config.height = size.height;
    config.min_width = Some(560.0);
    config.min_height = Some(420.0);
    config.drag_drop_enabled = false;
    #[cfg(feature = "custom-protocol")]
    let entry = concat!(env!("QUANY_FRONTEND_ENTRY"), "#settings");
    #[cfg(not(feature = "custom-protocol"))]
    let entry = "index.html#settings";
    config.url = tauri::WebviewUrl::App(entry.into());
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    let show = || -> Result<()> {
        window.set_position(area.position)?;
        window.set_size(size)?;
        let outer = window.outer_size()?;
        window.set_position(PhysicalPosition::new(
            area.position.x + (area.size.width.saturating_sub(outer.width) / 2) as i32,
            area.position.y + (area.size.height.saturating_sub(outer.height) / 2) as i32,
        ))?;
        focus(&window)
    };
    if let Err(error) = show() {
        window.destroy()?;
        return Err(error);
    }
    Ok(())
}

fn construct(app: &AppHandle, layout: &WindowSession) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label.clone_from(&layout.id);
    config.title = window_title(&profile, layout.kind);
    config.visible = false;
    #[cfg(feature = "custom-protocol")]
    {
        config.url = tauri::WebviewUrl::App(env!("QUANY_FRONTEND_ENTRY").into());
    }
    config.always_on_top = layout.pinned;
    if layout.kind == WindowKind::Quick {
        config.width = 416.0;
        config.height = 300.0;
        config.min_width = Some(280.0);
        config.min_height = Some(180.0);
        config.center = false;
    }
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .data_directory(profile.webview_dir.clone())
        .build()?;
    if let Err(error) = position_window(app, &window, layout) {
        window.destroy()?;
        return Err(error);
    }
    Ok(window)
}

fn position_window(app: &AppHandle, window: &WebviewWindow, layout: &WindowSession) -> Result<()> {
    let cursor = winsafe::GetCursorPos()?;
    let location = layout
        .geometry
        .as_ref()
        .map_or((cursor.x, cursor.y), |g| (g.x, g.y));
    let monitor = app
        .monitor_from_point(f64::from(location.0), f64::from(location.1))?
        .or(app.monitor_from_point(f64::from(cursor.x), f64::from(cursor.y))?)
        .or(app.primary_monitor()?)
        .ok_or("No available display")?;
    let area = monitor.work_area();
    if let Some(geometry) = &layout.geometry {
        let width = geometry.width.min(area.size.width);
        let height = geometry.height.min(area.size.height);
        let x = geometry.x.clamp(
            area.position.x,
            area.position.x + (area.size.width - width) as i32,
        );
        let y = geometry.y.clamp(
            area.position.y,
            area.position.y + (area.size.height - height) as i32,
        );
        window.set_size(PhysicalSize::new(width, height))?;
        window.set_position(PhysicalPosition::new(x, y))?;
        if geometry.maximized {
            window.maximize()?;
        }
    } else if layout.kind == WindowKind::Quick {
        let size = window.outer_size()?;
        let pad = (12.0 * monitor.scale_factor()) as u32;
        window.set_position(PhysicalPosition::new(
            area.position.x + area.size.width.saturating_sub(size.width + pad) as i32,
            area.position.y + area.size.height.saturating_sub(size.height + pad) as i32,
        ))?;
    }
    Ok(())
}

fn focus(window: &WebviewWindow) -> Result<()> {
    window.unminimize()?;
    window.show()?;
    window.set_focus()?;
    Ok(())
}

fn live(app: &AppHandle, id: &str) -> Result<WebviewWindow> {
    app.get_webview_window(id)
        .ok_or_else(|| format!("Window {id} has closed").into())
}

fn acquire_watch(app: &AppHandle, layout: &WindowSession) {
    if let Some(folder) = &layout.folder {
        app.state::<WorkspaceWatch>().acquire(folder);
    }
}

fn destroy(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    let window = live(app, &layout.id)?;
    clear_preview(app, &layout.id, None)?;
    window.destroy()?;
    unregister(app, layout);
    app.emit("windows-changed", ())?;
    Ok(())
}

fn unregister(app: &AppHandle, layout: &WindowSession) {
    let manager = app.state::<WindowManager>();
    manager
        .previews
        .lock()
        .expect("tab previews lock poisoned")
        .retain(|_, target| target != &layout.id);
    manager
        .ready
        .lock()
        .expect("ready window lock poisoned")
        .remove(&layout.id);
    if let Some(generation) = manager
        .searches
        .lock()
        .expect("search generations lock poisoned")
        .remove(&layout.id)
    {
        generation.fetch_add(1, Ordering::AcqRel);
    }
    if let Some(folder) = &layout.folder {
        app.state::<WorkspaceWatch>().release(folder);
    }
}

fn commit_window(
    app: &AppHandle,
    tx: rusqlite::Transaction<'_>,
    layout: &WindowSession,
) -> Result<WebviewWindow> {
    let window = construct(app, layout)?;
    if let Err(error) = tx.commit() {
        window.destroy()?;
        return Err(error.into());
    }
    acquire_watch(app, layout);
    app.emit("windows-changed", ())?;
    Ok(window)
}

pub fn restore(app: &AppHandle, visible: bool) -> Result<()> {
    let manager = app.state::<WindowManager>();
    app.state::<Library>().access(|Session { db, tracked }| {
        let sessions = session::list(db)?;
        let restore: bool = storage::pref(db, "restore_session")?;
        let max = sessions
            .iter()
            .filter_map(|layout| layout.id.strip_prefix("editor-")?.parse().ok())
            .max()
            .unwrap_or(0);
        manager.next_editor.store(max, Ordering::Relaxed);
        if !restore {
            let tx = db.transaction()?;
            tx.execute("DELETE FROM windows WHERE kind='editor'", [])?;
            if storage::pref::<bool>(&tx, "silent_empty_draft")? {
                for layout in sessions
                    .iter()
                    .filter(|layout| layout.kind == WindowKind::Editor)
                {
                    for tab in &layout.tabs {
                        storage::delete_empty_scratch(&tx, tab.doc_id)?;
                    }
                }
            }
            tx.commit()?;
            new_editor(app, db, None, None, visible)?;
            return Ok(());
        }
        for layout in sessions
            .iter()
            .filter(|layout| layout.kind == WindowKind::Editor)
        {
            for tab in &layout.tabs {
                tracked.track(db, tab.doc_id)?;
            }
            let window = construct(app, layout)?;
            acquire_watch(app, layout);
            if visible {
                window.show()?;
            }
        }
        if sessions
            .iter()
            .any(|layout| layout.kind == WindowKind::Editor)
        {
            if visible {
                let id = sessions
                    .iter()
                    .rev()
                    .find(|layout| layout.kind == WindowKind::Editor)
                    .expect("restored editor")
                    .id
                    .as_str();
                focus(&live(app, id)?)?;
            }
        } else {
            new_editor(app, db, None, None, visible)?;
        }
        Ok(())
    })
}

fn new_editor(
    app: &AppHandle,
    db: &mut rusqlite::Connection,
    folder: Option<PathBuf>,
    tab: Option<WindowTab>,
    visible: bool,
) -> Result<WindowSession> {
    let tx = db.transaction()?;
    let mut layout = WindowSession::new(app.state::<WindowManager>().next_id(), WindowKind::Editor);
    layout.folder = folder;
    if let Some(tab) = tab {
        layout.insert_tab(tab, 0);
    } else {
        layout.add_scratch(&tx)?;
    }
    session::save(&tx, &layout)?;
    let window = commit_window(app, tx, &layout)?;
    if visible {
        focus(&window)?;
    }
    Ok(layout)
}

pub fn open_new_editor(
    app: &AppHandle,
    folder: Option<PathBuf>,
    tab: Option<WindowTab>,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>()
        .access(|Session { db, .. }| new_editor(app, db, folder, tab, true))
}

pub fn focus_document(app: &AppHandle, id: &str, doc_id: i64) -> Result<()> {
    let window = live(app, id)?;
    update_layout(app, id, |_, layout| {
        layout.tab_position(doc_id)?;
        layout.active_doc = Some(doc_id);
        Ok(())
    })?;
    focus(&window)
}

fn recent_main(
    db: &rusqlite::Connection,
    is_live: impl Fn(&str) -> bool,
) -> Result<Option<WindowSession>> {
    Ok(session::list(db)?
        .into_iter()
        .rev()
        .find(|layout| layout.kind == WindowKind::Editor && is_live(&layout.id)))
}

pub fn summon_main(app: &AppHandle) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        if let Some(layout) = recent_main(db, |id| app.get_webview_window(id).is_some())? {
            focus(&live(app, &layout.id)?)?;
        } else {
            new_editor(app, db, None, None, true)?;
        }
        Ok(())
    })
}

pub fn summon_quick(app: &AppHandle) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    if let Some(window) = app.get_webview_window(QUICK) {
        return focus(&window);
    }
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = match session::find(&tx, QUICK)? {
            Some(layout) => layout,
            None => {
                let mut layout = WindowSession::new(QUICK.into(), WindowKind::Quick);
                layout.geometry = storage::pref(&tx, "quick_geometry")?;
                layout
            }
        };
        for tab in &layout.tabs {
            tracked.track(&tx, tab.doc_id)?;
        }
        if layout.tabs.is_empty() {
            layout.add_scratch(&tx)?;
        }
        session::save(&tx, &layout)?;
        focus(&commit_window(app, tx, &layout)?)
    })
}

pub async fn open_paths(
    app: &AppHandle,
    paths: Vec<PathBuf>,
) -> std::result::Result<Vec<String>, String> {
    let mut opened = Vec::with_capacity(paths.len());
    for path in paths {
        let (folder, doc_id) =
            commands::with_library(app.clone(), move |app, library, Session { db, tracked }| {
                app.state::<lifecycle::Coordinator>().ensure_idle()?;
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    commands::emit_reload(app, library, db, &file)?;
                    Ok((None, Some(file.id)))
                }
            })
            .await?;
        let id = on_main(app, move |app| {
            app.state::<lifecycle::Coordinator>().ensure_idle()?;
            app.state::<Library>().access(|Session { db, .. }| {
                let layouts = session::list(db)?;
                let id = if let Some(id) = session::route(&layouts, folder.as_deref()) {
                    let window = live(app, id)?;
                    if let Some(doc_id) = doc_id {
                        attach_document(app, db, id, doc_id, false)?;
                    }
                    focus(&window)?;
                    session::raise(db, id)?;
                    id.to_owned()
                } else {
                    new_editor(
                        app,
                        db,
                        folder,
                        doc_id.map(|doc_id| WindowTab {
                            doc_id,
                            read_only: false,
                        }),
                        true,
                    )?
                    .id
                };
                Ok(id)
            })
        })
        .await?;
        opened.push(id);
    }
    Ok(opened)
}

pub fn emit_session(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    app.emit_to(
        EventTarget::webview_window(&layout.id),
        "window-session-changed",
        layout,
    )?;
    app.emit("windows-changed", ())?;
    Ok(())
}

pub fn update_layout(
    app: &AppHandle,
    id: &str,
    edit: impl FnOnce(&rusqlite::Connection, &mut WindowSession) -> Result<()>,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        edit(&tx, &mut layout)?;
        session::save(&tx, &layout)?;
        tx.commit()?;
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

pub fn attach_document(
    app: &AppHandle,
    db: &mut rusqlite::Connection,
    id: &str,
    doc_id: i64,
    read_only: bool,
) -> Result<WindowSession> {
    let tx = db.transaction()?;
    let mut layout = session::require(&tx, id)?;
    layout.insert_tab(WindowTab { doc_id, read_only }, layout.tabs.len());
    session::save(&tx, &layout)?;
    tx.commit()?;
    emit_session(app, &layout)?;
    Ok(layout)
}

pub fn bind_folder(app: &AppHandle, id: &str, folder: Option<PathBuf>) -> Result<WindowSession> {
    if id == QUICK {
        return Err("Quick capture is a single-file window".into());
    }
    let folder = folder.map(dunce::canonicalize).transpose()?;
    if folder.as_ref().is_some_and(|path| !path.is_dir()) {
        return Err("Workspace path must be a directory".into());
    }
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        let previous = std::mem::replace(&mut layout.folder, folder);
        session::save(&tx, &layout)?;
        tx.commit()?;
        if previous != layout.folder {
            app.state::<WindowManager>().cancel_search(id);
            let watches = app.state::<WorkspaceWatch>();
            acquire_watch(app, &layout);
            if let Some(previous) = previous {
                watches.release(&previous);
            }
        }
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

pub fn ready(app: &AppHandle, id: &str) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let layout = app
        .state::<Library>()
        .access(|Session { db, .. }| Ok(session::require(db, id)?))?;
    app.state::<WindowManager>()
        .ready
        .lock()
        .expect("ready window lock poisoned")
        .insert(id.to_owned());
    Ok(layout)
}

fn capture_geometry(app: &AppHandle, layout: &mut WindowSession) -> Result<()> {
    let window = live(app, &layout.id)?;
    let maximized = window.is_maximized()?;
    let (position, size) = if maximized || window.is_minimized()? {
        // WINDOWPLACEMENT reports the normal rectangle in work-area coordinates.
        let raw = window.hwnd()?.0 as usize;
        let mut placement = None;
        winsafe::EnumWindows(|candidate| {
            if candidate.ptr() as usize == raw {
                let mut normal = winsafe::WINDOWPLACEMENT::default();
                placement = Some(
                    candidate
                        .GetWindowPlacement(&mut normal)
                        .map(|()| normal.rcNormalPosition),
                );
            }
            true
        })?;
        let normal = placement.ok_or("Native editor window missing during geometry capture")??;
        let monitor = window
            .current_monitor()?
            .ok_or("Editor window has no display")?;
        let dx = monitor.work_area().position.x - monitor.position().x;
        let dy = monitor.work_area().position.y - monitor.position().y;
        let x = normal.left + dx;
        let y = normal.top + dy;
        (
            PhysicalPosition::new(x, y),
            PhysicalSize::new(
                (normal.right - normal.left) as u32,
                (normal.bottom - normal.top) as u32,
            ),
        )
    } else {
        (window.outer_position()?, window.inner_size()?)
    };
    layout.geometry = Some(Geometry {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized,
    });
    layout.pinned = window.is_always_on_top()?;
    Ok(())
}

fn remember_quick(db: &rusqlite::Connection, layout: &WindowSession) -> Result<()> {
    if layout.kind == WindowKind::Quick {
        storage::set_pref(db, "quick_geometry", &layout.geometry)?;
    }
    Ok(())
}

pub fn save_layouts(app: &AppHandle) -> Result<()> {
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        for mut layout in session::list(&tx)? {
            if app.get_webview_window(&layout.id).is_some() {
                capture_geometry(app, &mut layout)?;
                session::save(&tx, &layout)?;
            }
        }
        tx.commit()?;
        Ok(())
    })
}

pub fn close_tab(app: &AppHandle, id: &str, doc_id: i64) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        let (position, tab) = layout.remove_tab(doc_id)?;
        session::save(&tx, &layout)?;
        let empty = storage::pref::<bool>(&tx, "silent_empty_draft")?
            && storage::delete_empty_scratch(&tx, doc_id)?;
        tx.commit()?;
        if session::recipients(db, doc_id)?.is_empty() {
            tracked.untrack(doc_id);
        }
        if empty {
            app.state::<Library>().forget_version(doc_id);
            app.state::<WindowManager>().forget_document(doc_id);
        } else {
            app.state::<WindowManager>().record(Closed::Tab {
                window_id: id.to_owned(),
                position,
                tab,
            });
        }
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

pub fn close_window(app: &AppHandle, id: &str) -> Result<()> {
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        capture_geometry(app, &mut layout)?;
        remember_quick(&tx, &layout)?;
        session::erase(&tx, id)?;
        let mut remove = Vec::new();
        if storage::pref::<bool>(&tx, "silent_empty_draft")? {
            for tab in &layout.tabs {
                if storage::delete_empty_scratch(&tx, tab.doc_id)? {
                    remove.push(tab.doc_id);
                }
            }
        }
        tx.commit()?;
        destroy(app, &layout)?;
        for doc_id in remove {
            app.state::<Library>().forget_version(doc_id);
            app.state::<WindowManager>().forget_document(doc_id);
            layout.remove_tab(doc_id)?;
        }
        for tab in &layout.tabs {
            if session::recipients(db, tab.doc_id)?.is_empty() {
                tracked.untrack(tab.doc_id);
            }
        }
        if !layout.tabs.is_empty() || layout.folder.is_some() {
            app.state::<WindowManager>().record(Closed::Window(layout));
        }
        Ok(())
    })
}

pub fn reopen_last_closed(app: &AppHandle, into: &str) -> Result<Option<WindowSession>> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let manager = app.state::<WindowManager>();
    let entry = manager
        .closed
        .lock()
        .expect("closed history lock poisoned")
        .pop();
    let Some(entry) = entry else { return Ok(None) };
    let result = app.state::<Library>().access(|Session { db, tracked }| {
        let layout = match &entry {
            Closed::Tab {
                window_id,
                position,
                tab,
            } => {
                let id = if app.get_webview_window(window_id).is_some() {
                    window_id
                } else {
                    into
                };
                let tx = db.transaction()?;
                let mut layout = session::require(&tx, id)?;
                tracked.track(&tx, tab.doc_id)?;
                layout.insert_tab(tab.clone(), *position);
                session::save(&tx, &layout)?;
                tx.commit()?;
                emit_session(app, &layout)?;
                focus(&live(app, id)?)?;
                layout
            }
            Closed::Window(closed) => {
                let mut layout = closed.clone();
                let tx = db.transaction()?;
                for tab in &layout.tabs {
                    tracked.track(&tx, tab.doc_id)?;
                }
                if let Some(window) = app.get_webview_window(&layout.id) {
                    // A new quick window may have been summoned since the old one closed.
                    let mut current = session::require(&tx, &layout.id)?;
                    session::merge_tabs(&mut current, &layout);
                    current.active_doc = layout.active_doc.or(current.active_doc);
                    session::save(&tx, &current)?;
                    tx.commit()?;
                    emit_session(app, &current)?;
                    focus(&window)?;
                    layout = current;
                } else {
                    session::save(&tx, &layout)?;
                    focus(&commit_window(app, tx, &layout)?)?;
                }
                layout
            }
        };
        Ok(Some(layout))
    });
    if result.is_err() {
        manager.record(entry);
    }
    result
}

pub fn set_pinned(app: &AppHandle, id: &str, pinned: bool) -> Result<WindowSession> {
    let window = live(app, id)?;
    update_layout(app, id, |_, layout| {
        window.set_always_on_top(pinned)?;
        layout.pinned = pinned;
        Ok(())
    })
}

pub fn detach_tab(
    app: &AppHandle,
    source_id: &str,
    doc_id: i64,
    x: i32,
    y: i32,
    inherit_folder: bool,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut source = session::require(&tx, source_id)?;
        capture_geometry(app, &mut source)?;
        let mut target =
            WindowSession::new(app.state::<WindowManager>().next_id(), WindowKind::Editor);
        if inherit_folder {
            target.folder.clone_from(&source.folder);
        }
        target.geometry = source.geometry.as_ref().map(|g| Geometry {
            x,
            y,
            maximized: false,
            ..g.clone()
        });
        let close_source = session::move_tab(&tx, &mut source, &mut target, doc_id, 0)?;
        if close_source {
            remember_quick(&tx, &source)?;
        }
        let window = commit_window(app, tx, &target)?;
        finish_transfer(app, &source, &target, &window, close_source)?;
        Ok(target)
    })
}

fn finish_transfer(
    app: &AppHandle,
    source: &WindowSession,
    target: &WindowSession,
    window: &WebviewWindow,
    close_source: bool,
) -> Result<()> {
    if close_source {
        destroy(app, source)?;
    } else {
        emit_session(app, source)?;
    }
    clear_preview(app, &source.id, None)?;
    emit_session(app, target)?;
    focus(window)
}

fn move_tab_between_windows(
    app: &AppHandle,
    db: &rusqlite::Connection,
    source: &mut WindowSession,
    target: &mut WindowSession,
    doc_id: i64,
    position: usize,
) -> Result<bool> {
    if source.tabs.len() == 1 && source.kind == WindowKind::Quick {
        capture_geometry(app, source)?;
        remember_quick(db, source)?;
    }
    session::move_tab(db, source, target, doc_id, position)
}

pub fn transfer_tab(
    app: &AppHandle,
    source_id: &str,
    target_id: &str,
    doc_id: i64,
    position: usize,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    if source_id == target_id {
        return Err("Source and target windows must differ".into());
    }
    let window = live(app, target_id)?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut source = session::require(&tx, source_id)?;
        let mut target = session::require(&tx, target_id)?;
        let close_source =
            move_tab_between_windows(app, &tx, &mut source, &mut target, doc_id, position)?;
        tx.commit()?;
        finish_transfer(app, &source, &target, &window, close_source)?;
        Ok(target)
    })
}

fn promote_quick_tab(app: &AppHandle, doc_id: i64) -> Result<()> {
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut source = session::require(&tx, QUICK)?;
        let existing = recent_main(&tx, |id| app.get_webview_window(id).is_some())?;
        let create = existing.is_none();
        let mut target = existing.unwrap_or_else(|| {
            WindowSession::new(app.state::<WindowManager>().next_id(), WindowKind::Editor)
        });
        let position = target.tabs.len();
        let close_source =
            move_tab_between_windows(app, &tx, &mut source, &mut target, doc_id, position)?;
        let window = if create {
            commit_window(app, tx, &target)?
        } else {
            let window = live(app, &target.id)?;
            tx.commit()?;
            window
        };
        finish_transfer(app, &source, &target, &window, close_source)
    })
}

pub fn merge_all_windows(app: &AppHandle, target_id: &str) -> Result<WindowSession> {
    let window = live(app, target_id)?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut target = session::require(&tx, target_id)?;
        let others: Vec<_> = session::list(&tx)?
            .into_iter()
            .filter(|layout| layout.kind == WindowKind::Editor && layout.id != target_id)
            .collect();
        for source in &others {
            session::merge_tabs(&mut target, source);
            session::erase(&tx, &source.id)?;
        }
        session::save(&tx, &target)?;
        tx.commit()?;
        for source in &others {
            destroy(app, source)?;
        }
        emit_session(app, &target)?;
        focus(&window)?;
        Ok(target)
    })
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TabDropTarget {
    MergeInto { window_id: String },
    DetachAt { x: i32, y: i32 },
}

#[derive(Clone, Deserialize, Serialize)]
struct TabMergePreview<'a> {
    source_window: &'a str,
    active: bool,
}

fn tab_drop_height(ui_scale: storage::UiScale, dpi_scale: f64, viewport: LogicalSize<f64>) -> i32 {
    // Small viewports cap the titlebar at 1×. Keep the standard hit band there,
    // including the invisible resize border around the client area.
    let factor = if viewport.width <= 380.0 || viewport.height <= 280.0 {
        1.0
    } else {
        ui_scale.factor()
    };
    (56.0 * factor * dpi_scale).round() as i32
}

pub fn probe_tab_drop(app: &AppHandle, source_id: &str) -> Result<TabDropTarget> {
    live(app, source_id)?;
    let point = winsafe::GetCursorPos()?;
    let ui_scale = app
        .state::<Library>()
        .access(|Session { db, .. }| storage::pref(db, "ui_scale"))?;
    let mut hits = HashMap::new();
    for (id, window) in app.webview_windows() {
        if !is_editor_window(&id)
            || id == source_id
            || !window.is_visible()?
            || window.is_minimized()?
        {
            continue;
        }
        let position = window.outer_position()?;
        let size = window.outer_size()?;
        let dpi = window.scale_factor()?;
        let bar = tab_drop_height(ui_scale, dpi, window.inner_size()?.to_logical(dpi));
        if point.x >= position.x
            && point.x < position.x + size.width as i32
            && point.y >= position.y
            && point.y < position.y + bar
        {
            hits.insert(window.hwnd()?.0 as usize, id);
        }
    }
    let mut target = None;
    if !hits.is_empty() {
        winsafe::EnumWindows(|candidate| {
            if target.is_none() {
                target = hits.remove(&(candidate.ptr() as usize));
            }
            true
        })?;
    }
    clear_preview(app, source_id, target.as_deref())?;
    Ok(match target {
        Some(window_id) => TabDropTarget::MergeInto { window_id },
        None => TabDropTarget::DetachAt {
            x: point.x,
            y: point.y,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::UiScale;

    #[test]
    fn main_window_routing_uses_recent_live_editors_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            for (id, kind) in [
                ("editor-1", WindowKind::Editor),
                ("editor-2", WindowKind::Editor),
                (QUICK, WindowKind::Quick),
            ] {
                session::save(db, &WindowSession::new(id.into(), kind))?;
            }
            session::raise(db, "editor-1")?;
            session::raise(db, QUICK)?;
            assert_eq!(
                recent_main(db, |_| true)?.map(|layout| layout.id),
                Some("editor-1".into())
            );
            assert_eq!(
                recent_main(db, |id| id != "editor-1")?.map(|layout| layout.id),
                Some("editor-2".into())
            );
            assert!(recent_main(db, |id| id == QUICK)?.is_none());
            Ok(())
        })
    }

    #[test]
    fn tab_drop_height_scales_with_interface_size_and_window_dpi() {
        let regular = LogicalSize::new(540.0, 420.0);
        assert_eq!(tab_drop_height(UiScale::Compact, 1.0, regular), 50);
        assert_eq!(tab_drop_height(UiScale::Standard, 1.0, regular), 56);
        assert_eq!(tab_drop_height(UiScale::Comfortable, 1.0, regular), 64);
        assert_eq!(tab_drop_height(UiScale::Large, 1.0, regular), 73);
        assert_eq!(tab_drop_height(UiScale::Large, 1.5, regular), 109);
        assert_eq!(
            tab_drop_height(UiScale::Large, 1.5, LogicalSize::new(280.0, 180.0)),
            84
        );
        assert_eq!(
            tab_drop_height(UiScale::Compact, 1.0, LogicalSize::new(416.0, 280.0)),
            56
        );
    }

    #[test]
    fn settings_has_app_access_without_editor_access() {
        for label in ["editor-1", "editor-42", QUICK] {
            assert!(is_app_window(label));
            assert!(is_editor_window(label));
        }
        assert!(is_app_window(SETTINGS));
        assert!(!is_editor_window(SETTINGS));
        for label in ["other", "editor-", "editor-test", "settings-2"] {
            assert!(!is_app_window(label));
            assert!(!is_editor_window(label));
        }
    }
}

pub fn clear_preview(app: &AppHandle, source: &str, target: Option<&str>) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut previews = manager.previews.lock().expect("tab previews lock poisoned");
    if previews.get(source).map(String::as_str) == target {
        return Ok(());
    }
    if let Some(old) = previews.remove(source) {
        app.emit_to(
            EventTarget::webview_window(old),
            "tab-merge-preview",
            TabMergePreview {
                source_window: source,
                active: false,
            },
        )?;
    }
    if let Some(target) = target {
        previews.insert(source.to_owned(), target.to_owned());
        app.emit_to(
            EventTarget::webview_window(target),
            "tab-merge-preview",
            TabMergePreview {
                source_window: source,
                active: true,
            },
        )?;
    }
    Ok(())
}
