use super::{
    is_editor_window, is_main_editor, on_main, session, WindowManager, WindowSession, QUICK,
    SETTINGS,
};
use crate::{
    commands,
    files::Result,
    storage::{Library, Session},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, MutexGuard,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, EventTarget, Manager};
use tokio::sync::mpsc;

#[derive(Default)]
pub struct Coordinator {
    next_request: AtomicU64,
    round: Mutex<Option<Round>>,
    exit_allowed: AtomicBool,
}

struct Round {
    id: u64,
    pending: HashSet<String>,
    agent_targets: Option<(i64, HashSet<String>)>,
    send: mpsc::UnboundedSender<std::result::Result<(), String>>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum FlushReason {
    CloseWindow,
    MergeWindows,
    Exit,
    Update,
    RestoreLayout,
    PromoteQuickTab { doc_id: i64 },
    AgentDocument { doc_id: i64 },
}

#[derive(Clone, Deserialize, Serialize)]
struct FlushRequest {
    request_id: u64,
    #[serde(flatten)]
    reason: FlushReason,
}

#[derive(Deserialize, Serialize)]
pub struct FlushResult {
    pub request_id: u64,
    pub error: Option<String>,
}

pub struct FlushGuard {
    app: AppHandle,
    id: u64,
    windows: Vec<String>,
}

impl Drop for FlushGuard {
    fn drop(&mut self) {
        let coordinator = self.app.state::<Coordinator>();
        let mut round = coordinator
            .round
            .lock()
            .expect("flush coordinator lock poisoned");
        for id in &self.windows {
            if let Err(error) = self.app.emit_to(
                EventTarget::webview_window(id),
                "window-flush-finished",
                self.id,
            ) {
                eprintln!(
                    "Could not release window {id} from flush {}: {error}",
                    self.id
                );
            }
        }
        *round = None;
    }
}

impl Coordinator {
    fn idle_round(&self) -> Result<MutexGuard<'_, Option<Round>>> {
        let round = self.round.lock().expect("flush coordinator lock poisoned");
        if round.is_some() || self.exit_allowed() {
            return Err("Window changes are paused while QuanY saves its session".into());
        }
        Ok(round)
    }

    pub fn ensure_idle(&self) -> Result<()> {
        self.idle_round().map(|_| ())
    }

    pub(super) fn register_ready(&self, manager: &WindowManager, id: &str) -> Result<()> {
        let round = self.round.lock().expect("flush coordinator lock poisoned");
        if self.exit_allowed()
            || round
                .as_ref()
                .is_some_and(|round| round.agent_targets.is_none())
        {
            return Err("Window changes are paused while QuanY saves its session".into());
        }
        manager
            .ready
            .lock()
            .expect("ready window lock poisoned")
            .insert(id.to_owned());
        Ok(())
    }

    pub fn ensure_editable(&self, window_id: &str, doc_id: i64) -> Result<()> {
        let round = self.round.lock().expect("flush coordinator lock poisoned");
        if self.exit_allowed()
            || round.as_ref().is_some_and(|round| {
                !round.pending.contains(window_id)
                    && round.agent_targets.as_ref().is_none_or(|(target, owners)| {
                        *target == doc_id && owners.contains(window_id)
                    })
            })
        {
            return Err("This editor has finished flushing and is temporarily frozen".into());
        }
        Ok(())
    }

    pub fn exit_allowed(&self) -> bool {
        self.exit_allowed.load(Ordering::Acquire)
    }

    pub fn acknowledge(&self, window_id: &str, result: FlushResult) -> Result<()> {
        let mut round = self.round.lock().expect("flush coordinator lock poisoned");
        let round = round
            .as_mut()
            .filter(|round| round.id == result.request_id)
            .ok_or("Flush request is no longer active")?;
        if !round.pending.remove(window_id) {
            return Err("Window was not awaiting a flush acknowledgement".into());
        }
        round.send.send(match result.error {
            Some(error) => Err(format!("{window_id}: {error}")),
            None => Ok(()),
        })?;
        Ok(())
    }
}

