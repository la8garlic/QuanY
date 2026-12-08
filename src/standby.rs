use crate::{
    error::Result,
    events::emit::emit_pref,
    language::{self, tr},
    runtime::{RuntimeMode, RuntimeProfile},
    storage::{self, Library, Session},
    windows,
};
use serde::{Deserialize, Serialize};
use std::{env, io, sync::Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Modifiers, Shortcut};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE},
    RegKey,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_APPROVED_RUN: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE: &str = "QuanY";

pub struct Standby(Mutex<Bindings>);

#[derive(Clone, Deserialize, Serialize)]
pub struct Binding {
    key: String,
    issue: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Bindings {
    main: Binding,
}

fn register(app: &AppHandle, shortcut: Shortcut) -> Result<()> {
    // 安装旧设置和录入新设置都经过这里，避免全局键截走其他应用的大写输入。
    if shortcut.mods == Modifiers::SHIFT
        && !shortcut
            .key
            .to_string()
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok())
    {
        return Err(tr(
            "此组合键用于文字输入。",
            "This shortcut is used for typing.",
        )
        .into());
    }
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, _, event| {
            if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                signal(app, "full");
            }
        })?;
    Ok(())
}

fn launch_command(exe: &std::path::Path) -> String {
    format!("\"{}\" --background", exe.display())
}

fn is_startup_approved(bytes: &[u8]) -> bool {
    // Windows marks disabled StartupApproved entries with an odd leading status byte (e.g. 0x03).
    bytes.first().is_none_or(|&byte| byte & 1 == 0)
}

