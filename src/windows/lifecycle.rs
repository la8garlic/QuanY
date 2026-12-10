use super::{
    is_main_editor, is_outline_window, on_main, session, WindowManager, WindowSession, TOOL_OUTLINE,
};
use crate::{
    error::Result,
    events::emit::{publish_with_events, with_library},
    language::tr,
    storage::{Library, Session},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, EventTarget, Manager};
use tokio::sync::{mpsc, Notify};

/// Which stage of shutting down the process is in.
///
/// `Idle` is normal operation. `Draining` starts once every unsaved edit is on disk and the
/// windows are being torn down, so no new window may register, become editable or start a flush.
/// `Allowed` is set only after all of them reported `Destroyed`, which is the single moment the
/// runtime may leave its message loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum ExitPhase {
    Idle = 0,
    Draining = 1,
    Allowed = 2,
}

impl ExitPhase {
    fn load(phase: u8) -> Self {
        match phase {
            x if x == Self::Draining as u8 => Self::Draining,
            x if x == Self::Allowed as u8 => Self::Allowed,
            _ => Self::Idle,
        }
    }
}

/// The windows still expected to report `Destroyed`, plus the wake-up once the set empties.
///
/// It lives behind an `Arc` so awaiting the drain never borrows `AppHandle` state across an
/// `await` point and a finished exit can be inspected from any thread.
#[derive(Default)]
struct ExitDrain {
    phase: AtomicU8,
    pending: Mutex<HashSet<String>>,
    drained: Notify,
}

impl ExitDrain {
    fn lock_pending(&self) -> MutexGuard<'_, HashSet<String>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn phase(&self) -> ExitPhase {
        ExitPhase::load(self.phase.load(Ordering::Acquire))
    }

    /// Freeze the coordinator and remember which windows must be counted; `true` means the caller
    /// has to wait for `Destroyed` events, `false` means there was nothing to destroy.
    fn begin(&self, labels: impl IntoIterator<Item = String>) -> bool {
        let waiting = {
            let mut pending = self.lock_pending();
            pending.clear();
            pending.extend(labels);
            !pending.is_empty()
        };
        self.phase
            .store(ExitPhase::Draining as u8, Ordering::Release);
        waiting
    }

    fn note_destroyed(&self, label: &str) {
        let emptied = {
            let mut pending = self.lock_pending();
            pending.remove(label);
            pending.is_empty()
        };
        if emptied {
            self.drained.notify_waiters();
        }
    }

    async fn wait_until_drained(&self) {
        loop {
            // Register the wake-up *before* re-reading the set: a `Destroyed` arriving between
            // the two would otherwise be lost and the wait would hang until the timeout.
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let empty = self.lock_pending().is_empty();
            if empty {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Default)]
pub struct Coordinator {
    next_request: AtomicU64,
    round: Mutex<Option<Round>>,
    idle_notify: Notify,
    checkpointed: AtomicBool,
    prompting_force: AtomicBool,
    force_exiting: AtomicBool,
    force_closing: Mutex<HashSet<String>>,
    exit: Arc<ExitDrain>,
}

struct PromptGuard<'a>(&'a AtomicBool);

impl Drop for PromptGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct ForceCloseGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    id: String,
}

impl Drop for ForceCloseGuard<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

struct Round {
    id: u64,
    reason: FlushReason,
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
        let mut round = coordinator.lock_round();
        if coordinator.is_exiting() {
            // The windows are already being destroyed: waking them with a flush event would only
            // try to deliver to WebViews that are gone and print a pointless error per window.
            *round = None;
            coordinator.idle_notify.notify_waiters();
            return;
        }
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
        coordinator.idle_notify.notify_waiters();
    }
}

