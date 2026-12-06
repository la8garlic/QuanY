pub mod lifecycle;
pub mod session;

use crate::{
    commands, files,
    files::Result,
    folders::WorkspaceWatch,
    language::tr,
    runtime::{RuntimeCapabilities, RuntimeProfile},
    storage::{self, Library, Session},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session::{Geometry, WindowKind, WindowSession, WindowTab};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    WebviewWindow, WebviewWindowBuilder,
};

pub const QUICK: &str = "quick";
pub const SETTINGS: &str = "settings";
/// How long after a main editor closes the next one still counts as the same burst.
pub const BURST_WINDOW: Duration = Duration::from_secs(8);
/// Quiet period before a moved or resized window is written back to the library.
const GEOMETRY_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct WindowManager {
    next_editor: AtomicU64,
    ready: Mutex<HashSet<String>>,
    visible: Mutex<HashSet<String>>,
    first_frames: Mutex<HashMap<String, FirstFrame>>,
    jumps: Mutex<HashMap<String, DocumentJump>>,
    next_show: AtomicU64,
    quick_parked: AtomicBool,
    searches: Mutex<HashMap<String, Arc<AtomicU64>>>,
    previews: Mutex<HashMap<String, String>>,
    geometry: Mutex<HashMap<String, u64>>,
    burst: Mutex<BurstGuard>,
}

/// Remembers the complete multi-window layout that existed before a run of window closes.
///
/// The first close of a burst captures every live main editor; later closes inside
/// [`BURST_WINDOW`] only refresh the timestamp, so the original baseline is never replaced by
/// a layout that already lost a window.
#[derive(Default)]
pub struct BurstGuard {
    started: Option<Instant>,
    last_close: Option<Instant>,
    baseline: Vec<WindowSession>,
}

impl BurstGuard {
    /// Record a main editor going away. Returns the baseline to persist as an automatic
    /// layout snapshot when a new burst starts, and `None` while the previous one still holds.
    pub fn close(
        &mut self,
        now: Instant,
        capture: impl FnOnce() -> Vec<WindowSession>,
    ) -> Option<Vec<WindowSession>> {
        let active = self
            .started
            .is_some_and(|at| now.saturating_duration_since(at) < BURST_WINDOW);
        self.started = Some(now);
        self.last_close = Some(now);
        if active {
            return None;
        }
        self.baseline = capture();
        Some(self.baseline.clone())
    }

    /// True while another main editor was closed moments ago, so hiding or exiting the last
    /// window still belongs to that burst.
    pub fn within_burst(&self, now: Instant) -> bool {
        self.last_close
            .is_some_and(|at| now.saturating_duration_since(at) < BURST_WINDOW)
    }
}

#[derive(Clone, Copy)]
struct ShowRequest {
    ticket: u64,
    focus: bool,
}

struct FirstFrame {
    doc_id: Option<i64>,
    request: Option<ShowRequest>,
}

pub enum FirstFrameSignal {
    Rendered(Option<i64>),
    Timeout(u64),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Closed {
    Tab {
        window_id: String,
        position: usize,
        tab: WindowTab,
    },
    Window(WindowSession),
    Quick,
}

impl Closed {
    fn kind(&self) -> &'static str {
        match self {
            Self::Tab { .. } => "tab",
            Self::Window(_) => "window",
            Self::Quick => "quick",
        }
    }
}

impl WindowManager {
    fn next_id(&self) -> String {
        format!(
            "editor-{}",
            self.next_editor.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    /// Push a closed tab or window onto the persistent history, trimming it to the newest
    /// [`HISTORY_LIMIT`] entries so `Ctrl+Shift+T` survives a restart.
    fn record(&self, db: &rusqlite::Connection, entry: Closed) {
        let payload = match serde_json::to_string(&entry) {
            Ok(payload) => payload,
            Err(error) => {
                eprintln!("Could not serialise a closed entry: {error}");
                return;
            }
        };
        if let Err(error) = storage::push_closed_history(db, entry.kind(), &payload) {
            eprintln!("Could not record a closed entry: {error}");
        }
    }

    /// Drop a deleted document from the persistent close history.
    pub fn forget_document(&self, db: &rusqlite::Connection, doc_id: i64) {
        let entries = match storage::closed_history(db) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("Could not read the closed history: {error}");
                return;
            }
        };
        for (seq, kind, payload) in entries {
            let Ok(entry) = serde_json::from_str::<Closed>(&payload) else {
                continue;
            };
            let kept: Option<String> = match entry {
                Closed::Tab { tab, .. } => (tab.doc_id != doc_id).then(|| payload.clone()),
                Closed::Window(mut session) => {
                    session.remove_document(doc_id);
                    if session.tabs.is_empty() && session.folder.is_none() {
                        None
                    } else {
                        serde_json::to_string(&Closed::Window(session)).ok()
                    }
                }
                Closed::Quick => Some(payload.clone()),
            };
            let result = match kept {
                Some(payload) if kind == "window" => {
                    storage::rewrite_closed_history(db, seq, &payload)
                }
                Some(_) => Ok(()),
                None => storage::drop_closed_history(db, seq),
            };
            if let Err(error) = result {
                eprintln!("Could not prune the closed history: {error}");
            }
        }
    }

    pub fn is_ready(&self, window_id: &str) -> bool {
        self.ready
            .lock()
            .expect("ready window lock poisoned")
            .contains(window_id)
    }
    fn bootstrap(
        &self,
        coordinator: &lifecycle::Coordinator,
        library: &Library,
        db: &rusqlite::Connection,
        id: &str,
        capabilities: RuntimeCapabilities,
        listed: impl Fn(&str) -> bool,
    ) -> Result<WindowBootstrap> {
        let windows = list_windows(db, listed)?;
        let layout = windows
            .iter()
            .find(|layout| layout.id == id)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?
            .clone();
        let active_document = layout
            .active_doc
            .map(|doc_id| library.document(db, doc_id))
            .transpose()?;
        let snapshot = WindowBootstrap {
            layout,
            prefs: storage::prefs(db)?,
            active_document,
            windows,
            documents: storage::list_documents(db)?,
            capabilities,
            jump: self
                .jumps
                .lock()
                .expect("document jumps lock poisoned")
                .remove(id),
            conflicts: Vec::new(),
        };
        coordinator.register_ready(self, id)?;
        Ok(snapshot)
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

/// A revived quick window is live again, so its "parked" history entry must not reopen it.
fn clear_quick_history(db: &rusqlite::Connection) {
    let entries = match storage::closed_history(db) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("Could not read the closed history: {error}");
            return;
        }
    };
    for (seq, _, payload) in entries {
        if serde_json::from_str::<Closed>(&payload)
            .is_ok_and(|entry| matches!(entry, Closed::Quick))
        {
            if let Err(error) = storage::drop_closed_history(db, seq) {
                eprintln!("Could not prune the closed history: {error}");
            }
        }
    }
}