fn delete_value_if_present(key: &RegKey, name: &str) -> io::Result<()> {
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn clear_startup_approved() -> io::Result<()> {
    match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(STARTUP_APPROVED_RUN, KEY_SET_VALUE)
    {
        Ok(key) => delete_value_if_present(&key, VALUE),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn startup_enabled(profile: &RuntimeProfile) -> io::Result<bool> {
    if !profile.capabilities.autostart {
        return Ok(false);
    }
    let run = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ);
    let value = run.and_then(|key| key.get_value::<String, _>(VALUE));
    let matches_run = match value {
        Ok(cmd) => cmd == launch_command(&env::current_exe()?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if !matches_run {
        return Ok(false);
    }
    let approved =
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(STARTUP_APPROVED_RUN, KEY_READ);
    match approved.and_then(|key| key.get_raw_value(VALUE)) {
        Ok(raw) => Ok(is_startup_approved(&raw.bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

/// 设置当前用户登录后的后台启动项，仅管理泉涌自己的注册表值。
#[tauri::command]
pub fn set_autostart(
    app: AppHandle,
    window: tauri::WebviewWindow,
    profile: State<'_, RuntimeProfile>,
    enabled: bool,
) -> std::result::Result<bool, String> {
    windows::require_app_window(&window)?;
    if !profile.capabilities.autostart {
        return Err(tr(
            "仅安装版支持设置登录启动。",
            "Only the installed edition can configure sign-in startup.",
        )
        .into());
    }
    let actual = (|| -> io::Result<bool> {
        if startup_enabled(&profile)? == enabled {
            return Ok(enabled);
        }
        let (run, _) =
            RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(RUN, KEY_SET_VALUE)?;
        if enabled {
            run.set_value(VALUE, &launch_command(&env::current_exe()?))?;
            clear_startup_approved()?;
        } else {
            delete_value_if_present(&run, VALUE)?;
            clear_startup_approved()?;
        }
        startup_enabled(&profile)
    })()
    .map_err(|e| {
        format!(
            "{} {e}",
            tr(
                "无法更新登录启动项：",
                "Could not update startup at sign-in:"
            )
        )
    })?;
    app.emit("standby-changed", ())
        .map_err(|error| error.to_string())?;
    Ok(actual)
}

#[derive(Deserialize, Serialize)]
pub struct Preferences {
    bindings: Bindings,
    autostart: bool,
}

#[tauri::command(rename_all = "snake_case")]
pub fn standby_settings(
    window: tauri::WebviewWindow,
    state: State<'_, Standby>,
    profile: State<'_, RuntimeProfile>,
) -> std::result::Result<Preferences, String> {
    windows::require_app_window(&window)?;
    Ok(Preferences {
        bindings: state.0.lock().expect("hotkey lock poisoned").clone(),
        autostart: startup_enabled(&profile).map_err(|error| error.to_string())?,
    })
}

/// The shortcut crate keeps its parse error private, so fold it into a plain message.
fn parse_shortcut(key: &str) -> Result<Shortcut> {
    key.parse::<Shortcut>()
        .map_err(|error| crate::error::Error::message(error.to_string()))
}

pub fn bind_main(app: &AppHandle, key: String) -> Result<Binding> {
    let next = parse_shortcut(&key)?;
    if next.mods.is_empty() {
        return Err(tr(
            "全局快捷键需要修饰键。",
            "A global shortcut needs a modifier key.",
        )
        .into());
    }
    let state = app.state::<Standby>();
    let mut bindings = state.0.lock().expect("hotkey lock poisoned");
    let old = &bindings.main;
    let previous = if !old.key.is_empty() && old.issue.is_none() {
        Some(parse_shortcut(&old.key)?)
    } else {
        None
    };
    let manager = app.global_shortcut();
    if previous != Some(next) {
        register(app, next)?;
        if let Some(previous) = previous {
            if let Err(error) = manager.unregister(previous) {
                manager.unregister(next)?;
                return Err(error.into());
            }
        }
    }
    if let Err(error) = app
        .state::<Library>()
        .access(|Session { db, .. }| storage::set_pref(db, "hotkey_main", &key))
    {
        if previous != Some(next) {
            manager.unregister(next)?;
            if let Some(previous) = previous {
                register(app, previous)?;
            }
        }
        return Err(error);
    }
    let binding = Binding { key, issue: None };
    bindings.main = binding.clone();
    emit_pref(
        app,
        "hotkey_main".to_owned(),
        serde_json::to_value(&binding.key)?,
    )?;
    Ok(binding)
}

pub fn signal(app: &AppHandle, action: &str) {
    let app = app.clone();
    let action = action.to_owned();
    tauri::async_runtime::spawn(async move {
        let result = match action.as_str() {
            "full" | "tray-click" => windows::on_main(&app, windows::summon_main).await,
            "quit" => windows::lifecycle::exit(app).await,
            _ => unreachable!("unknown tray action"),
        };
        if let Err(error) = result {
            crate::show_error(&error);
        }
    });
}

struct TrayItems {
    main: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

fn tray_tooltip(profile: &RuntimeProfile) -> String {
    let name = profile.title(match profile.mode {
        RuntimeMode::Portable => tr("泉涌（便携版）", "QuanY (Portable)"),
        RuntimeMode::Installed | RuntimeMode::Workspace(_) | RuntimeMode::Dev => {
            tr("泉涌", "QuanY")
        }
    });
    format!(
        "{name} · {}",
        tr("单击打开主窗口", "Click to open main window")
    )
}

const TRAY_OPEN: &str = "full";
const TRAY_QUIT: &str = "quit";

fn update_tray(app: &AppHandle) -> Result<()> {
    let items = app.state::<TrayItems>();
    items.main.set_text(tr("打开主窗口", "Open main window"))?;
    items.quit.set_text(tr("保存并退出", "Save and exit"))?;
    app.tray_by_id("quany")
        .expect("QuanY tray installed")
        .set_tooltip(Some(tray_tooltip(&app.state::<RuntimeProfile>())))?;
    Ok(())
}

pub fn set_language(app: &AppHandle, name: String) -> Result<()> {
    let english = match name.as_str() {
        "zh" => false,
        "en" => true,
        _ => return Err("Language must be zh or en".into()),
    };
    app.state::<Library>()
        .access(|Session { db, .. }| storage::set_pref(db, "language", &name))?;
    language::set(english);
    update_tray(app)?;
    windows::update_titles(app)?;
    emit_pref(app, "language".to_owned(), serde_json::to_value(name)?)?;
    Ok(())
}

pub fn install(app: &tauri::App) -> Result<()> {
    let profile = app.state::<RuntimeProfile>();
    let prefs = app.state::<Library>();
    let (main, english) = prefs.access(|Session { db, .. }| {
        storage::initialize_hotkeys(db, profile.mode == RuntimeMode::Dev)?;
        Ok((
            storage::pref::<String>(db, "hotkey_main")?,
            storage::pref::<String>(db, "language")? == "en",
        ))
    })?;
    language::set(english);
    let install_key = |key: String| {
        if key.is_empty() {
            return Binding { key, issue: None };
        }
        let registration =
            parse_shortcut(&key).and_then(|shortcut| register(app.handle(), shortcut));
        Binding {
            key,
            issue: registration.err().map(|error| error.to_string()),
        }
    };
    app.manage(Standby(Mutex::new(Bindings {
        main: install_key(main),
    })));
    let main = MenuItem::with_id(
        app,
        TRAY_OPEN,
        tr("打开主窗口", "Open main window"),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        TRAY_QUIT,
        tr("保存并退出", "Save and exit"),
        true,
        None::<&str>,
    )?;
    let menu = Menu::with_items(app, &[&main, &quit])?;
    app.manage(TrayItems { main, quit });
    TrayIconBuilder::with_id("quany")
        .icon(
            app.default_window_icon()
                .ok_or("Missing QuanY icon")?
                .clone(),
        )
        .tooltip(tray_tooltip(&profile))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| signal(app, event.id.as_ref()))
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                signal(tray.app_handle(), "tray-click");
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_approved_binary_flags_match_windows_task_manager_semantics() {
        assert!(is_startup_approved(&[]));
        assert!(is_startup_approved(&[
            0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ]));
        assert!(is_startup_approved(&[0x06, 0, 0, 0]));
        assert!(!is_startup_approved(&[
            0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ]));
        assert!(!is_startup_approved(&[0x07, 0, 0, 0]));
    }
}