impl Coordinator {
    fn lock_round(&self) -> MutexGuard<'_, Option<Round>> {
        self.round.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_force_closing(&self) -> MutexGuard<'_, HashSet<String>> {
        self.force_closing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn try_begin_prompt(&self) -> Option<PromptGuard<'_>> {
        self.prompting_force
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| PromptGuard(&self.prompting_force))
    }

    fn begin_force_close(&self, window_id: &str) -> Option<ForceCloseGuard<'_>> {
        let mut closing = self.lock_force_closing();
        if !closing.insert(window_id.to_owned()) {
            return None;
        }
        Some(ForceCloseGuard {
            set: &self.force_closing,
            id: window_id.to_owned(),
        })
    }

    fn is_force_closing(&self, window_id: &str) -> bool {
        self.lock_force_closing().contains(window_id)
    }

    fn idle_round(&self) -> Result<MutexGuard<'_, Option<Round>>> {
        let round = self.lock_round();
        if round.is_some() || self.is_exiting() {
            return Err("Window changes are paused while QuanY saves its session".into());
        }
        Ok(round)
    }

    pub fn ensure_idle(&self) -> Result<()> {
        self.idle_round().map(|_| ())
    }

    pub(super) fn register_ready(&self, manager: &WindowManager, id: &str) -> Result<()> {
        let round = self.lock_round();
        if self.is_exiting()
            || round
                .as_ref()
                .is_some_and(|round| round.agent_targets.is_none())
        {
            return Err("Window changes are paused while QuanY saves its session".into());
        }
        manager.mark_ready(id);
        Ok(())
    }

    pub fn ensure_editable(&self, window_id: &str, doc_id: i64) -> Result<()> {
        let round = self.lock_round();
        if self.is_exiting()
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

    /// True from the moment the windows start being destroyed until the process is gone, which is
    /// what every "may I still open/flush a window?" check has to ask.
    pub fn is_exiting(&self) -> bool {
        self.exit.phase() != ExitPhase::Idle
    }

    /// True once WAL has been checkpointed and disabled for exit/update, or once draining starts.
    /// Any late async SQLite write must abort when this returns `true`.
    pub fn writes_blocked(&self) -> bool {
        self.is_exiting() || self.checkpointed.load(Ordering::Acquire)
    }

    pub fn mark_checkpointed(&self) {
        self.checkpointed.store(true, Ordering::Release);
    }

    pub fn clear_checkpointed(&self) {
        self.checkpointed.store(false, Ordering::Release);
    }

    /// True only once every window reported `Destroyed`; the message loop may then be left.
    pub fn exit_allowed(&self) -> bool {
        self.exit.phase() == ExitPhase::Allowed
    }

    /// Enter the draining stage and record the windows whose `Destroyed` the caller will wait for.
    /// Returns whether there is anything to wait for.
    pub fn begin_exit_drain(&self, labels: impl IntoIterator<Item = String>) -> bool {
        let waiting = self.exit.begin(labels);
        self.idle_notify.notify_waiters();
        waiting
    }

    pub fn note_window_destroyed(&self, label: &str) {
        self.exit.note_destroyed(label);
    }

    pub fn is_window_pending(&self, window_id: &str) -> bool {
        self.lock_round()
            .as_ref()
            .is_some_and(|round| round.pending.contains(window_id))
    }

    pub fn active_round_interactive(&self) -> bool {
        self.lock_round()
            .as_ref()
            .is_some_and(|round| !matches!(round.reason, FlushReason::AgentDocument { .. }))
    }

    /// Unblock an active flush round if a window is destroyed/crashed before acknowledging, so
    /// `flush()` cannot stall for the full timeout.
    pub fn cancel_pending_window(&self, window_id: &str) {
        let mut round = self.lock_round();
        if let Some(round) = round.as_mut() {
            if round.pending.remove(window_id) {
                let _ = round.send.send(Ok(()));
            }
        }
    }

    /// Abort the active flush round immediately (for emergency force close/exit).
    pub fn abort_round(&self, reason: &str) {
        let mut round = self.lock_round();
        if let Some(round) = round.as_mut() {
            round.pending.clear();
            let _ = round.send.send(Err(reason.to_owned()));
        }
    }

    /// Wait up to `timeout` for the active flush round to finish, aborting immediately on exit.
    pub async fn wait_idle(&self, timeout: Duration) -> std::result::Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_exiting() {
                return Err("Window changes are paused while QuanY saves its session".into());
            }
            let busy = {
                let round = self.lock_round();
                round.is_some()
            };
            if !busy {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("Window changes are paused while QuanY saves its session".into());
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return Err("Window changes are paused while QuanY saves its session".into());
            }
        }
    }

    /// Resolve once every window recorded by [`Self::begin_exit_drain`] has reported `Destroyed`.
    /// The caller bounds this with a timeout so a lost event can never keep the process alive.
    pub async fn wait_windows_destroyed(&self) {
        self.exit.wait_until_drained().await;
    }

    pub fn allow_exit(&self) {
        self.exit
            .phase
            .store(ExitPhase::Allowed as u8, Ordering::Release);
    }

    pub fn acknowledge(&self, window_id: &str, result: FlushResult) -> Result<()> {
        let mut round = self.lock_round();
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

const AGENT_FLUSH_WAIT: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(8);
const BUSY_RETRY_WAIT: Duration = Duration::from_millis(600);
const FORCE_MAIN_WAIT: Duration = Duration::from_millis(1200);
const FORCE_DESTROY_WAIT: Duration = Duration::from_millis(1200);

enum FlushAttemptError {
    Busy(String),
    Failed(String),
}

async fn try_flush(
    app: &AppHandle,
    reason: FlushReason,
    only: Option<String>,
) -> std::result::Result<FlushGuard, FlushAttemptError> {
    let (guard, mut receive) = on_main(app, move |app| {
        let coordinator = app.state::<Coordinator>();
        coordinator.ensure_idle()?;
        let manager = app.state::<WindowManager>();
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
            let mut windows = flush_targets(&manager.ready_ids(), only.as_deref());
            let agent_targets = if let Some((doc_id, owners)) = agent_owners {
                windows.retain(|id| owners.contains(id));
                Some((doc_id, owners.into_iter().collect()))
            } else {
                None
            };
            *round = Some(Round {
                id,
                reason,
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
    .await
    .map_err(|message| {
        if message == "Window changes are paused while QuanY saves its session" {
            FlushAttemptError::Busy(message)
        } else {
            FlushAttemptError::Failed(message)
        }
    })?;
    tokio::time::timeout(FLUSH_TIMEOUT, async {
        for _ in &guard.windows {
            receive
                .recv()
                .await
                .ok_or("Editor flush channel closed")??;
        }
        Ok::<_, String>(())
    })
    .await
    .map_err(|_| {
        FlushAttemptError::Failed("Timed out waiting for editor windows to flush".to_owned())
    })?
    .map_err(FlushAttemptError::Failed)?;
    Ok(guard)
}

async fn flush(
    app: &AppHandle,
    reason: FlushReason,
    only: Option<String>,
) -> std::result::Result<FlushGuard, String> {
    try_flush(app, reason, only)
        .await
        .map_err(|error| match error {
            FlushAttemptError::Busy(message) | FlushAttemptError::Failed(message) => message,
        })
}

async fn flush_interactive(
    app: &AppHandle,
    reason: FlushReason,
    only: Option<String>,
) -> std::result::Result<FlushGuard, FlushAttemptError> {
    match try_flush(app, reason, only.clone()).await {
        Err(FlushAttemptError::Busy(_)) => {
            let coordinator = app.state::<Coordinator>();
            if coordinator.wait_idle(BUSY_RETRY_WAIT).await.is_ok() {
                try_flush(app, reason, only).await
            } else {
                Err(FlushAttemptError::Busy(
                    "Window changes are paused while QuanY saves its session".to_owned(),
                ))
            }
        }
        other => other,
    }
}

pub async fn flush_document(
    app: &AppHandle,
    doc_id: i64,
) -> std::result::Result<FlushGuard, String> {
    let deadline = Instant::now() + AGENT_FLUSH_WAIT;
    let coordinator = app.state::<Coordinator>();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        coordinator.wait_idle(remaining).await?;
        match try_flush(app, FlushReason::AgentDocument { doc_id }, None).await {
            Ok(guard) => return Ok(guard),
            Err(FlushAttemptError::Busy(message)) => {
                if coordinator.is_exiting()
                    || deadline.saturating_duration_since(Instant::now()).is_zero()
                {
                    return Err(message);
                }
            }
            Err(FlushAttemptError::Failed(message)) => return Err(message),
        }
    }
}

fn flush_targets(ready: &HashSet<String>, only: Option<&str>) -> Vec<String> {
    ready
        .iter()
        .filter(|id| is_main_editor(id) && only.is_none_or(|only| only == id.as_str()))
        .cloned()
        .collect()
}

async fn publish_pending(
    app: &AppHandle,
    only: Option<String>,
    doc_id: Option<i64>,
) -> std::result::Result<(), String> {
    with_library(app.clone(), move |app, _, Session { db, tracked }| {
        let ids = crate::db::documents::pending_documents(db, only.as_deref(), doc_id)?;
        for id in ids {
            publish_with_events(app, db, tracked, id, None, true)?;
        }
        Ok(())
    })
    .await
}

enum CloseAction {
    Destroy,
    Hide,
    Exit,
}

fn close_action(app: &AppHandle, id: &str) -> Result<CloseAction> {
    if app
        .webview_windows()
        .keys()
        .any(|other| other != id && is_main_editor(other))
    {
        return Ok(CloseAction::Destroy);
    }
    app.state::<Library>().access(|Session { db, .. }| {
        Ok(if crate::storage::pref::<bool>(db, "close_to_tray")? {
            CloseAction::Hide
        } else {
            CloseAction::Exit
        })
    })
}

enum CloseOutcome {
    Cancelled,
    Error(String),
}

fn friendly_lifecycle_error(raw: &str) -> String {
    if raw == "Window changes are paused while QuanY saves its session" {
        return tr(
            "泉涌正在保存当前会话，请稍后再试。",
            "QuanY is saving your session. Please try again in a moment.",
        )
        .to_owned();
    }
    if raw == "Timed out waiting for editor windows to flush" {
        return tr(
            "等待编辑窗口完成保存超时。",
            "Timed out waiting for editor windows to finish saving.",
        )
        .to_owned();
    }
    if raw == "Editor flush channel closed" {
        return tr(
            "编辑窗口保存通道已中断。",
            "The editor save channel was interrupted.",
        )
        .to_owned();
    }
    if raw == "This editor has finished flushing and is temporarily frozen" {
        return tr(
            "当前窗口正在保存并暂停编辑，请稍候。",
            "This editor is finishing a save and is temporarily paused.",
        )
        .to_owned();
    }
    if raw.contains("WAL checkpoint") || raw.contains("journal mode") {
        return tr(
            "本地稿本数据库正忙，无法完成落盘整理。",
            "The local library database is busy and could not finish checkpointing.",
        )
        .to_owned();
    }
    raw.to_owned()
}

async fn prompt_force_close(app: &AppHandle, detail: &str) -> bool {
    let coordinator = app.state::<Coordinator>();
    let Some(_prompt) = coordinator.try_begin_prompt() else {
        return false;
    };
    let friendly = friendly_lifecycle_error(detail);
    let title = tr("泉涌 · 强制关闭窗口", "QuanY · Force Close Window");
    let description = format!(
        "{}\n\n{friendly}",
        tr(
            "当前窗口未能及时完成保存或已无响应。\n\n是否强制关闭该窗口？（已同步到本地数据库的修改仍会保留）",
            "This window failed to save in time or is no longer responding.\n\nForce close the window anyway? (Changes already staged to the local database will be preserved.)"
        )
    );
    let result = rfd::AsyncMessageDialog::new()
        .set_title(title)
        .set_description(&description)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        .await;
    matches!(
        result,
        rfd::MessageDialogResult::Yes | rfd::MessageDialogResult::Ok
    )
}

async fn prompt_force_exit(app: &AppHandle, detail: &str) -> bool {
    let coordinator = app.state::<Coordinator>();
    let Some(_prompt) = coordinator.try_begin_prompt() else {
        return false;
    };
    let friendly = friendly_lifecycle_error(detail);
    let title = tr("泉涌 · 强制退出", "QuanY · Force Quit");
    let description = format!(
        "{}\n\n{friendly}",
        tr(
            "部分窗口未能及时保存当前会话或已无响应。\n\n是否强制退出泉涌？（已同步到本地数据库的修改仍会保留）",
            "Some windows did not respond or failed to flush before exiting.\n\nForce quit QuanY anyway? (Changes already staged to the local database will be preserved.)"
        )
    );
    let result = rfd::AsyncMessageDialog::new()
        .set_title(title)
        .set_description(&description)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        .await;
    matches!(
        result,
        rfd::MessageDialogResult::Yes | rfd::MessageDialogResult::Ok
    )
}

fn force_destroy_fallback(app: &AppHandle, id: &str) {
    if let Some(Err(error)) = app
        .state::<Library>()
        .try_access(|Session { db, .. }| Ok(super::session::erase(db, id)?))
    {
        eprintln!("Could not erase session row during force close of {id}: {error}");
    }
    let _ = super::clear_preview(app, id, None);
    if let Some(window) = app.get_webview_window(id) {
        let _ = window.hide();
        let _ = AsRef::<tauri::Webview>::as_ref(&window).close();
        let _ = window.destroy();
    }
    app.state::<WindowManager>().forget(id);
    let _ = super::outline_window::close_if_no_editors(app, id);
    let _ = app.emit("windows-changed", ());
}

pub async fn force_close(app: AppHandle, id: String) -> std::result::Result<(), String> {
    app.state::<WindowManager>().mark_crashed(&id);
    let coordinator = app.state::<Coordinator>();
    coordinator.cancel_pending_window(&id);
    if coordinator.is_exiting() {
        return Ok(());
    }
    let Some(_closing_guard) = coordinator.begin_force_close(&id) else {
        return Ok(());
    };
    if coordinator.is_window_pending(&id) {
        coordinator.abort_round("Window force closed");
    }
    let check_id = id.clone();
    let action = on_main(&app, move |app| close_action(app, &check_id)).await;
    match action {
        Ok(CloseAction::Exit) => force_exit(app.clone()).await,
        Ok(CloseAction::Hide) => {
            on_main(&app, move |app| {
                let _ = super::guard_burst_on_last_window(app);
                super::native::try_save_layouts(app);
                let _ = super::outline_window::close_outline(app);
                if let Ok(window) = super::live(app, &id) {
                    if super::native::hide(app, &window).is_err() {
                        force_destroy_fallback(app, &id);
                    }
                }
                Ok(())
            })
            .await
        }
        Ok(CloseAction::Destroy) | Err(_) => {
            on_main(&app, move |app| {
                if let Err(error) = super::close_window(app, &id) {
                    eprintln!("Force close fallback for {id}: {error}");
                    force_destroy_fallback(app, &id);
                }
                Ok(())
            })
            .await
        }
    }
}

async fn close_with_outcome(app: AppHandle, id: String) -> std::result::Result<(), CloseOutcome> {
    {
        let coordinator = app.state::<Coordinator>();
        if coordinator.is_exiting() || coordinator.is_force_closing(&id) {
            return Ok(());
        }
    }
    let closing = id.clone();
    let initial = match on_main(&app, move |app| close_action(app, &closing)).await {
        Ok(action) => action,
        Err(error) => {
            if prompt_force_close(&app, &error).await {
                return force_close(app, id).await.map_err(CloseOutcome::Error);
            }
            return Err(CloseOutcome::Cancelled);
        }
    };
    if matches!(initial, CloseAction::Exit) {
        return exit_with_outcome(app).await;
    }
    let guard = match flush_interactive(&app, FlushReason::CloseWindow, Some(id.clone())).await {
        Ok(guard) => guard,
        Err(FlushAttemptError::Busy(error)) => {
            let coordinator = app.state::<Coordinator>();
            if coordinator.is_exiting() || coordinator.is_force_closing(&id) {
                return Ok(());
            }
            if (coordinator.is_window_pending(&id) || coordinator.active_round_interactive())
                && prompt_force_close(&app, &error).await
            {
                return force_close(app, id).await.map_err(CloseOutcome::Error);
            }
            return Err(CloseOutcome::Error(error));
        }
        Err(FlushAttemptError::Failed(error)) => {
            let coordinator = app.state::<Coordinator>();
            if coordinator.is_exiting() || coordinator.is_force_closing(&id) {
                return Ok(());
            }
            if prompt_force_close(&app, &error).await {
                return force_close(app, id).await.map_err(CloseOutcome::Error);
            }
            return Err(CloseOutcome::Cancelled);
        }
    };
    {
        let coordinator = app.state::<Coordinator>();
        if coordinator.is_exiting() || coordinator.is_force_closing(&id) {
            return Ok(());
        }
    }
    if let Err(error) = publish_pending(&app, Some(id.clone()), None).await {
        drop(guard);
        if prompt_force_close(&app, &error).await {
            return force_close(app, id).await.map_err(CloseOutcome::Error);
        }
        return Err(CloseOutcome::Cancelled);
    }
    // Re-evaluate after the flush in case the other editor window closed while we were flushing.
    let target = id.clone();
    let should_exit = match on_main(&app, move |app| match close_action(app, &target)? {
        CloseAction::Exit => Ok(true),
        CloseAction::Hide => {
            super::guard_burst_on_last_window(app)?;
            super::save_layouts(app)?;
            // The outline panel cannot outlive the editor it follows, and hiding to the tray is
            // not an exit, so it is closed here rather than left floating over the desktop.
            super::outline_window::close_outline(app)?;
            super::native::hide(app, &super::live(app, &target)?)?;
            Ok(false)
        }
        CloseAction::Destroy => {
            super::close_window(app, &target)?;
            Ok(false)
        }
    })
    .await
    {
        Ok(should_exit) => should_exit,
        Err(error) => {
            drop(guard);
            if prompt_force_close(&app, &error).await {
                return force_close(app, id).await.map_err(CloseOutcome::Error);
            }
            return Err(CloseOutcome::Error(error));
        }
    };
    drop(guard);
    if should_exit {
        return exit_with_outcome(app).await;
    }
    Ok(())
}

pub async fn close(app: AppHandle, id: String) -> std::result::Result<(), String> {
    close_with_outcome(app, id)
        .await
        .map_err(|outcome| match outcome {
            CloseOutcome::Cancelled => {
                tr("已取消关闭窗口。", "Window close was cancelled.").to_owned()
            }
            CloseOutcome::Error(error) => error,
        })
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

async fn prepare(app: &AppHandle, reason: FlushReason) -> std::result::Result<FlushGuard, String> {
    let guard = flush_interactive(app, reason, None)
        .await
        .map_err(|error| match error {
            FlushAttemptError::Busy(message) | FlushAttemptError::Failed(message) => message,
        })?;
    publish_pending(app, None, None).await?;
    on_main(app, super::save_layouts).await?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let library = handle.state::<Library>();
        let coordinator = handle.state::<Coordinator>();
        library
            .checkpoint_wal()
            .map_err(|error| error.to_string())?;
        coordinator.mark_checkpointed();
        // The Windows installer can exit the process without dropping the SQLite connection.
        if let Err(error) = library.set_wal(false) {
            coordinator.clear_checkpointed();
            return Err(error.to_string());
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("WAL checkpoint worker aborted: {error}"))??;
    Ok(guard)
}

fn teardown_windows_for_exit(app: &AppHandle) -> bool {
    let windows: Vec<_> = app.webview_windows().into_values().collect();
    let coordinator = app.state::<Coordinator>();
    let draining =
        coordinator.begin_exit_drain(windows.iter().map(|window| window.label().to_owned()));
    // Stage one: hide, then close the WebView2 controller while its parent HWND is still
    // alive, which is what runs `RevokeDragDrop` and `ICoreWebView2Controller::Close()`.
    for window in &windows {
        let _ = window.hide();
        let _ = AsRef::<tauri::Webview>::as_ref(window).close();
    }
    // Stage two: destroy the native windows. Each one posts its own deferred destroy message,
    // so they are only really gone once their `Destroyed` events come back.
    for window in &windows {
        let _ = window.destroy();
    }
    draining
}

async fn exit_after_prepare(app: &AppHandle, guard: FlushGuard) -> std::result::Result<(), String> {
    // Everything below runs after the last edit, the last geometry and the WAL are on disk, so a
    // failure to tear one window down must never stop the others: the process is leaving either
    // way. `super::close_window` is deliberately not used — it would delete the session rows the
    // next start restores from.
    //
    // The window list is snapshotted first: closing a webview removes its entry from
    // `webview_windows()` immediately, so iterating it while tearing down would skip half of them.
    let draining = on_main(app, |app| Ok(teardown_windows_for_exit(app))).await?;
    if draining {
        let coordinator = app.state::<Coordinator>();
        if tokio::time::timeout(Duration::from_secs(2), coordinator.wait_windows_destroyed())
            .await
            .is_err()
        {
            eprintln!("Timed out waiting for QuanY windows to finish destroying");
        }
        // Let the message queue pump whatever the runtime posted behind the last `WM_DESTROY`.
        on_main(app, |_| Ok(())).await?;
    }
    drop(guard);
    on_main(app, |app| {
        app.state::<Coordinator>().allow_exit();
        app.exit(0);
        Ok(())
    })
    .await
}

async fn exit_with_outcome(app: AppHandle) -> std::result::Result<(), CloseOutcome> {
    if app.state::<Coordinator>().is_exiting() {
        return Ok(());
    }
    if let Err(error) = on_main(&app, super::guard_burst_on_last_window).await {
        eprintln!("Could not capture close-burst snapshot before exit: {error}");
    }
    let guard = match prepare(&app, FlushReason::Exit).await {
        Ok(guard) => guard,
        Err(error) => {
            if app.state::<Coordinator>().is_exiting() {
                return Ok(());
            }
            if prompt_force_exit(&app, &error).await {
                return force_exit(app).await.map_err(CloseOutcome::Error);
            }
            return Err(CloseOutcome::Cancelled);
        }
    };
    let result = exit_after_prepare(&app, guard).await;
    if let Err(error) = result {
        let _ = app.state::<Library>().set_wal(true);
        app.state::<Coordinator>().clear_checkpointed();
        return Err(CloseOutcome::Error(error));
    }
    Ok(())
}

pub async fn exit(app: AppHandle) -> std::result::Result<(), String> {
    exit_with_outcome(app)
        .await
        .map_err(|outcome| match outcome {
            CloseOutcome::Cancelled => tr("已取消退出。", "Exit was cancelled.").to_owned(),
            CloseOutcome::Error(error) => error,
        })
}

/// Tray/system exit wrapper that treats a user-cancelled force-quit prompt as a quiet no-op
/// rather than popping a second error dialog.
pub async fn exit_tray(app: AppHandle) -> std::result::Result<(), String> {
    match exit_with_outcome(app).await {
        Ok(()) | Err(CloseOutcome::Cancelled) => Ok(()),
        Err(CloseOutcome::Error(error)) => Err(error),
    }
}

/// Emergency shutdown path: skips frontend flush, performs best-effort non-blocking layout and
/// WAL persistence, tears down every window with bounded timeouts, and guarantees process exit.
pub async fn force_exit(app: AppHandle) -> std::result::Result<(), String> {
    let coordinator = app.state::<Coordinator>();
    if coordinator.force_exiting.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    coordinator.abort_round("Force exit requested");
    let draining = match tokio::time::timeout(
        FORCE_MAIN_WAIT,
        on_main(&app, |app| {
            super::native::try_save_layouts(app);
            Ok(teardown_windows_for_exit(app))
        }),
    )
    .await
    {
        Ok(Ok(draining)) => draining,
        Ok(Err(error)) => {
            eprintln!("Force exit window teardown failed: {error}");
            coordinator.begin_exit_drain(std::iter::empty());
            false
        }
        Err(_) => {
            eprintln!("Force exit timed out waiting for main thread window teardown");
            coordinator.begin_exit_drain(std::iter::empty());
            false
        }
    };

    let wal_handle = app.clone();
    let _ = tokio::time::timeout(
        Duration::from_millis(800),
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(library) = wal_handle.try_state::<Library>() {
                let coordinator = wal_handle.state::<Coordinator>();
                if let Some(result) = library.try_access(|Session { db, .. }| {
                    let _ = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                        row.get::<_, i32>(0)
                    });
                    crate::storage::set_journal_mode_best_effort(db);
                    Ok(())
                }) {
                    if let Err(error) = result {
                        eprintln!("Force exit WAL cleanup failed: {error}");
                    } else {
                        coordinator.mark_checkpointed();
                    }
                }
            }
        }),
    )
    .await;

    if draining {
        let _ =
            tokio::time::timeout(FORCE_DESTROY_WAIT, coordinator.wait_windows_destroyed()).await;
    }

    if let Some(bridge) = app.try_state::<crate::bridge::Bridge>() {
        bridge.shutdown();
    }
    coordinator.allow_exit();

    // Watchdog in case WebView2 or the Win32 message loop prevents `app.exit(0)` from returning.
    let _ = std::thread::Builder::new()
        .name("quany-force-exit-watchdog".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_millis(1500));
            std::process::exit(0);
        });

    if tokio::time::timeout(
        Duration::from_millis(500),
        on_main(&app, |app| {
            app.exit(0);
            Ok(())
        }),
    )
    .await
    .is_err()
    {
        std::process::exit(0);
    }
    Ok(())
}

