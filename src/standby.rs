use crate::{
    error::Result,
    events::emit::emit_pref,
    language::{self, tr},
    runtime::{RuntimeMode, RuntimeProfile},
    storage::{self, Library, Session},
    windows,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};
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
/// The full path `AutostartEntry::location` reports; the API wants it without the hive prefix.
const RUN_LOCATION: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "QuanY";
/// The name the pre-QuanY releases (笺记) registered under.
const LEGACY_VALUE: &str = "Jianji";
const STARTUP_FOLDER: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
const SOURCE_REGISTRY: &str = "registry_run";
const SOURCE_FOLDER: &str = "startup_folder";

pub struct Standby(Mutex<StoredBindings>);

#[derive(Clone, Debug, PartialEq, Eq)]
enum ShortcutIssue {
    AlreadyRegistered,
    RegisterFailed,
    UnregisterFailed,
    Unsupported,
    TypingShortcut,
    MissingModifier,
    MediaKeyFailed,
    Other,
}

impl ShortcutIssue {
    fn from_raw(raw: &str) -> Self {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("already registered") || lower.contains("os error 1409") {
            Self::AlreadyRegistered
        } else if lower.contains("failed to unregister") {
            Self::UnregisterFailed
        } else if lower.contains("unable to register") {
            Self::RegisterFailed
        } else if lower.contains("media key") {
            Self::MediaKeyFailed
        } else if lower.contains("couldn't recognize")
            || lower.contains("unexpected empty token")
            || lower.contains("unexpected hotkey string format")
            || lower.contains("unsupported")
            || lower.contains("parse")
        {
            Self::Unsupported
        } else {
            Self::Other
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Self::AlreadyRegistered => tr(
                "该全局快捷键已被其他程序占用，请更换组合键。",
                "This global shortcut is already in use by another app. Choose a different shortcut.",
            ),
            Self::RegisterFailed => tr(
                "无法注册该全局快捷键，可能已被系统或其他程序占用。",
                "Could not register this global shortcut. It may be reserved by Windows or another app.",
            ),
            Self::UnregisterFailed => tr(
                "无法注销原全局快捷键，请重启泉涌后再试。",
                "Could not unregister the previous global shortcut. Restart QuanY and try again.",
            ),
            Self::Unsupported => tr(
                "不支持该快捷键组合，请重新录入。",
                "This shortcut combination is not supported. Please record another one.",
            ),
            Self::TypingShortcut => tr(
                "此组合键用于文字输入，不能作为全局快捷键。",
                "This shortcut is used for typing and cannot be used globally.",
            ),
            Self::MissingModifier => tr(
                "全局快捷键需要包含修饰键（如 Ctrl、Alt 或 Shift）。",
                "A global shortcut needs a modifier key (such as Ctrl, Alt, or Shift).",
            ),
            Self::MediaKeyFailed => tr(
                "无法监听媒体键事件，请换用其他组合键。",
                "Could not watch media key events. Please choose another shortcut.",
            ),
            Self::Other => tr(
                "无法启用该全局快捷键，请更换组合键后重试。",
                "Could not enable this global shortcut. Try choosing a different shortcut.",
            ),
        }
    }
}

#[derive(Clone)]
struct StoredBinding {
    key: String,
    issue: Option<ShortcutIssue>,
}

impl StoredBinding {
    fn to_public(&self) -> Binding {
        Binding {
            key: self.key.clone(),
            issue: self.issue.as_ref().map(|issue| issue.message().to_owned()),
        }
    }
}

#[derive(Clone)]
struct StoredBindings {
    main: StoredBinding,
}