async fn flush(
    app: &AppHandle,
    reason: FlushReason,
    only: Option<String>,
) -> std::result::Result<FlushGuard, String> {
    let (guard, mut receive) = on_main(app, move |app| {
        let coordinator = app.state::<Coordinator>();
        coordinator.ensure_idle()?;
        let manager = app.state::<WindowManager>();
        if let FlushReason::PromoteQuickTab { doc_id } = reason {
            if !manager.is_ready(QUICK) {
                return Err("The quick capture window is not ready".into());
            }
            app.state::<Library>().access(|Session { db, .. }| {
                if session::require(db, QUICK)?.active_doc != Some(doc_id) {
                    return Err(
                        "Only the active quick capture tab can be moved to the main window".into(),
                    );
                }
                Ok(())
            })?;
        }
        let id = coordinator.next_request.fetch_add(1, Ordering::Relaxed) + 1;
        let (send, receive) = mpsc::unbounded_channel();
        let agent_owners = if let FlushReason::AgentDocument { doc_id } = reason {
            Some((
                doc_id,
                app.state::<Library>()
                    .access(|Session { db, .. }| Ok(session::recipients(db, doc_id)?))?,
            ))
        } else {
            None
        };
        let windows = {
            let mut round = coordinator.idle_round()?;
            let mut windows = flush_targets(
                &manager.ready.lock().expect("ready window lock poisoned"),
                only.as_deref(),
            );
            let agent_targets = if let Some((doc_id, owners)) = agent_owners {
                windows.retain(|id| owners.contains(id));
                Some((doc_id, owners.into_iter().collect()))
            } else {
                None
            };
            *round = Some(Round {
                id,
                pending: windows.iter().cloned().collect(),
                agent_targets,
                send,
            });
            windows
        };
        let guard = FlushGuard {
            app: app.clone(),
            id,
            windows,
        };
        for label in &guard.windows {
            app.emit_to(
                EventTarget::webview_window(label),
                "window-flush-request",
                FlushRequest {
                    request_id: id,
                    reason,
                },
            )?;
        }
        Ok((guard, receive))
    })
    .await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        for _ in &guard.windows {
            receive
                .recv()
                .await
                .ok_or("Editor flush channel closed")??;
        }
        Ok::<_, String>(())
    })
    .await
    .map_err(|_| "Timed out waiting for editor windows to flush".to_owned())??;
    Ok(guard)
}

pub async fn flush_document(
    app: &AppHandle,
    doc_id: i64,
) -> std::result::Result<FlushGuard, String> {
    flush(app, FlushReason::AgentDocument { doc_id }, None).await
}

fn flush_targets(ready: &HashSet<String>, only: Option<&str>) -> Vec<String> {
    ready
        .iter()
        .filter(|id| is_editor_window(id) && only.is_none_or(|only| only == id.as_str()))
        .cloned()
        .collect()
}

async fn publish_pending(
    app: &AppHandle,
    only: Option<String>,
    doc_id: Option<i64>,
) -> std::result::Result<(), String> {
    commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
        let ids = {
            let mut query = db.prepare(
                "SELECT DISTINCT d.id FROM documents d
                JOIN window_tabs t ON d.id=t.doc_id WHERE d.pending=1 AND d.path IS NOT NULL
                AND (?1 IS NULL OR t.window_id=?1) AND (?2 IS NULL OR d.id=?2) ORDER BY d.id",
            )?;
            let ids = query
                .query_map(rusqlite::params![only, doc_id], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids
        };
        for id in ids {
            commands::publish_with_events(app, db, tracked, id, None, true)?;
        }
        Ok(())
    })
    .await
}

enum CloseAction {
    Destroy,
    Hide,
    ParkQuick,
    Exit,
}

fn close_action(app: &AppHandle, id: &str) -> Result<CloseAction> {
    if id == QUICK {
        return Ok(CloseAction::ParkQuick);
    }
    for (other, window) in app.webview_windows() {
        if other != id && is_main_editor(&other) && window.is_visible()? {
            return Ok(CloseAction::Destroy);
        }
    }
    app.state::<Library>().access(|Session { db, .. }| {
        Ok(if crate::storage::pref::<bool>(db, "close_to_tray")? {
            CloseAction::Hide
        } else {
            CloseAction::Exit
        })
    })
}