pub fn is_editor_window(label: &str) -> bool {
    label == QUICK
        || label.strip_prefix("editor-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub fn is_main_editor(label: &str) -> bool {
    label != QUICK && is_editor_window(label)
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
        return focus(app, &window);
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
    config.focus = false;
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
    let position = || -> Result<()> {
        window.set_position(area.position)?;
        window.set_size(size)?;
        let outer = window.outer_size()?;
        window.set_position(PhysicalPosition::new(
            area.position.x + (area.size.width.saturating_sub(outer.width) / 2) as i32,
            area.position.y + (area.size.height.saturating_sub(outer.height) / 2) as i32,
        ))?;
        Ok(())
    };
    if let Err(error) = position() {
        window.destroy()?;
        return Err(error);
    }
    await_first_frame(app, &window, None);
    focus(app, &window)
}

fn construct(app: &AppHandle, layout: &WindowSession) -> Result<WebviewWindow> {
    let profile = app.state::<RuntimeProfile>();
    let mut config = app.config().app.windows[0].clone();
    config.label.clone_from(&layout.id);
    config.title = window_title(&profile, layout.kind);
    config.visible = false;
    config.focus = false;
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
    await_first_frame(app, &window, None);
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

fn reveal(window: &WebviewWindow, focus: bool) -> Result<()> {
    if focus {
        window.unminimize()?;
    }
    window.show()?;
    window
        .state::<WindowManager>()
        .visible
        .lock()
        .expect("visible windows lock poisoned")
        .insert(window.label().to_owned());
    if focus {
        window.set_focus()?;
    }
    Ok(())
}

fn await_first_frame(app: &AppHandle, window: &WebviewWindow, doc_id: Option<i64>) {
    app.state::<WindowManager>()
        .first_frames
        .lock()
        .expect("first frame lock poisoned")
        .insert(
            window.label().to_owned(),
            FirstFrame {
                doc_id,
                request: None,
            },
        );
}

fn show_when_ready(app: &AppHandle, window: &WebviewWindow, focus: bool) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut frames = manager
        .first_frames
        .lock()
        .expect("first frame lock poisoned");
    let Some(pending) = frames.get_mut(window.label()) else {
        drop(frames);
        return reveal(window, focus);
    };
    if let Some(request) = &mut pending.request {
        request.focus |= focus;
        return Ok(());
    }
    let ticket = manager.next_show.fetch_add(1, Ordering::Relaxed);
    pending.request = Some(ShowRequest { ticket, focus });
    let app = app.clone();
    let id = window.label().to_owned();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        if let Err(error) = on_main(&app, move |app| {
            complete_first_frame(app, &id, FirstFrameSignal::Timeout(ticket))
        })
        .await
        {
            eprintln!("Could not show a starting window: {error}");
        }
    });
    Ok(())
}

pub fn complete_first_frame(app: &AppHandle, id: &str, signal: FirstFrameSignal) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut frames = manager
        .first_frames
        .lock()
        .expect("first frame lock poisoned");
    let Some(frame) = frames.get(id) else {
        return Ok(());
    };
    let matches = match signal {
        FirstFrameSignal::Rendered(doc_id) => frame.doc_id == doc_id,
        FirstFrameSignal::Timeout(ticket) => frame
            .request
            .is_some_and(|request| request.ticket == ticket),
    };
    if !matches {
        return Ok(());
    }
    let request = frame.request;
    frames.remove(id);
    drop(frames);
    if let (Some(request), Some(window)) = (request, app.get_webview_window(id)) {
        reveal(&window, request.focus)?;
    }
    Ok(())
}

fn focus(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    show_when_ready(app, window, true)
}

fn hide(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    window.hide()?;
    app.state::<WindowManager>()
        .visible
        .lock()
        .expect("visible windows lock poisoned")
        .remove(window.label());
    if let Some(pending) = app
        .state::<WindowManager>()
        .first_frames
        .lock()
        .expect("first frame lock poisoned")
        .get_mut(window.label())
    {
        pending.request = None;
    }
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
        .visible
        .lock()
        .expect("visible windows lock poisoned")
        .remove(&layout.id);
    manager
        .jumps
        .lock()
        .expect("document jumps lock poisoned")
        .remove(&layout.id);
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
    manager
        .first_frames
        .lock()
        .expect("first frame lock poisoned")
        .remove(&layout.id);
    manager
        .geometry
        .lock()
        .expect("geometry ticket lock poisoned")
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

/// Build the native window for a layout whose rows are already committed.
fn commit_saved_window(app: &AppHandle, layout: &WindowSession) -> Result<WebviewWindow> {
    let window = construct(app, layout)?;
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
        let mut editors = sessions
            .iter()
            .filter(|layout| layout.kind == WindowKind::Editor)
            .peekable();
        if editors.peek().is_none() {
            new_editor(app, db, None, None, visible)?;
        }
        while let Some(layout) = editors.next() {
            for tab in &layout.tabs {
                tracked.track(db, tab.doc_id)?;
            }
            let window = construct(app, layout)?;
            acquire_watch(app, layout);
            if visible {
                show_when_ready(app, &window, editors.peek().is_none())?;
            }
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
    session::save(&tx, &mut layout)?;
    if visible {
        session::raise(&tx, &layout.id)?;
    }
    let window = commit_window(app, tx, &layout)?;
    if visible {
        focus(app, &window)?;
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
        let position = layout.tab_position(doc_id)?;
        let tab_id = layout.tabs[position].tab_id;
        layout.activate(tab_id)
    })?;
    focus(app, &window)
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

/// Ids of the live main editor windows, in `z_order` order. Runs on a `db` the caller already
/// holds, so it can be called from inside `Library::access`.
fn live_editor_ids(app: &AppHandle, db: &rusqlite::Connection) -> Result<Vec<String>> {
    Ok(session::list(db)?
        .into_iter()
        .filter(|layout| {
            layout.kind == WindowKind::Editor && app.get_webview_window(&layout.id).is_some()
        })
        .map(|layout| layout.id)
        .collect())
}

/// Lift every surviving main editor to the foreground in `z_order` order and leave the most
/// recently used one focused. Windows that were already visible keep their relative order, so
/// a tiled layout stays tiled instead of collapsing into a single raised window.
///
/// This deliberately never touches [`Library`]: `std::sync::Mutex` is not reentrant, so calling
/// it from inside `Library::access` would deadlock the main thread for good.
fn raise_editor_windows(app: &AppHandle, ids: &[String]) -> Result<()> {
    for id in ids {
        let window = live(app, id)?;
        window.unminimize()?;
        reveal(&window, false)?;
    }
    if let Some(last) = ids.last() {
        live(app, last)?.set_focus()?;
    }
    Ok(())
}

/// Bring every open main editor window to the front at once.
pub fn summon_all_editors(app: &AppHandle) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let ids = app.state::<Library>().access(|Session { db, .. }| {
        let ids = live_editor_ids(app, db)?;
        if ids.is_empty() {
            new_editor(app, db, None, None, true)?;
        }
        Ok(ids)
    })?;
    // Only once the library lock is released may the windows be touched.
    if !ids.is_empty() {
        raise_editor_windows(app, &ids)?;
    }
    Ok(())
}

pub fn summon_main(app: &AppHandle) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let ids = app.state::<Library>().access(|Session { db, .. }| {
        let ids = live_editor_ids(app, db)?;
        if ids.is_empty() {
            new_editor(app, db, None, None, true)?;
        }
        Ok(ids)
    })?;
    if !ids.is_empty() {
        raise_editor_windows(app, &ids)?;
    }
    Ok(())
}

pub fn summon_quick(app: &AppHandle) -> Result<()> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    if let Some(window) = app.get_webview_window(QUICK) {
        if !app
            .state::<WindowManager>()
            .quick_parked
            .load(Ordering::Acquire)
        {
            return focus(app, &window);
        }
        return app.state::<Library>().access(|Session { db, .. }| {
            revive_quick(app, db, &window)?;
            Ok(())
        });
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
        session::save(&tx, &mut layout)?;
        focus(app, &commit_window(app, tx, &layout)?)
    })
}

fn refill_parked_quick(db: &mut rusqlite::Connection) -> Result<(WindowSession, bool)> {
    let mut layout = session::require(db, QUICK)?;
    let refilled = layout.tabs.is_empty();
    if refilled {
        let tx = db.transaction()?;
        layout.add_scratch(&tx)?;
        session::save(&tx, &mut layout)?;
        tx.commit()?;
    }
    Ok((layout, refilled))
}

fn ensure_quick_on_screen(
    app: &AppHandle,
    window: &WebviewWindow,
    layout: &WindowSession,
) -> Result<()> {
    let Some(geometry) = layout.geometry.as_ref() else {
        return position_window(app, window, layout);
    };
    let fits = app
        .monitor_from_point(f64::from(geometry.x), f64::from(geometry.y))?
        .is_some_and(|monitor| {
            let area = monitor.work_area();
            i64::from(geometry.x) + i64::from(geometry.width)
                <= i64::from(area.position.x) + i64::from(area.size.width)
                && i64::from(geometry.y) + i64::from(geometry.height)
                    <= i64::from(area.position.y) + i64::from(area.size.height)
                && geometry.x >= area.position.x
                && geometry.y >= area.position.y
        });
    if !fits {
        position_window(app, window, layout)?;
    }
    Ok(())
}

