//! Preferences and cheap runtime state: the preference map, the recently-used list, and the
//! status slots that external processes publish.
use super::Ipc;
use crate::{
    events::emit::{emit_pref, with_library},
    standby,
    storage::{self, Session},
    windows::{self},
};
use serde_json::Value;
use std::collections::BTreeMap;
use tauri::{AppHandle, Manager, WebviewWindow};

#[tauri::command(rename_all = "snake_case")]
pub async fn record_recent_document(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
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
    windows::require_editor(&window)?;
    Ok(app.state::<crate::events::StatusSlots>().list())
}
