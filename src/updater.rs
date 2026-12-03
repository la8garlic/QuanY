//! 手动检查更新与离线验签安装；仅编辑窗口可调用，且只在用户点击时访问发行源。
use crate::language::tr;
use crate::runtime::RuntimeProfile;
use serde::{Deserialize, Serialize};
use std::{env, io, path::PathBuf, process::Command, sync::Mutex, time::Duration};
use tauri::{AppHandle, State, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt};

const RELEASES_URL: &str = "https://github.com/la8garlic/QuanY/releases/latest";

struct StagedUpdate {
    update: Update,
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<StagedUpdate>>);

#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum UpdateCheck {
    UpToDate {
        version: String,
    },
    Available {
        version: String,
        notes: Option<String>,
    },
}

fn require_editor(window: &WebviewWindow) -> Result<(), String> {
    if crate::windows::is_editor_window(window.label()) {
        Ok(())
    } else {
        Err(tr(
            "仅可从编辑窗口检查更新。",
            "Updates can only be checked from editor windows.",
        )
        .into())
    }
}

fn require_in_app_update(profile: &RuntimeProfile) -> Result<(), String> {
    if profile.capabilities.in_app_update {
        Ok(())
    } else {
        Err(tr(
            "请从发行页下载更新。",
            "Download the update from the release page.",
        )
        .into())
    }
}

fn windows_dir() -> io::Result<PathBuf> {
    env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Missing SystemRoot"))
}

#[tauri::command]
pub async fn check_update(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, PendingUpdate>,
    profile: State<'_, RuntimeProfile>,
) -> Result<UpdateCheck, String> {
    require_editor(&window)?;
    *state.0.lock().expect("更新状态锁损坏") = None;
    let current = app.package_info().version.to_string();
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| {
            format!(
                "{} {e}",
                tr("检查更新失败：", "Could not check for updates:")
            )
        })?;
    let found = updater.check().await.map_err(|e| {
        format!(
            "{} {e}",
            tr("检查更新失败：", "Could not check for updates:")
        )
    })?;
    match found {
        Some(update) => {
            let version = update.version.clone();
            let notes = update
                .body
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            if profile.capabilities.in_app_update {
                *state.0.lock().expect("更新状态锁损坏") = Some(StagedUpdate {
                    update,
                    bytes: None,
                });
            }
            Ok(UpdateCheck::Available { version, notes })
        }
        None => Ok(UpdateCheck::UpToDate { version: current }),
    }
}

/// 下载并校验 Ed25519 签名；校验失败时保留候选更新，不中断当前写作。
#[tauri::command]
pub async fn download_update(
    window: WebviewWindow,
    state: State<'_, PendingUpdate>,
    profile: State<'_, RuntimeProfile>,
) -> Result<(), String> {
    require_editor(&window)?;
    require_in_app_update(&profile)?;
    let staged = state
        .0
        .lock()
        .expect("更新状态锁损坏")
        .take()
        .ok_or_else(|| tr("请先检查更新。", "Check for updates first."))?;
    let update = staged.update;
    match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => {
            *state.0.lock().expect("更新状态锁损坏") = Some(StagedUpdate {
                update,
                bytes: Some(bytes),
            });
            Ok(())
        }
        Err(error) => {
            *state.0.lock().expect("更新状态锁损坏") = Some(StagedUpdate {
                update,
                bytes: None,
            });
            Err(format!(
                "{} {error}",
                tr(
                    "下载或校验更新失败：",
                    "Could not download or verify the update:"
                )
            ))
        }
    }
}

/// 协调所有编辑窗口落盘，保存会话，然后启动已验签的 NSIS 安装程序。
#[tauri::command]
pub async fn install_update(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, PendingUpdate>,
    profile: State<'_, RuntimeProfile>,
) -> Result<(), String> {
    require_editor(&window)?;
    require_in_app_update(&profile)?;
    {
        let pending = state.0.lock().expect("更新状态锁损坏");
        if !pending
            .as_ref()
            .is_some_and(|staged| staged.bytes.is_some())
        {
            return Err(tr(
                "更新包尚未下载完成。",
                "The update package has not finished downloading.",
            )
            .into());
        }
    }
    crate::windows::lifecycle::install_update(&app, || install_staged(&state)).await
}

fn install_staged(state: &PendingUpdate) -> Result<(), String> {
    let staged = state
        .0
        .lock()
        .expect("更新状态锁损坏")
        .take()
        .ok_or_else(|| {
            tr(
                "更新包尚未下载，请重新检查更新。",
                "Download the update first.",
            )
        })?;
    let Some(bytes) = staged.bytes else {
        *state.0.lock().expect("更新状态锁损坏") = Some(staged);
        return Err(tr(
            "更新包尚未下载完成。",
            "The update package has not finished downloading.",
        )
        .into());
    };
    if let Err(error) = staged.update.install(&bytes) {
        *state.0.lock().expect("更新状态锁损坏") = Some(StagedUpdate {
            update: staged.update,
            bytes: Some(bytes),
        });
        return Err(format!(
            "{} {error}",
            tr(
                "启动更新安装程序失败：",
                "Could not launch the update installer:"
            )
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn open_releases(window: WebviewWindow) -> Result<(), String> {
    require_editor(&window)?;
    Command::new(
        windows_dir()
            .map_err(|e| e.to_string())?
            .join("explorer.exe"),
    )
    .arg(RELEASES_URL)
    .spawn()
    .map(|_| ())
    .map_err(|e| e.to_string())
}
