//! The preference repository, and the single validation gate every preference write passes.
//!
//! Preferences reach the DOM: a theme id becomes `data-theme`, a font name is spliced into a CSS
//! `font-family` list, `default_folder` is opened by Explorer. Validation used to live inline in
//! the IPC command, which meant the agent bridge and any future writer could skip it. It now
//! lives here as [`validate`] so there is exactly one answer to "may this value be stored?".
use crate::{
    error::{Error, Result},
    themes,
};
use rusqlite::{params, Connection};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

/// Preferences that only exist for the runtime to own; a renderer must never write them.
const RESERVED: [&str; 2] = ["portable_location", "recent_documents"];
/// Preferences that switch window behaviour and therefore must stay strictly boolean.
const BOOLEANS: [&str; 3] = ["restore_session", "close_to_tray", "silent_empty_draft"];
/// Font preferences whose value is spliced into a CSS font list.
const FONTS: [&str; 3] = ["ui_font", "writing_font", "code_font"];

pub fn pref<T: DeserializeOwned>(db: &Connection, key: &str) -> Result<T> {
    let stored: String = db.query_row("SELECT value FROM prefs WHERE key=?1", [key], |row| {
        row.get(0)
    })?;
    Ok(serde_json::from_str(&stored)?)
}

pub fn prefs(db: &Connection) -> Result<BTreeMap<String, Value>> {
    let mut statement = db.prepare(
        "SELECT key,value FROM prefs
         WHERE key NOT IN ('portable_location','dev_hotkey_defaults_reset')",
    )?;
    let mut rows = statement.query([])?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next()? {
        result.insert(
            row.get(0)?,
            serde_json::from_str(row.get_ref(1)?.as_str()?)?,
        );
    }
    Ok(result)
}

