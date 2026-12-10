//! Close history, the close-burst guard, and layout snapshots.
//!
//! Everything in this module answers one question: *what did the window layout look like before
//! we started destroying windows?* Three mechanisms serve it:
//!
//! * [`Closed`] — the persistent `Ctrl+Shift+T` stack of closed tabs and windows.
//! * [`BurstGuard`] — captures the full multi-window layout on the first close of a run, so
//!   closing four windows one after another still offers back the original four.
//! * layout snapshots — user-named and automatic, rebuildable after the fact.
use super::{
    acquire_watch, destroy_for_restore, emit_session, live,
    manager::WindowManager,
    native::{
        apply_captured_geometry, capture_all_live_geometries, construct, focus, show_when_ready,
        CapturedGeometry,
    },
    session,
    session::{WindowSession, WindowTab},
    spawn_committed_window,
};
use crate::{
    error::Result,
    storage::{self, Library, Session},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

/// How long after a main editor closes the next one still counts as the same burst.
pub const BURST_WINDOW: Duration = Duration::from_secs(8);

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

/// One entry of the persistent `Ctrl+Shift+T` history.
#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum Closed {
    Tab {
        window_id: String,
        position: usize,
        tab: WindowTab,
    },
    Window(WindowSession),
}

impl Closed {
    fn kind(&self) -> &'static str {
        match self {
            Self::Tab { .. } => "tab",
            Self::Window(_) => "window",
        }
    }
}

/// Push a closed tab or window onto the persistent history, which is trimmed to the newest
/// [`storage::CLOSED_HISTORY_LIMIT`] entries so the history survives a restart.
pub(super) fn record(db: &rusqlite::Connection, entry: Closed) {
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
pub fn forget_document(db: &rusqlite::Connection, doc_id: i64) {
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
        };
        let result = match kept {
            Some(payload) if kind == "window" => storage::rewrite_closed_history(db, seq, &payload),
            Some(_) => Ok(()),
            None => storage::drop_closed_history(db, seq),
        };
        if let Err(error) = result {
            eprintln!("Could not prune the closed history: {error}");
        }
    }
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

/// Persist a planned window inside an existing transaction, restoring the viewport index that was
/// active before the rebuild.
fn save_rebuilt_in_tx(db: &rusqlite::Connection, plan: RebuildWindow) -> Result<WindowSession> {
    let RebuildWindow {
        mut layout,
        active_pos,
    } = plan;
    // The save hands every viewport its real row id; the active row can then be selected directly.
    session::save(db, &mut layout)?;
    if let Some(tab_id) = active_pos
        .and_then(|pos| layout.tabs.get(pos))
        .map(|tab| tab.tab_id)
    {
        layout.activate(tab_id)?;
    }
    db.execute(
        "UPDATE windows SET active_tab=?2 WHERE id=?1",
        rusqlite::params![layout.id, layout.active_tab],
    )?;
    session::raise(db, &layout.id)?;
    Ok(layout)
}

/// Persist a planned window in its own transaction, restoring the viewport index that was active
/// before the rebuild.
fn save_rebuilt(db: &mut rusqlite::Connection, plan: RebuildWindow) -> Result<WindowSession> {
    let tx = db.transaction()?;
    let layout = save_rebuilt_in_tx(&tx, plan)?;
    tx.commit()?;
    Ok(layout)
}

