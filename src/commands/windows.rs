//! Window and tab lifecycle: bootstrap, the first-frame handshake, tab activation and drags,
//! layout snapshots, the flush/exit handshake, and opening a new standalone window.
use super::Ipc;
use crate::{
    events::emit::{emit_reload, with_library},
    files, folders,
    storage::{self, Place, Session},
    windows::{
        self as win, lifecycle,
        session::{self, WindowKind, WindowSession},
        ActiveEditorContext, AuxWindowsState, CachedOutline, OutlineCache, OutlineEntry,
        ReferenceCard, TabDropTarget, WindowBootstrap, WindowManager, MAX_CARDS,
    },
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[tauri::command(rename_all = "snake_case")]
pub async fn window_bootstrap(app: AppHandle, window: WebviewWindow) -> Ipc<WindowBootstrap> {
    win::require_document_window(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, library, Session { db, .. }| {
        win::bootstrap(app, library, db, &id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn window_first_frame(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: Option<i64>,
) -> Ipc<()> {
    win::require_app_window(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| {
        win::complete_first_frame(app, &id, win::FirstFrameSignal::Rendered(doc_id))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_windows(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<WindowSession>> {
    win::require_editor(&window)?;
    with_library(app, |app, _, Session { db, .. }| {
        win::live_sessions(app, db)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_scratch(app: AppHandle, window: WebviewWindow) -> Ipc<i64> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| {
        let layout = win::update_layout(app, &id, |db, layout| {
            layout.add_scratch(db)?;
            Ok(())
        })?;
        Ok(layout.active_tab.expect("new scratch is active"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn activate_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    let window_id = id.clone();
    let session = win::on_main(&app, move |app| {
        win::update_layout(app, &id, |_, layout| layout.activate(tab_id))
    })
    .await?;
    app.state::<crate::events::EventBus>()
        .emit(quany_protocol::BridgeEvent::DocumentFocus {
            ts_ms: crate::events::now_ms(),
            window_id,
            doc_id: session.active_doc,
        });
    Ok(session)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn move_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| {
        win::update_layout(app, &id, |_, layout| {
            let from = layout.tab_index(tab_id)?;
            let tab = layout.tabs.remove(from);
            layout.tabs.insert(position.min(layout.tabs.len()), tab);
            layout.sync_active();
            Ok(())
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_tab_read_only(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    read_only: bool,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| {
        win::update_layout(app, &id, |_, layout| {
            let position = layout.tab_index(tab_id)?;
            layout.tabs[position].read_only = read_only;
            Ok(())
        })
    })
    .await
}

/// Add a second viewport of a tab this window already holds. `place` opens the clone at an exact
/// position instead of the one the source viewport last wrote back, which is what "open a
/// comparison viewport right here" needs; omitting it keeps the previous behaviour.
#[tauri::command(rename_all = "snake_case")]
pub async fn clone_tab(
    app: AppHandle,
    window: WebviewWindow,
    tab_id: i64,
    place: Option<storage::Place>,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::clone_tab(app, &id, tab_id, place)).await
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum NewWindow {
    Empty,
    Document {
        doc_id: i64,
        read_only: bool,
        /// Inherit the reading position of the viewport that asked for the new window.
        #[serde(default)]
        place: Option<Place>,
    },
    Path {
        path: PathBuf,
    },
}

#[tauri::command(rename_all = "snake_case")]
pub async fn new_standalone_window(
    app: AppHandle,
    window: WebviewWindow,
    target: NewWindow,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let (folder, tab) = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        match target {
            NewWindow::Empty => Ok((None, None)),
            NewWindow::Document {
                doc_id,
                read_only,
                place,
            } => {
                tracked.track(db, doc_id)?;
                let mut tab = session::WindowTab::new(doc_id, read_only);
                if let Some(place) = place {
                    tab.place = place;
                }
                Ok((None, Some(tab)))
            }
            NewWindow::Path { path } => {
                let path = dunce::canonicalize(path)?;
                if path.is_dir() {
                    Ok((Some(path), None))
                } else {
                    let file = files::open_disk_file(db, tracked, &path)?;
                    emit_reload(app, db, &file)?;
                    Ok((None, Some(session::WindowTab::new(file.id, false))))
                }
            }
        }
    })
    .await?;
    win::on_main(&app, move |app| win::open_new_editor(app, folder, tab)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn focus_window_document(
    app: AppHandle,
    window: WebviewWindow,
    window_id: String,
    doc_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, move |app| {
        win::focus_document(app, &window_id, doc_id)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_tab(app: AppHandle, window: WebviewWindow, tab_id: i64) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::close_tab(app, &id, tab_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_editor_window(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::close(app, window.label().to_owned()).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_window_pinned(
    app: AppHandle,
    window: WebviewWindow,
    pinned: bool,
) -> Ipc<WindowSession> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::set_pinned(app, &id, pinned)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_main(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, win::summon_main).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn summon_all_editors(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, win::summon_all_editors).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
) -> Ipc<storage::LayoutSnapshotSummary> {
    win::require_editor(&window)?;
    win::on_main(&app, move |app| win::save_layout_snapshot(app, &name)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_layout_snapshots(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Vec<storage::LayoutSnapshotSummary>> {
    win::require_editor(&window)?;
    win::on_main(&app, win::list_layout_snapshots).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn restore_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::restore_layout(app, snapshot_id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_layout_snapshot(
    app: AppHandle,
    window: WebviewWindow,
    snapshot_id: i64,
) -> Ipc<()> {
    win::require_editor(&window)?;
    win::on_main(&app, move |app| {
        win::delete_layout_snapshot(app, snapshot_id)
    })
    .await
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_app_window(&window)?;
    win::on_main(&app, move |app| win::open_settings(app, &window)).await
}

fn source(window: &WebviewWindow, label: &str) -> Ipc<()> {
    win::require_editor(window)?;
    if window.label() == label {
        Ok(())
    } else {
        Err("Only the source window can drive a tab drag".to_owned())
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn probe_tab_drop(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
) -> Ipc<TabDropTarget> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| win::probe_tab_drop(app, &source_window)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_tab_drop(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::clear_preview(app, &id, None)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn detach_tab(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
    tab_id: i64,
    screen_x: i32,
    screen_y: i32,
    inherit_folder: bool,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| {
        win::detach_tab(
            app,
            &source_window,
            tab_id,
            screen_x,
            screen_y,
            inherit_folder,
        )
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn transfer_tab(
    app: AppHandle,
    window: WebviewWindow,
    source_window: String,
    target_window: String,
    tab_id: i64,
    position: usize,
) -> Ipc<WindowSession> {
    source(&window, &source_window)?;
    win::on_main(&app, move |app| {
        win::transfer_tab(app, &source_window, &target_window, tab_id, position)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn merge_all_windows(
    app: AppHandle,
    window: WebviewWindow,
    target_window: String,
) -> Ipc<WindowSession> {
    source(&window, &target_window)?;
    lifecycle::merge(app, target_window).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reopen_last_closed(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Option<WindowSession>> {
    win::require_editor(&window)?;
    let id = window.label().to_owned();
    win::on_main(&app, move |app| win::reopen_last_closed(app, &id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn acknowledge_window_flush(
    app: AppHandle,
    window: WebviewWindow,
    result: lifecycle::FlushResult,
) -> Ipc<()> {
    win::require_editor(&window)?;
    app.state::<lifecycle::Coordinator>()
        .acknowledge(window.label(), result)
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn request_app_exit(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_editor(&window)?;
    lifecycle::exit(app).await
}

/// The two singleton tool panels the top bar can tear out.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolWindowKind {
    Directory,
    Outline,
}

impl From<ToolWindowKind> for win::ToolKind {
    fn from(kind: ToolWindowKind) -> Self {
        match kind {
            ToolWindowKind::Directory => Self::Directory,
            ToolWindowKind::Outline => Self::Outline,
        }
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_tool_window(
    app: AppHandle,
    window: WebviewWindow,
    kind: ToolWindowKind,
) -> Ipc<()> {
    win::require_editor(&window)?;
    let host = window.label().to_owned();
    let kind: win::ToolKind = kind.into();
    win::on_main(&app, move |app| {
        win::spatial::open_tool_window(app, &host, kind)
    })
    .await
}

/// The document a comparison window should show: an open document id, an absolute path, or a
/// path relative to the host's bound folder.
fn reference_document(
    db: &mut rusqlite::Connection,
    tracked: &mut crate::tracking::TrackedFiles,
    host: &str,
    doc_id: Option<i64>,
    path: Option<String>,
    relative: Option<String>,
) -> crate::error::Result<i64> {
    match (doc_id, path, relative) {
        (Some(doc_id), _, _) => {
            tracked.track(db, doc_id)?;
            Ok(doc_id)
        }
        (None, Some(path), _) => {
            let path = dunce::canonicalize(PathBuf::from(path))?;
            Ok(files::open_disk_file(db, tracked, &path)?.id)
        }
        (None, None, Some(relative)) => {
            let root = session::require(db, host)?
                .folder
                .ok_or("Bind a workspace folder first")?;
            let path = folders::document_in_folder(&root, Path::new(&relative))?;
            Ok(files::open_disk_file(db, tracked, &path)?.id)
        }
        (None, None, None) => Err("Choose a document for the comparison window".into()),
    }
}

/// Open a read-only comparison window beside a host editor.
///
/// Any application window may ask for one: a main editor opens it beside itself, while a tool
/// panel or another comparison window names the host through `target_window` or follows the
/// editor that last had focus. `place` wins over `line`, because a caller that already knows the
/// exact viewport position should not have it rounded to a line and back.
// Six documented parameters plus the two Tauri injects: the IPC surface is the contract, so it
// is kept flat rather than wrapped in a struct the front end would have to learn.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn open_reference_window(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: Option<i64>,
    path: Option<String>,
    relative: Option<String>,
    line: Option<usize>,
    place: Option<storage::Place>,
    target_window: Option<String>,
) -> Ipc<String> {
    win::require_app_window(&window)?;
    let label = window.label().to_owned();
    let host = if win::is_main_editor(&label) {
        label
    } else {
        super::editor_target(app.clone(), target_window).await?
    };
    let placed = place.is_some();
    let owner = host.clone();
    let layout = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let doc = reference_document(db, tracked, &owner, doc_id, path, relative)?;
        let mut layout = WindowSession::new(
            app.state::<WindowManager>().next_reference_id(),
            WindowKind::Reference,
        );
        let mut tab = session::WindowTab::new(doc, true);
        if let Some(place) = place {
            tab.place = place;
        }
        layout.insert_tab(tab, 0);
        session::save(db, &mut layout)?;
        Ok(layout)
    })
    .await?;
    let doc = layout.active_doc;
    let label = win::on_main(&app, move |app| {
        win::spatial::open_reference(app, &host, &layout)
    })
    .await?;
    if !placed {
        if let Some(doc) = doc {
            let target = label.clone();
            win::on_main(&app, move |app| win::jump_to_line(app, &target, doc, line)).await?;
        }
    }
    Ok(label)
}

/// Tear a selection out into a small always-on-top note and return the id of its card.
///
/// A card lives in memory only: no session row, no flush, no exit vote, and closing its window
/// is what releases the excerpt. The excerpt is stored before the window exists, because the
/// card page asks for it on its very first frame.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_reference_card(
    app: AppHandle,
    window: WebviewWindow,
    title: String,
    excerpt: String,
    source_doc: String,
    line: usize,
) -> Ipc<String> {
    win::require_app_window(&window)?;
    let host = window.label().to_owned();
    win::on_main(&app, move |app| {
        let manager = app.state::<WindowManager>();
        if manager.card_count() >= MAX_CARDS {
            return Err(format!("At most {MAX_CARDS} reference cards can stay open").into());
        }
        let id = manager.next_card_id();
        let card = ReferenceCard::new(id.clone(), title, excerpt, source_doc, line);
        manager.store_card(card.clone());
        if let Err(error) = win::spatial::open_card(app, Some(host.as_str()), &card) {
            manager.forget_card(&id);
            return Err(error);
        }
        Ok(id)
    })
    .await
}

/// The excerpt a card window renders on its first frame.
#[tauri::command(rename_all = "snake_case")]
pub fn get_reference_card(
    app: AppHandle,
    window: WebviewWindow,
    card_id: String,
) -> Ipc<ReferenceCard> {
    win::require_app_window(&window)?;
    if !win::is_reference_card(&card_id) {
        return Err("Only a reference card can be read this way".to_owned());
    }
    app.state::<WindowManager>()
        .card(&card_id)
        .ok_or_else(|| format!("The reference card {card_id} is gone"))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_aux_window(app: AppHandle, window: WebviewWindow, label: String) -> Ipc<()> {
    win::require_app_window(&window)?;
    if !(win::is_reference_window(&label)
        || win::is_tool_window(&label)
        || win::is_reference_card(&label))
    {
        return Err("Only a tool, comparison or reference card window can be closed this way".to_owned());
    }
    win::on_main(&app, move |app| {
        win::spatial::discard_auxiliary(app, &label)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reset_pure_layout(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    win::require_app_window(&window)?;
    win::on_main(&app, win::spatial::reset).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_aux_windows(app: AppHandle, window: WebviewWindow) -> Ipc<AuxWindowsState> {
    win::require_app_window(&window)?;
    Ok(win::spatial::state(&app))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_active_editor_context(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<ActiveEditorContext> {
    win::require_app_window(&window)?;
    with_library(app, |app, _, Session { db, .. }| {
        win::active_context(app, db)?
            .ok_or_else(|| crate::error::Error::from("No editor window is available"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub fn publish_outline(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    items: Vec<OutlineEntry>,
    active_index: i32,
) -> Ipc<()> {
    win::require_editor(&window)?;
    let outline = app
        .state::<OutlineCache>()
        .store(doc_id, items, active_index);
    app.emit("outline-changed", outline)
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_cached_outline(app: AppHandle, window: WebviewWindow) -> Ipc<CachedOutline> {
    win::require_app_window(&window)?;
    Ok(app.state::<OutlineCache>().get())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn jump_window_line(
    app: AppHandle,
    window: WebviewWindow,
    target_window: Option<String>,
    doc_id: i64,
    line: usize,
) -> Ipc<()> {
    win::require_app_window(&window)?;
    win::on_main(&app, move |app| {
        let target = match target_window {
            Some(target) => target,
            None => app
                .state::<crate::storage::Library>()
                .access(|Session { db, .. }| {
                    Ok(win::active_context(app, db)?.map(|context| context.window_id))
                })?
                .ok_or("No editor window is available")?,
        };
        if !win::is_main_editor(&target) {
            return Err("The target must be a main editor window".into());
        }
        win::jump_to_line(app, &target, doc_id, Some(line))
    })
    .await
}