/// Store one preference. Callers reach this only through [`validate`].
pub fn set(db: &Connection, key: &str, value: &impl Serialize) -> Result<()> {
    db.execute(
        "INSERT INTO prefs VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

pub fn is_reserved(key: &str) -> bool {
    RESERVED.contains(&key)
}

pub fn is_boolean(key: &str) -> bool {
    BOOLEANS.contains(&key)
}

/// Reject anything a preference writer must not store.
///
/// The messages are the ones the settings panel already shows, so moving the checks here does
/// not change a single word the user can see.
pub fn validate(key: &str, value: &Value) -> Result<()> {
    if is_reserved(key) {
        return Err(Error::message("This preference is managed by the runtime"));
    }
    match key {
        "ui_scale" => {
            serde_json::from_value::<crate::db::UiScale>(value.clone())
                .map_err(|error| Error::message(error.to_string()))?;
        }
        // A theme id reaches the DOM as `data-theme`, so it must stay a safe identifier.
        "theme" => {
            let id = value
                .as_str()
                .ok_or_else(|| Error::message("Theme must be a string"))?;
            if !themes::is_safe_id(id) {
                return Err(Error::message(
                    "Theme id must match ^[a-z0-9][a-z0-9_-]{0,47}$",
                ));
            }
        }
        // Font names end up inside a CSS `font-family` list; keep them to plain text.
        _ if FONTS.contains(&key) => {
            let name = value
                .as_str()
                .ok_or_else(|| Error::message("Font must be a string"))?;
            if name.chars().count() > 128
                || name.chars().any(|c| {
                    c.is_control() || matches!(c, ';' | '{' | '}' | '"' | '\'' | '\\' | '`')
                })
            {
                return Err(Error::message(
                    "Font name is too long or contains unsafe characters",
                ));
            }
        }
        _ if is_boolean(key) => {
            if !value.is_boolean() {
                return Err(Error::message("Window preferences require a boolean"));
            }
        }
        "default_folder" => {
            let path: PathBuf = serde_json::from_value(value.clone())?;
            if !path.is_absolute() || !path.is_dir() {
                return Err(Error::message(
                    "Default folder must be an existing absolute directory",
                ));
            }
        }
        // The status-bar metric drives which figure the UI formats, so only the two known
        // shapes may ever be stored; anything else would silently blank the status bar.
        "status_metric" => {
            let metric = value
                .as_str()
                .ok_or_else(|| Error::message("Status metric must be a string"))?;
            if metric != "words" && metric != "characters" {
                return Err(Error::message(
                    "Status metric must be \"words\" or \"characters\"",
                ));
            }
        }
        // The Markdown editor has exactly two layouts; an unknown value would leave the pane
        // mounted but unconfigured.
        "md_edit_mode" => {
            let mode = value
                .as_str()
                .ok_or_else(|| Error::message("Markdown edit mode must be a string"))?;
            if mode != "live" && mode != "split" {
                return Err(Error::message(
                    "Markdown edit mode must be \"live\" or \"split\"",
                ));
            }
        }
        _ => (),
    }
    Ok(())
}

/// Seed the global-shortcut preference, resetting an earlier Dev default exactly once.
pub fn initialize_hotkeys(db: &mut Connection, dev: bool) -> Result<()> {
    let tx = db.transaction()?;
    // Reset the defaults written by earlier v2 Dev builds once, preserving custom bindings.
    let reset_defaults = dev
        && tx.execute(
            "INSERT OR IGNORE INTO prefs VALUES('dev_hotkey_defaults_reset','true')",
            [],
        )? == 1;
    let unassigned = serde_json::to_string("")?;
    let default = serde_json::to_string("Ctrl+Alt+M")?;
    if reset_defaults {
        tx.execute(
            "UPDATE prefs SET value=?1 WHERE key='hotkey_main' AND value=?2",
            params![unassigned, default],
        )?;
    }
    let value = if dev { &unassigned } else { &default };
    tx.execute(
        "INSERT OR IGNORE INTO prefs VALUES('hotkey_main',?1)",
        params![value],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_that_reach_the_dom_or_explorer_are_gated() {
        assert!(validate("theme", &json!("paper-night")).is_ok());
        assert!(validate("theme", &json!("Bad Theme")).is_err());
        assert!(validate("theme", &json!(7)).is_err());
        for font in ["ui_font", "writing_font", "code_font"] {
            assert!(validate(font, &json!("Noto Sans SC")).is_ok());
            assert!(validate(font, &json!("Noto; background:url(x)")).is_err());
            assert!(validate(font, &json!("x".repeat(129))).is_err());
            assert!(validate(font, &json!(12)).is_err());
        }
        assert!(validate("ui_scale", &json!("large")).is_ok());
        assert!(validate("ui_scale", &json!("larger")).is_err());
        assert!(validate("ui_scale", &json!(1.3)).is_err());
        for key in BOOLEANS {
            assert!(validate(key, &json!(true)).is_ok());
            assert!(validate(key, &json!("true")).is_err());
        }
        for key in RESERVED {
            assert!(validate(key, &json!("x")).is_err());
        }
    }

    #[test]
    fn the_status_metric_is_limited_to_its_two_figures() {
        assert!(validate("status_metric", &json!("words")).is_ok());
        assert!(validate("status_metric", &json!("characters")).is_ok());
        assert!(validate("status_metric", &json!("Characters")).is_err());
        assert!(validate("status_metric", &json!("")).is_err());
        assert!(validate("status_metric", &json!(1)).is_err());
    }

    #[test]
    fn the_markdown_edit_mode_is_limited_to_live_or_split() {
        for mode in ["live", "split"] {
            assert!(validate("md_edit_mode", &json!(mode)).is_ok());
        }
        for mode in ["Live", "preview", "", "live ", "split2"] {
            assert!(validate("md_edit_mode", &json!(mode)).is_err(), "{mode:?}");
        }
        assert!(validate("md_edit_mode", &json!(1)).is_err());
    }

    #[test]
    fn the_default_folder_must_be_an_existing_absolute_directory() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        assert!(validate("default_folder", &json!(dir.path())).is_ok());
        assert!(validate("default_folder", &json!(dir.path().join("missing"))).is_err());
        assert!(validate("default_folder", &json!("relative/path")).is_err());
    }
}