fn revive_quick(
    app: &AppHandle,
    db: &mut rusqlite::Connection,
    window: &WebviewWindow,
) -> Result<WindowSession> {
    let (layout, refilled) = refill_parked_quick(db)?;
    ensure_quick_on_screen(app, window, &layout)?;
    if refilled {
        let doc_id = layout.active_doc.expect("refilled quick document");
        let document = app.state::<Library>().document(db, doc_id)?;
        await_first_frame(app, window, Some(doc_id));
        app.emit_to(
            EventTarget::webview_window(QUICK),
            "quick-refilled",
            (&layout, &document),
        )?;
    }
    focus(app, window)?;
    let manager = app.state::<WindowManager>();
    manager.quick_parked.store(false, Ordering::Release);
    clear_quick_history(db);
    app.emit("windows-changed", ())?;
    Ok(layout)
}

#[derive(Clone, Copy, Default)]
pub struct OpenOptions {
    pub new_window: bool,
    pub read_only: bool,
    pub create: bool,
    pub line: Option<usize>,
}

#[derive(Serialize)]
pub struct OpenedPath {
    pub window_id: String,
    pub doc_id: Option<i64>,
}

#[derive(Clone, Serialize)]
struct DocumentJump {
    doc_id: i64,
    line: Option<usize>,
}

fn jump_to(app: &AppHandle, id: &str, jump: DocumentJump) -> Result<()> {
    let manager = app.state::<WindowManager>();
    if manager.is_ready(id) {
        app.emit_to(EventTarget::webview_window(id), "doc-jump", jump)?;
    } else {
        manager
            .jumps
            .lock()
            .expect("document jumps lock poisoned")
            .insert(id.to_owned(), jump);
    }
    Ok(())
}

pub fn agent_windows(
    app: &AppHandle,
    db: &rusqlite::Connection,
) -> Result<Vec<(WindowSession, bool)>> {
    let manager = app.state::<WindowManager>();
    let visible = manager
        .visible
        .lock()
        .expect("visible windows lock poisoned");
    Ok(session::list(db)?
        .into_iter()
        .map(|layout| {
            let shown = visible.contains(&layout.id);
            (layout, shown)
        })
        .collect())
}

fn prepare_quick_with_tab(db: &rusqlite::Connection, tab: WindowTab) -> Result<WindowSession> {
    let mut layout = match session::find(db, QUICK)? {
        Some(layout) => layout,
        None => {
            let mut layout = WindowSession::new(QUICK.into(), WindowKind::Quick);
            layout.geometry = storage::pref(db, "quick_geometry")?;
            layout
        }
    };
    layout.insert_tab(tab, layout.tabs.len());
    session::save(db, &mut layout)?;
    session::raise(db, QUICK)?;
    Ok(layout)
}

pub fn agent_draft(
    app: &AppHandle,
    quick: bool,
    new_window: bool,
    body: &str,
) -> Result<(i64, String)> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, tracked }| {
        if quick {
            let manager = app.state::<WindowManager>();
            let tx = db.transaction()?;
            let doc_id = storage::insert_scratch_with_body(&tx, body)?;
            let tab = WindowTab::new(doc_id, false);
            match app.get_webview_window(QUICK) {
                None => {
                    let layout = prepare_quick_with_tab(&tx, tab)?;
                    for open in &layout.tabs {
                        if open.doc_id != doc_id {
                            tracked.track(&tx, open.doc_id)?;
                        }
                    }
                    let window = commit_window(app, tx, &layout)?;
                    focus(app, &window)?;
                    jump_to(app, QUICK, DocumentJump { doc_id, line: None })?;
                    return Ok((doc_id, QUICK.to_owned()));
                }
                Some(window) if manager.quick_parked.load(Ordering::Acquire) => {
                    let layout = prepare_quick_with_tab(&tx, tab)?;
                    tx.commit()?;
                    ensure_quick_on_screen(app, &window, &layout)?;
                    let document = app.state::<Library>().document(db, doc_id)?;
                    await_first_frame(app, &window, Some(doc_id));
                    app.emit_to(
                        EventTarget::webview_window(QUICK),
                        "quick-refilled",
                        (&layout, &document),
                    )?;
                    focus(app, &window)?;
                    manager.quick_parked.store(false, Ordering::Release);
                    clear_quick_history(db);
                    app.emit("windows-changed", ())?;
                    return Ok((doc_id, QUICK.to_owned()));
                }
                Some(window) => {
                    let layout = prepare_quick_with_tab(&tx, tab)?;
                    tx.commit()?;
                    emit_session(app, &layout)?;
                    focus(app, &window)?;
                    jump_to(app, QUICK, DocumentJump { doc_id, line: None })?;
                    return Ok((doc_id, QUICK.to_owned()));
                }
            }
        }
        let target = if new_window {
            None
        } else {
            recent_main(db, |id| app.get_webview_window(id).is_some())?.map(|layout| layout.id)
        };
        let tx = db.transaction()?;
        let doc_id = storage::insert_scratch_with_body(&tx, body)?;
        let tab = WindowTab::new(doc_id, false);
        if let Some(target) = target {
            let mut layout = session::require(&tx, &target)?;
            layout.insert_tab(tab, layout.tabs.len());
            session::save(&tx, &mut layout)?;
            session::raise(&tx, &target)?;
            tx.commit()?;
            emit_session(app, &layout)?;
            focus(app, &live(app, &target)?)?;
            jump_to(app, &target, DocumentJump { doc_id, line: None })?;
            Ok((doc_id, target))
        } else {
            tx.commit()?;
            let layout = new_editor(app, db, None, Some(tab), true)?;
            jump_to(app, &layout.id, DocumentJump { doc_id, line: None })?;
            Ok((doc_id, layout.id))
        }
    })
}

pub async fn open_paths(
    app: &AppHandle,
    paths: Vec<PathBuf>,
    options: OpenOptions,
) -> std::result::Result<Vec<OpenedPath>, String> {
    let mut opened = Vec::with_capacity(paths.len());
    let mut new_target: Option<String> = None;
    for path in paths {
        let (folder, doc_id) =
            commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
                app.state::<lifecycle::Coordinator>().ensure_idle()?;
                if options.create && !path.try_exists()? {
                    files::create_empty(&path)?;
                }
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    commands::emit_reload(app, db, &file)?;
                    Ok((None, Some(file.id)))
                }
            })
            .await?;
        let target = new_target.clone();
        let id = on_main(app, move |app| {
            app.state::<lifecycle::Coordinator>().ensure_idle()?;
            app.state::<Library>().access(|Session { db, .. }| {
                let layouts = session::list(db)?;
                let target = if options.new_window {
                    folder.is_none().then_some(target.as_deref()).flatten()
                } else {
                    session::route(&layouts, folder.as_deref())
                };
                let target = target.filter(|id| {
                    !options.read_only
                        || !layouts.iter().any(|layout| {
                            layout.id == *id
                                && layout
                                    .tabs
                                    .iter()
                                    .any(|tab| Some(tab.doc_id) == doc_id && !tab.read_only)
                        })
                });
                let id = if let Some(id) = target {
                    let window = live(app, id)?;
                    if let Some(doc_id) = doc_id {
                        attach_document(app, db, id, doc_id, options.read_only)?;
                    }
                    focus(app, &window)?;
                    session::raise(db, id)?;
                    id.to_owned()
                } else {
                    new_editor(
                        app,
                        db,
                        folder,
                        doc_id.map(|doc_id| WindowTab::new(doc_id, options.read_only)),
                        true,
                    )?
                    .id
                };
                if let Some(doc_id) = doc_id {
                    jump_to(
                        app,
                        &id,
                        DocumentJump {
                            doc_id,
                            line: options.line,
                        },
                    )?;
                }
                Ok(id)
            })
        })
        .await?;
        if options.new_window {
            new_target = Some(id.clone());
        }
        opened.push(OpenedPath {
            window_id: id,
            doc_id,
        });
    }
    Ok(opened)
}