pub async fn install_update(
    app: &AppHandle,
    install: impl FnOnce() -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    let _guard = prepare(app, FlushReason::Update).await?;
    app.state::<crate::bridge::Bridge>().shutdown();
    let result = install();
    if result.is_err() {
        let _ = app.state::<Library>().set_wal(true);
        app.state::<Coordinator>().clear_checkpointed();
    }
    result
}

pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let id = window.label().to_owned();
    let app = window.app_handle().clone();
    // While the process is leaving, every event is reduced to the one thing exit still needs:
    // counting `Destroyed`. Everything else would either write to SQLite again (focus raises the
    // z-order), reschedule geometry, or wake a WebView that is already closed — all of it after
    // the WAL checkpoint and after the layout was saved.
    let coordinator = app.state::<Coordinator>();
    if coordinator.is_exiting() {
        match event {
            tauri::WindowEvent::Destroyed => {
                coordinator.note_window_destroyed(&id);
                coordinator.cancel_pending_window(&id);
            }
            tauri::WindowEvent::CloseRequested { api, .. } if !coordinator.exit_allowed() => {
                api.prevent_close();
            }
            _ => (),
        }
        return;
    }
    if is_outline_window(&id) {
        on_outline_event(&app, event);
        return;
    }
    // Every remaining document window is a main editor; settings is ignored.
    if !is_main_editor(&id) {
        return;
    }
    match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            if !app.state::<Coordinator>().exit_allowed() {
                api.prevent_close();
                tauri::async_runtime::spawn(async move {
                    match close_with_outcome(app.clone(), id.clone()).await {
                        Ok(()) | Err(CloseOutcome::Cancelled) => (),
                        Err(CloseOutcome::Error(error)) => {
                            let friendly = friendly_lifecycle_error(&error);
                            let _ = app.emit_to(
                                EventTarget::webview_window(&id),
                                "window-action-error",
                                &friendly,
                            );
                            // Always surface close failures natively so a dead/unmounted WebView
                            // can never swallow the error silently.
                            crate::show_error(&friendly);
                        }
                    }
                });
            }
        }
        tauri::WindowEvent::Focused(true) => {
            crate::events::emit::watch(&app).focus(id.clone());
            // Keep the SQLite z-order write off the Win32 main thread so focusing a window never
            // stalls behind a disk save holding `Library::access`.
            let raise_app = app.clone();
            let raise_id = id.clone();
            tauri::async_runtime::spawn(async move {
                if raise_app.state::<Coordinator>().writes_blocked() {
                    return;
                }
                if let Err(error) = with_library(raise_app, move |app, _, Session { db, .. }| {
                    if app.state::<Coordinator>().writes_blocked() {
                        return Ok(());
                    }
                    Ok(session::raise(db, &raise_id)?)
                })
                .await
                {
                    eprintln!("Could not record editor focus: {error}");
                }
            });
            tauri::async_runtime::spawn(async move {
                if let Err(error) = on_main(&app, move |app| {
                    app.state::<WindowManager>().set_active_editor(&id);
                    // Keep the standalone outline floating above our own editors when the user
                    // switches between editor windows, without ever stealing keyboard focus.
                    if let Some(outline) = app.get_webview_window(TOOL_OUTLINE) {
                        let _ = super::native::raise_without_focus(&outline);
                    }
                    Ok(())
                })
                .await
                {
                    eprintln!("Could not update focused editor state: {error}");
                }
            });
        }
        // Moving and resizing fire continuously, so the geometry is only written back once the
        // window settles. `windows-changed` is deliberately not emitted: repainting the other
        // windows in the middle of a drag is exactly the jitter this avoids.
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            super::schedule_geometry(&app, &id);
        }
        tauri::WindowEvent::Destroyed => {
            coordinator.cancel_pending_window(&id);
        }
        _ => (),
    }
}