/// Whether a stored close-history entry still has something to reopen.
fn entry_is_live(db: &rusqlite::Connection, entry: &Closed) -> bool {
    match entry {
        Closed::Tab { tab, .. } => storage::document_summary(db, tab.doc_id).is_ok(),
        Closed::Window(closed) => plan_rebuild(db, closed).is_some(),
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

enum Reopened {
    Tab(WindowSession),
    Window(WindowSession),
}

pub fn reopen_last_closed(app: &AppHandle, into: &str) -> Result<Option<WindowSession>> {
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let manager = app.state::<WindowManager>();
    loop {
        let entry = app
            .state::<Library>()
            .access(|Session { db, .. }| pop_reopenable(db))?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        let planned = app.state::<Library>().access(|Session { db, tracked }| {
            let reopened = match &entry {
                Closed::Tab {
                    window_id,
                    position,
                    tab,
                } => {
                    let id = if super::manager::listed_window(app, window_id) {
                        window_id
                    } else {
                        into
                    };
                    let tx = db.transaction()?;
                    let mut layout = session::require(&tx, id)?;
                    tracked.track_best_effort(&tx, tab.doc_id)?;
                    layout.insert_tab(tab.clone(), *position);
                    session::save(&tx, &mut layout)?;
                    tx.commit()?;
                    Reopened::Tab(layout)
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
                        tracked.track_best_effort(db, tab.doc_id)?;
                    }
                    let layout = save_rebuilt(db, plan)?;
                    Reopened::Window(layout)
                }
            };
            Ok(Some(reopened))
        });
        let result = match planned {
            Ok(Some(Reopened::Tab(layout))) => emit_session(app, &layout)
                .and_then(|()| focus(app, &live(app, &layout.id)?))
                .map(|()| Some(layout)),
            Ok(Some(Reopened::Window(layout))) => spawn_committed_window(app, &layout, true)
                .and_then(|window| focus(app, &window))
                .map(|()| Some(layout)),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        match result {
            Ok(Some(layout)) => return Ok(Some(layout)),
            // A stale entry was already dropped from the history; try the next one.
            Ok(None) => continue,
            Err(error) => {
                // Put the entry back so a transient failure does not silently eat it.
                let _ = app.state::<Library>().access(|Session { db, .. }| {
                    record(db, entry);
                    Ok(())
                });
                return Err(error);
            }
        }
    }
}

/// Every live main editor window, with pre-captured geometries applied so callers never run Win32
/// queries while holding [`Library::access`].
fn editor_group(
    app: &AppHandle,
    db: &rusqlite::Connection,
    geometries: &HashMap<String, CapturedGeometry>,
) -> Result<Vec<WindowSession>> {
    let mut layouts: Vec<WindowSession> = session::list(db)?
        .into_iter()
        .filter(|layout| app.get_webview_window(&layout.id).is_some())
        .collect();
    for layout in &mut layouts {
        if let Some(captured) = geometries.get(&layout.id).cloned() {
            apply_captured_geometry(layout, captured);
        }
    }
    Ok(layouts)
}

/// Snapshot the whole multi-window layout before a run of closes can lose it. `closing` marks
/// a main editor that is about to disappear; hiding or exiting the last window only counts
/// when another main editor was closed moments ago.
pub(super) fn guard_burst_with_geometries(
    app: &AppHandle,
    db: &rusqlite::Connection,
    closing: bool,
    geometries: &HashMap<String, CapturedGeometry>,
) -> Result<()> {
    let manager = app.state::<WindowManager>();
    let mut guard = manager
        .burst()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !closing && !guard.within_burst(Instant::now()) {
        return Ok(());
    }
    let mut captured = Vec::new();
    let baseline = guard.close(Instant::now(), || {
        captured = editor_group(app, db, geometries).unwrap_or_default();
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
    let geometries = capture_all_live_geometries(app);
    app.state::<Library>()
        .access(|Session { db, .. }| guard_burst_with_geometries(app, db, false, &geometries))
}

/// Store the current editor layout under a user-chosen name.
pub fn save_layout_snapshot(app: &AppHandle, name: &str) -> Result<storage::LayoutSnapshotSummary> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A layout snapshot needs a name".into());
    }
    app.state::<crate::windows::lifecycle::Coordinator>()
        .ensure_idle()?;
    let geometries = capture_all_live_geometries(app);
    app.state::<Library>().access(|Session { db, .. }| {
        let layouts = editor_group(app, db, &geometries)?;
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
/// [`crate::windows::lifecycle::restore_layout`] runs this before it flushes, so a stale
/// snapshot can never cost the user the windows that are open right now.
pub fn validate_layout_snapshot(app: &AppHandle, snapshot_id: i64) -> Result<()> {
    app.state::<Library>().access(|Session { db, .. }| {
        let Some(payload) = storage::read_layout_snapshot(db, snapshot_id)? else {
            return Err("That layout snapshot no longer exists".into());
        };
        let stored: Vec<WindowSession> = serde_json::from_str(&payload)?;
        plan_rebuild_all(db, stored).map(drop)
    })
}

/// Split existing `windows` rows into live windows (still open on screen) and stale orphaned
/// rows (no live WebView2), so `restore_layout_snapshot` cleans up stale rows too.
fn partition_restore_windows(
    sessions: Vec<WindowSession>,
    is_live: impl Fn(&str) -> bool,
) -> (Vec<WindowSession>, Vec<String>) {
    let mut live = Vec::new();
    let mut stale = Vec::new();
    for layout in sessions {
        if is_live(&layout.id) {
            live.push(layout);
        } else {
            stale.push(layout.id);
        }
    }
    (live, stale)
}

/// Rebuild every window of a snapshot. Documents that no longer exist are skipped rather
/// than failing the whole restore, and the native layer clamps each frame onto a monitor
/// that is still attached.
///
/// The caller must already hold a flush guard and must not be inside another flush round,
/// so this deliberately does not call `Coordinator::ensure_idle`.
///
/// Three phases keep the restore atomic and deadlock-free:
/// 1. Persist every replacement row in one SQLite transaction while the old windows still exist.
/// 2. Construct every replacement WebView2 *outside* [`Library::access`]; if any fails, destroy
///    the partial windows and erase only the new rows so the previous session survives untouched.
/// 3. Erase the old rows, release the flush guard *outside* [`Library::access`], tear down the
///    old windows without closing the standalone outline panel, and reveal the new windows.
pub fn restore_layout_snapshot(
    app: &AppHandle,
    snapshot_id: i64,
    guard: crate::windows::lifecycle::FlushGuard,
) -> Result<()> {
    let manager = app.state::<WindowManager>();
    // Phase 1: plan & save all replacement rows atomically; keep old rows intact until construct succeeds.
    let (old, stale_ids, rebuilt) = app.state::<Library>().access(|Session { db, tracked }| {
        let Some(payload) = storage::read_layout_snapshot(db, snapshot_id)? else {
            return Err("That layout snapshot no longer exists".into());
        };
        let stored: Vec<WindowSession> = serde_json::from_str(&payload)?;
        let mut plan = plan_rebuild_all(db, stored)?;
        // Every restored window gets a brand new label: the old WebView2 instances are still
        // alive until phase 3, and reusing their labels would collide with them.
        for window in &mut plan {
            window.layout.id = manager.next_id();
        }
        let (old, stale_ids) = partition_restore_windows(session::list(db)?, |id| {
            app.get_webview_window(id).is_some()
        });
        let tx = db.transaction()?;
        let mut rebuilt = Vec::with_capacity(plan.len());
        for window in plan {
            for tab in &window.layout.tabs {
                tracked.track_best_effort(&tx, tab.doc_id)?;
            }
            rebuilt.push(save_rebuilt_in_tx(&tx, window)?);
        }
        tx.commit()?;
        Ok((old, stale_ids, rebuilt))
    })?;

    // Phase 2: build every replacement native window outside `Library::access`.
    let mut created = Vec::with_capacity(rebuilt.len());
    for layout in &rebuilt {
        match construct(app, layout) {
            Ok(native) => created.push((layout, native)),
            Err(error) => {
                for (partial_layout, partial_window) in created {
                    let _ = partial_window.destroy();
                    manager.forget(&partial_layout.id);
                }
                let _ = app.state::<Library>().access(|Session { db, .. }| {
                    let tx = db.transaction()?;
                    for layout in &rebuilt {
                        session::erase(&tx, &layout.id)?;
                    }
                    tx.commit()?;
                    Ok(())
                });
                drop(guard);
                return Err(error);
            }
        }
    }
    for (layout, _) in &created {
        acquire_watch(app, layout);
    }

    // Phase 3: drop the old and stale rows, untrack documents no longer open anywhere, release the
    // flush guard outside `Library::access` so newly booting windows calling `window_bootstrap`
    // never race `Coordinator::register_ready`, then tear down the old windows and reveal the new ones.
    app.state::<Library>().access(|Session { db, tracked }| {
        let tx = db.transaction()?;
        for window in &old {
            session::erase(&tx, &window.id)?;
        }
        for stale_id in &stale_ids {
            session::erase(&tx, stale_id)?;
        }
        tx.commit()?;
        for window in &old {
            for tab in &window.tabs {
                if session::recipients(db, tab.doc_id)?.is_empty() {
                    tracked.untrack(tab.doc_id);
                }
            }
        }
        Ok(())
    })?;
    drop(guard);
    for window in &old {
        let _ = destroy_for_restore(app, window);
    }
    app.emit("windows-changed", ())?;
    let total = created.len();
    for (index, (_, native)) in created.into_iter().enumerate() {
        show_when_ready(app, &native, index + 1 == total)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Place;

    fn session(id: &str) -> WindowSession {
        WindowSession::new(id.to_owned())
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

    /// The active viewport has to survive as an *index*: the stored `tab_id`s are recycled by
    /// the rebuild, and a deleted document must be skipped rather than failing the restore.
    #[test]
    fn a_restored_layout_keeps_its_active_viewport_and_skips_deleted_documents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path())?;
        library.access(|Session { db, .. }| {
            let first = storage::insert_scratch(db)?;
            let second = storage::insert_scratch(db)?;
            let mut stored = WindowSession::new("editor-1".into());
            stored.insert_tab(WindowTab::new(first, false), 0);
            stored.insert_tab(WindowTab::new(second, false), 1);
            session::save(db, &mut stored)?;
            // The *second* viewport was the one on screen, so a naive `sync_active` after the
            // ids are cleared would silently fall back to the first.
            let active = stored.tabs[1].tab_id;
            stored.activate(active)?;
            let stored_tab_ids: Vec<i64> = stored.tabs.iter().map(|tab| tab.tab_id).collect();

            // A window whose only document was deleted, and one with nothing left at all.
            let mut gone = WindowSession::new("editor-2".into());
            gone.insert_tab(WindowTab::new(999_999, false), 0);
            let mut also_gone = WindowSession::new("editor-3".into());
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
            let mut emptied = WindowSession::new("editor-4".into());
            emptied.insert_tab(WindowTab::new(999_997, false), 0);
            assert!(plan_rebuild_all(db, vec![emptied]).is_err());
            // An empty window with a folder still has something to restore.
            let mut folder = WindowSession::new("editor-5".into());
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
        let library = Library::open(dir.path(), dir.path())?;
        library.access(|Session { db, .. }| {
            let live_doc = storage::insert_scratch(db)?;
            let mut window = WindowSession::new("editor-1".into());
            window.insert_tab(WindowTab::new(live_doc, false), 0);
            session::save(db, &mut window)?;
            let tab_id = window.tabs[0].tab_id;

            let stale_tab = Closed::Tab {
                window_id: "editor-1".into(),
                position: 0,
                tab: WindowTab::new(999_999, false),
            };
            let mut stale_window = WindowSession::new("editor-7".into());
            stale_window.insert_tab(WindowTab::new(999_998, false), 0);
            let good = Closed::Tab {
                window_id: "editor-1".into(),
                position: 0,
                tab: WindowTab {
                    tab_id,
                    doc_id: live_doc,
                    read_only: false,
                    place: Place::default(),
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
            let mut gone = WindowSession::new("editor-8".into());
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
        let library = Library::open(dir.path(), dir.path())?;
        library.access(|Session { db, .. }| {
            let first = storage::insert_scratch(db)?;
            let second = storage::insert_scratch(db)?;
            let mut closed = WindowSession::new("editor-1".into());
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

    #[test]
    fn restore_partition_separates_live_windows_from_stale_rows() {
        let sessions = vec![
            session("editor-1"),
            session("editor-2"),
            session("editor-3"),
        ];
        let (live, stale) = partition_restore_windows(sessions, |id| id != "editor-2");
        assert_eq!(
            live.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["editor-1", "editor-3"]
        );
        assert_eq!(stale, ["editor-2"]);
    }
}