pub async fn close(app: AppHandle, id: String) -> std::result::Result<(), String> {
    let closing = id.clone();
    let action = on_main(&app, move |app| close_action(app, &closing)).await?;
    if matches!(action, CloseAction::Exit) {
        return exit(app).await;
    }
    let _guard = flush(&app, FlushReason::CloseWindow, Some(id.clone())).await?;
    publish_pending(&app, Some(id.clone()), None).await?;
    on_main(&app, move |app| match action {
        CloseAction::Hide => {
            super::guard_burst_on_last_window(app)?;
            super::save_layouts(app)?;
            super::hide(app, &super::live(app, &id)?)
        }
        CloseAction::ParkQuick => super::park_quick(app),
        CloseAction::Destroy => super::close_window(app, &id),
        CloseAction::Exit => unreachable!("exit handled before closing"),
    })
    .await
}

pub async fn merge(app: AppHandle, id: String) -> std::result::Result<WindowSession, String> {
    let _guard = flush(&app, FlushReason::MergeWindows, None).await?;
    publish_pending(&app, None, None).await?;
    on_main(&app, move |app| super::merge_all_windows(app, &id)).await
}

/// Rebuild a stored layout. The snapshot is validated before anything is flushed, so a stale
/// one can never destroy the windows that are open right now, and every unsaved edit is on
/// disk before the windows are torn down.
pub async fn restore_layout(app: AppHandle, snapshot_id: i64) -> std::result::Result<(), String> {
    on_main(&app, move |app| {
        super::validate_layout_snapshot(app, snapshot_id)
    })
    .await?;
    let guard = flush(&app, FlushReason::RestoreLayout, None).await?;
    publish_pending(&app, None, None).await?;
    on_main(&app, move |app| {
        super::restore_layout_snapshot(app, snapshot_id, guard)
    })
    .await
}

pub async fn promote_quick_tab(app: AppHandle, tab_id: i64) -> std::result::Result<(), String> {
    let source = Some(QUICK.to_owned());
    let doc_id = on_main(&app, move |app| {
        app.state::<Library>().access(|Session { db, .. }| {
            let layout = session::require(db, QUICK)?;
            if layout.active_tab != Some(tab_id) {
                return Err(
                    "Only the active quick capture tab can be moved to the main window".into(),
                );
            }
            layout
                .tabs
                .iter()
                .find(|tab| tab.tab_id == tab_id)
                .map(|tab| tab.doc_id)
                .ok_or_else(|| "Tab is not open in this window".into())
        })
    })
    .await?;
    let _guard = flush(
        &app,
        FlushReason::PromoteQuickTab { doc_id },
        source.clone(),
    )
    .await?;
    publish_pending(&app, source, Some(doc_id)).await?;
    on_main(&app, move |app| super::promote_quick_tab(app, tab_id)).await
}

async fn prepare(app: &AppHandle, reason: FlushReason) -> std::result::Result<FlushGuard, String> {
    let guard = flush(app, reason, None).await?;
    publish_pending(app, None, None).await?;
    on_main(app, super::save_layouts).await?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let library = handle.state::<Library>();
        library
            .checkpoint_wal()
            .map_err(|error| error.to_string())?;
        // The Windows installer can exit the process without dropping the SQLite connection.
        library.set_wal(false).map_err(|error| error.to_string())
    })
    .await
    .expect("WAL checkpoint worker aborted")?;
    Ok(guard)
}

pub async fn exit(app: AppHandle) -> std::result::Result<(), String> {
    on_main(&app, super::guard_burst_on_last_window).await?;
    let _guard = prepare(&app, FlushReason::Exit).await?;
    on_main(&app, |app| {
        if let Some(window) = app.get_webview_window(SETTINGS) {
            window.destroy()?;
        }
        if let Some(window) = app.get_webview_window(QUICK) {
            window.destroy()?;
        }
        app.state::<Coordinator>()
            .exit_allowed
            .store(true, Ordering::Release);
        app.exit(0);
        Ok(())
    })
    .await
}

pub async fn install_update(
    app: &AppHandle,
    install: impl FnOnce() -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let _guard = prepare(app, FlushReason::Update).await?;
    let result = install();
    if result.is_err() {
        app.state::<Library>()
            .set_wal(true)
            .map_err(|error| error.to_string())?;
    }
    result
}

pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let id = window.label().to_owned();
    if !is_editor_window(&id) {
        return;
    }
    let app = window.app_handle().clone();
    match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            if !app.state::<Coordinator>().exit_allowed() {
                api.prevent_close();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = close(app.clone(), id.clone()).await {
                        if let Err(delivery) = app.emit_to(
                            EventTarget::webview_window(id),
                            "window-action-error",
                            &error,
                        ) {
                            eprintln!("Could not report the close failure: {delivery}");
                            crate::show_error(&error);
                        }
                    }
                });
            }
        }
        tauri::WindowEvent::Focused(true) => {
            app.state::<crate::document_watch::DocumentWatch>()
                .focus(id.clone());
            // A show/focus call can trigger this while a session transaction is in progress.
            tauri::async_runtime::spawn(async move {
                if let Err(error) = on_main(&app, move |app| {
                    app.state::<Library>()
                        .access(|Session { db, .. }| Ok(session::raise(db, &id)?))
                })
                .await
                {
                    eprintln!("Could not record editor focus: {error}");
                }
            });
        }
        // Moving and resizing fire continuously, so the geometry is only written back once the
        // window settles. `windows-changed` is deliberately not emitted: repainting the other
        // windows in the middle of a drag is exactly the jitter this avoids.
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            super::schedule_geometry(&app, &id);
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_promotion_flush_targets_one_document_in_the_source_window() -> Result<()> {
        let ready = HashSet::from(["editor-1".into(), QUICK.into()]);
        assert_eq!(flush_targets(&ready, Some(QUICK)), [QUICK]);
        let request = FlushRequest {
            request_id: 8,
            reason: FlushReason::PromoteQuickTab { doc_id: 42 },
        };
        assert_eq!(
            serde_json::to_value(request)?,
            serde_json::json!({"request_id": 8,"reason":"promote-quick-tab","doc_id":42})
        );
        let exit = FlushRequest {
            request_id: 9,
            reason: FlushReason::Exit,
        };
        assert_eq!(
            serde_json::to_value(exit)?,
            serde_json::json!({"request_id":9,"reason":"exit"})
        );
        Ok(())
    }

    #[test]
    fn settings_does_not_participate_in_editor_close_or_flush() {
        let ready = HashSet::from(["editor-1".into(), "quick".into(), SETTINGS.into()]);
        let mut targets = flush_targets(&ready, None);
        targets.sort_unstable();
        assert_eq!(targets, ["editor-1", "quick"]);
        assert!(flush_targets(&ready, Some(SETTINGS)).is_empty());
        assert!(!is_editor_window(SETTINGS));
        assert!(is_main_editor("editor-1"));
        assert!(!is_main_editor(QUICK));
        assert!(!is_main_editor(SETTINGS));
    }

    #[test]
    fn accepts_only_one_matching_ack_per_window_and_freezes_acknowledged_editors() -> Result<()> {
        let coordinator = Coordinator::default();
        let (send, mut receive) = mpsc::unbounded_channel();
        *coordinator.round.lock().expect("round") = Some(Round {
            id: 4,
            agent_targets: None,
            pending: HashSet::from(["editor-1".into(), "quick".into()]),
            send,
        });
        assert!(coordinator.ensure_idle().is_err());
        assert!(coordinator.ensure_editable("quick", 42).is_ok());
        assert!(coordinator
            .acknowledge(
                "quick",
                FlushResult {
                    request_id: 3,
                    error: None
                }
            )
            .is_err());
        assert!(coordinator
            .acknowledge(
                "editor-2",
                FlushResult {
                    request_id: 4,
                    error: None
                }
            )
            .is_err());
        coordinator.acknowledge(
            "quick",
            FlushResult {
                request_id: 4,
                error: None,
            },
        )?;
        assert!(receive.try_recv()?.is_ok());
        assert!(coordinator.ensure_editable("quick", 42).is_err());
        assert!(coordinator
            .acknowledge(
                "quick",
                FlushResult {
                    request_id: 4,
                    error: None
                }
            )
            .is_err());
        coordinator.acknowledge(
            "editor-1",
            FlushResult {
                request_id: 4,
                error: Some("stage failed".into()),
            },
        )?;
        assert_eq!(receive.try_recv()?, Err("editor-1: stage failed".into()));
        Ok(())
    }
}