pub fn emit_session(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    app.emit_to(
        EventTarget::webview_window(&layout.id),
        "window-session-changed",
        layout,
    )?;
    let watches = app.state::<crate::document_watch::DocumentWatch>();
    for tab in &layout.tabs {
        if let Some(conflict) = watches.conflict(tab.doc_id) {
            app.emit_to(
                EventTarget::webview_window(&layout.id),
                "doc-external-conflict",
                conflict,
            )?;
        }
    }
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
        session::save(&tx, &mut layout)?;
        tx.commit()?;
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

/// Attach a document to a window, reusing a viewport that already shows it.
///
/// Opening the same file twice from `Ctrl+O`, a folder search hit, `Alt+←/→`, a drop or
/// `quany open` must switch to the existing viewport; only an explicit clone creates a
/// second view of one document.
fn attach_tab(layout: &mut WindowSession, doc_id: i64, read_only: bool) -> Result<()> {
    match layout.tabs.iter().find(|tab| tab.doc_id == doc_id) {
        Some(existing) => {
            let tab_id = existing.tab_id;
            layout.activate(tab_id)
        }
        None => {
            layout.insert_tab(WindowTab::new(doc_id, read_only), layout.tabs.len());
            Ok(())
        }
    }
}

/// Add a brand new viewport of a tab this window already holds, right after the original.
fn clone_viewport(layout: &mut WindowSession, tab_id: i64) -> Result<()> {
    let position = layout.tab_index(tab_id)?;
    let source = layout.tabs[position].clone();
    // A clone is a brand new viewport of the same document, so it starts unpersisted and
    // inherits both the reading position and the read-only flag.
    layout.insert_tab(
        WindowTab {
            tab_id: 0,
            ..source
        },
        position + 1,
    );
    Ok(())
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
    attach_tab(&mut layout, doc_id, read_only)?;
    session::save(&tx, &mut layout)?;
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
        session::save(&tx, &mut layout)?;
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

#[derive(Serialize)]
pub struct WindowBootstrap {
    layout: WindowSession,
    prefs: BTreeMap<String, Value>,
    active_document: Option<storage::Document>,
    windows: Vec<WindowSession>,
    documents: Vec<storage::DocumentSummary>,
    capabilities: RuntimeCapabilities,
    jump: Option<DocumentJump>,
    conflicts: Vec<files::ExternalConflict>,
}

fn list_windows(
    db: &rusqlite::Connection,
    listed: impl Fn(&str) -> bool,
) -> Result<Vec<WindowSession>> {
    Ok(session::list(db)?
        .into_iter()
        .filter(|layout| listed(&layout.id))
        .collect())
}

fn listed_window(app: &AppHandle, id: &str) -> bool {
    app.get_webview_window(id).is_some()
        && !(id == QUICK
            && app
                .state::<WindowManager>()
                .quick_parked
                .load(Ordering::Acquire))
}

pub fn live_sessions(app: &AppHandle, db: &rusqlite::Connection) -> Result<Vec<WindowSession>> {
    list_windows(db, |id| listed_window(app, id))
}

pub fn bootstrap(
    app: &AppHandle,
    library: &Library,
    db: &rusqlite::Connection,
    id: &str,
) -> Result<WindowBootstrap> {
    live(app, id)?;
    let capabilities = app.state::<RuntimeProfile>().capabilities;
    let mut snapshot = app.state::<WindowManager>().bootstrap(
        &app.state::<lifecycle::Coordinator>(),
        library,
        db,
        id,
        capabilities,
        |label| label == id || listed_window(app, label),
    )?;
    let watches = app.state::<crate::document_watch::DocumentWatch>();
    snapshot.conflicts = snapshot
        .layout
        .tabs
        .iter()
        .filter_map(|tab| watches.conflict(tab.doc_id))
        .collect();
    Ok(snapshot)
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

fn save_parked_quick(db: &rusqlite::Connection, layout: &mut WindowSession) -> Result<Vec<i64>> {
    remember_quick(db, layout)?;
    let mut removed = Vec::new();
    if storage::pref::<bool>(db, "silent_empty_draft")? {
        db.execute("DELETE FROM window_tabs WHERE window_id=?1", [&layout.id])?;
        for tab in &layout.tabs {
            if storage::delete_empty_scratch(db, tab.doc_id)? {
                removed.push(tab.doc_id);
            }
        }
        for &id in &removed {
            layout.remove_document(id);
        }
    }
    session::save(db, layout)?;
    Ok(removed)
}

fn hide_quick(app: &AppHandle, layout: &WindowSession) -> Result<()> {
    clear_preview(app, QUICK, None)?;
    let manager = app.state::<WindowManager>();
    let sources: Vec<_> = manager
        .previews
        .lock()
        .expect("tab previews lock poisoned")
        .iter()
        .filter(|(_, target)| *target == QUICK)
        .map(|(source, _)| source.clone())
        .collect();
    for source in sources {
        clear_preview(app, &source, None)?;
    }
    hide(app, &live(app, QUICK)?)?;
    manager.quick_parked.store(true, Ordering::Release);
    emit_session(app, layout)
}

fn park_quick(app: &AppHandle) -> Result<()> {
    let library = app.state::<Library>();
    library.access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, QUICK)?;
        capture_geometry(app, &mut layout)?;
        let removed = save_parked_quick(&tx, &mut layout)?;
        tx.commit()?;
        let manager = app.state::<WindowManager>();
        for id in removed {
            manager.forget_document(db, id);
        }
        hide_quick(app, &layout)?;
        if !layout.tabs.is_empty() || layout.folder.is_some() {
            manager.record(db, Closed::Quick);
        }
        Ok(())
    })
}

pub fn save_layouts(app: &AppHandle) -> Result<()> {
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        for mut layout in session::list(&tx)? {
            if listed_window(app, &layout.id) {
                capture_geometry(app, &mut layout)?;
                remember_quick(&tx, &layout)?;
                session::save(&tx, &mut layout)?;
            }
        }
        tx.commit()?;
        Ok(())
    })
}

/// Write the live geometry of one window back without broadcasting `windows-changed`, so a
/// drag or resize never causes the other windows to repaint mid-gesture.
pub fn persist_geometry(app: &AppHandle, id: &str, ticket: u64) -> Result<()> {
    let manager = app.state::<WindowManager>();
    {
        let mut pending = manager
            .geometry
            .lock()
            .expect("geometry ticket lock poisoned");
        if pending.get(id) != Some(&ticket) || app.get_webview_window(id).is_none() {
            return Ok(());
        }
        pending.remove(id);
    }
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        capture_geometry(app, &mut layout)?;
        remember_quick(&tx, &layout)?;
        session::save(&tx, &mut layout)?;
        tx.commit()?;
        Ok(())
    })
}

/// Ask the debounce scheduler to persist geometry after the window settles.
pub fn schedule_geometry(app: &AppHandle, id: &str) {
    let manager = app.state::<WindowManager>();
    let ticket = {
        let mut pending = manager
            .geometry
            .lock()
            .expect("geometry ticket lock poisoned");
        let ticket = pending.entry(id.to_owned()).or_insert(0);
        *ticket += 1;
        *ticket
    };
    let app = app.clone();
    let id = id.to_owned();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(GEOMETRY_DEBOUNCE).await;
        if let Err(error) = on_main(&app, move |app| persist_geometry(app, &id, ticket)).await {
            eprintln!("Could not persist window geometry: {error}");
        }
    });
}

/// Every live main editor window, with the geometry it has right now.
fn editor_group(app: &AppHandle, db: &rusqlite::Connection) -> Result<Vec<WindowSession>> {
    let mut layouts: Vec<WindowSession> = session::list(db)?
        .into_iter()
        .filter(|layout| {
            layout.kind == WindowKind::Editor && app.get_webview_window(&layout.id).is_some()
        })
        .collect();
    for layout in &mut layouts {
        // A window that is already tearing down cannot report its placement; keep the stored one.
        let _ = capture_geometry(app, layout);
    }
    Ok(layouts)
}

