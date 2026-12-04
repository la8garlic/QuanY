//! Register the installed EXE as a candidate. Windows owns the user's default choice.
use crate::{language::tr, runtime::RuntimeProfile};
use std::{
    env, io, os::windows::process::CommandExt, path::PathBuf, process::Command, sync::Mutex,
};
use tauri::{State, WebviewWindow};
use winreg::{
    enums::{HKEY_CURRENT_USER, REG_NONE},
    types::ToRegValue,
    RegKey, RegValue,
};

const APP_NAME: &str = "泉涌 QuanY";
const CAPABILITIES: &str = r"Software\QuanY\Capabilities";
// `.md` is offered as a candidate only. Windows keeps owning the user's default choice.
const CANDIDATES: [(&str, &str, &str, u16); 2] = [
    (".txt", "QuanY.Text", "QuanY TXT", 32513),
    (".md", "QuanY.Markdown", "QuanY Markdown", 32514),
];
static REGISTERED: Mutex<bool> = Mutex::new(false);

fn update(key: &RegKey, name: &str, value: RegValue<'_>) -> io::Result<bool> {
    match key.get_raw_value(name) {
        Ok(previous) if previous == value => return Ok(false),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    key.set_raw_value(name, &value)?;
    Ok(true)
}

fn windows_dir() -> io::Result<PathBuf> {
    env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Missing SystemRoot"))
}

fn register() -> io::Result<()> {
    let exe = env::current_exe()?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let caps = user.create_subkey(CAPABILITIES)?.0;
    let icon = format!("\"{}\",0", exe.display());
    let command = format!("\"{}\" \"%1\"", exe.display());
    let mut changed = false;
    for (key, name, value) in [
        (&caps, "ApplicationName", APP_NAME),
        (&caps, "ApplicationIcon", &icon),
        (
            &caps,
            "ApplicationDescription",
            tr(
                "泉涌 · TXT 与 Markdown 写作阅读",
                "QuanY · Read and write TXT and Markdown",
            ),
        ),
        (
            &user.create_subkey(r"Software\RegisteredApplications")?.0,
            APP_NAME,
            CAPABILITIES,
        ),
    ] {
        changed |= update(key, name, value.to_reg_value())?;
    }
    let associations = caps.create_subkey("FileAssociations")?.0;
    for (extension, id, name, resource) in CANDIDATES {
        let prog = user.create_subkey(format!(r"Software\Classes\{id}"))?.0;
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
            .create_subkey(format!(r"Software\Classes\{extension}\OpenWithProgids"))?
            .0;
        changed |= update(
            &open_with,
            id,
            RegValue {
                vtype: REG_NONE,
                bytes: (&[][..]).into(),
            },
        )?;
        if extension == ".md" {
            match open_with.delete_value("QuanY.Text") {
                Ok(()) => changed = true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    if changed {
        // Notify Explorer only when the registration changes, including after moving the EXE.
        let result =
            Command::new(windows_dir()?.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    include_str!("../scripts/notify-shell.ps1"),
                ])
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .output()?;
        if !result.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&result.stderr).into_owned(),
            ));
        }
    }
    Ok(())
}

fn register_once() -> io::Result<()> {
    let mut registered = REGISTERED
        .lock()
        .expect("File association registration lock poisoned");
    if !*registered {
        register()?;
        *registered = true;
    }
    Ok(())
}

#[tauri::command]
pub async fn register_txt_handler(
    window: WebviewWindow,
    profile: State<'_, RuntimeProfile>,
) -> Result<(), String> {
    if !crate::windows::is_editor_window(window.label()) || !profile.capabilities.file_association {
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(register_once)
        .await
        .expect("File association registration worker aborted")
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_default_apps(
    window: WebviewWindow,
    profile: State<'_, RuntimeProfile>,
) -> Result<(), String> {
    crate::windows::require_app_window(&window)?;
    if !profile.capabilities.file_association {
        return Err(tr(
            "仅安装版支持设置 TXT 和 Markdown 默认打开方式。",
            "Only the installed edition supports choosing QuanY as the default app for TXT and Markdown.",
        )
        .into());
    }
    let mut settings = tauri::Url::parse("ms-settings:defaultapps").expect("valid settings URI");
    settings.set_query(Some(&format!("registeredAppUser={APP_NAME}")));
    tauri::async_runtime::spawn_blocking(move || -> io::Result<()> {
        register_once()?;
        Command::new(windows_dir()?.join("explorer.exe"))
            .arg(settings.as_str())
            .spawn()?;
        Ok(())
    })
    .await
    .expect("Default apps worker aborted")
    .map_err(|e| e.to_string())
}