/// The outline panel never votes on the application exiting and never flushes: closing it just
/// destroys it and republishes whether it is open.
fn on_outline_event(app: &AppHandle, event: &tauri::WindowEvent) {
    match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            if app.state::<Coordinator>().exit_allowed() {
                return;
            }
            api.prevent_close();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = on_main(&app, super::outline_window::close_outline).await {
                    eprintln!("Could not close the outline window: {error}");
                }
            });
        }
        tauri::WindowEvent::Destroyed => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = on_main(&app, super::outline_window::on_outline_destroyed).await;
            });
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::super::SETTINGS;
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        sync::Arc,
        task::{Context, Poll, Wake, Waker},
    };

    /// A waker that does nothing, so the drain future can be polled without a Tokio runtime: it
    /// only needs the notification to flip the future's own state to woken.
    struct CountingWake;

    impl Wake for CountingWake {
        fn wake(self: Arc<Self>) {}
    }

    fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
        let waker = Waker::from(Arc::new(CountingWake));
        let mut context = Context::from_waker(&waker);
        future.poll(&mut context)
    }

    #[test]
    fn exit_starts_idle_and_only_allows_exit_after_the_drain() -> Result<()> {
        let coordinator = Coordinator::default();
        assert!(!coordinator.is_exiting());
        assert!(!coordinator.exit_allowed());
        assert!(coordinator.ensure_idle().is_ok());
        assert!(coordinator.ensure_editable("editor-1", 7).is_ok());

        assert!(coordinator.begin_exit_drain(["editor-1".into(), "editor-2".into()]));
        assert!(coordinator.is_exiting());
        assert!(!coordinator.exit_allowed());
        // Nothing may open, register or start editing while the windows are going away.
        assert!(coordinator.ensure_idle().is_err());
        assert!(coordinator.ensure_editable("editor-1", 7).is_err());

        coordinator.note_window_destroyed("editor-1");
        coordinator.note_window_destroyed("editor-2");
        // Counting `Destroyed` is not the same thing as being allowed to leave.
        assert!(coordinator.is_exiting());
        assert!(!coordinator.exit_allowed());

        coordinator.allow_exit();
        assert!(coordinator.is_exiting());
        assert!(coordinator.exit_allowed());
        assert!(coordinator.ensure_idle().is_err());
        Ok(())
    }

    #[test]
    fn draining_wait_resolves_only_once_every_window_is_destroyed() -> Result<()> {
        let coordinator = Coordinator::default();
        assert!(coordinator.begin_exit_drain(["editor-1".into(), "editor-2".into()]));

        let mut waiting = std::pin::pin!(coordinator.wait_windows_destroyed());
        assert!(poll_once(waiting.as_mut()).is_pending());

        coordinator.note_window_destroyed("editor-1");
        // One window left: the wait must still be blocked instead of waking on every removal.
        assert!(poll_once(waiting.as_mut()).is_pending());

        // Repeating a removal is harmless: the label is simply no longer pending.
        coordinator.note_window_destroyed("editor-1");
        assert!(poll_once(waiting.as_mut()).is_pending());

        coordinator.note_window_destroyed("editor-2");
        assert!(matches!(poll_once(waiting.as_mut()), Poll::Ready(())));
        Ok(())
    }

    #[test]
    fn drain_with_no_windows_never_blocks() -> Result<()> {
        let coordinator = Coordinator::default();
        assert!(!coordinator.begin_exit_drain(std::iter::empty()));
        assert!(coordinator.is_exiting());
        let mut waiting = std::pin::pin!(coordinator.wait_windows_destroyed());
        assert!(poll_once(waiting.as_mut()).is_ready());
        Ok(())
    }

    #[test]
    fn agent_document_flush_serialises_its_document_and_targets_one_window() -> Result<()> {
        let ready = HashSet::from(["editor-1".into(), "editor-2".into()]);
        assert_eq!(flush_targets(&ready, Some("editor-1")), ["editor-1"]);
        let request = FlushRequest {
            request_id: 8,
            reason: FlushReason::AgentDocument { doc_id: 42 },
        };
        assert_eq!(
            serde_json::to_value(request)?,
            serde_json::json!({"request_id": 8,"reason":"agent-document","doc_id":42})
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
    fn settings_and_the_outline_panel_do_not_participate_in_editor_close_or_flush() {
        let ready = HashSet::from([
            "editor-1".into(),
            "editor-2".into(),
            SETTINGS.into(),
            TOOL_OUTLINE.into(),
        ]);
        let mut targets = flush_targets(&ready, None);
        targets.sort_unstable();
        assert_eq!(targets, ["editor-1", "editor-2"]);
        assert!(flush_targets(&ready, Some(SETTINGS)).is_empty());
        assert!(flush_targets(&ready, Some(TOOL_OUTLINE)).is_empty());
        assert!(is_main_editor("editor-1"));
        assert!(!is_main_editor(SETTINGS));
        assert!(!is_main_editor(TOOL_OUTLINE));
        assert!(is_outline_window(TOOL_OUTLINE));
        assert!(!is_outline_window(SETTINGS));
    }

    #[test]
    fn accepts_only_one_matching_ack_per_window_and_freezes_acknowledged_editors() -> Result<()> {
        let coordinator = Coordinator::default();
        let (send, mut receive) = mpsc::unbounded_channel();
        *coordinator.lock_round() = Some(Round {
            id: 4,
            reason: FlushReason::Exit,
            agent_targets: None,
            pending: HashSet::from(["editor-1".into(), "editor-3".into()]),
            send,
        });
        assert!(coordinator.ensure_idle().is_err());
        assert!(coordinator.ensure_editable("editor-3", 42).is_ok());
        assert!(coordinator
            .acknowledge(
                "editor-3",
                FlushResult {
                    request_id: 3,
                    error: None
                }
            )
            .is_err());
        // A window that is not awaiting a flush cannot acknowledge one.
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
            "editor-3",
            FlushResult {
                request_id: 4,
                error: None,
            },
        )?;
        assert!(receive.try_recv()?.is_ok());
        assert!(coordinator.ensure_editable("editor-3", 42).is_err());
        assert!(coordinator
            .acknowledge(
                "editor-3",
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

    #[test]
    fn destroyed_window_unblocks_pending_flush_round() -> Result<()> {
        let coordinator = Coordinator::default();
        let (send, mut receive) = mpsc::unbounded_channel();
        *coordinator.lock_round() = Some(Round {
            id: 9,
            reason: FlushReason::CloseWindow,
            agent_targets: None,
            pending: HashSet::from(["editor-1".into(), "editor-2".into()]),
            send,
        });
        coordinator.cancel_pending_window("editor-1");
        assert!(receive.try_recv()?.is_ok());
        // Repeating or cancelling a non-pending window is a harmless no-op.
        coordinator.cancel_pending_window("editor-1");
        coordinator.cancel_pending_window("editor-99");
        assert!(receive.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn wait_idle_wakes_on_release_and_aborts_immediately_on_exit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            let coordinator = Arc::new(Coordinator::default());
            assert!(coordinator
                .wait_idle(Duration::from_millis(50))
                .await
                .is_ok());

            let (send, _receive) = mpsc::unbounded_channel();
            *coordinator.lock_round() = Some(Round {
                id: 1,
                reason: FlushReason::Exit,
                agent_targets: None,
                pending: HashSet::from(["editor-1".into()]),
                send,
            });
            assert!(coordinator
                .wait_idle(Duration::from_millis(20))
                .await
                .is_err());

            let waiter = {
                let coordinator = coordinator.clone();
                tokio::spawn(async move { coordinator.wait_idle(Duration::from_secs(2)).await })
            };
            tokio::time::sleep(Duration::from_millis(20)).await;
            *coordinator.lock_round() = None;
            coordinator.idle_notify.notify_waiters();
            assert!(waiter.await.expect("join").is_ok());

            let (send2, _receive2) = mpsc::unbounded_channel();
            *coordinator.lock_round() = Some(Round {
                id: 2,
                reason: FlushReason::Exit,
                agent_targets: None,
                pending: HashSet::from(["editor-1".into()]),
                send: send2,
            });
            let exit_waiter = {
                let coordinator = coordinator.clone();
                tokio::spawn(async move { coordinator.wait_idle(Duration::from_secs(5)).await })
            };
            tokio::time::sleep(Duration::from_millis(20)).await;
            coordinator.begin_exit_drain(["editor-1".into()]);
            assert!(
                tokio::time::timeout(Duration::from_millis(200), exit_waiter)
                    .await
                    .expect("wait_idle must abort immediately on exit")
                    .expect("join")
                    .is_err()
            );
        });
    }

    #[test]
    fn poisoned_mutexes_recover_in_coordinator_and_exit_drain() -> Result<()> {
        let coordinator = Arc::new(Coordinator::default());
        let poison_round = coordinator.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison_round.round.lock();
            panic!("intentional poison of round lock");
        })
        .join();
        let poison_exit = coordinator.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison_exit.exit.pending.lock();
            panic!("intentional poison of exit drain lock");
        })
        .join();

        assert!(coordinator.ensure_idle().is_ok());
        assert!(coordinator.begin_exit_drain(["editor-1".into()]));
        coordinator.note_window_destroyed("editor-1");
        let mut waiting = std::pin::pin!(coordinator.wait_windows_destroyed());
        assert!(matches!(poll_once(waiting.as_mut()), Poll::Ready(())));
        Ok(())
    }

    #[test]
    fn crashed_window_unblocks_pending_flush_and_is_excluded_from_targets() -> Result<()> {
        let manager = WindowManager::default();
        let coordinator = Coordinator::default();
        coordinator.register_ready(&manager, "editor-1")?;
        coordinator.register_ready(&manager, "editor-2")?;

        let (send, mut receive) = mpsc::unbounded_channel();
        *coordinator.lock_round() = Some(Round {
            id: 11,
            reason: FlushReason::Exit,
            agent_targets: None,
            pending: HashSet::from(["editor-1".into(), "editor-2".into()]),
            send,
        });

        manager.mark_crashed("editor-1");
        coordinator.cancel_pending_window("editor-1");
        assert!(manager.is_crashed("editor-1"));
        assert!(!manager.is_ready("editor-1"));
        assert!(receive.try_recv()?.is_ok());
        assert_eq!(flush_targets(&manager.ready_ids(), None), ["editor-2"]);

        // Re-registering (after reload) clears the crashed marker.
        coordinator.abort_round("reset");
        *coordinator.lock_round() = None;
        coordinator.register_ready(&manager, "editor-1")?;
        assert!(!manager.is_crashed("editor-1"));
        assert!(manager.is_ready("editor-1"));
        Ok(())
    }

    #[test]
    fn force_exit_aborts_stuck_flush_and_transitions_coordinator_to_draining_and_allowed(
    ) -> Result<()> {
        let coordinator = Coordinator::default();
        let (send, mut receive) = mpsc::unbounded_channel();
        *coordinator.lock_round() = Some(Round {
            id: 21,
            reason: FlushReason::Exit,
            agent_targets: None,
            pending: HashSet::from(["editor-1".into()]),
            send,
        });

        assert!(coordinator.is_window_pending("editor-1"));
        assert!(coordinator.active_round_interactive());

        coordinator.abort_round("Force exit requested");
        assert!(!coordinator.is_window_pending("editor-1"));
        assert_eq!(receive.try_recv()?, Err("Force exit requested".into()));

        assert!(coordinator.begin_exit_drain(["editor-1".into()]));
        assert!(coordinator.is_exiting());
        assert!(!coordinator.exit_allowed());
        coordinator.allow_exit();
        assert!(coordinator.exit_allowed());
        Ok(())
    }
}