/// Snapshot the whole multi-window layout before a run of closes can lose it. `closing` marks
/// a main editor that is about to disappear; hiding or exiting the last window only counts
/// when another main editor was closed moments ago.
pub fn guard_burst(app: &AppHandle, db: &rusqlite::Connection, closing: bool) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut guard = manager.burst.lock().expect("burst guard lock poisoned");
    if !closing && !guard.within_burst(Instant::now()) {
        return Ok(());
    }
    let mut captured = Vec::new();
    let baseline = guard.close(Instant::now(), || {
        captured = editor_group(app, db).unwrap_or_default();
        captured.clone()
    });
    let Some(baseline) = baseline else {
        return Ok(());
    };
    if baseline.len() < 2 {
        return Ok(());
    }
    storage::insert_layout_snapshot(
        db,
        storage::AUTO_SNAPSHOT_NAME,
        "auto",
        &serde_json::to_string(&baseline)?,
    )?;
    Ok(())
}

/// Hiding or exiting the last window still belongs to a burst that just closed another main
/// editor, so the baseline captured then must survive.
pub fn guard_burst_on_last_window(app: &AppHandle) -> Result<()> {
    app.state::<Library>()
        .access(|Session { db, .. }| guard_burst(app, db, false))
}

pub fn clone_tab(app: &AppHandle, id: &str, tab_id: i64) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        clone_viewport(&mut layout, tab_id)?;
        session::save(&tx, &mut layout)?;
        tx.commit()?;
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

pub fn close_tab(app: &AppHandle, id: &str, tab_id: i64) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        let (position, tab) = layout.remove_tab(tab_id)?;
        let doc_id = tab.doc_id;
        session::save(&tx, &mut layout)?;
        let empty = storage::pref::<bool>(&tx, "silent_empty_draft")?
            && storage::delete_empty_scratch(&tx, doc_id)?;
        tx.commit()?;
        if session::recipients(db, doc_id)?.is_empty() {
            tracked.untrack(doc_id);
        }
        let manager = app.state::<WindowManager>();
        if empty {
            manager.forget_document(db, doc_id);
        } else {
            // A reopened tab is a fresh viewport, never a recycled row id.
            manager.record(
                db,
                Closed::Tab {
                    window_id: id.to_owned(),
                    position,
                    tab: WindowTab { tab_id: 0, ..tab },
                },
            );
        }
        emit_session(app, &layout)?;
        Ok(layout)
    })
}

pub fn close_window(app: &AppHandle, id: &str) -> Result<()> {
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        let mut layout = session::require(&tx, id)?;
        if layout.kind == WindowKind::Editor {
            guard_burst(app, &tx, true)?;
        }
        capture_geometry(app, &mut layout)?;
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
        let manager = app.state::<WindowManager>();
        for doc_id in remove {
            manager.forget_document(db, doc_id);
            layout.remove_document(doc_id);
        }
        for tab in &layout.tabs {
            if session::recipients(db, tab.doc_id)?.is_empty() {
                tracked.untrack(tab.doc_id);
            }
        }
        if !layout.tabs.is_empty() || layout.folder.is_some() {
            // The rows are gone with the window, but their ids stay on the snapshot so the
            // reopened window resolves the same active viewport.
            manager.record(db, Closed::Window(layout));
        }
        Ok(())
    })
}

/// A stored window that can still be rebuilt, together with the viewport index that was
/// active before the stale `tab_id`s were cleared.
struct RebuildWindow {
    layout: WindowSession,
    active_pos: Option<usize>,
}

/// Turn one stored window into something that can be rebuilt: drop viewports whose document
/// is gone, remember which viewport was active, and hand every tab back as unpersisted so
/// [`session::save`] allocates fresh row ids. `None` means the window would come back empty.
fn plan_rebuild(db: &rusqlite::Connection, stored: &WindowSession) -> Option<RebuildWindow> {
    let mut layout = stored.clone();
    layout
        .tabs
        .retain(|tab| storage::document_summary(db, tab.doc_id).is_ok());
    if layout.tabs.is_empty() && layout.folder.is_none() {
        return None;
    }
    let active_pos = layout
        .active_tab
        .and_then(|id| layout.tabs.iter().position(|tab| tab.tab_id == id))
        .or_else(|| (!layout.tabs.is_empty()).then_some(0));
    for tab in &mut layout.tabs {
        tab.tab_id = 0;
    }
    layout.active_tab = None;
    layout.sync_active();
    Some(RebuildWindow { layout, active_pos })
}

/// Plan a whole snapshot. An empty plan is an error, so a snapshot whose documents were all
/// deleted can never wipe out the windows that are open right now.
fn plan_rebuild_all(
    db: &rusqlite::Connection,
    stored: Vec<WindowSession>,
) -> Result<Vec<RebuildWindow>> {
    let plan: Vec<RebuildWindow> = stored
        .iter()
        .filter_map(|layout| plan_rebuild(db, layout))
        .collect();
    if plan.is_empty() {
        return Err("Nothing in that layout snapshot can be restored".into());
    }
    Ok(plan)
}

/// Persist a planned window, restoring the viewport index that was active before the rebuild.
fn save_rebuilt(db: &mut rusqlite::Connection, plan: RebuildWindow) -> Result<WindowSession> {
    let RebuildWindow {
        mut layout,
        active_pos,
    } = plan;
    let tx = db.transaction()?;
    // The first save hands every viewport its real row id; the second records which of them
    // is active now that those ids exist.
    session::save(&tx, &mut layout)?;
    if let Some(tab_id) = active_pos
        .and_then(|pos| layout.tabs.get(pos))
        .map(|tab| tab.tab_id)
    {
        layout.activate(tab_id)?;
    }
    session::save(&tx, &mut layout)?;
    session::raise(&tx, &layout.id)?;
    tx.commit()?;
    Ok(layout)
}

/// Whether a stored close-history entry still has something to reopen.
fn entry_is_live(db: &rusqlite::Connection, entry: &Closed) -> bool {
    match entry {
        Closed::Tab { tab, .. } => storage::document_summary(db, tab.doc_id).is_ok(),
        Closed::Window(closed) => plan_rebuild(db, closed).is_some(),
        Closed::Quick => true,
    }
}

/// Pop the newest close-history entry that can still be reopened. Entries whose documents were
/// deleted meanwhile are dropped for good instead of being pushed back, so `Ctrl+Shift+T` can
/// never wedge itself on a stale row.
fn pop_reopenable(db: &rusqlite::Connection) -> Result<Option<Closed>> {
    loop {
        let Some((_, _, payload)) = storage::pop_closed_history(db)? else {
            return Ok(None);
        };
        // An unreadable row is stale too, so it must not end the search either.
        let Ok(entry) = serde_json::from_str::<Closed>(&payload) else {
            continue;
        };
        if entry_is_live(db, &entry) {
            return Ok(Some(entry));
        }
    }
}

