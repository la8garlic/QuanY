//! 手动检查更新与离线验签安装；仅主窗口可调用，且只在用户点击时访问发行源。
use crate::language::tr;
use serde::Serialize;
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

#[derive(Serialize)]
pub struct UpdaterInfo {
    version: String,
    installed: bool,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum UpdateCheck {
    UpToDate {
        version: String,
    },
    Available {
        version: String,
        notes: Option<String>,
        installed: bool,
    },
}

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(tr(
            "仅可从主窗口检查更新。",
            "Updates can only be checked from the main window.",
        )
        .into())
    }
}

fn can_install_in_place() -> bool {
    !env::args_os().any(|arg| arg == "--workspace")
        && matches!(
            tauri::utils::platform::bundle_type(),
            Some(tauri::utils::config::BundleType::Nsis)
        )
}

fn windows_dir() -> io::Result<PathBuf> {
    env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Missing SystemRoot"))
}

#[tauri::command]
pub fn updater_info(window: WebviewWindow, app: AppHandle) -> Result<UpdaterInfo, String> {
    require_main(&window)?;
    Ok(UpdaterInfo {
        version: app.package_info().version.to_string(),
        installed: can_install_in_place(),
    })
}

#[tauri::command]
pub async fn check_update(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, PendingUpdate>,
) -> Result<UpdateCheck, String> {
    require_main(&window)?;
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
            *state.0.lock().expect("更新状态锁损坏") = Some(StagedUpdate {
                update,
                bytes: None,
            });
            Ok(UpdateCheck::Available {
                version,
                notes,
                installed: can_install_in_place(),
            })
        }
        None => Ok(UpdateCheck::UpToDate { version: current }),
    }
}

/// 下载并校验 Ed25519 签名；校验失败时保留候选更新，不中断当前写作。
#[tauri::command]
pub async fn download_update(
    window: WebviewWindow,
    state: State<'_, PendingUpdate>,
) -> Result<(), String> {
    require_main(&window)?;
    if !can_install_in_place() {
        return Err(tr(
            "当前为便携版或独立稿本会话，请从发行页下载更新。",
            "Portable and workspace sessions update from the release page.",
        )
        .into());
    }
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

/// 仅在编辑器完成稿件与便笺落盘后调用，启动已验签的 NSIS 安装程序覆盖更新。
#[tauri::command]
pub async fn install_update(
    window: WebviewWindow,
    state: State<'_, PendingUpdate>,
) -> Result<(), String> {
    require_main(&window)?;
    if !can_install_in_place() {
        return Err(tr(
            "当前为便携版或独立稿本会话，请从发行页下载更新。",
            "Portable and workspace sessions update from the release page.",
        )
        .into());
    }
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
    require_main(&window)?;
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
