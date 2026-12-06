//! `WindowManager` and the label guards every window-facing command goes through.
//!
//! The manager used to carry eight independent `Mutex`es as flat fields, so a reader had to
//! remember which lock guarded what and any new state tempted a ninth. Each concern now owns a
//! named holder with its own lock, and the manager only routes to them:
//!
//! * [`FirstFrameGate`] — the anti-flicker gate: a window stays hidden until its first frame (or
//!   a timeout) says it is ready to be shown.
//! * [`TabDragPreview`] — which window is currently highlighted as a cross-window drop target.
//! * [`SearchRegistry`] — the generation counter that cancels a superseded folder search.
//! * [`GeometryDebouncer`] — the ticket that lets only the newest settle of a drag persist.
//! * [`CardStore`] — the excerpts of the torn-out reference cards, dropped with their windows.
//! * `BurstGuard` — the close-burst baseline, in [`super::history`].
use super::{
    card::{CardStore, ReferenceCard},
    session, DocumentJump,
};
use crate::{
    error::Result,
    files::ExternalConflict,
    runtime::RuntimeCapabilities,
    storage::{self, Library},
    windows::lifecycle::Coordinator,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session::WindowSession;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
};
use tauri::{AppHandle, Manager, WebviewWindow};

use super::history::BurstGuard;

pub const SETTINGS: &str = "settings";
/// The singleton directory panel window. It is a transient tool window: it never enters the
/// `windows` table, never flushes and never keeps the application alive.
pub const TOOL_DIRECTORY: &str = "tool-dir";
/// The singleton outline panel window, transient for the same reasons as [`TOOL_DIRECTORY`].
pub const TOOL_OUTLINE: &str = "tool-outline";
pub const TOOL_WINDOWS: [&str; 2] = [TOOL_DIRECTORY, TOOL_OUTLINE];

#[derive(Default)]
pub struct WindowManager {
    next_editor: AtomicU64,
    next_reference: AtomicU64,
    next_card: AtomicU64,
    state: Mutex<WindowState>,
    frames: FirstFrameGate,
    searches: SearchRegistry,
    drag: TabDragPreview,
    geometry: GeometryDebouncer,
    burst: Mutex<BurstGuard>,
    cards: CardStore,
}

/// The three per-window bits that always change together: who bootstrapped, who is on screen and
/// which document a not-yet-loaded window should jump to.
#[derive(Default)]
struct WindowState {
    ready: HashSet<String>,
    visible: HashSet<String>,
    jumps: HashMap<String, DocumentJump>,
    /// The main editor that last held the focus. Tool windows follow it.
    active: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct ShowRequest {
    ticket: u64,
    pub(super) focus: bool,
}

struct FirstFrame {
    doc_id: Option<i64>,
    request: Option<ShowRequest>,
}

/// What [`super::native::show_when_ready`] has to do next.
pub(super) enum ShowStep {
    /// No gate is pending: show the window right away.
    Reveal,
    /// A show request is already queued; it will pick up this focus flag.
    Wait,
    /// A new request was queued under this ticket; the caller arms the timeout for it.
    Armed(u64),
}

pub enum FirstFrameSignal {
    Rendered(Option<i64>),
    Timeout(u64),
}

/// Windows stay hidden until their first frame renders, so no white rectangle ever flashes.
#[derive(Default)]
pub struct FirstFrameGate {
    pending: Mutex<HashMap<String, FirstFrame>>,
    next_show: AtomicU64,
}

impl FirstFrameGate {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, FirstFrame>> {
        self.pending.lock().expect("first frame lock poisoned")
    }

    /// Start waiting for a freshly constructed window.
    pub(super) fn begin(&self, id: &str, doc_id: Option<i64>) {
        self.lock().insert(
            id.to_owned(),
            FirstFrame {
                doc_id,
                request: None,
            },
        );
    }

    pub(super) fn step(&self, id: &str, focus: bool) -> ShowStep {
        let mut frames = self.lock();
        let Some(pending) = frames.get_mut(id) else {
            return ShowStep::Reveal;
        };
        if let Some(request) = &mut pending.request {
            request.focus |= focus;
            return ShowStep::Wait;
        }
        let ticket = self.next_show.fetch_add(1, Ordering::Relaxed);
        pending.request = Some(ShowRequest { ticket, focus });
        ShowStep::Armed(ticket)
    }