pub fn reopen_last_closed(app: &AppHandle, into: &str) -> Result<Option<WindowSession>> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    let manager = app.state::<WindowManager>();
    loop {
        let entry = app
            .state::<Library>()
            .access(|Session { db, .. }| pop_reopenable(db))?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        // After a restart the quick window may not exist yet. `summon_quick` takes the library
        // lock itself, so it has to run outside the `access` below.
        if matches!(entry, Closed::Quick) && app.get_webview_window(QUICK).is_none() {
            summon_quick(app)?;
            return app
                .state::<Library>()
                .access(|Session { db, .. }| Ok(Some(session::require(db, QUICK)?)));
        }
        let result = app.state::<Library>().access(|Session { db, tracked }| {
            let layout = match &entry {
                Closed::Tab {
                    window_id,
                    position,
                    tab,
                } => {
                    let id = if listed_window(app, window_id) {
                        window_id
                    } else {
                        into
                    };
                    let tx = db.transaction()?;
                    let mut layout = session::require(&tx, id)?;
                    tracked.track(&tx, tab.doc_id)?;
                    layout.insert_tab(tab.clone(), *position);
                    session::save(&tx, &mut layout)?;
                    tx.commit()?;
                    emit_session(app, &layout)?;
                    focus(app, &live(app, id)?)?;
                    layout
                }
                Closed::Window(closed) => {
                    let Some(mut plan) = plan_rebuild(db, closed) else {
                        return Ok(None);
                    };
                    // The old label may still be tearing down, so a live one must not be reused.
                    if app.get_webview_window(&plan.layout.id).is_some() {
                        plan.layout.id = manager.next_id();
                    }
                    for tab in &plan.layout.tabs {
                        tracked.track(db, tab.doc_id)?;
                    }
                    let layout = save_rebuilt(db, plan)?;
                    focus(app, &commit_saved_window(app, &layout)?)?;
                    layout
                }
                Closed::Quick => revive_quick(app, db, &live(app, QUICK)?)?,
            };
            Ok(Some(layout))
        });
        match result {
            Ok(Some(layout)) => return Ok(Some(layout)),
            // A stale entry was already dropped from the history; try the next one.
            Ok(None) => continue,
            Err(error) => {
                // Put the entry back so a transient failure does not silently eat it.
                let _ = app.state::<Library>().access(|Session { db, .. }| {
                    manager.record(db, entry);
                    Ok(())
                });
                return Err(error);
            }
        }
    }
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
    tab_id: i64,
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
        let close_source = session::move_tab(&tx, &mut source, &mut target, tab_id, 0)?;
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
        match source.kind {
            WindowKind::Quick => hide_quick(app, source)?,
            WindowKind::Editor => destroy(app, source)?,
        }
    } else {
        emit_session(app, source)?;
    }
    clear_preview(app, &source.id, None)?;
    emit_session(app, target)?;
    focus(app, window)
}

fn move_tab_between_windows(
    app: &AppHandle,
    db: &rusqlite::Connection,
    source: &mut WindowSession,
    target: &mut WindowSession,
    tab_id: i64,
    position: usize,
) -> Result<bool> {
    if source.tabs.len() == 1 && source.kind == WindowKind::Quick {
        capture_geometry(app, source)?;
        remember_quick(db, source)?;
    }
    session::move_tab(db, source, target, tab_id, position)
}

pub fn transfer_tab(
    app: &AppHandle,
    source_id: &str,
    target_id: &str,
    tab_id: i64,
    position: usize,
) -> Result<WindowSession> {
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    if source_id == target_id {
        return Err("Source and target windows must differ".into());
    }
    if !listed_window(app, target_id) {
        return Err(format!("Window {target_id} is unavailable for tab drops").into());
    }
    let window = live(app, target_id)?;
    app.state::<Library>().access(|Session { db, .. }| {
        let tx = db.transaction()?;
        let mut source = session::require(&tx, source_id)?;
        let mut target = session::require(&tx, target_id)?;
        let close_source =
            move_tab_between_windows(app, &tx, &mut source, &mut target, tab_id, position)?;
        tx.commit()?;
        finish_transfer(app, &source, &target, &window, close_source)?;
        Ok(target)
    })
}

pub fn promote_quick_tab(app: &AppHandle, tab_id: i64) -> Result<()> {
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
            move_tab_between_windows(app, &tx, &mut source, &mut target, tab_id, position)?;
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

/// Store the current editor layout under a user-chosen name.
pub fn save_layout_snapshot(app: &AppHandle, name: &str) -> Result<storage::LayoutSnapshotSummary> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A layout snapshot needs a name".into());
    }
    app.state::<lifecycle::Coordinator>().ensure_idle()?;
    app.state::<Library>().access(|Session { db, .. }| {
        let layouts = editor_group(app, db)?;
        if layouts.is_empty() {
            return Err("No editor window is open".into());
        }
        let (id, created) =
            storage::insert_layout_snapshot(db, name, "named", &serde_json::to_string(&layouts)?)?;
        Ok(storage::LayoutSnapshotSummary {
            id,
            name: name.to_owned(),
            kind: "named".to_owned(),
            created,
            windows: layouts.len(),
        })
    })
}

pub fn list_layout_snapshots(app: &AppHandle) -> Result<Vec<storage::LayoutSnapshotSummary>> {
    app.state::<Library>()
        .access(|Session { db, .. }| Ok(storage::list_layout_snapshots(db)?))
}

pub fn delete_layout_snapshot(app: &AppHandle, snapshot_id: i64) -> Result<()> {
    app.state::<Library>()
        .access(|Session { db, .. }| Ok(storage::delete_layout_snapshot(db, snapshot_id)?))
}

/// Read a snapshot and check it still has something to rebuild, without touching any window.
/// [`lifecycle::restore_layout`] runs this before it flushes, so a stale snapshot can never
/// cost the user the windows that are open right now.
pub fn validate_layout_snapshot(app: &AppHandle, snapshot_id: i64) -> Result<()> {
    app.state::<Library>().access(|Session { db, .. }| {
        let Some(payload) = storage::read_layout_snapshot(db, snapshot_id)? else {
            return Err("That layout snapshot no longer exists".into());
        };
        let stored: Vec<WindowSession> = serde_json::from_str(&payload)?;
        plan_rebuild_all(db, stored).map(drop)
    })
}

