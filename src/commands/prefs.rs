//! Preferences and cheap runtime state: the preference map, the recently-used list, and the
//! status slots that external processes publish.
use super::Ipc;
use crate::{
    events::emit::{emit_pref, with_library},
    runtime::RuntimeProfile,
    standby,
    storage::{self, Session},
    windows::{self},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager, WebviewWindow};

#[tauri::command(rename_all = "snake_case")]
pub async fn record_recent_document(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_app_window(&window)?;
    if app
        .state::<windows::lifecycle::Coordinator>()
        .writes_blocked()
    {
        return Ok(());
    }
    with_library(app, move |app, _, Session { db, .. }| {
        if app
            .state::<windows::lifecycle::Coordinator>()
            .writes_blocked()
        {
            return Ok(());
        }
        let mut recent: Vec<i64> = storage::pref(db, "recent_documents")?;
        if recent.first() == Some(&doc_id) {
            return Ok(());
        }
        recent.retain(|id| *id != doc_id);
        recent.insert(0, doc_id);
        recent.truncate(24);
        storage::set_pref(db, "recent_documents", &recent)?;
        emit_pref(
            app,
            "recent_documents".to_owned(),
            serde_json::to_value(recent)?,
        )
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_prefs(app: AppHandle, window: WebviewWindow) -> Ipc<BTreeMap<String, Value>> {
    windows::require_app_window(&window)?;
    with_library(app, |_, _, Session { db, .. }| storage::prefs(db)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_pref(app: AppHandle, window: WebviewWindow, key: String, value: Value) -> Ipc<()> {
    windows::require_app_window(&window)?;
    // Every "may this be stored?" rule lives in one place, so the settings panel, the agent bridge
    // and any future writer cannot disagree about what a preference may contain.
    storage::validate_pref(&key, &value)?;
    match key.as_str() {
        // These two do not go through the library at all: they re-bind a hotkey and switch the
        // whole UI language, both of which are runtime concerns.
        "hotkey_main" => {
            let key_value = serde_json::from_value(value).map_err(|error| error.to_string())?;
            return windows::on_main(&app, move |app| {
                standby::bind_main(app, key_value).map(drop)
            })
            .await;
        }
        "language" => {
            let language = serde_json::from_value(value).map_err(|error| error.to_string())?;
            return windows::on_main(&app, move |app| standby::set_language(app, language)).await;
        }
        _ => (),
    }
    let updated_scale = if key == "ui_scale" {
        serde_json::from_value::<storage::UiScale>(value.clone()).ok()
    } else {
        None
    };
    with_library(app, move |app, _, Session { db, .. }| {
        storage::set_pref(db, &key, &value)?;
        if let Some(scale) = updated_scale {
            app.state::<windows::WindowManager>().set_ui_scale(scale);
        }
        emit_pref(app, key, value)
    })
    .await
}

/// Current plain-text status bar slots owned by external processes. Read-only.
#[tauri::command(rename_all = "snake_case")]
pub fn list_external_status(
    app: AppHandle,
    window: WebviewWindow,
) -> Ipc<Vec<crate::events::StatusSlotItem>> {
    windows::require_app_window(&window)?;
    Ok(app.state::<crate::events::StatusSlots>().list())
}

/// Release one external status slot and tell every open window, so no stale text lingers.
#[tauri::command(rename_all = "snake_case")]
pub fn clear_external_status_slot(
    app: AppHandle,
    window: WebviewWindow,
    source: String,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    if !crate::events::valid_source(&source) {
        return Err("A status slot source must match ^[a-z0-9][a-z0-9_-]{0,31}$".to_owned());
    }
    // `set` with no text clears the slot, aborts its reaper and broadcasts the new list.
    app.state::<crate::events::StatusSlots>()
        .set(&app, &source, None, None)
        .map(drop)
        .map_err(|failure| failure.message)
}

/// The facts a reader needs to paste an MCP client configuration that actually starts.
#[derive(Clone, Debug, Serialize)]
pub struct McpSetupInfo {
    /// The full path of `quany.exe` when one was found, otherwise the bare program name.
    pub cli_command: String,
    pub cli_found: bool,
    /// The full data folder of this profile, which `--workspace` points at.
    pub workspace_dir: String,
    /// `installed`, `portable`, `dev` or `workspace`.
    pub mode: String,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn mcp_setup_info(app: AppHandle, window: WebviewWindow) -> Ipc<McpSetupInfo> {
    windows::require_app_window(&window)?;
    let profile = app.state::<RuntimeProfile>();
    let data_dir = profile.data_dir.clone();
    let mode = profile.mode.as_str().to_owned();
    let cli = tauri::async_runtime::spawn_blocking(|| {
        std::env::current_exe().ok().and_then(|exe| probe_cli(&exe))
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(McpSetupInfo {
        cli_command: cli
            .as_ref()
            .map_or_else(|| "quany".to_owned(), |path| path.display().to_string()),
        cli_found: cli.is_some(),
        workspace_dir: data_dir.display().to_string(),
        mode,
    })
}

/// Where the MCP server binary sits for this installation, in the order it is documented:
/// `bin\quany.exe` beside the app, `quany.exe` or `quany-cli.exe` beside it, the same folder
/// one level up, then the release or debug CLI of a developer checkout.
fn probe_cli(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let mut candidates = vec![
        dir.join("bin").join("quany.exe"),
        dir.join("quany.exe"),
        dir.join("quany-cli.exe"),
    ];
    if let Some(parent) = dir.parent() {
        candidates.push(parent.join("bin").join("quany.exe"));
    }
    for ancestor in exe.ancestors() {
        candidates.push(
            ancestor
                .join("target")
                .join("release")
                .join("quany-cli.exe"),
        );
        candidates.push(ancestor.join("target").join("debug").join("quany-cli.exe"));
    }
    candidates
        .into_iter()
        .find(|path| path.is_file() && !is_self(path, exe))
}

/// `QuanY.exe` and `quany.exe` are one file on a case-insensitive Windows volume, so the GUI
/// beside itself must never be offered as the MCP server: it has no `mcp` subcommand.
fn is_self(path: &Path, exe: &Path) -> bool {
    match (std::fs::canonicalize(path), std::fs::canonicalize(exe)) {
        (Ok(path), Ok(exe)) => path == exe,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Create an empty file, making its parent folders first.
    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the parent folder is created");
        }
        fs::write(path, b"").expect("the placeholder file is written");
    }

    /// The app's own executable, so tests never depend on where the real build lives.
    fn app_exe(root: &Path) -> PathBuf {
        let exe = root.join("app").join("QuanY.exe");
        touch(&exe);
        exe
    }

    #[test]
    fn no_cli_near_the_app_is_reported_as_missing() {
        let root = tempfile::tempdir().expect("a temporary directory");
        assert!(probe_cli(&app_exe(root.path())).is_none());
    }

    /// Each documented location is found on its own, which is what makes the hint honest.
    #[test]
    fn each_documented_cli_location_is_found() {
        let bin = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(bin.path());
        touch(&bin.path().join("app").join("bin").join("quany.exe"));
        assert_eq!(
            probe_cli(&exe),
            Some(bin.path().join("app").join("bin").join("quany.exe"))
        );

        // A launcher under another name still finds `quany.exe` beside it.
        let beside = tempfile::tempdir().expect("a temporary directory");
        let beside_exe = beside.path().join("app").join("launcher.exe");
        touch(&beside_exe);
        touch(&beside.path().join("app").join("quany.exe"));
        assert_eq!(
            probe_cli(&beside_exe),
            Some(beside.path().join("app").join("quany.exe"))
        );

        let parent = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(parent.path());
        touch(&parent.path().join("bin").join("quany.exe"));
        assert_eq!(
            probe_cli(&exe),
            Some(parent.path().join("bin").join("quany.exe"))
        );

        let dev = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(dev.path());
        touch(
            &dev.path()
                .join("target")
                .join("release")
                .join("quany-cli.exe"),
        );
        assert_eq!(
            probe_cli(&exe),
            Some(
                dev.path()
                    .join("target")
                    .join("release")
                    .join("quany-cli.exe")
            )
        );

        let beside_cli = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(beside_cli.path());
        touch(&beside_cli.path().join("app").join("quany-cli.exe"));
        assert_eq!(
            probe_cli(&exe),
            Some(beside_cli.path().join("app").join("quany-cli.exe"))
        );

        let dev_debug = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(dev_debug.path());
        touch(
            &dev_debug
                .path()
                .join("target")
                .join("debug")
                .join("quany-cli.exe"),
        );
        assert_eq!(
            probe_cli(&exe),
            Some(
                dev_debug
                    .path()
                    .join("target")
                    .join("debug")
                    .join("quany-cli.exe")
            )
        );
    }

    /// With several candidates present the nearest one wins, as documented.
    #[test]
    fn the_nearest_cli_wins() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(root.path());
        let inner = root.path().join("app").join("bin").join("quany.exe");
        touch(&inner);
        touch(&root.path().join("bin").join("quany.exe"));
        assert_eq!(probe_cli(&exe), Some(inner));
    }

    /// Windows folds `QuanY.exe` and `quany.exe` into one file, so the GUI itself must be
    /// rejected rather than offered as a server that cannot answer `mcp`.
    #[test]
    fn the_gui_is_never_offered_as_the_cli() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let exe = app_exe(root.path());
        assert!(
            probe_cli(&exe).is_none(),
            "the app executable is not the CLI"
        );
    }
}
