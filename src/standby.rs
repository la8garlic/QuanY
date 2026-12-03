use crate::{
    commands,
    files::Result,
    language::{self, tr},
    runtime::{RuntimeMode, RuntimeProfile},
    storage::{self, Library, Session, TrayClickAction},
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
const VALUE: &str = "QuanY";

pub struct Standby(Mutex<Bindings>);

#[derive(Clone, Deserialize, Serialize)]
pub struct Binding {
    key: String,
    issue: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Bindings {
    quick: Binding,
    main: Binding,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Quick,
    Main,
}

fn register(app: &AppHandle, target: Target, shortcut: Shortcut) -> Result<()> {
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
                signal(
                    app,
                    match target {
                        Target::Quick => "quick",
                        Target::Main => "full",
                    },
                );
            }
        })?;
    Ok(())
}

fn launch_command(exe: &std::path::Path) -> String {
    format!("\"{}\" --background", exe.display())
}

fn startup_enabled(profile: &RuntimeProfile) -> io::Result<bool> {
    if !profile.capabilities.autostart {
        return Ok(false);
    }
    let run = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ);
    let value = run.and_then(|key| key.get_value::<String, _>(VALUE));
    match value {
        Ok(cmd) => Ok(cmd == launch_command(&env::current_exe()?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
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
        } else {
            run.delete_value(VALUE)?;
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

pub fn bind(app: &AppHandle, key: String, target: Target) -> Result<Binding> {
    let next: Shortcut = key.parse()?;
    if next.mods.is_empty() {
        return Err(tr(
            "全局快捷键需要修饰键。",
            "A global shortcut needs a modifier key.",
        )
        .into());
    }
    let state = app.state::<Standby>();
    let mut bindings = state.0.lock().expect("hotkey lock poisoned");
    let (old, other, pref) = match target {
        Target::Quick => (&bindings.quick, &bindings.main, "hotkey_quick"),
        Target::Main => (&bindings.main, &bindings.quick, "hotkey_main"),
    };
    if other.key.parse::<Shortcut>().is_ok_and(|key| key == next) {
        return Err(tr(
            "主窗口与速记窗不能使用相同的快捷键。",
            "Use different shortcuts for the main window and quick capture.",
        )
        .into());
    }
    let previous = if !old.key.is_empty() && old.issue.is_none() {
        Some(old.key.parse::<Shortcut>()?)
    } else {
        None
    };
    let manager = app.global_shortcut();
    if previous != Some(next) {
        register(app, target, next)?;
        if let Some(previous) = previous {
            if let Err(error) = manager.unregister(previous) {
                manager.unregister(next)?;
                return Err(error.into());
            }
        }
    }
    if let Err(error) = app
        .state::<Library>()
        .access(|Session { db, .. }| storage::set_pref(db, pref, &key))
    {
        if previous != Some(next) {
            manager.unregister(next)?;
            if let Some(previous) = previous {
                register(app, target, previous)?;
            }
        }
        return Err(error);
    }
    let binding = Binding { key, issue: None };
    match target {
        Target::Quick => bindings.quick = binding.clone(),
        Target::Main => bindings.main = binding.clone(),
    }
    commands::emit_pref(app, pref.to_owned(), serde_json::to_value(&binding.key)?)?;
    Ok(binding)
}

pub fn signal(app: &AppHandle, action: &str) {
    let app = app.clone();
    let action = action.to_owned();
    tauri::async_runtime::spawn(async move {
        let result = match action.as_str() {
            "quick" => windows::on_main(&app, windows::summon_quick).await,
            "full" => windows::on_main(&app, windows::summon_main).await,
            "tray-click" => windows::on_main(&app, handle_tray_click).await,
            "quit" => windows::lifecycle::exit(app).await,
            _ => unreachable!("unknown tray action"),
        };
        if let Err(error) = result {
            crate::show_error(&error);
        }
    });
}

fn tray_click_action(app: &AppHandle) -> Result<TrayClickAction> {
    app.state::<Library>()
        .access(|Session { db, .. }| storage::pref(db, "tray_click_action"))
}

fn handle_tray_click(app: &AppHandle) -> Result<()> {
    match tray_click_action(app)? {
        TrayClickAction::Main => windows::summon_main(app),
        TrayClickAction::Quick => windows::summon_quick(app),
    }
}

struct TrayItems {
    quick: MenuItem<tauri::Wry>,
    main: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

fn tray_tooltip(profile: &RuntimeProfile, click: TrayClickAction) -> String {
    let name = profile.title(match profile.mode {
        RuntimeMode::Portable => tr("泉涌（便携版）", "QuanY (Portable)"),
        RuntimeMode::Installed | RuntimeMode::Workspace(_) | RuntimeMode::Dev => {
            tr("泉涌", "QuanY")
        }
    });
    let action = match click {
        TrayClickAction::Main => tr("单击打开主窗口", "Click to open main window"),
        TrayClickAction::Quick => tr("单击呼出速记窗", "Click to open quick capture"),
    };
    format!("{name} · {action}")
}

fn tray_menu_labels(click: TrayClickAction) -> (String, String, &'static str) {
    let label = |action, name| {
        if click == action {
            format!("{name}{}", tr("（左键单击）", " (left click)"))
        } else {
            String::from(name)
        }
    };
    (
        label(TrayClickAction::Main, tr("打开主窗口", "Open main window")),
        label(TrayClickAction::Quick, tr("右下角速记", "Quick capture")),
        tr("保存并退出", "Save and exit"),
    )
}

fn update_tray(app: &AppHandle, click: TrayClickAction) -> Result<()> {
    let items = app.state::<TrayItems>();
    let (main, quick, quit) = tray_menu_labels(click);
    items.main.set_text(main)?;
    items.quick.set_text(quick)?;
    items.quit.set_text(quit)?;
    app.tray_by_id("quany")
        .expect("QuanY tray installed")
        .set_tooltip(Some(tray_tooltip(&app.state::<RuntimeProfile>(), click)))?;
    Ok(())
}

pub fn set_tray_click_action(app: &AppHandle, click: TrayClickAction) -> Result<()> {
    app.state::<Library>()
        .access(|Session { db, .. }| storage::set_pref(db, "tray_click_action", &click))?;
    update_tray(app, click)?;
    commands::emit_pref(
        app,
        "tray_click_action".to_owned(),
        serde_json::to_value(click)?,
    )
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
    update_tray(app, tray_click_action(app)?)?;
    windows::update_titles(app)?;
    commands::emit_pref(app, "language".to_owned(), serde_json::to_value(name)?)?;
    Ok(())
}

pub fn install(app: &tauri::App) -> Result<()> {
    let profile = app.state::<RuntimeProfile>();
    let prefs = app.state::<Library>();
    let (quick, main, english, click) = prefs.access(|Session { db, .. }| {
        storage::initialize_hotkeys(db, profile.mode == RuntimeMode::Dev)?;
        Ok((
            storage::pref::<String>(db, "hotkey_quick")?,
            storage::pref::<String>(db, "hotkey_main")?,
            storage::pref::<String>(db, "language")? == "en",
            storage::pref(db, "tray_click_action")?,
        ))
    })?;
    language::set(english);
    let install_key = |key: String, target: Target| {
        if key.is_empty() {
            return Binding { key, issue: None };
        }
        let registration = key
            .parse::<Shortcut>()
            .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { error.into() })
            .and_then(|shortcut| register(app.handle(), target, shortcut));
        Binding {
            key,
            issue: registration.err().map(|error| error.to_string()),
        }
    };
    app.manage(Standby(Mutex::new(Bindings {
        quick: install_key(quick, Target::Quick),
        main: install_key(main, Target::Main),
    })));
    let (main_label, quick_label, quit_label) = tray_menu_labels(click);
    let main = MenuItem::with_id(app, "full", main_label, true, None::<&str>)?;
    let quick = MenuItem::with_id(app, "quick", quick_label, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&main, &quick, &quit])?;
    app.manage(TrayItems { quick, main, quit });
    TrayIconBuilder::with_id("quany")
        .icon(
            app.default_window_icon()
                .ok_or("Missing QuanY icon")?
                .clone(),
        )
        .tooltip(tray_tooltip(&profile, click))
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
