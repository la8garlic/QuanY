//! Report which app Windows opens TXT and Markdown with, and register QuanY as a candidate.
//!
//! Windows owns the user's default choice: `UserChoice` is hashed by the Settings app, so no
//! third-party process may write it. This module therefore does only two things: read the
//! effective association back in the same order Explorer resolves it, and register QuanY as an
//! *offered* handler (capabilities, ProgIds, `OpenWithProgids`, and — only where the user has not
//! chosen yet — the plain class default that a fresh system honours).
use crate::language::tr;
use serde::{Deserialize, Serialize};
use std::{env, io, path::Path};
use tauri::WebviewWindow;
use winreg::{
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_NONE},
    types::ToRegValue,
    RegKey, RegValue,
};
use winsafe::prelude::Handle;

const APP_NAME: &str = "泉涌 QuanY";
const CAPABILITIES: &str = r"Software\QuanY\Capabilities";
const CLASSES: &str = r"Software\Classes";
const FILE_EXTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
// `.md` is offered as a candidate only. Windows keeps owning the user's default choice.
const CANDIDATES: [(&str, &str, &str, u16); 2] = [
    (".txt", "QuanY.Text", "QuanY TXT", 32513),
    (".md", "QuanY.Markdown", "QuanY Markdown", 32514),
];
/// Every ProgId this build owns; a leftover file association can only live in one of these.
const OWNED_PROG_IDS: [&str; 2] = ["QuanY.Text", "QuanY.Markdown"];
/// The ProgId Explorer invents after "Open with → Always".
const APP_PROG_ID: &str = r"Applications\QuanY.exe";

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionDefaultStatus {
    pub extension: String,
    pub is_quany: bool,
    pub has_user_choice: bool,
    pub prog_id: Option<String>,
    pub current_app: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DefaultAppStatus {
    pub txt: ExtensionDefaultStatus,
    pub md: ExtensionDefaultStatus,
    pub all_default: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyDefaultAppResult {
    pub status: DefaultAppStatus,
    pub opened_windows_settings: bool,
}

fn update(key: &RegKey, name: &str, value: RegValue<'_>) -> io::Result<bool> {
    match key.get_raw_value(name) {
        Ok(previous) if previous == value => return Ok(false),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    key.set_raw_value(name, &value)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Reading the effective default app
// ---------------------------------------------------------------------------

/// Read one extension's effective association without touching a single key.
pub fn inspect_extension(extension: &str, current_exe: &Path) -> ExtensionDefaultStatus {
    // Order matters: it mirrors what Explorer itself resolves, newest override first.
    let (prog_id, has_user_choice) = match user_choice_prog_id(extension) {
        Some(id) => (Some(id), true),
        None => (class_prog_id(extension), false),
    };
    let is_quany = prog_id
        .as_deref()
        .is_some_and(|id| prog_id_opens(id, current_exe));
    // A `None` ProgId means nothing is registered for the extension at all.
    let current_app = prog_id.as_deref().and_then(app_display_name);
    ExtensionDefaultStatus {
        extension: extension.to_owned(),
        is_quany,
        has_user_choice,
        prog_id,
        current_app,
    }
}

pub fn inspect_default_apps() -> io::Result<DefaultAppStatus> {
    Ok(inspect_default_apps_for(&env::current_exe()?))
}

fn inspect_default_apps_for(current_exe: &Path) -> DefaultAppStatus {
    let txt = inspect_extension(".txt", current_exe);
    let md = inspect_extension(".md", current_exe);
    let all_default = txt.is_quany && md.is_quany;
    DefaultAppStatus {
        txt,
        md,
        all_default,
    }
}

/// The user's explicit pick. Win11 24H2 nests the pick one level deeper — the *key* is
/// `UserChoiceLatest\ProgId` and the value inside it is still named `ProgId` — while older builds
/// write the value straight under `UserChoice`. Both are consulted before any class default.
fn user_choice_prog_id(extension: &str) -> Option<String> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    [r"UserChoiceLatest\ProgId", "UserChoice"]
        .into_iter()
        .find_map(|key| {
            let path = format!(r"{FILE_EXTS}\{extension}\{key}");
            reg_string(&user, &path, "ProgId").and_then(|id| clean(&id))
        })
}

/// Fallback for extensions nobody chose yet: the per-user class default, then the machine one.
fn class_prog_id(extension: &str) -> Option<String> {
    let path = format!(r"{CLASSES}\{extension}");
    reg_default(&RegKey::predef(HKEY_CURRENT_USER), &path)
        .or_else(|| reg_default(&RegKey::predef(HKEY_LOCAL_MACHINE), &path))
        .and_then(|id| clean(&id))
}

/// `UserChoice\ProgId` is sometimes stored with a trailing NUL; an empty value is "not set".
fn clean(value: &str) -> Option<String> {
    let value = value.trim_end_matches('\0').trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Does this ProgId's open command point at the running executable?
///
/// Comparing executables instead of ProgId names covers both our own ProgIds and the
/// `Applications\QuanY.exe` ProgId Windows invents after "Open with → Always".
fn prog_id_opens(prog_id: &str, current_exe: &Path) -> bool {
    open_command(prog_id)
        .and_then(|command| command_executable(&command))
        .is_some_and(|exe| same_executable(Path::new(&exe), current_exe))
}

fn open_command(prog_id: &str) -> Option<String> {
    let path = format!(r"{CLASSES}\{prog_id}\shell\open\command");
    reg_default(&RegKey::predef(HKEY_CURRENT_USER), &path)
        .or_else(|| reg_default(&RegKey::predef(HKEY_LOCAL_MACHINE), &path))
}

/// Human-readable name, the same sources Explorer's "Open with" list uses, in that order.
/// Each source is optional: a missing or unusable `ApplicationName` must fall through, not end the
/// search — which is why every source is run through [`sanitize_app_name`] before it is returned.
fn app_display_name(prog_id: &str) -> Option<String> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let application = format!(r"{CLASSES}\{prog_id}\Application");
    let class = format!(r"{CLASSES}\{prog_id}");
    if let Some(name) =
        application_name(&user, &application).or_else(|| application_name(&machine, &application))
    {
        return Some(name);
    }
    if let Some(name) = class_name(&user, &class).or_else(|| class_name(&machine, &class)) {
        return Some(name);
    }
    let exe = command_executable(&open_command(prog_id)?)?;
    Path::new(&exe)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

fn application_name(root: &RegKey, path: &str) -> Option<String> {
    reg_string(root, path, "ApplicationName").and_then(|name| sanitize_app_name(&name))
}

fn class_name(root: &RegKey, path: &str) -> Option<String> {
    reg_default(root, path).and_then(|name| sanitize_app_name(&name))
}

/// Turn a registry display string into something that fits in a badge.
///
/// Windows often stores an indirect reference instead of a name: `@%SystemRoot%\system32\notepad.exe,-469`
/// for an icon resource, or `@{Microsoft.WindowsNotepad_11.0.0.0_x64__8wekyb3d8bbwe?ms-resource://…}`
/// for an MSIX package. Printing that raw is unreadable, so the reference is reduced to its
/// meaningful part (the program's file stem, or the package's short id); `None` means "useless —
/// let the caller fall back to the next source".
fn sanitize_app_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let Some(reference) = trimmed.strip_prefix('@') else {
        return non_empty(trimmed);
    };
    // `@{Package?ms-resource://…}`: the query tail and braces are plumbing, not a name.
    let reference = reference
        .strip_prefix('{')
        .and_then(|inner| inner.split('?').next())
        .unwrap_or(reference)
        .trim();
    // `@…\foo.exe,-123`: the trailing number is an icon index.
    let reference = reference.split(',').next().unwrap_or(reference).trim();
    if reference.is_empty() {
        return None;
    }
    let lower = reference.to_ascii_lowercase();
    if lower.ends_with(".exe") {
        let path = Path::new(reference);
        return path
            .file_stem()
            .and_then(|stem| non_empty(&stem.to_string_lossy()));
    }
    // DLL/MUI resource tables (`@%SystemRoot%\system32\shell32.dll,-30481`) are not app names;
    // return `None` so `app_display_name` falls back to the open command's executable.
    if reference.contains(['\\', '/']) || lower.ends_with(".dll") || lower.ends_with(".mui") {
        return None;
    }
    // An MSIX package id: `Publisher.Package_<version>_<arch>__<hash>` keeps only `Package`.
    let package = reference.split('_').next().unwrap_or(reference);
    non_empty(package.strip_prefix("Microsoft.").unwrap_or(package))
}

/// The executable inside a `shell\open\command` string.
///
/// Registries in the wild are inconsistent: some quote the path, some only quote it because it
/// contains spaces, and some do neither. Each shape needs its own rule, because splitting on
/// whitespace would truncate `C:\Program Files\…`.
pub(crate) fn command_executable(command: &str) -> Option<String> {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        // A quoted path ends at the closing quote; `"%1"` / `/dde` follow it.
        let end = rest.find('"')?;
        return non_empty(&rest[..end]);
    }
    // Unquoted, the path may still contain spaces, so `.exe` is the only reliable end marker.
    let lower = command.to_ascii_lowercase();
    for (index, _) in lower.match_indices(".exe") {
        let end = index + ".exe".len();
        let rest = &command[end..];
        if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '"') {
            return non_empty(&command[..end]);
        }
    }
    command.split_whitespace().next().and_then(non_empty)
}

/// Same file, regardless of how the two paths are spelled. Canonicalization resolves 8.3 names
/// and junctions; when it fails (the file is gone) the literal paths still compare correctly.
pub(crate) fn same_executable(left: &Path, right: &Path) -> bool {
    fn normalized(path: &Path) -> String {
        dunce::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    }
    normalized(left) == normalized(right)
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn read_string(key: &RegKey, name: &str) -> Option<String> {
    key.get_value::<String, _>(name).ok()
}

/// The `(Default)` value of a key, spelled `""` in the registry API.
fn default_value(key: &RegKey) -> Option<String> {
    read_string(key, "")
}

fn reg_string(root: &RegKey, path: &str, name: &str) -> Option<String> {
    root.open_subkey(path)
        .ok()
        .and_then(|key| read_string(&key, name))
}

fn reg_default(root: &RegKey, path: &str) -> Option<String> {
    root.open_subkey(path)
        .ok()
        .and_then(|key| default_value(&key))
}

/// The ProgId this build would register for an extension, mirroring `CANDIDATES`.
const fn prog_id_for(extension: &str) -> Option<&'static str> {
    match extension.as_bytes() {
        b".txt" => Some("QuanY.Text"),
        b".md" => Some("QuanY.Markdown"),
        _ => None,
    }
}

/// Was this extension selected in the UI?
fn selected(extension: &str, txt: bool, md: bool) -> bool {
    match extension {
        ".txt" => txt,
        ".md" => md,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Register exactly the extensions the user asked for. Idempotent: [`update`] skips a write when
/// the stored value is already identical, so this may run on every launch.
fn register_extensions(txt: bool, md: bool) -> io::Result<()> {
    let exe = env::current_exe()?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let caps = user.create_subkey(CAPABILITIES)?.0;
    let icon = format!("\"{}\",0", exe.display());
    let command = format!("\"{}\" \"%1\"", exe.display());
    let mut changed = false;
    for (key, name, value) in [
        (&caps, "ApplicationName", APP_NAME.to_reg_value()),
        (&caps, "ApplicationIcon", icon.to_reg_value()),
        (
            &caps,
            "ApplicationDescription",
            tr(
                "泉涌 · TXT 与 Markdown 写作阅读",
                "QuanY · Read and write TXT and Markdown",
            )
            .to_reg_value(),
        ),
    ] {
        changed |= update(key, name, value)?;
    }
    let registered = user.create_subkey(r"Software\RegisteredApplications")?.0;
    changed |= update(&registered, APP_NAME, CAPABILITIES.to_reg_value())?;

    let associations = caps.create_subkey("FileAssociations")?.0;
    for (extension, id, name, resource) in CANDIDATES {
        if !selected(extension, txt, md) {
            continue;
        }
        let prog = user.create_subkey(format!(r"{CLASSES}\{id}"))?.0;
        let application = prog.create_subkey("Application")?.0;
        let document_icon = format!("\"{}\",-{resource}", exe.display());
        for (key, field, value) in [
            (&prog, "", name),
            (
                &prog.create_subkey("DefaultIcon")?.0,
                "",
                document_icon.as_str(),
            ),
            (
                &prog.create_subkey(r"shell\open\command")?.0,
                "",
                command.as_str(),
            ),
            (&application, "ApplicationName", APP_NAME),
            (&application, "ApplicationIcon", &icon),
        ] {
            changed |= update(key, field, value.to_reg_value())?;
        }
        changed |= update(&associations, extension, id.to_reg_value())?;
        let open_with = user
            .create_subkey(format!(r"{CLASSES}\{extension}\OpenWithProgids"))?
            .0;
        changed |= update(
            &open_with,
            id,
            RegValue {
                vtype: REG_NONE,
                bytes: (&[][..]).into(),
            },
        )?;
    }

    // On a machine where nothing chose a handler yet, Explorer falls back to the class default.
    // Writing it makes a freshly installed `.md` open in QuanY; where a choice exists it is
    // already shadowed by `UserChoice` and writing it could only be misleading.
    for (extension, _, _, _) in CANDIDATES {
        if !selected(extension, txt, md) || user_choice_prog_id(extension).is_some() {
            continue;
        }
        let Some(id) = prog_id_for(extension) else {
            continue;
        };
        let class = user.create_subkey(format!(r"{CLASSES}\{extension}"))?.0;
        changed |= update(&class, "", id.to_reg_value())?;
    }

    if changed {
        // Notify Explorer only when the registration changes, including after moving the EXE.
        notify_shell()?;
    }
    Ok(())
}

/// Ask Explorer to re-read its file-association cache directly via `SHChangeNotify`.
fn notify_shell() -> io::Result<()> {
    quany_win::notify_shell_associations_changed();
    Ok(())
}

/// RFC 3986 percent-encoding for URI query values (`%20` for spaces, never `+`, because
/// `ms-settings:` uses standard URI decoding rather than HTML form decoding).
fn percent_encode_uri_component(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(*byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn default_apps_settings_uri(app_name: &str) -> String {
    format!(
        "ms-settings:defaultapps?registeredAppUser={}",
        percent_encode_uri_component(app_name)
    )
}

/// Launch a Windows URI (`ms-settings:`, `https:`, etc.) via `ShellExecuteW` rather than spawning
/// `explorer.exe`: unquoted query characters (`?`, `=`) cause `explorer.exe` to fail argument
/// parsing and fall back to opening the user's Documents folder.
pub(crate) fn shell_open_uri(uri: &str) -> io::Result<()> {
    let _com = winsafe::CoInitializeEx(
        winsafe::co::COINIT::APARTMENTTHREADED | winsafe::co::COINIT::DISABLE_OLE1DDE,
    );
    winsafe::HWND::NULL
        .ShellExecute("open", uri, None, None, winsafe::co::SW::SHOWNORMAL)
        .map_err(|error| io::Error::other(error.to_string()))
}

/// Ask the Settings app to show QuanY's own default-apps page. The file type → app decision stays
/// with the user; this only saves them from hunting through the whole list.
fn open_windows_settings() -> io::Result<()> {
    let deep_link = default_apps_settings_uri(APP_NAME);
    shell_open_uri(&deep_link).or_else(|_| shell_open_uri("ms-settings:defaultapps"))
}

// ---------------------------------------------------------------------------
// Leftovers from another executable
// ---------------------------------------------------------------------------

/// One registration that still names an executable other than the running one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AssociationResidual {
    /// E.g. `HKCU\Software\Classes\QuanY.Text\shell\open\command`.
    pub registry_key: String,
    pub command: String,
    pub executable: Option<String>,
    pub executable_exists: bool,
}

fn registry_key_path(path: &str) -> String {
    format!(r"HKCU\{path}")
}

/// The icon resource inside `Capabilities\ApplicationIcon`: `"C:\X\QuanY.exe",-101`.
///
/// Only the executable part is interesting here; the index is carried along so a repoint can
/// keep the same document icon.
fn icon_executable(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A quoted path ends at the closing quote; `,<index>` follows it.
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        return non_empty(&rest[..end]);
    }
    // Unquoted, the index is the trailing `,<number>`.
    let path = match trimmed.rfind(',') {
        Some(index) if trimmed[index + 1..].trim().parse::<i32>().is_ok() => &trimmed[..index],
        _ => trimmed,
    };
    non_empty(path)
}

fn icon_index(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let index = trimmed.rfind(',')?;
    let candidate = trimmed[index + 1..].trim();
    candidate.parse::<i32>().ok().map(|_| candidate.to_owned())
}

fn repointed_icon(icon: &str, current_exe: &Path) -> String {
    let index = icon_index(icon).unwrap_or_else(|| "0".to_owned());
    format!("\"{}\",{index}", current_exe.display())
}

fn record_residual(
    residuals: &mut Vec<AssociationResidual>,
    seen: &mut Vec<String>,
    path: &str,
    command: &str,
    executable: Option<String>,
) {
    let registry_key = registry_key_path(path);
    if seen.contains(&registry_key) {
        return;
    }
    seen.push(registry_key.clone());
    let executable_exists = executable
        .as_deref()
        .is_some_and(|value| Path::new(value).is_file());
    residuals.push(AssociationResidual {
        registry_key,
        command: command.to_owned(),
        executable,
        executable_exists,
    });
}

/// Read-only: every file-association registration that no longer names `current_exe`.
pub(crate) fn inspect_association_residuals(current_exe: &Path) -> Vec<AssociationResidual> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let mut residuals = Vec::new();
    let mut seen = Vec::new();
    for prog_id in OWNED_PROG_IDS {
        let path = format!(r"{CLASSES}\{prog_id}\shell\open\command");
        let Some(command) = reg_default(&user, &path) else {
            continue;
        };
        if command.trim().is_empty() {
            continue;
        }
        let executable = command_executable(&command);
        if executable
            .as_deref()
            .is_some_and(|value| same_executable(Path::new(value), current_exe))
        {
            continue;
        }
        record_residual(&mut residuals, &mut seen, &path, &command, executable);
    }
    let application_path = format!(r"{CLASSES}\{APP_PROG_ID}\shell\open\command");
    if let Some(command) = reg_default(&user, &application_path) {
        if !command.trim().is_empty() {
            let executable = command_executable(&command);
            if !executable
                .as_deref()
                .is_some_and(|value| same_executable(Path::new(value), current_exe))
            {
                record_residual(
                    &mut residuals,
                    &mut seen,
                    &application_path,
                    &command,
                    executable,
                );
            }
        }
    }
    // `Capabilities\ApplicationIcon` is a value, not a command; it still names an executable.
    let icon_path = format!(r"{CAPABILITIES}\ApplicationIcon");
    if let Some(icon) = reg_string(&user, CAPABILITIES, "ApplicationIcon") {
        if !icon.trim().is_empty() {
            let executable = icon_executable(&icon);
            if !executable
                .as_deref()
                .is_some_and(|value| same_executable(Path::new(value), current_exe))
            {
                record_residual(&mut residuals, &mut seen, &icon_path, &icon, executable);
            }
        }
    }
    residuals
}

fn delete_tree(path: &str) -> io::Result<()> {
    match RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_string(path: &str, name: &str, value: &str) -> io::Result<()> {
    let key = RegKey::predef(HKEY_CURRENT_USER).create_subkey(path)?.0;
    key.set_value(name, &value.to_owned())
}

fn delete_value(path: &str, name: &str) -> io::Result<()> {
    match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_SET_VALUE) {
        Ok(key) => match key.delete_value(name) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// A string value where `""` means the key's `(Default)` value.
fn reg_value_string(root: &RegKey, path: &str, name: &str) -> Option<String> {
    if name.is_empty() {
        reg_default(root, path)
    } else {
        reg_string(root, path, name)
    }
}

/// Keep the icons of a repointed ProgId next to it: `DefaultIcon` and `Application\ApplicationIcon`
/// name the same executable as the open command, so a repoint that skipped them would leave a
/// blank icon behind in Explorer's context menu.
fn repoint_prog_id_icons(prog_id: &str, current_exe: &Path) -> io::Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    for (path, name) in [
        (format!(r"{CLASSES}\{prog_id}\DefaultIcon"), ""),
        (
            format!(r"{CLASSES}\{prog_id}\Application"),
            "ApplicationIcon",
        ),
    ] {
        if let Some(icon) = reg_value_string(&user, &path, name) {
            write_string(&path, name, &repointed_icon(&icon, current_exe))?;
        }
    }
    Ok(())
}

/// Remove (or, when the edition may write associations, repoint) everything naming `target_exe`.
///
/// `can_repoint` is the installed-edition capability: without it the stale registrations are only
/// deleted, never rewritten, so a portable copy leaves no trace behind.
pub(crate) fn clean_stale_associations_for_exe(
    target_exe: &Path,
    current_exe: &Path,
    can_repoint: bool,
) -> io::Result<Vec<String>> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let mut changed = Vec::new();
    for prog_id in OWNED_PROG_IDS {
        let command_key = format!(r"{CLASSES}\{prog_id}\shell\open\command");
        let Some(command) = reg_default(&user, &command_key) else {
            continue;
        };
        let Some(executable) = command_executable(&command) else {
            continue;
        };
        if !same_executable(Path::new(&executable), target_exe) {
            continue;
        }
        if can_repoint {
            write_string(
                &command_key,
                "",
                &format!("\"{}\" \"%1\"", current_exe.display()),
            )?;
            repoint_prog_id_icons(prog_id, current_exe)?;
        } else {
            // The whole ProgId only ever described the executable that is gone.
            delete_tree(&format!(r"{CLASSES}\{prog_id}"))?;
        }
        changed.push(registry_key_path(&command_key));
    }
    let application_key = format!(r"{CLASSES}\{APP_PROG_ID}");
    let application_command = format!(r"{application_key}\shell\open\command");
    let application_is_stale = reg_default(&user, &application_command)
        .and_then(|command| command_executable(&command))
        .is_some_and(|executable| same_executable(Path::new(&executable), target_exe));
    if application_is_stale {
        // `Applications\QuanY.exe` names one concrete file, so it can only be removed.
        delete_tree(&application_key)?;
        changed.push(registry_key_path(&application_key));
    }
    if let Some(icon) = reg_string(&user, CAPABILITIES, "ApplicationIcon") {
        let icon_is_stale = icon_executable(&icon)
            .is_some_and(|executable| same_executable(Path::new(&executable), target_exe));
        if icon_is_stale {
            if can_repoint {
                write_string(
                    CAPABILITIES,
                    "ApplicationIcon",
                    &repointed_icon(&icon, current_exe),
                )?;
            } else {
                delete_value(CAPABILITIES, "ApplicationIcon")?;
            }
            changed.push(registry_key_path(&format!(
                r"{CAPABILITIES}\ApplicationIcon"
            )));
        }
    }
    if !changed.is_empty() {
        notify_shell()?;
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command(rename_all = "snake_case")]
pub async fn get_default_app_status(window: WebviewWindow) -> Result<DefaultAppStatus, String> {
    crate::windows::require_app_window(&window)?;
    tauri::async_runtime::spawn_blocking(inspect_default_apps)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn apply_default_apps(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
    txt: bool,
    md: bool,
) -> Result<ApplyDefaultAppResult, String> {
    crate::windows::require_app_window(&window)?;
    if !profile.capabilities.file_association {
        return Err(tr(
            "仅安装版支持写入系统默认打开方式。",
            "Only the installed edition can register Windows file associations.",
        )
        .into());
    }
    if !txt && !md {
        return Err(tr("请至少选择一个扩展名。", "Select at least one extension.").into());
    }
    tauri::async_runtime::spawn_blocking(move || -> io::Result<ApplyDefaultAppResult> {
        register_extensions(txt, md)?;
        let status = inspect_default_apps()?;
        // The registry cannot decide the final answer — the user does — so when a freshly
        // registered extension still is not ours, take them straight to the Settings page.
        let opened_windows_settings = (txt && !status.txt.is_quany) || (md && !status.md.is_quany);
        if opened_windows_settings {
            open_windows_settings()?;
        }
        Ok(ApplyDefaultAppResult {
            status,
            opened_windows_settings,
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The pre-dialog entry point, kept so an older renderer that still invokes it keeps working: it
/// offers both extensions as candidates and then lets Windows ask the question. The current UI no
/// longer calls this, so nothing here runs unless a caller explicitly asked for it.
#[tauri::command]
pub async fn open_default_apps(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Result<(), String> {
    crate::windows::require_app_window(&window)?;
    if !profile.capabilities.file_association {
        return Err(tr(
            "仅安装版支持写入系统默认打开方式。",
            "Only the installed edition can register Windows file associations.",
        )
        .into());
    }
    tauri::async_runtime::spawn_blocking(|| -> io::Result<()> {
        register_extensions(true, true)?;
        open_windows_settings()
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Find file-association registrations that name an executable other than this build, then either
/// repoint them (installed edition) or delete broken ones (non-installed editions), and report
/// whatever is still stale afterwards.
#[tauri::command(rename_all = "snake_case")]
pub async fn repair_stale_associations(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Result<Vec<AssociationResidual>, String> {
    crate::windows::require_app_window(&window)?;
    // `State` cannot cross into the blocking pool, so only the capability flag is moved in.
    let can_repoint = profile.capabilities.file_association;
    tauri::async_runtime::spawn_blocking(move || -> io::Result<Vec<AssociationResidual>> {
        let current_exe = env::current_exe()?;
        let mut cleaned: Vec<String> = Vec::new();
        let mut removed_unparsed = false;
        for residual in inspect_association_residuals(&current_exe) {
            // A non-installed build (dev/workspace) must never delete healthy associations that
            // belong to a real installed copy still present on disk.
            if !can_repoint && residual.executable_exists {
                continue;
            }
            match residual.executable {
                Some(executable) => {
                    let key = executable.to_lowercase();
                    if cleaned.contains(&key) {
                        continue;
                    }
                    cleaned.push(key);
                    clean_stale_associations_for_exe(
                        Path::new(&executable),
                        &current_exe,
                        can_repoint,
                    )?;
                }
                None => {
                    // Corrupted or unparseable value under a QuanY-owned registry path.
                    if let Some(subkey) = residual.registry_key.strip_prefix(r"HKCU\") {
                        if subkey.eq_ignore_ascii_case(&format!(r"{CAPABILITIES}\ApplicationIcon"))
                        {
                            delete_value(CAPABILITIES, "ApplicationIcon")?;
                        } else if let Some(prefix) = subkey.strip_suffix(r"\shell\open\command") {
                            delete_tree(prefix)?;
                        }
                        removed_unparsed = true;
                    }
                }
            }
        }
        if removed_unparsed {
            notify_shell()?;
        }
        Ok(inspect_association_residuals(&current_exe))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_commands_stop_at_the_closing_quote() {
        assert_eq!(
            command_executable(r#""C:\Program Files\QuanY\QuanY.exe" "%1""#).as_deref(),
            Some(r"C:\Program Files\QuanY\QuanY.exe")
        );
        assert_eq!(
            command_executable(r#""C:\QuanY.exe""#).as_deref(),
            Some(r"C:\QuanY.exe")
        );
    }

    #[test]
    fn unquoted_commands_stop_after_dot_exe() {
        assert_eq!(
            command_executable(r"C:\Program Files\QuanY\QuanY.exe %1").as_deref(),
            Some(r"C:\Program Files\QuanY\QuanY.exe")
        );
    }

    #[test]
    fn unquoted_commands_without_spaces_keep_the_whole_path() {
        assert_eq!(
            command_executable(r"%SystemRoot%\system32\NOTEPAD.EXE %1").as_deref(),
            Some(r"%SystemRoot%\system32\NOTEPAD.EXE")
        );
    }

    #[test]
    fn empty_commands_have_no_executable() {
        for command in ["", "   ", "\"", "\"\""] {
            assert_eq!(command_executable(command), None, "{command:?}");
        }
    }

    #[test]
    fn the_same_file_wins_over_spelling() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("QuanY.exe");
        std::fs::write(&exe, b"")?;
        assert!(same_executable(&exe, &dir.path().join("QUANY.EXE")));
        assert!(same_executable(&exe, &exe));
        assert!(!same_executable(&exe, &dir.path().join("Other.exe")));
        Ok(())
    }

    #[test]
    fn prog_ids_cover_only_the_two_document_editors() {
        assert_eq!(prog_id_for(".txt"), Some("QuanY.Text"));
        assert_eq!(prog_id_for(".md"), Some("QuanY.Markdown"));
        assert_eq!(prog_id_for(".docx"), None);
        assert_eq!(prog_id_for(""), None);
    }

    #[test]
    fn plain_display_names_survive_trimmed() {
        assert_eq!(sanitize_app_name("  记事本  ").as_deref(), Some("记事本"));
        assert_eq!(sanitize_app_name("Notepad").as_deref(), Some("Notepad"));
        assert_eq!(sanitize_app_name("   "), None);
        assert_eq!(sanitize_app_name(""), None);
    }

    #[test]
    fn icon_resource_strings_become_the_program_stem() {
        assert_eq!(
            sanitize_app_name(r"@%SystemRoot%\system32\notepad.exe,-469").as_deref(),
            Some("notepad")
        );
        assert_eq!(
            sanitize_app_name(r"@C:\Program Files\QuanY\QuanY.exe,-101").as_deref(),
            Some("QuanY")
        );
    }

    #[test]
    fn package_resource_strings_become_the_short_package_id() {
        assert_eq!(
            sanitize_app_name(
                "@{Microsoft.WindowsNotepad_11.0.0.0_x64__8wekyb3d8bbwe?ms-resource://Microsoft.WindowsNotepad/Resources/AppName}"
            )
            .as_deref(),
            Some("WindowsNotepad")
        );
        assert_eq!(sanitize_app_name("@{?}"), None);
        assert_eq!(sanitize_app_name("@"), None);
    }

    #[test]
    fn dll_and_path_resource_strings_fall_back() {
        assert_eq!(
            sanitize_app_name(r"@%SystemRoot%\system32\shell32.dll,-30481"),
            None
        );
        assert_eq!(sanitize_app_name("@imageres.dll,-102"), None);
        assert_eq!(sanitize_app_name("@notepad.exe.mui,-1"), None);
    }

    /// Reads the live registry, so it asserts shape and internal consistency only.
    #[test]
    fn inspecting_an_arbitrary_executable_yields_a_complete_status() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("QuanY.exe");
        std::fs::write(&exe, b"")?;
        let status = inspect_default_apps_for(&exe);
        assert_eq!(status.txt.extension, ".txt");
        assert_eq!(status.md.extension, ".md");
        assert_eq!(
            status.all_default,
            status.txt.is_quany && status.md.is_quany
        );
        // A ProgId can only be QuanY's if an executable was resolved for it.
        for extension in [&status.txt, &status.md] {
            if extension.is_quany {
                assert!(extension.prog_id.is_some());
            }
        }
        Ok(())
    }

    #[test]
    fn icon_value_reduces_to_the_executable() {
        assert_eq!(
            icon_executable(r#""C:\X\QuanY.exe",0"#).as_deref(),
            Some(r"C:\X\QuanY.exe")
        );
        assert_eq!(
            icon_executable(r#""C:\Program Files\QuanY\QuanY.exe",-101"#).as_deref(),
            Some(r"C:\Program Files\QuanY\QuanY.exe")
        );
        assert_eq!(
            icon_executable(r"C:\X\QuanY.exe,-101").as_deref(),
            Some(r"C:\X\QuanY.exe")
        );
        assert_eq!(
            icon_executable(r"C:\X\QuanY.exe").as_deref(),
            Some(r"C:\X\QuanY.exe")
        );
        // An empty or index-only value names no executable at all.
        for value in ["", "   ", "\"\"", ",-1", "\"", "\"C:\\X\\QuanY.exe"] {
            assert_eq!(icon_executable(value), None, "{value:?}");
        }
    }

    #[test]
    fn repointing_an_icon_keeps_its_index() {
        assert_eq!(
            repointed_icon(r#""C:\Old\QuanY.exe",-101"#, Path::new(r"C:\New\QuanY.exe")),
            r#""C:\New\QuanY.exe",-101"#
        );
        assert_eq!(
            repointed_icon(
                r#""C:\Old\QuanY.exe""#,
                Path::new(r"C:\Program Files\QuanY\QuanY.exe")
            ),
            r#""C:\Program Files\QuanY\QuanY.exe",0"#
        );
    }

    #[test]
    fn a_missing_executable_still_compares_by_spelling() {
        let missing = Path::new(r"C:\No Such Folder\QuanY.exe");
        assert!(same_executable(
            missing,
            Path::new(r"c:\no such folder\quany.exe")
        ));
        assert!(!same_executable(missing, Path::new(r"C:\Other\QuanY.exe")));
    }

    #[test]
    fn residual_keys_carry_the_hive_prefix() {
        assert_eq!(
            registry_key_path(r"Software\Classes\QuanY.Text\shell\open\command"),
            r"HKCU\Software\Classes\QuanY.Text\shell\open\command"
        );
    }

    #[test]
    fn default_apps_uri_uses_rfc3986_percent_encoding_for_spaces_and_chinese() {
        let uri = default_apps_settings_uri(APP_NAME);
        assert_eq!(
            uri,
            "ms-settings:defaultapps?registeredAppUser=%E6%B3%89%E6%B6%8C%20QuanY"
        );
        assert!(!uri.contains('+'));
    }
}
