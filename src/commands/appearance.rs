//! Appearance: the installed font families and the theme folder.
use super::explorer;
use super::Ipc;
use crate::{
    fonts, themes,
    windows::{self},
};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

/// Enumerate the installed font families. The first call scans the machine on a blocking
/// worker and caches the result, so opening Settings never stalls a typing window.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_system_fonts(
    window: WebviewWindow,
    refresh: Option<bool>,
) -> Ipc<Vec<fonts::SystemFont>> {
    windows::require_app_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || fonts::system_fonts(refresh.unwrap_or(false)))
        .await
        .map_err(|error| error.to_string())
}

fn themes_dir(app: &AppHandle) -> PathBuf {
    themes::themes_dir(&app.state::<crate::runtime::RuntimeProfile>().data_dir)
}

#[tauri::command]
pub async fn list_themes(app: AppHandle, window: WebviewWindow) -> Ipc<themes::ThemeListing> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    tauri::async_runtime::spawn_blocking(move || themes::load(&dir))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn open_themes_dir(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        explorer(&dir, false).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Write a ready-to-edit template modelled on `base_id`. Existing files are never touched.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_theme_template(
    app: AppHandle,
    window: WebviewWindow,
    base_id: String,
) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let listing = themes::load(&dir);
        let base = listing
            .themes
            .iter()
            .find(|theme| theme.id == base_id)
            .ok_or_else(|| format!("Unknown theme \"{base_id}\""))?;
        let path = themes::export_template(&dir, base).map_err(|error| error.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Rescan the theme folder and tell every open window to pick the new list up.
#[tauri::command]
pub async fn reload_themes(app: AppHandle, window: WebviewWindow) -> Ipc<themes::ThemeListing> {
    windows::require_app_window(&window)?;
    let dir = themes_dir(&app);
    let listing = tauri::async_runtime::spawn_blocking(move || themes::load(&dir))
        .await
        .map_err(|error| error.to_string())?;
    app.emit("themes-changed", listing.clone())
        .map_err(|error| error.to_string())?;
    Ok(listing)
}