impl StoredBindings {
    fn to_public(&self) -> Bindings {
        Bindings {
            main: self.main.to_public(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Binding {
    key: String,
    issue: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Bindings {
    main: Binding,
}

/// Everything the settings page needs to explain *why* sign-in startup is on or off.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutostartState {
    Enabled,
    Disabled,
    DisabledByTaskManager,
    OtherExecutable,
    BrokenPath,
}

/// One sign-in startup registration, ours or a leftover from an older install.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AutostartEntry {
    /// `registry_run` or `startup_folder`.
    pub source: String,
    /// Full registry key path, or the full `.lnk` path.
    pub location: String,
    pub name: String,
    pub command: String,
    pub executable: Option<String>,
    pub executable_exists: bool,
    pub points_to_current: bool,
    pub task_manager_disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AutostartStatus {
    pub enabled: bool,
    pub state: AutostartState,
    pub current_executable: String,
    pub current_entry: Option<AutostartEntry>,
    pub legacy_entries: Vec<AutostartEntry>,
}

fn register(app: &AppHandle, shortcut: Shortcut) -> std::result::Result<(), ShortcutIssue> {
    // 安装旧设置和录入新设置都经过这里，避免全局键截走其他应用的大写输入。
    if shortcut.mods == Modifiers::SHIFT
        && !shortcut
            .key
            .to_string()
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok())
    {
        return Err(ShortcutIssue::TypingShortcut);
    }
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, _, event| {
            if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                signal(app, "full");
            }
        })
        .map_err(|error| {
            let raw = error.to_string();
            eprintln!("Global shortcut registration failed: {raw}");
            ShortcutIssue::from_raw(&raw)
        })
}

fn launch_command(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

fn is_startup_approved(bytes: &[u8]) -> bool {
    // Windows marks disabled StartupApproved entries with an odd leading status byte (e.g. 0x03).
    // No bytes at all means the entry was never approved or denied, i.e. it runs.
    bytes.first().is_none_or(|&byte| byte & 1 == 0)
}

// ---------------------------------------------------------------------------
// Reading sign-in startup registrations
// ---------------------------------------------------------------------------

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup`.
fn startup_dir() -> Option<PathBuf> {
    env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join(STARTUP_FOLDER))
}

fn run_values() -> io::Result<Vec<(String, String)>> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for item in key.enum_values() {
        let Ok((name, _)) = item else { continue };
        names.push(name);
    }
    let mut values = Vec::new();
    for name in names {
        if let Ok(command) = key.get_value::<String, _>(&name) {
            values.push((name, command));
        }
    }
    values.sort_by_key(|(name, _)| name.to_lowercase());
    Ok(values)
}

fn startup_approved_bytes(name: &str) -> Option<Vec<u8>> {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(STARTUP_APPROVED_RUN, KEY_READ)
        .ok()
        .and_then(|key| key.get_raw_value(name).ok())
        .map(|raw| raw.bytes.into_owned())
}

fn executable_file_name(executable: &str) -> Option<String> {
    Path::new(executable)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
}

/// Names and executables that belong to QuanY, regardless of which release wrote them.
fn quany_run_value(name: &str, executable: Option<&str>) -> bool {
    if name.eq_ignore_ascii_case(VALUE) || name.eq_ignore_ascii_case(LEGACY_VALUE) {
        return true;
    }
    executable
        .and_then(executable_file_name)
        .is_some_and(|file| {
            matches!(file.as_str(), "quany.exe" | "泉涌.exe" | "笺记.exe") || file.contains("quany")
        })
}

fn registry_entries(current_exe: &Path) -> io::Result<Vec<AutostartEntry>> {
    let mut entries = Vec::new();
    for (name, command) in run_values()? {
        let executable = crate::association::command_executable(&command);
        if !quany_run_value(&name, executable.as_deref()) {
            continue;
        }
        let task_manager_disabled = startup_approved_bytes(&name)
            .as_deref()
            .is_some_and(|bytes| !is_startup_approved(bytes));
        let executable_exists = executable
            .as_deref()
            .is_some_and(|exe| Path::new(exe).is_file());
        let points_to_current = executable
            .as_deref()
            .is_some_and(|exe| crate::association::same_executable(Path::new(exe), current_exe));
        entries.push(AutostartEntry {
            source: SOURCE_REGISTRY.to_owned(),
            location: RUN_LOCATION.to_owned(),
            name,
            command,
            executable,
            executable_exists,
            points_to_current,
            task_manager_disabled,
        });
    }
    Ok(entries)
}

struct ShortcutTarget {
    name: String,
    path: String,
    target: String,
}

/// Read the target path stored inside one `.lnk` shortcut via native COM (`IShellLink` +
/// `IPersistFile`), never spawning `powershell.exe` or `WScript.Shell`.
fn resolve_lnk_target(path: &Path) -> io::Result<String> {
    use winsafe::{co, prelude::*};

    let clean = dunce::simplified(path);
    let path_str = clean.to_string_lossy();
    let link = winsafe::CoCreateInstance::<winsafe::IShellLink>(
        &co::CLSID::ShellLink,
        None::<&winsafe::IUnknown>,
        co::CLSCTX::INPROC_SERVER,
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    let persist = link
        .QueryInterface::<winsafe::IPersistFile>()
        .map_err(|error| io::Error::other(error.to_string()))?;
    persist
        .Load(&path_str, co::STGM::READ)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let raw = link
        .GetPath(None, co::SLGP::RAWPATH)
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !raw.is_empty() {
        return Ok(raw);
    }
    let resolved = link
        .GetPath(None, co::SLGP::default())
        .unwrap_or_default()
        .trim()
        .to_owned();
    Ok(resolved)
}

/// Resolve every `.lnk` shortcut in `dir` on a dedicated STA thread so COM apartment mode never
/// collides with Tauri/WebView2.
fn shortcut_targets_for_paths(paths: &[PathBuf]) -> io::Result<Vec<ShortcutTarget>> {
    let paths = paths.to_vec();
    let handle = thread::spawn(move || -> io::Result<Vec<ShortcutTarget>> {
        use winsafe::co;

        let _com =
            winsafe::CoInitializeEx(co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE)
                .map_err(|error| io::Error::other(error.to_string()))?;
        let mut items = Vec::new();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let Some(name) = path
                .file_name()
                .map(|file| file.to_string_lossy().into_owned())
            else {
                continue;
            };
            let target = resolve_lnk_target(&path).unwrap_or_default();
            items.push(ShortcutTarget {
                name,
                path: path.to_string_lossy().into_owned(),
                target,
            });
        }
        Ok(items)
    });
    handle.join().map_err(|_| {
        io::Error::other(tr(
            "读取启动文件夹快捷方式时线程异常终止",
            "Shortcut inspection worker panicked",
        ))
    })?
}

#[cfg(test)]
fn shortcut_targets(dir: &Path) -> io::Result<Vec<ShortcutTarget>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
        })
        .collect::<Vec<_>>();
    shortcut_targets_for_paths(&paths)
}

fn target_map(resolved: Vec<ShortcutTarget>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for shortcut in resolved {
        let target = shortcut.target.trim().to_owned();
        if target.is_empty() {
            continue;
        }
        map.insert(shortcut.path.to_lowercase(), target.clone());
        map.insert(shortcut.name.to_lowercase(), target);
    }
    map
}

/// The `.lnk` files in the Startup folder that claim to be QuanY (or 笺记).
fn quany_shortcuts(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut shortcuts = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
        {
            continue;
        }
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let lower = name.to_lowercase();
        if !(lower.contains("quany") || name.contains("泉涌") || name.contains("笺记")) {
            continue;
        }
        shortcuts.push((name, path));
    }
    shortcuts.sort_by_key(|(name, _)| name.to_lowercase());
    Ok(shortcuts)
}

fn startup_folder_entries(current_exe: &Path) -> Vec<AutostartEntry> {
    let Some(dir) = startup_dir() else {
        return Vec::new();
    };
    let shortcuts = match quany_shortcuts(&dir) {
        Ok(shortcuts) => shortcuts,
        Err(_) => return Vec::new(),
    };
    if shortcuts.is_empty() {
        return Vec::new();
    }
    // An unreadable shortcut still counts as a leftover; it just has no known target.
    let paths: Vec<PathBuf> = shortcuts.iter().map(|(_, path)| path.clone()).collect();
    let targets = shortcut_targets_for_paths(&paths)
        .map(target_map)
        .unwrap_or_default();
    let mut entries = Vec::new();
    for (name, path) in shortcuts {
        let location = path.to_string_lossy().into_owned();
        let command = targets
            .get(&location.to_lowercase())
            .or_else(|| targets.get(&name.to_lowercase()))
            .cloned()
            .unwrap_or_default();
        let executable = if command.trim().is_empty() {
            None
        } else {
            Some(command.clone())
        };
        let executable_exists = executable
            .as_deref()
            .is_some_and(|target| Path::new(target).is_file());
        let points_to_current = executable.as_deref().is_some_and(|target| {
            crate::association::same_executable(Path::new(target), current_exe)
        });
        entries.push(AutostartEntry {
            source: SOURCE_FOLDER.to_owned(),
            location,
            name,
            command,
            executable,
            executable_exists,
            points_to_current,
            task_manager_disabled: false,
        });
    }
    entries
}

/// The state machine the settings page renders. Kept pure so it can be tested without a registry.
fn derive_state(
    current: Option<&AutostartEntry>,
    legacy: &[AutostartEntry],
) -> (AutostartState, bool) {
    match current {
        Some(entry) if !entry.task_manager_disabled => (AutostartState::Enabled, true),
        Some(_) => (AutostartState::DisabledByTaskManager, false),
        None if legacy.iter().any(|entry| entry.executable_exists) => {
            (AutostartState::OtherExecutable, false)
        }
        None if !legacy.is_empty() => (AutostartState::BrokenPath, false),
        None => (AutostartState::Disabled, false),
    }
}

/// Our own registration: a `Run` value that points at this executable. `QuanY` wins over any
/// duplicate, so the canonical value is the one the state machine follows.
fn take_current_entry(entries: &mut Vec<AutostartEntry>) -> Option<AutostartEntry> {
    let index = entries
        .iter()
        .position(|entry| entry.points_to_current && entry.name.eq_ignore_ascii_case(VALUE))
        .or_else(|| entries.iter().position(|entry| entry.points_to_current))?;
    Some(entries.remove(index))
}

fn assemble_status(
    current_exe: &Path,
    current_entry: Option<AutostartEntry>,
    legacy_entries: Vec<AutostartEntry>,
) -> AutostartStatus {
    let (state, enabled) = derive_state(current_entry.as_ref(), &legacy_entries);
    AutostartStatus {
        enabled,
        state,
        current_executable: current_exe.to_string_lossy().into_owned(),
        current_entry,
        legacy_entries,
    }
}

/// Read-only inspection of the sign-in startup state, measured against `current_exe`.
///
/// The legacy scanner passes the executable it is investigating; every mode may read, because
/// leftover entries must be reportable even where the build cannot write new ones.
pub(crate) fn inspect_autostart_for(current_exe: &Path) -> io::Result<AutostartStatus> {
    let mut entries = registry_entries(current_exe)?;
    let current_entry = take_current_entry(&mut entries);
    entries.extend(startup_folder_entries(current_exe));
    Ok(assemble_status(current_exe, current_entry, entries))
}

/// Contract entry point for callers that hold the managed runtime profile: reading the sign-in
/// state is mode-independent, so the profile only saves the caller from resolving the executable.
pub(crate) fn inspect_autostart(profile: &RuntimeProfile) -> io::Result<AutostartStatus> {
    let _ = profile;
    inspect_autostart_for(&env::current_exe()?)
}

/// Every registration that is *not* ours, in a stable order.
fn legacy_entries(current_exe: &Path) -> io::Result<Vec<AutostartEntry>> {
    let mut entries = registry_entries(current_exe)?;
    drop(take_current_entry(&mut entries));
    entries.extend(startup_folder_entries(current_exe));
    Ok(entries)
}

// ---------------------------------------------------------------------------
// Writing sign-in startup registrations
// ---------------------------------------------------------------------------

fn delete_value_if_present(key: &RegKey, name: &str) -> io::Result<()> {
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn delete_registry_value(path: &str, name: &str) -> io::Result<()> {
    match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_SET_VALUE) {
        Ok(key) => delete_value_if_present(&key, name),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Remove one leftover: the `Run` value (plus its Task Manager approval bit) or the shortcut.
fn delete_autostart_entry(entry: &AutostartEntry) -> io::Result<()> {
    match entry.source.as_str() {
        SOURCE_REGISTRY => {
            delete_registry_value(RUN, &entry.name)?;
            delete_registry_value(STARTUP_APPROVED_RUN, &entry.name)
        }
        SOURCE_FOLDER => match fs::remove_file(&entry.location) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        _ => Ok(()),
    }
}

/// Register `QuanY` for this executable and take over every leftover registration.
fn take_over_autostart(current_exe: &Path) -> io::Result<()> {
    let (run, _) =
        RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(RUN, KEY_SET_VALUE)?;
    run.set_value(VALUE, &launch_command(current_exe))?;
    drop(run);
    // A stale approval bit would keep the fresh entry disabled in Task Manager.
    delete_registry_value(STARTUP_APPROVED_RUN, VALUE)?;
    for entry in legacy_entries(current_exe)? {
        delete_autostart_entry(&entry)?;
    }
    Ok(())
}

/// Turn startup off unconditionally: remove our own entry plus any leftover QuanY registrations.
fn release_autostart(current_exe: &Path) -> io::Result<()> {
    for name in [VALUE, LEGACY_VALUE] {
        delete_registry_value(RUN, name)?;
        delete_registry_value(STARTUP_APPROVED_RUN, name)?;
    }
    for entry in registry_entries(current_exe)? {
        delete_autostart_entry(&entry)?;
    }
    for entry in startup_folder_entries(current_exe) {
        delete_autostart_entry(&entry)?;
    }
    Ok(())
}

fn apply_autostart(enabled: bool) -> io::Result<AutostartStatus> {
    let current_exe = env::current_exe()?;
    if enabled {
        take_over_autostart(&current_exe)?;
    } else {
        release_autostart(&current_exe)?;
    }
    inspect_autostart_for(&current_exe)
}

fn clear_legacy_autostart_entries() -> io::Result<AutostartStatus> {
    let current_exe = env::current_exe()?;
    for entry in legacy_entries(&current_exe)? {
        delete_autostart_entry(&entry)?;
    }
    inspect_autostart_for(&current_exe)
}

/// Remove every registration that points at `target_exe`, never touching one for another copy.
///
/// Used by the uninstall/legacy cleanup path, which knows the executable it is leaving behind.
pub(crate) fn remove_autostart_entries_for_exe(target_exe: &Path) -> io::Result<Vec<String>> {
    let mut removed = Vec::new();
    for (name, command) in run_values()? {
        let points_to_target = crate::association::command_executable(&command)
            .is_some_and(|exe| crate::association::same_executable(Path::new(&exe), target_exe));
        if !points_to_target {
            continue;
        }
        delete_registry_value(RUN, &name)?;
        delete_registry_value(STARTUP_APPROVED_RUN, &name)?;
        removed.push(format!(r"{RUN_LOCATION}\{name}"));
    }
    let Some(dir) = startup_dir() else {
        return Ok(removed);
    };
    let shortcuts = match quany_shortcuts(&dir) {
        Ok(shortcuts) => shortcuts,
        Err(_) => return Ok(removed),
    };
    if shortcuts.is_empty() {
        return Ok(removed);
    }
    let paths: Vec<PathBuf> = shortcuts.iter().map(|(_, path)| path.clone()).collect();
    let targets = target_map(shortcut_targets_for_paths(&paths)?);
    for (name, path) in shortcuts {
        let location = path.to_string_lossy().into_owned();
        let target = targets
            .get(&location.to_lowercase())
            .or_else(|| targets.get(&name.to_lowercase()));
        let Some(target) = target else { continue };
        if !crate::association::same_executable(Path::new(target), target_exe) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed.push(format!(r"Startup\{name}")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// 设置当前用户登录后的后台启动项；开启时接管并清理所有旧版本残留。
#[tauri::command(rename_all = "snake_case")]
pub async fn set_autostart(
    app: AppHandle,
    window: tauri::WebviewWindow,
    profile: State<'_, RuntimeProfile>,
    enabled: bool,
) -> std::result::Result<AutostartStatus, String> {
    windows::require_app_window(&window)?;
    if !profile.capabilities.autostart {
        return Err(tr(
            "仅安装版支持设置登录启动。",
            "Only the installed edition can configure sign-in startup.",
        )
        .into());
    }
    let status = tauri::async_runtime::spawn_blocking(move || apply_autostart(enabled))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| {
            format!(
                "{} {error}",
                tr(
                    "无法更新登录启动项：",
                    "Could not update startup at sign-in:"
                )
            )
        })?;
    app.emit("standby-changed", ())
        .map_err(|error| error.to_string())?;
    Ok(status)
}

/// 删除不属于当前副本的登录启动残留，不动指向当前程序的有效项。
#[tauri::command(rename_all = "snake_case")]
pub async fn clear_legacy_autostart(
    app: AppHandle,
    window: tauri::WebviewWindow,
    _profile: State<'_, RuntimeProfile>,
) -> std::result::Result<AutostartStatus, String> {
    windows::require_app_window(&window)?;
    let status = tauri::async_runtime::spawn_blocking(clear_legacy_autostart_entries)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| {
            format!(
                "{} {error}",
                tr(
                    "无法清理登录启动旧项：",
                    "Could not remove legacy startup entries:"
                )
            )
        })?;
    app.emit("standby-changed", ())
        .map_err(|error| error.to_string())?;
    Ok(status)
}

#[derive(Deserialize, Serialize)]
pub struct Preferences {
    bindings: Bindings,
    autostart: bool,
    autostart_status: AutostartStatus,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn standby_settings(
    window: tauri::WebviewWindow,
    state: State<'_, Standby>,
    profile: State<'_, RuntimeProfile>,
) -> std::result::Result<Preferences, String> {
    windows::require_app_window(&window)?;
    let bindings = state
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .to_public();
    let snapshot = profile.inner().clone();
    let status = tauri::async_runtime::spawn_blocking(move || inspect_autostart(&snapshot))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    Ok(Preferences {
        bindings,
        autostart: status.enabled,
        autostart_status: status,
    })
}

/// The shortcut crate keeps its parse error private, so map it into a friendly [`ShortcutIssue`].
fn parse_shortcut(key: &str) -> std::result::Result<Shortcut, ShortcutIssue> {
    key.parse::<Shortcut>().map_err(|error| {
        let raw = error.to_string();
        eprintln!("Global shortcut parse failed for {key:?}: {raw}");
        ShortcutIssue::from_raw(&raw)
    })
}

fn unregister_shortcut(
    app: &AppHandle,
    shortcut: Shortcut,
) -> std::result::Result<(), ShortcutIssue> {
    app.global_shortcut().unregister(shortcut).map_err(|error| {
        let raw = error.to_string();
        eprintln!("Global shortcut unregister failed: {raw}");
        ShortcutIssue::from_raw(&raw)
    })
}

pub fn bind_main(app: &AppHandle, key: String) -> Result<Binding> {
    let next = parse_shortcut(&key).map_err(|issue| issue.message())?;
    if next.mods.is_empty() {
        return Err(ShortcutIssue::MissingModifier.message().into());
    }
    let state = app.state::<Standby>();
    let mut bindings = state
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let old = &bindings.main;
    let previous = if !old.key.is_empty() && old.issue.is_none() {
        Some(parse_shortcut(&old.key).map_err(|issue| issue.message())?)
    } else {
        None
    };
    if previous != Some(next) {
        register(app, next).map_err(|issue| issue.message())?;
        if let Some(previous) = previous {
            if let Err(issue) = unregister_shortcut(app, previous) {
                let _ = unregister_shortcut(app, next);
                return Err(issue.message().into());
            }
        }
    }
    if let Err(error) = app
        .state::<Library>()
        .access(|Session { db, .. }| storage::set_pref(db, "hotkey_main", &key))
    {
        if previous != Some(next) {
            let _ = unregister_shortcut(app, next);
            if let Some(previous) = previous {
                let _ = register(app, previous);
            }
        }
        return Err(error);
    }
    let stored = StoredBinding { key, issue: None };
    let binding = stored.to_public();
    bindings.main = stored;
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
            "quit" => windows::lifecycle::exit_tray(app).await,
            "force-quit" => windows::lifecycle::force_exit(app).await,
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
    force_quit: MenuItem<tauri::Wry>,
}

fn tray_tooltip(profile: &RuntimeProfile) -> String {
    let name = profile.title(tr("泉涌", "QuanY"));
    format!(
        "{name} · {}",
        tr("单击打开主窗口", "Click to open main window")
    )
}

const TRAY_OPEN: &str = "full";
const TRAY_QUIT: &str = "quit";
const TRAY_FORCE_QUIT: &str = "force-quit";

fn update_tray(app: &AppHandle) -> Result<()> {
    let items = app.state::<TrayItems>();
    items.main.set_text(tr("打开主窗口", "Open main window"))?;
    items.quit.set_text(tr("保存并退出", "Save and exit"))?;
    items.force_quit.set_text(tr("强制退出", "Force quit"))?;
    app.tray_by_id("quany")
        .ok_or("Missing QuanY tray")?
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
    // Refresh localized standby messages (e.g. shortcut conflict notices) in open Settings windows.
    let _ = app.emit("standby-changed", ());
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
            return StoredBinding { key, issue: None };
        }
        let registration = parse_shortcut(&key).and_then(|shortcut| {
            if shortcut.mods.is_empty() {
                Err(ShortcutIssue::MissingModifier)
            } else {
                register(app.handle(), shortcut)
            }
        });
        StoredBinding {
            key,
            issue: registration.err(),
        }
    };
    app.manage(Standby(Mutex::new(StoredBindings {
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
    let force_quit = MenuItem::with_id(
        app,
        TRAY_FORCE_QUIT,
        tr("强制退出", "Force quit"),
        true,
        None::<&str>,
    )?;
    let menu = Menu::with_items(app, &[&main, &quit, &force_quit])?;
    app.manage(TrayItems {
        main,
        quit,
        force_quit,
    });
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

    fn entry(name: &str, executable_exists: bool, task_manager_disabled: bool) -> AutostartEntry {
        AutostartEntry {
            source: SOURCE_REGISTRY.to_owned(),
            location: RUN_LOCATION.to_owned(),
            name: name.to_owned(),
            command: r#""C:\Program Files\QuanY\QuanY.exe" --background"#.to_owned(),
            executable: Some(r"C:\Program Files\QuanY\QuanY.exe".to_owned()),
            executable_exists,
            points_to_current: true,
            task_manager_disabled,
        }
    }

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
        assert!(is_startup_approved(&[0x00]));
        assert!(is_startup_approved(&[0x04]));
    }

    #[test]
    fn an_approved_current_entry_is_enabled() {
        let current = entry("QuanY", true, false);
        assert_eq!(
            derive_state(Some(&current), &[]),
            (AutostartState::Enabled, true)
        );
        // A leftover does not change the answer: ours is still what runs.
        let legacy = entry("Jianji", true, false);
        assert_eq!(
            derive_state(Some(&current), std::slice::from_ref(&legacy)),
            (AutostartState::Enabled, true)
        );
    }

    #[test]
    fn a_current_entry_disabled_in_task_manager_says_so() {
        let current = entry("QuanY", true, true);
        assert_eq!(
            derive_state(Some(&current), &[]),
            (AutostartState::DisabledByTaskManager, false)
        );
    }

    #[test]
    fn legacy_entries_decide_between_other_executable_and_broken_path() {
        let installed = entry("Jianji", true, false);
        assert_eq!(
            derive_state(None, std::slice::from_ref(&installed)),
            (AutostartState::OtherExecutable, false)
        );
        let broken = entry("Jianji", false, false);
        assert_eq!(
            derive_state(None, std::slice::from_ref(&broken)),
            (AutostartState::BrokenPath, false)
        );
        // One usable leftover is enough to call the state "another executable".
        let mixed = vec![broken, installed];
        assert_eq!(
            derive_state(None, &mixed),
            (AutostartState::OtherExecutable, false)
        );
    }

    #[test]
    fn nothing_registered_is_plain_disabled() {
        assert_eq!(derive_state(None, &[]), (AutostartState::Disabled, false));
    }

    #[test]
    fn run_values_belong_to_quany_by_name_or_executable() {
        assert!(quany_run_value("QuanY", None));
        assert!(quany_run_value("quany", Some("D:\\old\\other.exe")));
        assert!(quany_run_value("Jianji", None));
        assert!(quany_run_value("Legacy", Some(r"C:\Old\QuanY.exe")));
        assert!(quany_run_value("Legacy", Some(r"C:\Old\泉涌.exe")));
        assert!(quany_run_value("Legacy", Some(r"C:\Old\笺记.exe")));
        assert!(quany_run_value("Anything", Some(r"C:\X\QuanY.Beta.exe")));
        assert!(!quany_run_value("Legacy", Some(r"C:\Old\Other.exe")));
        assert!(!quany_run_value("Legacy", None));
    }

    #[test]
    fn the_registered_command_asks_for_background_startup() {
        assert_eq!(
            launch_command(Path::new(r"C:\Program Files\QuanY\QuanY.exe")),
            r#""C:\Program Files\QuanY\QuanY.exe" --background"#
        );
    }

    #[test]
    fn native_shortcut_targets_round_trip_a_real_lnk_file() -> io::Result<()> {
        use winsafe::{co, prelude::*};

        let dir = tempfile::tempdir()?;
        let target_exe = dir.path().join("QuanY.exe");
        fs::write(&target_exe, b"stub")?;
        let lnk_path = dir.path().join("QuanY.lnk");
        let lnk_str = dunce::simplified(&lnk_path).to_string_lossy().into_owned();
        let target_str = dunce::simplified(&target_exe)
            .to_string_lossy()
            .into_owned();

        // Create the test `.lnk` via native COM on a clean STA thread.
        let created = thread::spawn(move || -> io::Result<()> {
            let _com = winsafe::CoInitializeEx(
                co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE,
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
            let link = winsafe::CoCreateInstance::<winsafe::IShellLink>(
                &co::CLSID::ShellLink,
                None::<&winsafe::IUnknown>,
                co::CLSCTX::INPROC_SERVER,
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
            link.SetPath(&target_str)
                .map_err(|error| io::Error::other(error.to_string()))?;
            let persist = link
                .QueryInterface::<winsafe::IPersistFile>()
                .map_err(|error| io::Error::other(error.to_string()))?;
            persist
                .Save(Some(&lnk_str), true)
                .map_err(|error| io::Error::other(error.to_string()))?;
            Ok(())
        })
        .join()
        .map_err(|_| io::Error::other("worker panicked"))?;
        created?;

        let resolved = shortcut_targets(dir.path())?;
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].name.eq_ignore_ascii_case("QuanY.lnk"));
        assert!(crate::association::same_executable(
            Path::new(&resolved[0].target),
            &target_exe
        ));
        Ok(())
    }

    #[test]
    fn raw_hotkey_errors_map_to_friendly_issues() {
        assert_eq!(
            ShortcutIssue::from_raw(
                "HotKey already registered: HotKey { mods: Modifiers(ALT | CONTROL), key: KeyM, id: 589855 }"
            ),
            ShortcutIssue::AlreadyRegistered
        );
        assert_eq!(
            ShortcutIssue::from_raw(
                "Unable to register hotkey: RegisterHotKey failed (os error 1409)"
            ),
            ShortcutIssue::AlreadyRegistered
        );
        assert_eq!(
            ShortcutIssue::from_raw("Unable to register hotkey: access denied"),
            ShortcutIssue::RegisterFailed
        );
        assert_eq!(
            ShortcutIssue::from_raw("Failed to unregister hotkey: HotKey { id: 1 }"),
            ShortcutIssue::UnregisterFailed
        );
        assert_eq!(
            ShortcutIssue::from_raw("Couldn't recognize \"Foo\" as a valid HotKey Code"),
            ShortcutIssue::Unsupported
        );
        assert_eq!(
            ShortcutIssue::from_raw("Failed to watch media key event"),
            ShortcutIssue::MediaKeyFailed
        );
        assert_eq!(
            ShortcutIssue::from_raw("unexpected plugin error"),
            ShortcutIssue::Other
        );
        for issue in [
            ShortcutIssue::AlreadyRegistered,
            ShortcutIssue::RegisterFailed,
            ShortcutIssue::UnregisterFailed,
            ShortcutIssue::Unsupported,
            ShortcutIssue::TypingShortcut,
            ShortcutIssue::MissingModifier,
            ShortcutIssue::MediaKeyFailed,
            ShortcutIssue::Other,
        ] {
            let msg = issue.message();
            assert!(!msg.is_empty());
            assert!(!msg.contains("HotKey {"));
        }
    }
}