/// Rebuild every window of a snapshot. Documents that no longer exist are skipped rather
/// than failing the whole restore, and `position_window` clamps each frame onto a monitor
/// that is still attached.
///
/// The caller must already hold a flush guard and must not be inside another flush round,
/// so this deliberately does not call `Coordinator::ensure_idle`.
pub fn restore_layout_snapshot(
    app: &AppHandle,
    snapshot_id: i64,
    guard: lifecycle::FlushGuard,
) -> Result<()> {
    let manager = app.state::<WindowManager>();
    app.state::<Library>().access(|Session { db, tracked }| {
        // Release the flush guard before the library lock unlocks so newly constructed windows
        // waiting on `window_bootstrap` never race `Coordinator::register_ready`.
        let _guard = guard;
        let Some(payload) = storage::read_layout_snapshot(db, snapshot_id)? else {
            return Err("That layout snapshot no longer exists".into());
        };
        let stored: Vec<WindowSession> = serde_json::from_str(&payload)?;
        let mut plan = plan_rebuild_all(db, stored)?;
        // Every restored window gets a brand new label: the old WebView2 instances are still
        // tearing down, and reusing their labels would race the destroy below.
        for window in &mut plan {
            window.layout.id = manager.next_id();
        }
        let total = plan.len();
        // Go through the full teardown so each old window unregisters and releases its
        // `WorkspaceWatch` reference instead of leaking both.
        let old: Vec<WindowSession> = session::list(db)?
            .into_iter()
            .filter(|layout| {
                layout.kind == WindowKind::Editor && app.get_webview_window(&layout.id).is_some()
            })
            .collect();
        for window in &old {
            session::erase(db, &window.id)?;
            destroy(app, window)?;
        }
        for (index, window) in plan.into_iter().enumerate() {
            for tab in &window.layout.tabs {
                tracked.track(db, tab.doc_id)?;
            }
            let layout = save_rebuilt(db, window)?;
            let native = commit_saved_window(app, &layout)?;
            show_when_ready(app, &native, index + 1 == total)?;
        }
        Ok(())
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
        session::save(&tx, &mut target)?;
        tx.commit()?;
        for source in &others {
            destroy(app, source)?;
        }
        emit_session(app, &target)?;
        focus(app, &window)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use storage::UiScale;

    #[test]
    fn bootstrap_packs_the_active_document_and_registers_only_a_valid_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        let manager = WindowManager::default();
        let coordinator = lifecycle::Coordinator::default();
        let capabilities = RuntimeCapabilities {
            autostart: true,
            file_association: true,
            in_app_update: true,
        };
        library.access(|Session { db, .. }| {
            let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
            let id = layout.add_scratch(db)?;
            library.stage(
                db,
                &storage::StageDocument {
                    doc_id: id,
                    tab_id: 0,
                    base_version: 0,
                    token: "bootstrap".into(),
                    utf16_length: 0,
                    edits: vec![crate::chunks::Edit {
                        from: 0,
                        to: 0,
                        insert: "首屏正文".into(),
                    }],
                    place: storage::Place {
                        cursor_start: 1,
                        cursor_end: 3,
                        scroll_top: 40.0,
                        scroll_pos: None,
                    },
                },
                false,
            )?;
            session::save(db, &mut layout)?;
            session::save(db, &mut WindowSession::new(QUICK.into(), WindowKind::Quick))?;
            storage::set_pref(db, "ui_scale", &UiScale::Large)?;
            assert!(manager
                .bootstrap(&coordinator, &library, db, "editor-2", capabilities, |_| {
                    true
                })
                .is_err());
            assert!(!manager.is_ready("editor-2"));
            let bootstrap =
                manager.bootstrap(&coordinator, &library, db, &layout.id, capabilities, |id| {
                    id != QUICK
                })?;
            assert!(manager.is_ready(&layout.id));
            assert_eq!(bootstrap.layout.active_doc, Some(id));
            assert_eq!(bootstrap.windows.len(), 1);
            assert_eq!(bootstrap.documents[0].id, id);
            assert_eq!(bootstrap.prefs["ui_scale"], "large");
            assert_eq!(bootstrap.capabilities, capabilities);
            let doc = bootstrap.active_document.expect("active document");
            assert_eq!(doc.summary.id, id);
            assert_eq!(doc.body, "首屏正文");
            assert_eq!(doc.doc_version, 1);
            assert_eq!(
                (
                    doc.place.cursor_start,
                    doc.place.cursor_end,
                    doc.place.scroll_top
                ),
                (1, 3, 40.0)
            );
            let tab_id = layout.tabs[0].tab_id;
            layout.remove_tab(tab_id)?;
            session::save(db, &mut layout)?;
            let empty =
                manager.bootstrap(&coordinator, &library, db, &layout.id, capabilities, |_| {
                    true
                })?;
            assert!(empty.active_document.is_none());
            Ok(())
        })
    }

    #[test]
    fn quick_parking_keeps_nonempty_and_shared_drafts_and_refills_after_promotion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut quick = WindowSession::new(QUICK.into(), WindowKind::Quick);
            let empty = quick.add_scratch(db)?;
            let written = quick.add_scratch(db)?;
            crate::chunks::apply(
                db,
                written,
                0,
                &[crate::chunks::Edit {
                    from: 0,
                    to: 0,
                    insert: "captured".into(),
                }],
            )?;
            let shared = quick.add_scratch(db)?;
            let mut main = WindowSession::new("editor-1".into(), WindowKind::Editor);
            main.insert_tab(WindowTab::new(shared, false), 0);
            session::save(db, &mut main)?;
            session::save(db, &mut quick)?;
            let tx = db.transaction()?;
            assert_eq!(save_parked_quick(&tx, &mut quick)?, [empty]);
            tx.commit()?;
            assert_eq!(
                quick.tabs.iter().map(|tab| tab.doc_id).collect::<Vec<_>>(),
                [written, shared]
            );
            let (retained, refilled) = refill_parked_quick(db)?;
            assert!(!refilled);
            assert_eq!(retained.active_doc, Some(shared));
            let shared_tab = retained
                .tabs
                .iter()
                .find(|tab| tab.doc_id == shared)
                .map(|tab| tab.tab_id)
                .expect("shared tab");
            let written_tab = retained
                .tabs
                .iter()
                .find(|tab| tab.doc_id == written)
                .map(|tab| tab.tab_id)
                .expect("written tab");
            assert!(!session::move_tab(
                db, &mut quick, &mut main, shared_tab, 0
            )?);
            assert!(session::move_tab(
                db,
                &mut quick,
                &mut main,
                written_tab,
                1
            )?);
            assert!(session::require(db, QUICK)?.tabs.is_empty());
            let (revived, refilled) = refill_parked_quick(db)?;
            assert!(refilled);
            assert_eq!(revived.tabs.len(), 1);
            let new_draft = revived.active_doc.expect("new active draft");
            assert_ne!(new_draft, written);
            assert!(crate::chunks::read_body(db, new_draft)?.is_empty());
            assert_eq!(crate::chunks::read_body(db, written)?, "captured");
            assert_eq!(session::require(db, &main.id)?.active_doc, Some(written));
            Ok(())
        })
    }

    #[test]
    fn quick_draft_never_leaves_an_extra_blank_scratch_tab() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            // Empty library: the quick window does not exist yet.
            let doc_id = storage::insert_scratch_with_body(db, "草稿正文")?;
            let layout = prepare_quick_with_tab(db, WindowTab::new(doc_id, false))?;
            assert_eq!(layout.tabs.len(), 1);
            assert_eq!(layout.tabs[0].doc_id, doc_id);
            assert_eq!(layout.active_doc, Some(doc_id));
            assert_eq!(session::require(db, QUICK)?.tabs.len(), 1);

            // Parked quick window with an empty tab list.
            let mut parked = WindowSession::new(QUICK.into(), WindowKind::Quick);
            session::save(db, &mut parked)?;
            let second = storage::insert_scratch_with_body(db, "第二条")?;
            let layout = prepare_quick_with_tab(db, WindowTab::new(second, false))?;
            assert_eq!(layout.tabs.len(), 1);
            assert_eq!(layout.tabs[0].doc_id, second);
            assert_eq!(session::require(db, QUICK)?.tabs.len(), 1);
            Ok(())
        })
    }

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
                session::save(db, &mut WindowSession::new(id.into(), kind))?;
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

    /// Closing windows one after another must keep the layout that existed before the *first*
    /// close, so a burst never degrades into a snapshot that already lost a window.
    #[test]
    fn a_burst_of_closes_keeps_the_original_baseline() {
        let start = Instant::now();
        let mut guard = BurstGuard::default();
        assert!(!guard.within_burst(start));

        let baseline = guard
            .close(start, || vec![session("editor-1"), session("editor-2")])
            .expect("the first close starts a burst");
        assert_eq!(baseline.len(), 2);
        assert!(guard.within_burst(start + Duration::from_secs(1)));

        // A second close inside the window must not replace the baseline with a smaller layout.
        let again = guard.close(start + Duration::from_secs(2), || vec![session("editor-1")]);
        assert!(again.is_none(), "the baseline must survive the burst");
        assert!(guard.within_burst(start + Duration::from_secs(2)));

        // Hiding or exiting the last window still belongs to the burst.
        assert!(guard.within_burst(start + Duration::from_secs(6)));

        // Once the window lapses, the next close captures a fresh layout.
        assert!(!guard.within_burst(start + Duration::from_secs(30)));
        let refreshed = guard
            .close(start + Duration::from_secs(30), || {
                vec![session("editor-1")]
            })
            .expect("a new burst captures a new baseline");
        assert_eq!(refreshed.len(), 1);
    }

    fn session(id: &str) -> WindowSession {
        WindowSession::new(id.to_owned(), WindowKind::Editor)
    }

    /// `Ctrl+O`, a folder search hit, `Alt+←/→`, a drop and `quany open` all funnel through
    /// `attach_document`, so reopening a file this window already shows must switch to the
    /// existing viewport instead of piling up copies of it.
    #[test]
    fn reopening_an_open_document_reuses_its_viewport_and_only_a_clone_adds_a_second() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let doc_id = storage::insert_scratch(db)?;
            let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
            attach_tab(&mut layout, doc_id, false)?;
            session::save(db, &mut layout)?;
            let tab_id = layout.tabs[0].tab_id;
            assert!(tab_id > 0, "the first save assigns a real viewport id");

            for _ in 0..3 {
                attach_tab(&mut layout, doc_id, false)?;
                session::save(db, &mut layout)?;
                assert_eq!(
                    layout.tabs.len(),
                    1,
                    "an open document must not spawn a tab"
                );
                assert_eq!(
                    layout.active_tab,
                    Some(tab_id),
                    "the existing view is activated"
                );
                assert_eq!(layout.active_doc, Some(doc_id));
            }

            // A different document still gets a tab of its own.
            let other = storage::insert_scratch(db)?;
            attach_tab(&mut layout, other, true)?;
            session::save(db, &mut layout)?;
            assert_eq!(layout.tabs.len(), 2);
            assert_eq!(layout.active_tab, Some(layout.tabs[1].tab_id));

            // Only an explicit clone creates a second viewport of one document.
            clone_viewport(&mut layout, tab_id)?;
            session::save(db, &mut layout)?;
            assert_eq!(layout.tabs.len(), 3);
            assert_eq!(layout.tabs[1].doc_id, doc_id);
            assert_ne!(layout.tabs[1].tab_id, tab_id);
            assert!(layout.tabs[1].tab_id > 0);
            assert_eq!(
                layout
                    .tabs
                    .iter()
                    .filter(|tab| tab.doc_id == doc_id)
                    .count(),
                2
            );
            // A clone never disturbs the viewport it was made from.
            assert!(clone_viewport(&mut layout, 999_999).is_err());
            Ok(())
        })
    }

    /// The active viewport has to survive as an *index*: the stored `tab_id`s are recycled by
    /// the rebuild, and a deleted document must be skipped rather than failing the restore.
    #[test]
    fn a_restored_layout_keeps_its_active_viewport_and_skips_deleted_documents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let first = storage::insert_scratch(db)?;
            let second = storage::insert_scratch(db)?;
            let mut stored = WindowSession::new("editor-1".into(), WindowKind::Editor);
            stored.insert_tab(WindowTab::new(first, false), 0);
            stored.insert_tab(WindowTab::new(second, false), 1);
            session::save(db, &mut stored)?;
            // The *second* viewport was the one on screen, so a naive `sync_active` after the
            // ids are cleared would silently fall back to the first.
            let active = stored.tabs[1].tab_id;
            stored.activate(active)?;
            let stored_tab_ids: Vec<i64> = stored.tabs.iter().map(|tab| tab.tab_id).collect();

            // A window whose only document was deleted, and one with nothing left at all.
            let mut gone = WindowSession::new("editor-2".into(), WindowKind::Editor);
            gone.insert_tab(WindowTab::new(999_999, false), 0);
            let mut also_gone = WindowSession::new("editor-3".into(), WindowKind::Editor);
            also_gone.insert_tab(WindowTab::new(999_998, false), 0);

            let mut plan = plan_rebuild_all(db, vec![stored.clone(), gone, also_gone])?;
            assert_eq!(plan.len(), 1, "windows with nothing left are skipped");
            assert_eq!(plan[0].layout.tabs.len(), 2);
            assert_eq!(
                plan[0].active_pos,
                Some(1),
                "the active viewport is remembered"
            );
            assert!(plan[0].layout.tabs.iter().all(|tab| tab.tab_id == 0));
            assert_eq!(plan[0].layout.active_tab, None);

            // Restoring assigns fresh row ids and puts the remembered viewport back on screen.
            plan[0].layout.id = "editor-9".into();
            let rebuilt = save_rebuilt(db, plan.remove(0))?;
            assert!(rebuilt.tabs.iter().all(|tab| tab.tab_id > 0));
            assert!(rebuilt
                .tabs
                .iter()
                .all(|tab| !stored_tab_ids.contains(&tab.tab_id)));
            assert_eq!(rebuilt.active_tab, Some(rebuilt.tabs[1].tab_id));
            assert_eq!(rebuilt.active_doc, Some(second));
            assert_eq!(
                session::require(db, "editor-9")?.active_tab,
                Some(rebuilt.tabs[1].tab_id)
            );

            // A snapshot with nothing recoverable is refused instead of wiping the live windows.
            let mut emptied = WindowSession::new("editor-4".into(), WindowKind::Editor);
            emptied.insert_tab(WindowTab::new(999_997, false), 0);
            assert!(plan_rebuild_all(db, vec![emptied]).is_err());
            // An empty window with a folder still has something to restore.
            let mut folder = WindowSession::new("editor-5".into(), WindowKind::Editor);
            folder.folder = Some(dir.path().to_path_buf());
            let plan = plan_rebuild_all(db, vec![folder])?;
            assert_eq!(plan.len(), 1);
            assert_eq!(plan[0].active_pos, None);
            Ok(())
        })
    }

    /// A close-history row pointing at a deleted document used to be pushed back on top of the
    /// stack, which wedged `Ctrl+Shift+T` on it forever.
    #[test]
    fn stale_close_history_entries_are_dropped_instead_of_wedging_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let live_doc = storage::insert_scratch(db)?;
            let mut window = WindowSession::new("editor-1".into(), WindowKind::Editor);
            window.insert_tab(WindowTab::new(live_doc, false), 0);
            session::save(db, &mut window)?;
            let tab_id = window.tabs[0].tab_id;

            let stale_tab = Closed::Tab {
                window_id: "editor-1".into(),
                position: 0,
                tab: WindowTab::new(999_999, false),
            };
            let mut stale_window = WindowSession::new("editor-7".into(), WindowKind::Editor);
            stale_window.insert_tab(WindowTab::new(999_998, false), 0);
            let good = Closed::Tab {
                window_id: "editor-1".into(),
                position: 0,
                tab: WindowTab {
                    tab_id,
                    doc_id: live_doc,
                    read_only: false,
                    place: storage::Place::default(),
                },
            };
            for entry in [&stale_tab, &Closed::Window(stale_window)] {
                storage::push_closed_history(db, entry.kind(), &serde_json::to_string(entry)?)?;
            }
            // An unreadable row is stale too and must not end the search either.
            storage::push_closed_history(db, "tab", "{ this is not json")?;
            storage::push_closed_history(db, good.kind(), &serde_json::to_string(&good)?)?;

            let popped = pop_reopenable(db)?.expect("the live entry survives");
            assert!(matches!(popped, Closed::Tab { tab, .. } if tab.doc_id == live_doc));
            // The newest entry was the live one, so the stale rows are still below it...
            assert_eq!(storage::closed_history(db)?.len(), 3);

            // ...and the next search drains them instead of looping on the top one.
            assert!(pop_reopenable(db)?.is_none());
            assert!(
                storage::closed_history(db)?.is_empty(),
                "the stale rows were consumed, not pushed back"
            );
            // An exhausted history terminates instead of looping.
            assert!(pop_reopenable(db)?.is_none());

            // A window whose documents all vanished is discarded rather than returned.
            let mut gone = WindowSession::new("editor-8".into(), WindowKind::Editor);
            gone.insert_tab(WindowTab::new(999_997, false), 0);
            storage::push_closed_history(
                db,
                "window",
                &serde_json::to_string(&Closed::Window(gone))?,
            )?;
            assert!(pop_reopenable(db)?.is_none());
            assert!(storage::closed_history(db)?.is_empty());
            Ok(())
        })
    }

    /// A stored window keeps its activation across the rebuild of its viewport ids.
    #[test]
    fn a_reopened_window_remembers_which_viewport_was_active() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let first = storage::insert_scratch(db)?;
            let second = storage::insert_scratch(db)?;
            let mut closed = WindowSession::new("editor-1".into(), WindowKind::Editor);
            closed.insert_tab(WindowTab::new(first, false), 0);
            closed.insert_tab(WindowTab::new(second, false), 1);
            session::save(db, &mut closed)?;
            let active = closed.tabs[1].tab_id;
            closed.activate(active)?;
            // Closing the window drops its rows, exactly as `close_window` does.
            session::erase(db, "editor-1")?;

            let plan = plan_rebuild(db, &closed).expect("the window can still be rebuilt");
            assert_eq!(plan.active_pos, Some(1));
            let rebuilt = save_rebuilt(db, plan)?;
            assert_eq!(rebuilt.active_doc, Some(second));
            assert_eq!(rebuilt.tabs.len(), 2);
            Ok(())
        })
    }
}