    /// Resolve a gate. `None` means the signal did not address this window's current request.
    pub(super) fn complete(&self, id: &str, signal: FirstFrameSignal) -> Option<ShowRequest> {
        let mut frames = self.lock();
        let frame = frames.get(id)?;
        let matches = match signal {
            FirstFrameSignal::Rendered(doc_id) => frame.doc_id == doc_id,
            FirstFrameSignal::Timeout(ticket) => frame
                .request
                .is_some_and(|request| request.ticket == ticket),
        };
        if !matches {
            return None;
        }
        let request = frame.request;
        frames.remove(id);
        request
    }

    pub(super) fn forget(&self, id: &str) {
        self.lock().remove(id);
    }

    /// A hidden window is no longer waiting to be shown, but it still waits for its frame.
    pub(super) fn cancel_request(&self, id: &str) {
        if let Some(pending) = self.lock().get_mut(id) {
            pending.request = None;
        }
    }
}

/// The window currently highlighted as the target of a cross-window tab drag.
#[derive(Default)]
pub struct TabDragPreview(Mutex<HashMap<String, String>>);

impl TabDragPreview {
    pub(super) fn lock(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().expect("tab previews lock poisoned")
    }
}

/// Cancellation tokens for folder searches, one per window.
#[derive(Default)]
pub struct SearchRegistry(Mutex<HashMap<String, Arc<AtomicU64>>>);

impl SearchRegistry {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<AtomicU64>>> {
        self.0.lock().expect("search generations lock poisoned")
    }

    pub(super) fn generation(&self, id: &str) -> Arc<AtomicU64> {
        self.lock().entry(id.to_owned()).or_default().clone()
    }

    pub(super) fn cancel(&self, id: &str) {
        if let Some(generation) = self.lock().get(id) {
            generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(super) fn forget(&self, id: &str) {
        if let Some(generation) = self.lock().remove(id) {
            generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// One ticket per window; only the newest settle of a drag may write its geometry back.
#[derive(Default)]
pub struct GeometryDebouncer(Mutex<HashMap<String, u64>>);

impl GeometryDebouncer {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        self.0.lock().expect("geometry ticket lock poisoned")
    }

    pub(super) fn ticket(&self, id: &str) -> u64 {
        let mut pending = self.lock();
        let ticket = pending.entry(id.to_owned()).or_insert(0);
        *ticket += 1;
        *ticket
    }

    /// Claim a ticket. False means a newer move/resize already superseded it.
    pub(super) fn claim(&self, id: &str, ticket: u64) -> bool {
        let mut pending = self.lock();
        if pending.get(id) != Some(&ticket) {
            return false;
        }
        pending.remove(id);
        true
    }

    pub(super) fn forget(&self, id: &str) {
        self.lock().remove(id);
    }
}

impl WindowManager {
    pub fn next_id(&self) -> String {
        format!(
            "editor-{}",
            self.next_editor.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    /// The label for the next read-only comparison window.
    pub fn next_reference_id(&self) -> String {
        format!(
            "ref-{}",
            self.next_reference.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    /// The label for the next torn-out reference card. Cards are pure memory, so the counter is
    /// never restored: a fresh run starts again at `ref-card-1`.
    pub fn next_card_id(&self) -> String {
        format!(
            "ref-card-{}",
            self.next_card.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    pub fn store_card(&self, card: ReferenceCard) {
        self.cards.insert(card);
    }

    pub fn card(&self, id: &str) -> Option<ReferenceCard> {
        self.cards.get(id)
    }

    pub fn card_count(&self) -> usize {
        self.cards.len()
    }

    /// Drop a card whose window is gone, so its excerpt can never outlive it.
    pub fn forget_card(&self, id: &str) {
        self.cards.remove(id);
    }

    /// Drop every excerpt at once, which is what an exit does once the card windows are gone.
    pub fn forget_all_cards(&self) {
        self.cards.clear();
    }

    /// Keep the id counter ahead of the ids already stored in the library.
    pub(super) fn remember_editor_id(&self, highest: u64) {
        self.next_editor.store(highest, Ordering::Relaxed);
    }

    /// Remember which main editor last held the focus, so `tool-dir` and `tool-outline` can
    /// follow it.
    pub(super) fn set_active_editor(&self, window_id: &str) {
        self.lock().active = Some(window_id.to_owned());
    }

    pub fn active_editor(&self) -> Option<String> {
        self.lock().active.clone()
    }

    fn lock(&self) -> MutexGuard<'_, WindowState> {
        self.state.lock().expect("window state lock poisoned")
    }

    pub fn is_ready(&self, window_id: &str) -> bool {
        self.lock().ready.contains(window_id)
    }

    pub(super) fn mark_ready(&self, window_id: &str) {
        self.lock().ready.insert(window_id.to_owned());
    }

    /// A snapshot of the ready ids, so a caller never holds the manager lock while touching
    /// windows or the library.
    pub(super) fn ready_ids(&self) -> HashSet<String> {
        self.lock().ready.clone()
    }

    pub(super) fn is_visible(&self, window_id: &str) -> bool {
        self.lock().visible.contains(window_id)
    }

    pub(super) fn mark_visible(&self, window_id: &str) {
        self.lock().visible.insert(window_id.to_owned());
    }

    pub(super) fn clear_visible(&self, window_id: &str) {
        self.lock().visible.remove(window_id);
    }

    /// Take the pending jump for a window that is bootstrapping.
    pub(super) fn take_jump(&self, window_id: &str) -> Option<DocumentJump> {
        self.lock().jumps.remove(window_id)
    }

    pub(super) fn remember_jump(&self, window_id: &str, jump: DocumentJump) {
        self.lock().jumps.insert(window_id.to_owned(), jump);
    }

    pub(super) fn frames(&self) -> &FirstFrameGate {
        &self.frames
    }

    pub(super) fn drag(&self) -> &TabDragPreview {
        &self.drag
    }

    pub(super) fn geometry(&self) -> &GeometryDebouncer {
        &self.geometry
    }

    pub(super) fn burst(&self) -> &Mutex<BurstGuard> {
        &self.burst
    }

    pub fn search_generation(&self, window_id: &str) -> Arc<AtomicU64> {
        self.searches.generation(window_id)
    }

    pub fn cancel_search(&self, window_id: &str) {
        self.searches.cancel(window_id);
    }

    /// Drop every trace of a window that was destroyed.
    pub(super) fn forget(&self, window_id: &str) {
        let mut state = self.lock();
        state.visible.remove(window_id);
        state.jumps.remove(window_id);
        state.ready.remove(window_id);
        if state.active.as_deref() == Some(window_id) {
            state.active = None;
        }
        drop(state);
        self.frames.forget(window_id);
        self.geometry.forget(window_id);
        self.searches.forget(window_id);
    }

    fn bootstrap(
        &self,
        coordinator: &Coordinator,
        library: &Library,
        db: &rusqlite::Connection,
        id: &str,
        capabilities: RuntimeCapabilities,
        listed: impl Fn(&str) -> bool,
    ) -> Result<WindowBootstrap> {
        let mut windows = list_windows(db, listed)?;
        let layout = windows
            .iter()
            .find(|layout| layout.id == id)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?
            .clone();
        let active_document = layout
            .active_doc
            .map(|doc_id| library.document(db, doc_id))
            .transpose()?;
        // A comparison window bootstraps from its own row, but the session it hands the front
        // end only lists the main editors: panels are not windows the user can switch between.
        windows.retain(|window| window.kind == session::WindowKind::Editor);
        let snapshot = WindowBootstrap {
            layout,
            prefs: storage::prefs(db)?,
            active_document,
            windows,
            documents: storage::list_documents(db)?,
            capabilities,
            jump: self.take_jump(id),
            conflicts: Vec::new(),
        };
        coordinator.register_ready(self, id)?;
        Ok(snapshot)
    }
}

fn numbered(label: &str, prefix: &str) -> bool {
    label.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// `editor-N`: a normal main editor. It decides the exit policy, participates in
/// `merge_all_windows`, the close-burst guard and layout snapshots.
pub fn is_main_editor(label: &str) -> bool {
    numbered(label, "editor-")
}

/// `ref-N`: a light read-only comparison window.
pub fn is_reference_window(label: &str) -> bool {
    numbered(label, "ref-")
}

/// A transient tool panel (`tool-dir`, `tool-outline`): no session rows, no flush, no exit vote.
pub fn is_tool_window(label: &str) -> bool {
    TOOL_WINDOWS.contains(&label)
}

/// `ref-card-N`: a torn-out reference note. It renders an excerpt rather than a document, so it
/// is neither an editor window nor a docked panel: no session row, no flush, no exit vote, and
/// destroying it only releases the excerpt it holds.
pub fn is_reference_card(label: &str) -> bool {
    numbered(label, "ref-card-")
}

/// Every window that holds document viewports: main editors and reference windows.
pub fn is_editor_window(label: &str) -> bool {
    is_main_editor(label) || is_reference_window(label)
}

pub fn is_app_window(label: &str) -> bool {
    is_editor_window(label) || is_tool_window(label) || is_reference_card(label) || label == SETTINGS
}

pub fn require_app_window(window: &WebviewWindow) -> std::result::Result<(), String> {
    if is_app_window(window.label()) {
        Ok(())
    } else {
        Err("This command requires a QuanY application window".to_owned())
    }
}

/// Mutating commands stay reserved to main editors; a read-only comparison window may not
/// stage, close tabs or rearrange the workspace.
pub fn require_editor(window: &WebviewWindow) -> std::result::Result<(), String> {
    if is_main_editor(window.label()) {
        Ok(())
    } else {
        Err("This command requires a QuanY editor window".to_owned())
    }
}

/// Commands a reference window may call: bootstrapping and reading the document it mirrors.
pub fn require_document_window(window: &WebviewWindow) -> std::result::Result<(), String> {
    if is_editor_window(window.label()) {
        Ok(())
    } else {
        Err("This command requires a QuanY document window".to_owned())
    }
}

/// Run an action on the main thread and wait for it, which is where every native window call and
/// every library transaction has to happen.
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

/// The main editor a panel should follow: which folder it has bound, which document and
/// viewport are active. Broadcast as `active-editor-changed`, and returned by
/// `get_active_editor_context` so a freshly opened panel starts from the right place.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ActiveEditorContext {
    pub window_id: String,
    pub folder: Option<PathBuf>,
    pub active_doc: Option<i64>,
    pub active_tab: Option<i64>,
}

impl ActiveEditorContext {
    pub(super) fn of(layout: &WindowSession) -> Self {
        Self {
            window_id: layout.id.clone(),
            folder: layout.folder.clone(),
            active_doc: layout.active_doc,
            active_tab: layout.active_tab,
        }
    }
}

/// Resolve the active main editor: the one that last held the focus when it is still live,
/// otherwise the most recently used live main editor.
pub fn active_context(
    app: &AppHandle,
    db: &rusqlite::Connection,
) -> Result<Option<ActiveEditorContext>> {
    let preferred = app.state::<WindowManager>().active_editor();
    let sessions = session::list(db)?;
    let live_main = |layout: &WindowSession| {
        is_main_editor(&layout.id) && app.get_webview_window(&layout.id).is_some()
    };
    let active = preferred
        .and_then(|id| sessions.iter().find(|layout| layout.id == id))
        .filter(|layout| live_main(layout))
        .or_else(|| sessions.iter().rev().find(|layout| live_main(layout)));
    Ok(active.map(ActiveEditorContext::of))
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
    conflicts: Vec<ExternalConflict>,
}

pub(super) fn list_windows(
    db: &rusqlite::Connection,
    listed: impl Fn(&str) -> bool,
) -> Result<Vec<WindowSession>> {
    Ok(session::list(db)?
        .into_iter()
        .filter(|layout| listed(&layout.id))
        .collect())
}

pub(super) fn listed_window(app: &AppHandle, id: &str) -> bool {
    app.get_webview_window(id).is_some()
}

pub fn live_sessions(app: &AppHandle, db: &rusqlite::Connection) -> Result<Vec<WindowSession>> {
    Ok(list_windows(db, |id| listed_window(app, id))?
        .into_iter()
        .filter(|layout| layout.kind == session::WindowKind::Editor)
        .collect())
}

pub fn bootstrap(
    app: &AppHandle,
    library: &Library,
    db: &rusqlite::Connection,
    id: &str,
) -> Result<WindowBootstrap> {
    super::live(app, id)?;
    let capabilities = app.state::<crate::runtime::RuntimeProfile>().capabilities;
    let mut snapshot = app.state::<WindowManager>().bootstrap(
        &app.state::<Coordinator>(),
        library,
        db,
        id,
        capabilities,
        |label| label == id || listed_window(app, label),
    )?;
    let watches = crate::events::emit::watch(app);
    snapshot.conflicts = snapshot
        .layout
        .tabs
        .iter()
        .filter_map(|tab| watches.conflict(tab.doc_id))
        .collect();
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Library, Session};
    use session::WindowKind;

    #[test]
    fn bootstrap_packs_the_active_document_and_registers_only_a_valid_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        let manager = WindowManager::default();
        let coordinator = Coordinator::default();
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
                    edits: vec![crate::patch::Edit {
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
            storage::set_pref(db, "ui_scale", &storage::UiScale::Large)?;
            assert!(manager
                .bootstrap(&coordinator, &library, db, "editor-2", capabilities, |_| {
                    true
                })
                .is_err());
            assert!(!manager.is_ready("editor-2"));
            let bootstrap =
                manager.bootstrap(&coordinator, &library, db, &layout.id, capabilities, |_| {
                    true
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
    fn settings_has_app_access_without_editor_access() {
        for label in ["editor-1", "editor-42"] {
            assert!(is_app_window(label));
            assert!(is_editor_window(label));
            assert!(is_main_editor(label));
            assert!(!is_reference_window(label));
            assert!(!is_tool_window(label));
        }
        assert!(is_app_window(SETTINGS));
        assert!(!is_editor_window(SETTINGS));
        for label in ["other", "editor-", "editor-test", "settings-2"] {
            assert!(!is_app_window(label));
            assert!(!is_editor_window(label));
        }
    }

    /// A reference window holds a document viewport but never votes on exit or merges, and a
    /// tool window is a panel rather than a document window.
    #[test]
    fn reference_and_tool_labels_stay_outside_the_main_editor_guards() {
        for label in ["ref-1", "ref-27"] {
            assert!(is_reference_window(label));
            assert!(is_editor_window(label));
            assert!(is_app_window(label));
            assert!(!is_main_editor(label));
            assert!(!is_tool_window(label));
        }
        for label in [TOOL_DIRECTORY, TOOL_OUTLINE] {
            assert!(is_tool_window(label));
            assert!(is_app_window(label));
            assert!(!is_editor_window(label));
            assert!(!is_main_editor(label));
            assert!(!is_reference_window(label));
        }
        for label in ["ref-", "ref-x", "tool-other", "tool-dir-2"] {
            assert!(!is_reference_window(label));
            assert!(!is_tool_window(label));
            assert!(!is_editor_window(label));
        }
    }

    /// A reference card is an application window the front end may talk to, but it is not a
    /// document window and never counts as a docked panel.
    #[test]
    fn reference_card_labels_are_app_windows_without_a_viewport() {
        for label in ["ref-card-1", "ref-card-42"] {
            assert!(is_reference_card(label));
            assert!(is_app_window(label));
            assert!(!is_editor_window(label));
            assert!(!is_main_editor(label));
            assert!(!is_reference_window(label));
            assert!(!is_tool_window(label));
        }
        for label in ["ref-card-", "ref-card-x", "ref-cardx-1", "ref-1"] {
            assert!(!is_reference_card(label));
        }
        // The comparison-window prefix must not swallow card labels, and vice versa.
        assert!(is_reference_window("ref-7") && !is_reference_card("ref-7"));
    }

    /// Every card id is fresh, and a destroyed card takes its excerpt with it.
    #[test]
    fn cards_get_fresh_ids_and_are_forgotten_when_closed() {
        let manager = WindowManager::default();
        let first = manager.next_card_id();
        let second = manager.next_card_id();
        assert_eq!((first.as_str(), second.as_str()), ("ref-card-1", "ref-card-2"));
        manager.store_card(ReferenceCard::new(
            first.clone(),
            "标题".into(),
            "摘录".into(),
            "draft".into(),
            3,
        ));
        assert_eq!(manager.card_count(), 1);
        assert_eq!(manager.card(&first).map(|card| card.line), Some(3));
        manager.forget_card(&first);
        assert_eq!(manager.card_count(), 0);
        assert!(manager.card(&first).is_none());
    }

    /// The gate keeps the newest focus flag and resolves exactly once.
    #[test]
    fn the_first_frame_gate_arms_once_and_resolves_by_ticket() {
        let gate = FirstFrameGate::default();
        gate.begin("editor-1", Some(7));
        let ShowStep::Armed(ticket) = gate.step("editor-1", true) else {
            panic!("the first request arms the gate");
        };
        assert!(matches!(gate.step("editor-1", true), ShowStep::Wait));
        // A stale ticket must not resolve the gate, and keeps it armed.
        assert!(gate
            .complete("editor-1", FirstFrameSignal::Timeout(ticket + 1))
            .is_none());
        let request = gate.complete("editor-1", FirstFrameSignal::Timeout(ticket));
        assert!(request.is_some_and(|request| request.focus));
        // A resolved gate falls back to showing windows immediately.
        assert!(matches!(gate.step("editor-1", true), ShowStep::Reveal));
    }

    #[test]
    fn a_rendered_signal_only_matches_the_document_it_was_waiting_for() {
        let gate = FirstFrameGate::default();
        gate.begin("editor-1", Some(7));
        assert!(matches!(gate.step("editor-1", false), ShowStep::Armed(_)));
        assert!(gate
            .complete("editor-1", FirstFrameSignal::Rendered(Some(8)))
            .is_none());
        assert!(gate
            .complete("editor-1", FirstFrameSignal::Rendered(Some(7)))
            .is_some());
    }
}
